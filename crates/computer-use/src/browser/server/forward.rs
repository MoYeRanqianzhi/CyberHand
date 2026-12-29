//! An authenticated loopback connection can enforce the host's origin
//! rules or serve a Playwright exposeNetwork channel. The latter alone
//! can ask a peer to reach its test services. In both modes HTTPS stays
//! end to end between the browser and its destination.
use crate::browser::{OriginPolicy, Proxy, client::forward::Rules, request::connection::Connector};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use http_body_util::{Either, Empty};
use hyper::{
    Method, Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::{CONNECTION, HOST, PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, UPGRADE},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use uuid::Uuid;

const LIMIT: usize = 32;
const CONNECT: Duration = Duration::from_secs(15);
type Task = BoxFuture<'static, ()>;
type Body = Either<Empty<Bytes>, Incoming>;

enum Reply {
    Connected,
    Data(Vec<u8>),
    End,
}

enum Event {
    Request(String, String, u16, mpsc::Sender<Reply>),
    Data(String, Vec<u8>),
    Closed(String),
}

/// Owned by the channel, so disconnect also releases in-flight lookups,
/// direct HTTP connections, upgrades and pending requests to the client.
pub(super) struct Forward {
    _listener: Listener,
    events: mpsc::Receiver<Event>,
    sockets: HashMap<String, mpsc::Sender<Reply>>,
    pub guid: String,
}

struct Listener(JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// Firefox and WebKit can follow a redirect without pausing the next
// request. Gate the browser's HTTP destinations and HTTPS tunnels before
// opening any socket. The API client still uses the original upstream.
pub(in crate::browser) struct Guard {
    _listener: Listener,
    pub upstream: Option<Arc<Proxy>>,
}

impl Guard {
    pub async fn protect(policy: OriginPolicy, upstream: Option<Proxy>) -> Result<Proxy> {
        let upstream = upstream.map(Arc::new);
        let connector = Connector::new().with_proxy(upstream.clone());
        let (mut proxy, listener) =
            Listener::open(Destination::Filtered { policy, connector }).await?;
        proxy.guard = Some(Arc::new(Self {
            _listener: listener,
            upstream,
        }));
        Ok(proxy)
    }
}

enum Destination {
    Filtered {
        policy: OriginPolicy,
        connector: Connector,
    },
    Client {
        rules: Rules,
        tx: mpsc::Sender<Event>,
    },
}

impl Listener {
    async fn open(destination: Destination) -> Result<(Proxy, Self)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let secret = Uuid::new_v4().simple().to_string();
        let auth = format!("Basic {}", STANDARD.encode(format!("browser:{secret}")));
        let proxy = Proxy::new(
            &format!("http://{address}"),
            "",
            Some("browser".into()),
            Some(secret),
        )?;
        let (spawn, mut work) = mpsc::channel::<Task>(64);
        let host = Arc::new(Host {
            destination,
            auth,
            spawn,
            slots: Arc::new(Semaphore::new(LIMIT)),
        });
        let task = tokio::spawn(async move {
            let mut jobs = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = jobs.join_next(), if !jobs.is_empty() => {},
                    Some(task) = work.recv() => { jobs.spawn(task); },
                    incoming = listener.accept(), if jobs.len() < LIMIT * 4 => {
                        let Ok((socket, _)) = incoming else { break };
                        let host = host.clone();
                        jobs.spawn(async move {
                            let service = service_fn(move |req| {
                                let host = host.clone();
                                async move {
                                    match host.handle(req).await {
                                        Ok(response)=>Ok(response),
                                        // A policy denial must fail even a no-cors
                                        // fetch. A 4xx/5xx is still a response.
                                        Err(e) if matches!(host.destination, Destination::Filtered {..})=>Err(e),
                                        Err(_)=>Ok(empty(StatusCode::BAD_GATEWAY)),
                                    }
                                }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .max_buf_size(64 << 10)
                                .timer(hyper_util::rt::TokioTimer::new())
                                .header_read_timeout(CONNECT)
                                .serve_connection(TokioIo::new(socket), service)
                                .with_upgrades().await;
                        });
                    }
                }
            }
        });
        Ok((proxy, Self(task)))
    }
}

impl Forward {
    pub async fn open(rules: Rules) -> Result<(Proxy, Box<Self>)> {
        let (tx, events) = mpsc::channel(64);
        let (proxy, listener) = Listener::open(Destination::Client { rules, tx }).await?;
        Ok((
            proxy,
            Box::new(Self {
                _listener: listener,
                events,
                sockets: HashMap::new(),
                guid: String::new(),
            }),
        ))
    }

    // Only read after initialize has issued the channel capability. A
    // bounded queue lets renderer backpressure propagate in both directions.
    pub async fn next(current: &mut Option<Box<Self>>) -> Result<(&'static str, Value)> {
        let Some(this) = current.as_mut().filter(|f| !f.guid.is_empty()) else {
            return std::future::pending().await;
        };
        loop {
            match this
                .events
                .recv()
                .await
                .context("browser forwarding service closed")?
            {
                Event::Request(uid, host, port, writer) => {
                    if writer.is_closed() {
                        continue;
                    }
                    this.sockets.insert(uid.clone(), writer);
                    return Ok((
                        "socksRequested",
                        json!({"uid":uid, "host":host, "port":port}),
                    ));
                }
                Event::Data(uid, bytes) => {
                    if this.sockets.contains_key(&uid) {
                        return Ok((
                            "socksData",
                            json!({"uid":uid,"data":STANDARD.encode(bytes)}),
                        ));
                    }
                }
                Event::Closed(uid) => {
                    this.sockets.remove(&uid);
                    return Ok(("socksClosed", json!({"uid":uid})));
                }
            }
        }
    }

    pub fn reply(&mut self, method: &str, params: &Value) -> Result<()> {
        let uid = params["uid"].as_str().context("invalid forwarding id")?;
        let Some(tx) = self.sockets.get(uid) else {
            return Ok(());
        };
        let reply = match method {
            "socksConnected" => Reply::Connected,
            "socksData" => {
                let payload = params["data"].as_str().context("invalid forwarding data")?;
                ensure!(payload.len() <= 128 << 10, "oversized forwarding packet");
                Reply::Data(STANDARD.decode(payload)?)
            }
            "socksFailed" | "socksError" | "socksEnd" => Reply::End,
            _ => bail!("unknown forwarding command"),
        };
        if tx.try_send(reply).is_err() {
            self.sockets.remove(uid);
        }
        Ok(())
    }
}

fn empty(status: StatusCode) -> Response<Body> {
    let mut res = Response::new(Either::Left(Empty::new()));
    *res.status_mut() = status;
    res
}

trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}

