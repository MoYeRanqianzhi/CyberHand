//! One reader owns the transport for its entire lifetime. A renderer may
//! send events while a command is suspended (in particular on a dialog or
//! intercepted request). Neither the caller nor the JS interpreter has to
//! poll the connection to let that renderer make progress.
use super::events::State;
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

type Response = oneshot::Sender<Result<Value>>;
type Command = (Value, Option<Response>);

#[derive(Clone)]
pub(super) struct Wire {
    tx: mpsc::Sender<Command>,
    state: Arc<Mutex<State>>,
    changed: watch::Receiver<u64>,
}

fn message(session: &str, method: &str, params: Value) -> Value {
    let mut command = json!({"method":method,"params":params});
    if !session.is_empty() {
        command["sessionId"] = json!(session);
    }
    command
}

impl Wire {
    pub fn websocket<T>(socket: WebSocketStream<T>) -> Self
    where
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, rx) = mpsc::channel(64);
        let (update, changed) = watch::channel(0);
        let state = Arc::new(Mutex::new(State::default()));
        let target = state.clone();
        tokio::spawn(async move {
            let result = pump(socket, rx, &target, &update).await;
            target.lock().unwrap().disconnected = Some(match result {
                Err(e) => format!("{e:#}"),
                Ok(()) => "browser disconnected".into(),
            });
        });
        Self { tx, state, changed }
    }

    // Keep the critical section synchronous. Never hold the state while
    // asking a renderer for information needed to complete another event.
    pub fn state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    fn disconnected(&self) -> anyhow::Error {
        anyhow::anyhow!(self.state(|s| {
            s.disconnected
                .clone()
                .unwrap_or_else(|| "browser disconnected".into())
        }))
    }

    pub async fn wait<T>(&self, mut check: impl FnMut(&State) -> Option<T>) -> Result<T> {
        let mut changes = self.changed.clone();
        loop {
            if let Some(value) = self.state(|s| check(s)) {
                return Ok(value);
            }
            changes.changed().await.map_err(|_| self.disconnected())?;
        }
    }

    pub async fn call(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send((message(session, method, params), Some(reply)))
            .await
            .map_err(|_| self.disconnected())?;
        timeout(Duration::from_secs(60), rx)
            .await
            .with_context(|| format!("browser did not respond to {method}"))?
            .map_err(|_| self.disconnected())?
            .with_context(|| method.to_owned())
    }

    // Cleanup may run from Drop on a cancelled future. Never issue an
    // operation on the newly selected page in place of its old session.
    pub fn release(&self, session: &str, method: &str, params: Value) {
        let _ = self.tx.try_send((message(session, method, params), None));
    }
}

async fn pump<T: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<T>,
    mut rx: mpsc::Receiver<Command>,
    state: &Mutex<State>,
    update: &watch::Sender<u64>,
) -> Result<()> {
    let mut sequence = 0u64;
    let mut pending = HashMap::<u64, Response>::new();
    // Unsolicited attachments do not have a waiting caller. Track
    // initialization replies here so a first navigation can wait for
    // installation without blocking the reader on its own response.
    let mut initializing = HashMap::<u64, (String, &'static str)>::new();
    loop {
        let mut commands = Vec::new();
        tokio::select! {
            command = rx.recv() => match command {
                Some(command) => commands.push(command),
                None => {
                    let _ = socket.close(None).await;
                    return Ok(());
                }
            },
            frame = socket.next() => {
                let Some(frame) = frame else { return Ok(()) };
                let text = match frame? {
                    Message::Text(text) => text,
                    Message::Close(_) => return Ok(()),
                    Message::Ping(_) => { socket.flush().await?; continue }
                    _ => continue,
                };
                let mut data: Value = serde_json::from_str(&text).context("invalid browser message")?;
                if let Some(id) = data["id"].as_u64() {
                    if let Some((session,method))=initializing.remove(&id) {
                        if let Some(t)=state.lock().unwrap().targets.iter_mut().find(|t|t.session==session){
                            t.initializing-=1;
                            if let Some(err)=data.get("error"){
                                t.initialization_error=Some(format!("{method}: {}",err["message"]));
                            }
                        }
                        update.send_modify(|v| *v=v.wrapping_add(1));
                    }else if let Some(reply) = pending.remove(&id) {
                        let value = if let Some(error) = data.get("error") {
                            Err(anyhow::anyhow!("{}",error["message"].as_str().or_else(|| error.as_str()).unwrap_or("browser command failed")))
                        } else {
                            Ok(data["result"].take())
                        };
                        let _ = reply.send(value);
                    }
                } else {
                    let mut shared=state.lock().unwrap();
                    let attaching=data["method"]=="Target.attachedToTarget";
                    let detaching=data["method"]=="Target.detachedFromTarget";
                    let effects=shared.event(data);
                    if detaching {
                        initializing.retain(|_,(sid,_)|shared.find(sid).is_some());
                    }
                    for (session, method, params) in effects {
                        if attaching && (method=="Page.addScriptToEvaluateOnNewDocument" || method=="Fetch.enable" ||
                                method.starts_with("Emulation.") || method=="Network.setExtraHTTPHeaders" || method=="Page.setBypassCSP")
                            && let Some(t)=shared.targets.iter_mut().find(|t| t.session==session && t.info.kind=="page"){
                            t.initializing+=1;
                            initializing.insert(sequence+commands.len() as u64,(session.clone(),method));
                        }
                        commands.push((message(&session, method, params), None));
                    }
                    update.send_modify(|v| *v = v.wrapping_add(1));
                }
            }
        }
        if commands.is_empty() {
            continue;
        }
        for (mut command, reply) in commands {
            // Never deliver a queued input after its owner was cancelled.
            if let Some(reply) = reply {
                if reply.is_closed() {
                    continue;
                }
                if pending.len() >= 128 {
                    pending.retain(|_, tx| !tx.is_closed());
                    ensure!(pending.len() < 128, "too many pending browser requests");
                }
                pending.insert(sequence, reply);
            }
            command["id"] = json!(sequence);
            sequence = sequence
                .checked_add(1)
                .context("browser sequence exhausted")?;
            let bytes = serde_json::to_string(&command)?;
            if bytes.len() > 64 << 20 {
                bail!("browser command exceeds 64 MiB")
            }
            socket.feed(Message::Text(bytes.into())).await?;
        }
        socket.flush().await?;
    }
}
