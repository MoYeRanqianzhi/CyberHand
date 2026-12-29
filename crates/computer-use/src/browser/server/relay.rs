//! Multiplex child browser and device channels on a single transport.
//! Only messages actually emitted by a child grant its object identities.
//! The same mapping routes cancellations and retires outstanding requests
//! even when the underlying browser disappears without a close event.
use super::channel::response;
use crate::browser::{actions::text, wire::Transport};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::{sync::mpsc, task::JoinSet};
use uuid::Uuid;

pub(super) fn event(guid: &str, method: &str, params: Value) -> Value {
    json!({"guid":guid,"method":method,"params":params})
}
pub(super) fn publish(queue: &mut Vec<Value>, owner: &str, kind: &str, init: Value) -> String {
    let guid = format!("{kind}@{}", Uuid::new_v4().simple());
    queue.push(event(
        owner,
        "__create__",
        json!({"guid":guid,"type":kind,"initializer":init}),
    ));
    guid
}

// The parent is the sole writer to the outer transport. Child channels send
// their normal create/dispose messages through this bounded queue, so
// an object can only route requests back to its originating channel.
type Output = mpsc::Sender<(Uuid, Value)>;
pub(super) struct Relay {
    pub key: Uuid,
    output: Output,
    pub input: mpsc::Receiver<Value>,
}
impl Transport for Relay {
    async fn receive(&mut self) -> Result<Option<Value>> {
        Ok(self.input.recv().await)
    }
    async fn send(&mut self, value: Value) -> Result<()> {
        self.output
            .send((self.key, value))
            .await
            .context("parent connection closed")
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    async fn close(&mut self) {}
}

pub(super) struct Children {
    pub senders: HashMap<Uuid, mpsc::Sender<Value>>,
    pub objects: HashMap<String, Uuid>,
    pub inflight: HashMap<Value, Uuid>,
    pub roots: HashMap<Uuid, String>,
    closed: std::collections::HashSet<Uuid>,
    pub tasks: JoinSet<()>,
    output: Output,
}

impl Children {
    pub fn new(output: Output) -> Self {
        Self {
            senders: Default::default(),
            objects: Default::default(),
            inflight: Default::default(),
            roots: Default::default(),
            closed: Default::default(),
            tasks: JoinSet::new(),
            output,
        }
    }
    pub fn relay(&mut self) -> Relay {
        let (tx, input) = mpsc::channel(32);
        let key = Uuid::new_v4();
        self.senders.insert(key, tx);
        Relay {
            key,
            input,
            output: self.output.clone(),
        }
    }
    pub fn start(&mut self, key: Uuid, work: impl Future<Output = Result<()>> + Send + 'static) {
        let output = self.output.clone();
        self.tasks.spawn(async move {
            let _ = work.await;
            let _ = output.send((key, Value::Null)).await;
        });
    }
    pub fn deliver(&mut self, message: Value) -> Result<()> {
        let abort = message["method"] == "__abort__";
        let key = if abort {
            self.inflight.get(&message["params"]["id"])
        } else {
            self.objects.get(text(&message, "guid")?)
        };
        let key = *key.context("object is closed or belongs to another connection")?;
        let id = message["id"].clone();
        self.senders[&key]
            .try_send(message)
            .context("child channel unavailable or busy")?;
        if !abort {
            self.inflight.insert(id, key);
        }
        Ok(())
    }
    pub fn forward(&mut self, key: Uuid, message: Value, out: &mut Vec<Value>) -> Result<()> {
        if message.is_null() {
            let closed = self.closed.remove(&key);
            if let Some(guid) = self.roots.remove(&key) {
                if !closed {
                    out.push(event(&guid, "close", json!({})));
                }
                out.push(event(&guid, "__dispose__", json!({"reason":"scopeClosed"})));
            }
            self.senders.remove(&key);
            self.objects.retain(|_, owner| *owner != key);
            self.inflight.retain(|id, owner| {
                if *owner != key {
                    return true;
                }
                out.push(response(
                    id.clone(),
                    Err(anyhow::anyhow!("child channel closed")),
                ));
                false
            });
            return Ok(());
        }
        if message["method"] == "close"
            && self.roots.get(&key).is_some_and(|v| message["guid"] == *v)
        {
            self.closed.insert(key);
        }
        if let Some(id) = message.get("id") {
            self.inflight.remove(id);
        }
        match message["method"].as_str() {
            Some("__create__") => {
                let guid = text(&message["params"], "guid")?.to_owned();
                ensure!(self.objects.len() < 16384, "too many channel objects");
                self.objects.insert(guid.clone(), key);
                if message["params"]["type"] == "ElectronApplication" {
                    // The application adopts its pre-published context.
                    self.roots.insert(key, guid);
                } else if matches!(
                    message["params"]["type"].as_str(),
                    Some("Browser" | "BrowserContext")
                ) {
                    self.roots.entry(key).or_insert(guid);
                }
            }
            Some("__dispose__") => {
                let guid = text(&message, "guid")?;
                self.objects.remove(guid);
                if self.roots.get(&key).is_some_and(|v| v == guid) {
                    self.roots.remove(&key);
                }
            }
            _ => {}
        }
        out.push(message);
        Ok(())
    }
}
