//! One Android connection can carry several unrelated WebViews. Give
//! each its own protocol reader, public IDs, callback queues and journal.
//! Only object routing and the WebSocket writer are shared. In particular,
//! disposing a page in one view cannot release a binding in another.
use super::{Rpc, text};
use crate::browser::wire::Transport;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, OwnedMutexGuard, mpsc},
    time::timeout,
};
use uuid::Uuid;

type Messages = mpsc::Sender<Value>;

pub(super) struct Channels {
    writer: mpsc::Sender<Output>,
    opening: Arc<Mutex<()>>,
}

struct Opening {
    // Protocol initializers for debugger, tracing and API request
    // objects precede the parent context. Serialize only this interval,
    // retaining the lock through a late response after cancellation.
    _guard: OwnedMutexGuard<()>,
    sender: Messages,
}

enum Output {
    Send {
        key: Uuid,
        command: Value,
        start: Option<Opening>,
    },
    End(Uuid),
}

struct Relay {
    key: Uuid,
    writer: mpsc::Sender<Output>,
    end: Option<mpsc::OwnedPermit<Output>>,
    receiver: mpsc::Receiver<Value>,
    start: Option<Opening>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(slot) = self.end.take() {
            slot.send(Output::End(self.key));
        }
    }
}
impl Transport for Relay {
    async fn receive(&mut self) -> Result<Option<Value>> {
        Ok(self.receiver.recv().await)
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        self.writer
            .send(Output::Send {
                key: self.key,
                command,
                start: self.start.take(),
            })
            .await
            .context("Android connection closed")
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    async fn close(&mut self) {}
}

impl Channels {
    pub(super) async fn start(socket: impl Transport) -> Result<(Self, Rpc)> {
        let (writer, commands) = mpsc::channel(128);
        let (sender, receiver) = mpsc::channel(128);
        let channels = Self {
            writer,
            opening: Default::default(),
        };
        let rpc = channels.channel(Uuid::nil(), receiver, None).await?;
        tokio::spawn(async move {
            let mut socket = socket;
            let mut router = Router::default();
            let _ = router.drive(&mut socket, commands, sender).await;
            drop(router);
            let _ = timeout(Duration::from_millis(500), socket.close()).await;
        });
        Ok((channels, rpc))
    }

    async fn channel(
        &self,
        key: Uuid,
        receiver: mpsc::Receiver<Value>,
        start: Option<Opening>,
    ) -> Result<Rpc> {
        let end = self
            .writer
            .clone()
            .reserve_owned()
            .await
            .context("Android connection closed")?;
        Ok(Rpc::start(Relay {
            key,
            writer: self.writer.clone(),
            end: Some(end),
            receiver,
            start,
        }))
    }

    pub(super) async fn context(&self, device: &str) -> Result<Rpc> {
        let guard = self.opening.clone().lock_owned().await;
        let (sender, receiver) = mpsc::channel(128);
        let rpc = self
            .channel(
                Uuid::new_v4(),
                receiver,
                Some(Opening {
                    _guard: guard,
                    sender,
                }),
            )
            .await?;
        // Only the device's protocol address is needed as parent.
        // No browser-level privileges or device commands are exposed.
        rpc.state(|s| {
            s.event(json!({"guid":"","method":"__create__",
            "params":{"type":"AndroidDevice","guid":device,"initializer":{}}}))
        })?;
        Ok(rpc)
    }
}

#[derive(Default)]
struct Router {
    branches: HashMap<Uuid, Branch>,
    objects: HashMap<String, Uuid>,
    requests: HashMap<String, Uuid>,
    opening: Option<(String, Uuid, OwnedMutexGuard<()>)>,
}

struct Branch {
    device: String,
    context: Option<String>,
    sender: Messages,
    closing: Option<String>,
}

impl Router {
    fn retire(&mut self, key: Uuid) -> Option<Value> {
        let branch = self.branches.remove(&key)?;
        self.objects.retain(|_, v| *v != key);
        self.requests.retain(|_, v| *v != key);
        let guid = branch.context?;
        // A dropped attach still owns the remote object it created.
        // Do not issue close twice or send it to a reissued address.
        branch.closing.is_none().then(|| {
            json!({"guid":guid,"method":"close",
            "params":{},"id":Uuid::new_v4().simple().to_string(),"metadata":{}})
        })
    }