struct Host {
    destination: Destination,
    auth: String,
    spawn: mpsc::Sender<Task>,
    slots: Arc<Semaphore>,
}

impl Host {
    fn schedule(&self, task: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        self.spawn
            .try_send(Box::pin(task))
            .map_err(|_| anyhow::anyhow!("forwarding service busy"))
    }

    async fn open(&self, host: String, port: u16, secure: bool) -> Result<Box<dyn Socket>> {
        let (rules, events) = match &self.destination {
            Destination::Filtered { policy, connector } => {
                // Parse once and dial that same canonical origin. Reusing
                // a previous connection decision for another host would
                // lose the redirect boundary on HTTP keep-alive.
                let scheme = if secure { "https" } else { "http" };
                let name = if host.contains(':') {
                    format!("[{host}]")
                } else {
                    host
                };
                let url = url::Url::parse(&format!("{scheme}://{name}:{port}/"))?;
                ensure!(
                    policy.permits(&url),
                    "destination outside the host's permitted origins"
                );
                let socket = connector.open_route(url.as_str().parse()?).await?;
                return Ok(Box::new(socket));
            }
            Destination::Client { rules, tx } => (rules, tx),
        };
        if !rules.permits(&host, port) {
            return Ok(Box::new(TcpStream::connect((host.as_str(), port)).await?));
        }
        let uid = Uuid::new_v4().simple().to_string();
        let (tx, mut rx) = mpsc::channel(16);
        events
            .send(Event::Request(uid.clone(), host, port, tx))
            .await?;
        let (local, remote) = tokio::io::duplex(128 << 10);
        let events = events.clone();
        let (ready, connected) = tokio::sync::oneshot::channel();
        self.schedule(async move {
            if matches!(
                timeout(CONNECT, rx.recv()).await,
                Ok(Some(Reply::Connected))
            ) && ready.send(()).is_ok()
            {
                let _ = transfer(&uid, remote, &events, &mut rx).await;
            }
            let _ = events.send(Event::Closed(uid)).await;
        })?;
        connected
            .await
            .context("client could not open the requested test service")?;
        Ok(Box::new(local))
    }

