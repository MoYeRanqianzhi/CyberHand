//! Keep receiving protocol control messages while the foreground runner is
//! awaiting a page, a setup hook or a paused case. Neither a stalled peer
//! nor an unbounded backlog may retain unlimited work or report data.
use super::{Flags, Session, watch::Watch};
use anyhow::{Result, bail, ensure};
use cyberhand_computer_use::desktop::Cancellation;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    io::Write,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request, Response},
        http::StatusCode,
        protocol::WebSocketConfig,
    },
};

#[derive(Clone)]
pub(in crate::cli::testing) struct Client {
    tx: mpsc::Sender<Message>,
    pub intercept: bool,
    pub terminal: Option<(u16, u16)>,
}

impl Client {
    async fn send(&self, value: Value) -> Result<()> {
        let text = serde_json::to_string(&value)?;
        ensure!(
            text.len() <= 64 << 20,
            "test server response exceeds 64 MiB"
        );
        self.tx.send(Message::Text(text.into())).await?;
        Ok(())
    }
    pub(super) async fn event(&self, name: &str, params: Value) -> Result<()> {
        self.send(json!({"method":name,"params":params})).await
    }
}

#[derive(Deserialize)]
struct Rpc {
    id: u64,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

struct Command {
    rpc: Rpc,
    cancel: Cancellation,
}

// A stop covers all commands already accepted on this connection. A
// subsequent run starts with a new cancellation token even when its
// request arrives before the old worker finishes unwinding.
async fn connection(
    socket: WebSocketStream<TcpStream>,
    flags: &Flags,
    trusted: Option<&super::Trusted>,
    home: &std::path::Path,
    exit: &Cancellation,
) -> Result<()> {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut writer) = mpsc::channel(16);
    let (inbox, mut commands) = mpsc::channel::<Command>(16);
    let client = Client {
        tx,
        intercept: false,
        terminal: None,
    };
    let mut session = Session {
        flags,
        trusted,
        serializer: None,
        home: home.to_owned(),
        client: client.clone(),
        global: None,
        close_on_disconnect: false,
        watch: Watch::default(),
    };
    let disconnected = Cancellation::default();
    let current = RefCell::new(Cancellation::default());
    let read = async {
        let incoming = async {
            while let Some(message) = stream.next().await {
                let text = match message? {
                    Message::Text(s) => s,
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => bail!("expected a text command"),
                };
                let rpc: Rpc = serde_json::from_str(&text)?;
                if rpc.method == "ping" {
                    client.send(json!({"id":rpc.id,"result":null})).await?;
                    continue;
                }
                let close = rpc.method == "closeGracefully";
                if close || rpc.method == "stopTests" {
                    current.replace(Cancellation::default()).cancel();
                }
                let command = Command {
                    rpc,
                    cancel: current.borrow().clone(),
                };
                ensure!(
                    inbox.try_send(command).is_ok(),
                    "too many pending test server commands"
                );
                if close {
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let result = tokio::select! {
            result=incoming=>result,
            _=exit.cancelled()=>Ok(()),
            _=disconnected.cancelled()=>Ok(()),
        };
        current.borrow().cancel();
        drop(inbox);
        drop(client);
        result
    };
    let handle = async {
        let result = async {
            loop {
                let request = tokio::select! {
                    biased;
                    next = commands.recv() => match next {
                        Some(request) => request,
                        None => break,
                    },
                    changed = session.watch.changed() => {
                        let files = changed?;
                        if !files.is_empty() {
                            session.client.event("testFilesChanged", json!({"testFiles":files})).await?;
                        }
                        continue
                    }
                };
                let Command { rpc: Rpc {id, method, params}, cancel } = request;
                if method == "closeGracefully" {
                    exit.cancel();
                    session.client.send(json!({"id":id,"result":null})).await?;
                    break
                }
                let response = if cancel.is_cancelled() && method != "stopTests" {
                    Ok(json!({"status":"interrupted"}))
                } else {
                    let args = params.unwrap_or_else(||json!({}));
                    Box::pin(session.dispatch(&method, args, cancel)).await
                };
                let response = match response {
                    Ok(result) => json!({"id":id,"result":result}),
                    Err(error) => json!({"id":id,"error":format!("{error:#}")}),
                };
                session.client.send(response).await?;
            }
            Ok::<_,anyhow::Error>(())
        }.await;
        disconnected.cancel();
        if session.close_on_disconnect {
            exit.cancel()
        }
        let cleanup = session.teardown().await;
        if cleanup["status"] == "failed" {
            eprintln!("test server teardown failed: {}", cleanup["report"])
        }
        drop(session);
        result
    };
    let write = async {
        let result = async {
            while let Some(message) = writer.recv().await {
                timeout(Duration::from_secs(15), sink.send(message)).await??;
            }
            let _ = timeout(Duration::from_secs(1), sink.close()).await;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        disconnected.cancel();
        result
    };
    let (receive, respond, send) = tokio::join!(read, handle, write);
    receive.and(respond).and(send)
}

impl Flags {
    pub(in crate::cli) async fn execute(self, home: PathBuf) -> Result<()> {
        let ip = if self.host.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            self.host.parse()?
        };
        ensure!(ip.is_loopback(), "test-server requires a loopback address");
        if let Some(path) = &self.editor {
            ensure!(
                path.is_absolute() && path.is_file(),
                "--editor requires an absolute executable path"
            );
        }
        let trusted = self
            .allow_serializer
            .as_deref()
            .map(|name| super::Trusted::load(&self, name))
            .transpose()?;
        let listener = TcpListener::bind((ip, self.port)).await?;
        let authority = listener.local_addr()?.to_string();
        let path = format!("/ws/{}", uuid::Uuid::new_v4().simple());
        let mut input = crate::cli::resident::input()?;
        writeln!(std::io::stdout(), "Listening on ws://{authority}{path}")?;
        std::io::stdout().flush()?;
        let exit = Cancellation::default();
        let shutdown = async {
            let result = tokio::select! {
                _=exit.cancelled()=>Ok(()),
                result=tokio::signal::ctrl_c()=>result.map_err(anyhow::Error::from),
                result=async{while let Some(chunk)=input.recv().await{chunk?;}Ok::<_,anyhow::Error>(())}=>result,
            };
            exit.cancel();
            result
        };
        let serve = async {
            let result = async {
                loop {
                    let (stream, _) = tokio::select! {
                        _=exit.cancelled()=>break,
                        socket=listener.accept()=>socket?,
                    };
                    // The random path grants access to this project. A browser
                    // origin must never be able to start tests in the background.
                    #[allow(clippy::result_large_err)]
                    let check = |req: &Request, res: Response| {
                        let headers = req.headers();
                        if req
                            .uri()
                            .path_and_query()
                            .is_some_and(|p| p.as_str() == path)
                            && headers.get_all("host").iter().count() == 1
                            && headers
                                .get("host")
                                .is_some_and(|v| v.as_bytes() == authority.as_bytes())
                            && !headers.contains_key("origin")
                        {
                            return Ok(res);
                        }
                        let mut denied = ErrorResponse::new(None);
                        *denied.status_mut() = StatusCode::FORBIDDEN;
                        Err(denied)
                    };
                    let config = WebSocketConfig::default()
                        .max_frame_size(Some(4 << 20))
                        .max_message_size(Some(4 << 20));
                    let upgrade = accept_hdr_async_with_config(stream, check, Some(config));
                    if let Ok(Ok(socket)) = timeout(Duration::from_secs(3), upgrade).await
                        && let Err(error) =
                            Box::pin(connection(socket, &self, trusted.as_ref(), &home, &exit))
                                .await
                    {
                        eprintln!("test server connection: {error:#}");
                    }
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            exit.cancel();
            result
        };
        let (result, shutdown) = tokio::join!(serve, shutdown);
        result.and(shutdown)
    }
}
