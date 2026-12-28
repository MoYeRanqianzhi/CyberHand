//! Streamable HTTP and legacy event streams share the stdio dispatcher.
//! The random listener path authorizes access to a trusted project. A
//! separate, server-issued session ID scopes each peer's request queue.
use super::{Input, Output, VERSIONS, drive, tests_mcp, web};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::{desktop::Cancellation, ipc::MAX_REQUEST};
use futures_util::{
    StreamExt,
    stream::{self, FuturesUnordered},
};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Frame, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    convert::Infallible,
    io::Write,
    net::SocketAddr,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;

const SESSION: &str = "mcp-session-id";
const MAX_PEERS: usize = 8;
type Message = (Vec<u8>, Output);
type Body = UnsyncBoxBody<Bytes, Infallible>;
type Reply = Response<Body>;

pub(super) struct Inbox {
    input: mpsc::Receiver<Message>,
    events: Option<mpsc::Sender<Value>>,
    closed: Cancellation,
}
impl Inbox {
    pub async fn read(&mut self, idle: bool) -> Option<Message> {
        let disconnect = async {
            if let Some(stream) = &self.events {
                stream.closed().await;
            } else if idle {
                // Abandoned clients may not send DELETE. Keep running
                // tests and connected legacy subscribers out of this timer.
                tokio::time::sleep(Duration::from_secs(30 * 60)).await;
            } else {
                std::future::pending().await
            }
        };
        tokio::select! {
            biased;
            _=self.closed.cancelled()=>None,
            _=disconnect=>None,
            message=self.input.recv()=>message,
        }
    }
}

#[derive(Clone)]
struct Peer {
    input: mpsc::Sender<Message>,
    events: Option<mpsc::Sender<Value>>,
    closed: Cancellation,
}
// A random path identifies the server. The Host and Origin checks
// independently limit which web origins can send requests to it. A
// reverse proxy can supply its exact public authority including a port.
struct Hosts {
    names: std::collections::BTreeSet<String>,
    any: bool,
}

impl Hosts {
    fn new(bind: &str, local: SocketAddr, allowed: Option<&[String]>) -> Result<Self> {
        let port = local.port();
        let mut names = std::collections::BTreeSet::new();
        let mut any = false;
        if let Some(allowed) = allowed {
            ensure!(
                !allowed.is_empty() && allowed.len() <= 256,
                "expected 1 to 256 allowed hosts"
            );
            for entry in allowed {
                let text = entry.trim().to_ascii_lowercase();
                if text == "*" {
                    any = true;
                    continue;
                }
                let value =
                    Self::authority(&text).context("expected an allowed host or host:port")?;
                if value.port().is_none() {
                    names.insert(format!("{text}:{port}"));
                }
                names.insert(text);
            }
        } else {
            names.insert(local.to_string());
            for host in ["localhost", "127.0.0.1", "[::1]"] {
                names.insert(format!("{host}:{port}"));
            }
            if bind.parse::<std::net::IpAddr>().is_err() {
                let text = bind.to_ascii_lowercase();
                ensure!(Self::authority(&text).is_some(), "invalid HTTP listen host");
                names.insert(format!("{text}:{port}"));
            }
        }
        Ok(Self { names, any })
    }

    fn authority(value: &str) -> Option<hyper::http::uri::Authority> {
        if value.len() > 320 || value.contains(['@', ',', '*']) || value.ends_with(':') {
            return None;
        }
        let parsed = value.parse::<hyper::http::uri::Authority>().ok()?;
        if parsed.host().is_empty() || (parsed.host() != value && parsed.port_u16().is_none()) {
            return None;
        }
        Some(parsed)
    }

    fn accepts(&self, headers: &hyper::HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let Some(host) = hosts.next().and_then(|h| h.to_str().ok()) else {
            return false;
        };
        if hosts.next().is_some()
            || Self::authority(host).is_none()
            || (!self.any && !self.names.contains(&host.to_ascii_lowercase()))
        {
            return false;
        }
        // A host alias never grants cross-origin access. Do not trust
        // forwarded headers to identify the origin of a browser request.
        let mut origins = headers.get_all(header::ORIGIN).iter();
        if let Some(origin) = origins.next() {
            let Ok(origin) = origin.to_str() else {
                return false;
            };
            return origins.next().is_none()
                && origin
                    .strip_prefix("http://")
                    .is_some_and(|name| name.eq_ignore_ascii_case(host));
        }
        true
    }
}

struct Listener {
    hosts: Hosts,
    prefix: String,
    peers: RefCell<BTreeMap<String, Peer>>,
    queue: mpsc::Sender<(String, Inbox)>,
}

