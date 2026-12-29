//! Both transports carry the same bounded channel messages. The pipe
//! parser keeps partial frames across select! cancellation, so a browser
//! event arriving between two reads cannot corrupt a client request.
pub(super) mod demand;
use super::{Browser, ServerOptions, channel::Channel};
use crate::browser::wire::Transport;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        protocol::WebSocketConfig,
    },
};
use uuid::Uuid;

const MAX_CLIENTS: usize = 16;
const MAX_FRAME: usize = 16 << 20;
const HANDSHAKE: Duration = Duration::from_secs(5);

pub(in crate::browser) struct Pipe<S> {
    stream: BufReader<S>,
    frame: Vec<u8>,
}

impl<S: AsyncRead> Pipe<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream: BufReader::new(stream),
            frame: Vec::new(),
        }
    }
}

impl<S> Transport for Pipe<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    async fn receive(&mut self) -> Result<Option<Value>> {
        loop {
            let bytes = self.stream.fill_buf().await?;
            if bytes.is_empty() {
                ensure!(self.frame.is_empty(), "incomplete browser pipe message");
                return Ok(None);
            }
            let delimiter = bytes.iter().position(|b| *b == 0);
            let len = delimiter.unwrap_or(bytes.len());
            ensure!(
                self.frame.len() + len <= MAX_FRAME,
                "browser pipe message too large"
            );
            self.frame.extend_from_slice(&bytes[..len]);
            self.stream.consume(len + usize::from(delimiter.is_some()));
            if delimiter.is_some() {
                let message = serde_json::from_slice(&self.frame)?;
                self.frame.clear();
                if self.frame.capacity() > 256 << 10 {
                    self.frame = Vec::new();
                }
                return Ok(Some(message));
            }
        }
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&command)?;
        ensure!(bytes.len() <= 64 << 20, "browser reply exceeds 64 MiB");
        bytes.push(0);
        self.stream.get_mut().write_all(&bytes).await?;
        Ok(())
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(self.stream.get_mut().flush().await?)
    }
    async fn close(&mut self) {
        let _ = self.stream.get_mut().shutdown().await;
    }
}

pub(super) enum Socket {
    Web {
        listener: TcpListener,
        allowed: std::sync::Arc<[String]>,
        authority: String,
        path: String,
    },
    #[cfg(windows)]
    Local(crate::ipc::LocalListener),
    #[cfg(unix)]
    Local(tokio::net::UnixListener, tempfile::TempDir),
}

enum Incoming {
    Web(TcpStream, String, String, std::sync::Arc<[String]>),
    #[cfg(windows)]
    Local(tokio::net::windows::named_pipe::NamedPipeServer),
    #[cfg(unix)]
    Local(tokio::net::UnixStream),
}

impl Socket {
    pub async fn open(o: &ServerOptions, shared: bool) -> Result<(Self, String)> {
        Self::open_path(o, shared, false).await
    }