    async fn handle(&self, mut req: Request<Incoming>) -> Result<Response<Body>> {
        if req
            .headers()
            .get(PROXY_AUTHORIZATION)
            .is_none_or(|h| h.as_bytes() != self.auth.as_bytes())
        {
            let mut response = empty(StatusCode::PROXY_AUTHENTICATION_REQUIRED);
            response
                .headers_mut()
                .insert(PROXY_AUTHENTICATE, "Basic realm=\"CyberHand\"".parse()?);
            return Ok(response);
        }
        let permit = self.slots.clone().try_acquire_owned()?;
        let connect = req.method() == Method::CONNECT;
        let authority = req
            .uri()
            .authority()
            .context("missing target authority")?
            .clone();
        ensure!(
            !authority.as_str().contains('@'),
            "invalid target authority"
        );
        let host = authority
            .host()
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        let port = match authority.port_u16() {
            Some(port) if port > 0 => port,
            None if !connect && matches!(req.uri().scheme_str(), Some("http" | "ws")) => 80,
            _ => bail!("invalid target port"),
        };
        let mut remote = timeout(CONNECT, self.open(host, port, connect)).await??;
        if connect {
            let upgrade = hyper::upgrade::on(req);
            self.schedule(async move {
                let _permit = permit;
                if let Ok(socket) = upgrade.await {
                    let _ = copy_bidirectional(&mut TokioIo::new(socket), &mut remote).await;
                }
            })?;
            return Ok(empty(StatusCode::OK));
        }

        // Convert absolute-form requests to origin-form. Authentication
        // belongs only to this hop and cannot travel in either direction.
        let path = req
            .uri()
            .path_and_query()
            .map_or("/", |s| s.as_str())
            .parse::<Uri>()?;
        *req.uri_mut() = path;
        let headers = req.headers_mut();
        headers.remove(PROXY_AUTHORIZATION);
        headers.remove("proxy-connection");
        headers.insert(HOST, authority.as_str().parse()?);
        let upgrade = headers
            .contains_key(UPGRADE)
            .then(|| hyper::upgrade::on(&mut req));
        if upgrade.is_none() {
            req.headers_mut().insert(CONNECTION, "close".parse()?);
        }
        let (mut writer, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(remote)).await?;
        self.schedule(async move {
            let _permit = permit;
            let _ = connection.with_upgrades().await;
        })?;
        let mut response = writer.send_request(req).await?;
        response.headers_mut().remove(PROXY_AUTHENTICATE);
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            let incoming = upgrade.context("unexpected protocol upgrade")?;
            let outgoing = hyper::upgrade::on(&mut response);
            self.schedule(async move {
                if let Ok((a, b)) = tokio::try_join!(incoming, outgoing) {
                    let _ = copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)).await;
                }
            })?;
        } else {
            response.headers_mut().remove(CONNECTION);
        }
        Ok(response.map(Either::Right))
    }
}

// Read and write independently. A test service can respond before the
// browser has finished sending the entire request body.
async fn transfer(
    uid: &str,
    stream: DuplexStream,
    events: &mpsc::Sender<Event>,
    input: &mut mpsc::Receiver<Reply>,
) -> Result<()> {
    let (mut read, mut write) = tokio::io::split(stream);
    let outbound = async {
        let mut bytes = vec![0; 32 << 10];
        loop {
            let n = read.read(&mut bytes).await?;
            if n == 0 {
                return Ok::<_, anyhow::Error>(());
            }
            events
                .send(Event::Data(uid.to_owned(), bytes[..n].to_vec()))
                .await?;
        }
    };
    let inbound = async {
        while let Some(Reply::Data(bytes)) = input.recv().await {
            write.write_all(&bytes).await?;
        }
        Ok(())
    };
    tokio::select! { r = outbound => r, r = inbound => r }
}