fn reply(status: StatusCode, kind: &str, body: Body) -> Reply {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, kind)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
        .body(body)
        .unwrap()
}
fn empty(status: StatusCode) -> Reply {
    reply(status, "text/plain", Full::new(Bytes::new()).boxed_unsync())
}

impl Listener {
    fn register(&self, events: Option<mpsc::Sender<Value>>) -> Result<(String, Peer)> {
        let mut peers = self.peers.borrow_mut();
        anyhow::ensure!(peers.len() < MAX_PEERS, "too many sessions");
        let id = Uuid::new_v4().simple().to_string();
        let (tx, input) = mpsc::channel(super::MAX_PENDING);
        let closed = Cancellation::default();
        let peer = Peer {
            input: tx,
            events: events.clone(),
            closed: closed.clone(),
        };
        self.queue
            .try_send((
                id.clone(),
                Inbox {
                    input,
                    closed,
                    events,
                },
            ))
            .context("test server busy")?;
        peers.insert(id.clone(), peer.clone());
        Ok((id, peer))
    }

    fn stream(&self) -> Result<Reply> {
        let (tx, rx) = mpsc::channel(super::MAX_PENDING);
        let (id, _) = self.register(Some(tx))?;
        let first = Bytes::from(format!(
            "event: endpoint\ndata: {}sse?sessionId={id}\n\n",
            self.prefix
        ));
        Ok(Self::event_stream(first, rx))
    }

    fn event_stream(first: Bytes, rx: mpsc::Receiver<Value>) -> Reply {
        let frames = stream::unfold((Some(first), rx), |(first, mut rx)| async move {
            let bytes = match first {
                Some(data) => data,
                None => Bytes::from(format!("event: message\ndata: {}\n\n", rx.recv().await?)),
            };
            Some((Ok::<_, Infallible>(Frame::data(bytes)), (None, rx)))
        });
        reply(
            StatusCode::OK,
            "text/event-stream",
            StreamBody::new(frames).boxed_unsync(),
        )
    }

    async fn request(&self, request: Request<Incoming>, stop: &Cell<bool>) -> Result<Reply> {
        let headers = request.headers();
        let forbidden = || empty(StatusCode::FORBIDDEN);
        let Some(path) = request.uri().path().strip_prefix(&self.prefix) else {
            return Ok(forbidden());
        };
        if request.uri().authority().is_some() || !self.hosts.accepts(headers) {
            return Ok(forbidden());
        }
        if path == "close" && request.method() == Method::POST {
            stop.set(true);
            return Ok(empty(StatusCode::NO_CONTENT));
        }
        let sse = path == "sse";
        if !sse && path != "mcp" {
            return Ok(empty(StatusCode::NOT_FOUND));
        }
        if request.method() == Method::GET && sse {
            return self.stream();
        }
        if !matches!(*request.method(), Method::POST | Method::DELETE) {
            let mut out = empty(StatusCode::METHOD_NOT_ALLOWED);
            out.headers_mut()
                .insert(header::ALLOW, "POST, DELETE".parse()?);
            return Ok(out);
        }
        if headers
            .get("mcp-protocol-version")
            .is_some_and(|v| !VERSIONS.iter().any(|version| v == *version))
        {
            return Ok(empty(StatusCode::BAD_REQUEST));
        }
        let key = if sse {
            request
                .uri()
                .query()
                .and_then(|q| q.strip_prefix("sessionId="))
        } else {
            headers.get(SESSION).and_then(|h| h.to_str().ok())
        };
        let mut existing = None;
        if let Some(id) = key {
            let Some(peer) = self
                .peers
                .borrow()
                .get(id)
                .cloned()
                .filter(|v| v.events.is_some() == sse && !v.closed.is_cancelled())
            else {
                return Ok(empty(StatusCode::NOT_FOUND));
            };
            if request.method() == Method::DELETE {
                peer.closed.cancel();
                return Ok(empty(StatusCode::NO_CONTENT));
            }
            existing = Some(peer)
        } else if sse || request.method() != Method::POST {
            return Ok(empty(StatusCode::BAD_REQUEST));
        }
        let mime = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim();
        if !mime.eq_ignore_ascii_case("application/json") {
            return Ok(empty(StatusCode::UNSUPPORTED_MEDIA_TYPE));
        }
        let accepts_stream = headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
        let raw = timeout(
            Duration::from_secs(10),
            Limited::new(request.into_body(), MAX_REQUEST).collect(),
        )
        .await?;
        let Ok(content) = raw else {
            return Ok(empty(StatusCode::PAYLOAD_TOO_LARGE));
        };
        let data = content.to_bytes().to_vec();
        let mut assigned = None;
        let peer = if let Some(peer) = existing {
            peer
        } else {
            let message: Value = serde_json::from_slice(&data)?;
            if message["method"] != "initialize" || message.get("id").is_none() {
                return Ok(empty(StatusCode::BAD_REQUEST));
            }
            let (id, peer) = self.register(None)?;
            assigned = Some(id);
            peer
        };
        // A notification drops its response channel immediately. Cancelled
        // calls also have no JSON-RPC reply, but the POST still completes.
        // A tool response may consist of one roots request followed by
        // the final answer. Ordinary requests still receive plain JSON.
        let (tx, mut rx) = mpsc::channel(2);
        let output = if let Some(events) = &peer.events {
            Output::Events(events.clone())
        } else {
            Output::Response(tx, accepts_stream)
        };
        if peer.input.try_send((data, output)).is_err() {
            return Ok(empty(StatusCode::TOO_MANY_REQUESTS));
        }
        if sse {
            return Ok(empty(StatusCode::ACCEPTED));
        }
        let Some(message) = rx.recv().await else {
            return Ok(empty(StatusCode::ACCEPTED));
        };
        if message.get("method").is_some() {
            let first = Bytes::from(format!("event: message\ndata: {message}\n\n"));
            return Ok(Self::event_stream(first, rx));
        }
        let bytes = Bytes::from(serde_json::to_vec(&message)?);
        let mut out = reply(
            StatusCode::OK,
            "application/json",
            Full::new(bytes).boxed_unsync(),
        );
        if let Some(id) = assigned {
            if message["error"].is_null() {
                out.headers_mut().insert(SESSION, id.parse()?);
            } else {
                peer.closed.cancel()
            }
        }
        Ok(out)
    }