    async fn open_path(
        o: &ServerOptions,
        shared: bool,
        allow_root: bool,
    ) -> Result<(Self, String)> {
        // Host selection affects only the HTTP upgrade. Loopback,
        // Origin, engine and path checks remain independent.
        ensure!(
            o.allowed_hosts.len() <= 256
                && o.allowed_hosts.iter().all(|host| !host.is_empty()
                    && host.len() <= 512
                    && (host == "*"
                        || host.parse::<hyper::http::uri::Authority>().is_ok()
                            && !host.contains(['@', '*']))),
            "invalid WebSocket allowedHosts"
        );
        if shared
            && o.host.is_none()
            && o.port.is_none()
            && o.ws_path.is_none()
            && o.allowed_hosts.is_empty()
        {
            #[cfg(windows)]
            {
                let listener = crate::ipc::LocalListener::bind(
                    &std::env::temp_dir(),
                    &Uuid::new_v4().to_string(),
                )?;
                let address = listener.pipe_address().to_owned();
                return Ok((Self::Local(listener), address));
            }
            #[cfg(unix)]
            {
                // A filesystem socket also works with Node versions
                // that do not support Linux abstract socket names.
                use std::os::unix::fs::PermissionsExt;
                let dir = tempfile::Builder::new()
                    .prefix("ch-browser-")
                    .permissions(std::fs::Permissions::from_mode(0o700))
                    // Darwin limits socket paths to 103 bytes, shorter
                    // than some per-user TMPDIR values. Keep the random
                    // private directory short enough for a Node client too.
                    .tempdir_in(if cfg!(target_os = "macos") {
                        std::path::PathBuf::from("/tmp")
                    } else {
                        std::env::temp_dir()
                    })?;
                let path = dir.path().join("browser.sock");
                let socket = tokio::net::UnixListener::bind(&path)?;
                let address = path
                    .to_str()
                    .context("a browser socket requires a UTF-8 path")?
                    .to_owned();
                return Ok((Self::Local(socket, dir), address));
            }
        }
        let ip: IpAddr = match o.host.as_deref() {
            None | Some("localhost") => Ipv4Addr::LOCALHOST.into(),
            Some(host) => host
                .parse()
                .context("expected a loopback IP address or localhost")?,
        };
        ensure!(
            ip.is_loopback(),
            "browser control servers only listen on loopback"
        );
        let path = match &o.ws_path {
            None => format!("/{}", Uuid::new_v4()),
            Some(path) if allow_root && path == "/" => path.clone(),
            Some(path) => {
                let s = path.strip_prefix('/').unwrap_or(path);
                ensure!(
                    !s.is_empty()
                        && s.len() <= 512
                        && s.split('/').all(|p| !matches!(p, "" | "." | ".."))
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"/_-~.".contains(&b)),
                    "expected a nonempty WebSocket path without query or fragment"
                );
                format!("/{s}")
            }
        };
        let listener = TcpListener::bind((ip, o.port.unwrap_or_default())).await?;
        let authority = listener.local_addr()?.to_string();
        let endpoint = format!("ws://{authority}{path}");
        Ok((
            Self::Web {
                listener,
                allowed: o.allowed_hosts.clone().into(),
                authority,
                path,
            },
            endpoint,
        ))
    }
    pub(super) async fn android(&mut self) -> Result<impl Transport> {
        loop {
            let Incoming::Web(stream, authority, path, allowed) = self.accept().await? else {
                unreachable!("Android uses WebSocket transport")
            };
            if let Ok(socket) = upgrade(stream, authority, path, &allowed, "android").await {
                return Ok(socket);
            }
        }
    }
    async fn accept(&mut self) -> Result<Incoming> {
        match self {
            Self::Web {
                listener,
                allowed,
                authority,
                path,
            } => {
                let (stream, addr) = listener.accept().await?;
                ensure!(addr.ip().is_loopback(), "expected a local browser client");
                stream.set_nodelay(true)?;
                Ok(Incoming::Web(
                    stream,
                    authority.clone(),
                    path.clone(),
                    allowed.clone(),
                ))
            }
            #[cfg(windows)]
            Self::Local(listener) => Ok(Incoming::Local(listener.accept_pipe().await?)),
            #[cfg(unix)]
            Self::Local(listener, _directory) => loop {
                let (socket, _) = listener.accept().await?;
                if socket
                    .peer_cred()
                    .is_ok_and(|cred| cred.uid() == rustix::process::geteuid().as_raw())
                {
                    return Ok(Incoming::Local(socket));
                }
            },
        }
    }
    pub(super) async fn serve(
        mut self,
        mut template: Browser,
        mut shutdown: watch::Receiver<()>,
        mut visible: super::Published,
        activity: super::Activity,
    ) -> Result<()> {
        let mut peers = JoinSet::new();
        let disconnected = template.wire.wait::<()>(|_| None);
        tokio::pin!(disconnected);
        let (stop, closing) = watch::channel(());
        let result = loop {
            tokio::select! {
                biased;
                _=shutdown.changed()=>break Ok(()),
                _=&mut disconnected=>break Ok(()),
                change=visible.changed()=>{
                    if change.is_err(){break Ok(())}
                    let remaining = visible.borrow_and_update();
                    template.contexts.retain(|_,id| remaining.contains(id));
                    template.download_dirs.retain(|id,_|id.is_empty()||remaining.contains(id));
                },
                _=peers.join_next(),if !peers.is_empty()=>{},
                conn=self.accept()=>{
                    let incoming=match conn{Ok(i)=>i,Err(e)=>break Err(e)};
                    if peers.len()<MAX_CLIENTS{
                        peers.spawn(incoming.run(template.peer(),closing.clone(),visible.clone(),activity.clone()));
                    }
                }
            }
        };
        drop(self);
        drop(stop);
        while peers.join_next().await.is_some() {}
        result
    }
}

async fn upgrade(
    stream: TcpStream,
    authority: String,
    path: String,
    allowed: &[String],
    engine: &'static str,
) -> Result<tokio_tungstenite::WebSocketStream<TcpStream>> {
    let (socket, ()) = handshake(stream, &authority, allowed, |req| {
        ensure!(
            req.uri().path_and_query().map(|s| s.as_str()) == Some(&path)
                && req
                    .headers()
                    .get("x-playwright-browser")
                    .is_none_or(|v| v == engine),
            "unexpected browser endpoint"
        );
        Ok(())
    })
    .await?;
    Ok(socket)
}

// A loopback address alone does not exclude a web page connecting via
// WebSocket. Check authority and origin before reading any launch options.
// Fixed endpoints continue to require the entire path including the query.
async fn handshake<T>(
    stream: TcpStream,
    authority: &str,
    allowed: &[String],
    parse: impl FnOnce(&Request) -> Result<T> + Unpin,
) -> Result<(tokio_tungstenite::WebSocketStream<TcpStream>, T)> {
    let mut selected = None;
    #[allow(clippy::result_large_err)]
    let accept = |req: &Request, res: Response| {
        let headers = req.headers();
        let host = headers.get("host").and_then(|v| v.to_str().ok());
        let valid = host.is_some_and(|value| {
            if allowed.is_empty() {
                value == authority
            } else {
                allowed
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(value) || h == "*")
            }
        });
        if valid
            && !headers.contains_key("origin")
            && headers.get_all("host").iter().count() == 1
            && let Ok(options) = parse(req)
        {
            selected = Some(options);
            return Ok(res);
        }
        let mut denied = ErrorResponse::new(None);
        *denied.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
        Err(denied)
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    let socket = timeout(
        HANDSHAKE,
        accept_hdr_async_with_config(stream, accept, Some(config)),
    )
    .await??;
    Ok((socket, selected.context("missing browser handshake")?))
}

impl Incoming {
    async fn run(
        self,
        browser: Browser,
        mut shutdown: watch::Receiver<()>,
        visible: super::Published,
        activity: super::Activity,
    ) -> Result<()> {
        match self {
            Self::Local(stream) => {
                let _visit = activity.enter();
                Channel::serve(
                    browser,
                    Pipe::new(stream),
                    shutdown,
                    visible,
                    Default::default(),
                )
                .await
            }
            Self::Web(stream, authority, path, allowed) => {
                let socket = tokio::select! {
                    _=shutdown.changed()=>return Ok(()),
                    result=upgrade(stream,authority,path,&allowed,browser.engine().family())=>result?,
                };
                let _visit = activity.enter();
                Channel::serve(browser, socket, shutdown, visible, Default::default()).await
            }
        }
    }
}