    fn outgoing(&mut self, key: Uuid, command: &Value, start: Option<Opening>) -> Result<bool> {
        if key.is_nil() {
            return Ok(true);
        }
        let guid = text(command, "guid")?;
        let method = text(command, "method")?;
        if let Some(open) = start {
            let id = text(command, "id")?.to_owned();
            ensure!(
                matches!(method, "connectToWebView" | "launchBrowser") && self.opening.is_none(),
                "invalid Android attachment"
            );
            ensure!(
                self.branches.len() < 32,
                "too many Android browser contexts"
            );
            self.opening = Some((id, key, open._guard));
            self.branches.insert(
                key,
                Branch {
                    device: guid.to_owned(),
                    context: None,
                    sender: open.sender,
                    closing: None,
                },
            );
        } else if self.objects.get(guid) != Some(&key) {
            // A pending operation may have lost its page before send.
            // Never reuse a retired GUID to address a sibling view.
            if let Some(branch) = self.branches.get(&key)
                && let Some(id) = command.get("id")
            {
                let _ = branch.sender.try_send(
                    json!({"id":id,"error":{"error":{"message":"Android browser object closed"}}}),
                );
            }
            return Ok(false);
        }
        if let Some(id) = command["id"].as_str() {
            ensure!(
                self.requests.len() < 2048,
                "too many pending Android context requests"
            );
            self.requests.insert(id.into(), key);
            if let Some(branch) = self.branches.get_mut(&key)
                && method == "close"
                && branch.context.as_deref() == Some(guid)
            {
                branch.closing = Some(id.into());
            }
        }
        Ok(true)
    }

    fn event(&mut self, message: &Value) -> Result<Option<Uuid>> {
        let parent = text(message, "guid")?;
        let method = text(message, "method")?;
        let mut route = self.objects.get(parent).copied();
        match method {
            "__create__" => {
                let name = text(&message["params"], "guid")?;
                let kind = text(&message["params"], "type")?;
                if kind != "AndroidSocket"
                    && let Some((_, key, _)) = &self.opening
                    && self.branches[key].device == parent
                {
                    route = Some(*key);
                }
                if let Some(key) = route {
                    ensure!(
                        self.objects.len() < 32768
                            && name.len() <= 512
                            && self.objects.insert(name.to_owned(), key).is_none(),
                        "invalid Android browser object"
                    );
                    if kind == "BrowserContext" {
                        let branch = self.branches.get_mut(&key).unwrap();
                        ensure!(
                            branch.device == parent && branch.context.is_none(),
                            "duplicate Android context"
                        );
                        branch.context = Some(name.to_owned());
                    }
                }
            }
            "__adopt__" if route.is_some() => {
                ensure!(
                    self.objects.get(text(&message["params"], "guid")?) == route.as_ref(),
                    "foreign Android object"
                );
            }
            "__dispose__" => {
                if let Some(key) = self.objects.remove(parent) {
                    let branch = self.branches.get_mut(&key).unwrap();
                    if branch.context.as_deref() == Some(parent) {
                        branch.context = None;
                    }
                }
            }
            _ => {}
        }
        Ok(route)
    }

    fn incoming(&mut self, message: Value, device: &Messages) -> Result<Option<Value>> {
        let mut finish = false;
        let route = if let Some(id) = message["id"].as_str() {
            let key = self.requests.remove(id);
            if let Some((initial, owner, _)) = &self.opening
                && initial == id
            {
                let branch = &self.branches[owner];
                ensure!(
                    key == Some(*owner)
                        && (message.get("error").is_some()
                            || branch
                                .context
                                .as_deref()
                                .is_some_and(|g| message["result"]["context"]["guid"] == g)),
                    "invalid Android context response"
                );
                self.opening = None;
            }
            if let Some(branch) = key.and_then(|k| self.branches.get(&k)) {
                finish = branch.closing.as_deref() == Some(id) && branch.context.is_none();
            }
            key
        } else {
            let key = self.event(&message)?;
            if let Some(branch) = key.and_then(|k| self.branches.get(&k)) {
                finish = message["method"] == "__dispose__"
                    && branch.context.is_none()
                    && branch.closing.is_none()
                    && self
                        .opening
                        .as_ref()
                        .is_none_or(|(_, k, _)| key != Some(*k));
            }
            key
        };
        if let Some(key) = route {
            let branch = &self.branches[&key];
            let sent = branch.sender.try_send(message);
            if finish || (sent.is_err() && self.opening.as_ref().is_none_or(|(_, k, _)| *k != key))
            {
                return Ok(self.retire(key));
            }
        } else {
            device
                .try_send(message)
                .context("Android device receiver unavailable")?;
        }
        Ok(None)
    }

    async fn drive(
        &mut self,
        socket: &mut impl Transport,
        mut commands: mpsc::Receiver<Output>,
        device: Messages,
    ) -> Result<()> {
        loop {
            let outgoing = tokio::select! {
                biased;
                _=device.closed()=>break,
                output=commands.recv()=>match output{
                    Some(Output::Send{key,command,start})=>self.outgoing(key,&command,start)?.then_some(command),
                    Some(Output::End(key))=>{
                        if key.is_nil(){break}
                        if self.opening.as_ref().is_some_and(|(_,k,_)|*k==key){continue}
                        self.retire(key)
                    }
                    None=>break,
                },
                input=socket.receive()=>{
                    let Some(message)=input? else{break};
                    self.incoming(message,&device)?
                }
            };
            if let Some(command) = outgoing {
                timeout(Duration::from_secs(10), async {
                    socket.send(command).await?;
                    socket.flush().await
                })
                .await??;
            }
        }
        Ok(())
    }
}