    async fn connection(&self, socket: TcpStream) -> bool {
        let stop = Cell::new(false);
        let service = service_fn(|request| async {
            let response = self
                .request(request, &stop)
                .await
                .unwrap_or_else(|_| empty(StatusCode::BAD_REQUEST));
            Ok::<_, Infallible>(response)
        });
        // Bound slow headers and uploads separately. A test can outlive
        // those budgets, and its cancellation uses a second connection.
        let _ = http1::Builder::new()
            .keep_alive(false)
            .max_buf_size(16384)
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .serve_connection(TokioIo::new(socket), service)
            .await;
        stop.get()
    }
}

pub(super) async fn serve(
    address: (&str, u16),
    allowed: Option<&[String]>,
    gateway: &web::Gateway,
    tests: Option<&tests_mcp::Service>,
) -> Result<()> {
    let listener = TcpListener::bind(address).await?;
    let local = listener.local_addr()?;
    ensure!(
        tests.is_none() || local.ip().is_loopback(),
        "test MCP requires a loopback address"
    );
    let hosts = Hosts::new(address.0, local, allowed)?;
    let host = if local.ip().is_unspecified() {
        format!("localhost:{}", local.port())
    } else {
        local.to_string()
    };
    let prefix = format!("/{}/", Uuid::new_v4().simple());
    let url = format!("http://{host}{prefix}");
    let (queue, mut sessions) = mpsc::channel(MAX_PEERS);
    let server = Listener {
        hosts,
        prefix,
        peers: Default::default(),
        queue,
    };
    {
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({"url":format!("{url}mcp"),"sse":format!("{url}sse")})
        )?;
        out.flush()?;
    }
    let mut sockets = FuturesUnordered::new();
    let mut jobs = FuturesUnordered::new();
    loop {
        tokio::select! {
            _=tokio::signal::ctrl_c()=>break,
            stream=listener.accept(),if sockets.len()<32=>{
                sockets.push(Box::pin(server.connection(stream?.0)));
            }
            Some(close)=sockets.next(),if !sockets.is_empty()=>{
                if close {break}
            }
            Some((id,inbox))=sessions.recv()=>{
                let session=tests.map(tests_mcp::Service::peer);
                let browser=gateway.peer();
                jobs.push(Box::pin(async move{
                    let result=Box::pin(drive(Input::Http(inbox),None,false,session.is_none(),&browser,session.as_ref())).await;
                    if let Some(session)=session {session.shutdown().await}
                    browser.shutdown().await;
                    (id,result)
                }));
            }
            Some((id,result))=jobs.next(),if !jobs.is_empty()=>{
                server.peers.borrow_mut().remove(&id);
                if let Err(e)=result { eprintln!("MCP session ended: {e:#}") }
            }
        }
    }
    for peer in server.peers.take().into_values() {
        peer.closed.cancel()
    }
    drop(sockets);
    while jobs.next().await.is_some() {}
    Ok(())
}
