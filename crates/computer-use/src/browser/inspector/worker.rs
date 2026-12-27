//! Dedicated worker messages have an extra delivery acknowledgement
//! between the page and the worker. Native worker IDs belong to a page
//! renderer. Use a distinct attachment for each lifetime, including
//! consecutive workers with the same URL.
use super::{Client, Page, Scope, State, events::event, text};
use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Clone)]
pub(super) struct Owner {
    pub parent: String,
    id: String,
    frame: Option<String>,
}

impl Owner {
    pub fn wrap(&self, id: u64, command: Value, firefox: bool) -> Result<Value> {
        let mut params = json!({"workerId":self.id,"message":serde_json::to_string(&command)?});
        let method = if firefox {
            params["frameId"] = json!(self.frame);
            "Page.sendMessageToWorker"
        } else {
            "Worker.sendMessageToWorker"
        };
        Ok(json!({"id":id,"method":method,"params":params}))
    }
}

impl Client {
    pub(super) async fn initialize_worker(&self, sid: &str) -> Result<Value> {
        let (owner, target) = self.page(sid, |p| {
            Ok((p.worker.clone().context("worker closed")?, p.target.clone()))
        })?;
        // Queue the debugger subscriptions first, but resume without
        // waiting for their replies. A paused worker may not process
        // those subscriptions until its parent allows it to run.
        let (runtime, console, resume) = tokio::join!(
            biased;
            self.render(sid, "Runtime.enable", json!({})),
            self.render(sid, "Console.enable", json!({})),
            self.send(
                Scope::Renderer(&owner.parent, &target),
                "Worker.initialized",
                json!({"workerId":owner.id})
            ),
        );
        if let Err(error) = runtime.and(console).and(resume) {
            self.state(|s| s.detach(sid));
            return Err(error);
        }
        // Unlike a page, WebKit uses one implicit realm in this
        // subchannel. Publish it only once the worker can accept calls.
        self.state(|s| {
            s.document(
                sid,
                "Runtime.executionContextCreated",
                json!({"context":{"type":"normal"}}),
                false,
            )
        })?;
        Ok(json!({}))
    }
}

impl State {
    pub(super) fn worker_event(
        &mut self,
        sid: &str,
        method: &str,
        p: Value,
        firefox: bool,
    ) -> Result<()> {
        let id = text(&p, "workerId")?;
        let page = self.pages.get_mut(sid).context("worker parent closed")?;
        if matches!(method, "Worker.workerCreated" | "Page.workerCreated") {
            if page.workers.contains_key(id) {
                return Ok(());
            }
            let key = format!("worker:{}", uuid::Uuid::new_v4());
            let worker = Page {
                native: key.clone(),
                context: page.context.clone(),
                target: page.target.clone(),
                worker: Some(Owner {
                    parent: sid.into(),
                    id: id.into(),
                    frame: p["frameId"].as_str().map(String::from),
                }),
                ..Page::default()
            };
            page.workers.insert(id.to_owned(), key.clone());
            self.pages.insert(key.clone(), worker);
            self.events.push_back(event(
                sid,
                "Target.attachedToTarget",
                json!({
                    "sessionId":key,"targetInfo":{"targetId":key,"type":"worker","url":p["url"]}
                }),
            ));
            return Ok(());
        }
        let Some(key) = page.workers.get(id).cloned() else {
            return Ok(());
        };
        if matches!(method, "Worker.workerTerminated" | "Page.workerDestroyed") {
            self.detach(&key);
            return Ok(());
        }
        let mut inner: Value = serde_json::from_str(text(&p, "message")?)?;
        if let Some(id) = inner["id"].as_u64() {
            if self
                .pending
                .get(&id)
                .is_some_and(|pending| pending.session == key)
            {
                self.complete(id, inner);
            }
        } else {
            let params = inner["params"].take();
            let name = text(&inner, "method")?;
            // Only runtime and console events are valid in the nested
            // channel. The page reports WebSockets separately.
            if matches!(name, "Runtime.console" | "Console.messageAdded")
                || (firefox
                    && matches!(
                        name,
                        "Runtime.executionContextCreated" | "Runtime.executionContextDestroyed"
                    ))
            {
                self.document(&key, name, params, firefox)?;
            }
        }
        Ok(())
    }

    pub(super) fn retire_workers(&mut self, sid: &str, frame: Option<&str>) {
        let Some(page) = self.pages.get(sid) else {
            return;
        };
        let children = page
            .workers
            .values()
            .filter(|id| {
                frame.is_none()
                    || self
                        .pages
                        .get(*id)
                        .and_then(|w| w.worker.as_ref())
                        .is_some_and(|owner| owner.frame.as_deref() == frame)
            })
            .cloned()
            .collect::<Vec<_>>();
        for key in children {
            self.detach(&key)
        }
    }

    pub(super) fn remove_owner(&mut self, owner: &Owner, sid: &str) {
        if let Some(parent) = self.pages.get_mut(&owner.parent) {
            parent.workers.remove(&owner.id);
            parent.worker_sockets.retain(|_, id| id != sid);
        }
    }
}

impl Page {
    // Both inspectors give the worker ID on creation only. Later frames
    // and handshakes must follow that same session until the socket closes.
    pub(super) fn socket_owner(&mut self, method: &str, p: &Value) -> Option<String> {
        let key = p["wsid"].as_str().or_else(|| p["requestId"].as_str())?;
        if method.ends_with("Created") {
            self.worker_sockets.remove(key);
            let worker = self.workers.get(p["workerId"].as_str()?)?.clone();
            if self.worker_sockets.len() < 1024 {
                self.worker_sockets.insert(key.into(), worker.clone());
            }
            return Some(worker);
        }
        if method.ends_with("Closed") {
            self.worker_sockets.remove(key)
        } else {
            self.worker_sockets.get(key).cloned()
        }
    }
}
