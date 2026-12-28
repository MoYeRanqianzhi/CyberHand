//! Remote CDP objects are private to the script which opened them. The
//! wire reader can deliver Fetch and Debugger events while the original
//! operation is suspended; the interpreter never owns the transport.
mod trace;
use super::{PlaywrightBrowser, state::State};
use crate::browser::{
    actions::text,
    callbacks::run_id,
    session::{Batch, CLOSED, Inbox, filter_discovery, script_method, visible_event},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;

struct Client {
    run: Uuid,
    page: bool,
    inbox: Inbox,
    // Events without targetInfo (e.g. destruction) can only name a
    // target this particular discovery subscription has already seen.
    seen: HashSet<String>,
}

#[derive(Default)]
pub(super) struct Store {
    clients: HashMap<String, Client>,
    trace: Option<trace::Recorder>,
    outputs: crate::browser::session::Outputs,
    // Playwright context handles are local UUIDs. Chromium uses a
    // different identity in discovery results and notifications.
    contexts: HashMap<String, String>,
}

impl Store {
    pub fn close(&mut self, id: &str) {
        if let Some(t) = self.trace.as_mut() {
            t.closed(id)
        }
        if let Some(c) = self.clients.get_mut(id) {
            c.inbox.closed = true
        }
    }
    pub fn forget_context(&mut self, id: &str) {
        if let Some(native) = self.contexts.remove(id)
            && let Some(t) = self.trace.as_mut()
        {
            t.verified(&native)
        }
    }
    pub fn event(&mut self, id: &str, mut p: Value) -> Result<()> {
        if let Some(t) = self.trace.as_mut() {
            t.event(id, &p["params"])
        }
        if let Some(c) = self.clients.get_mut(id) {
            text(&p, "method")?;
            c.inbox.push(&mut p);
        }
        Ok(())
    }
    fn ready(&self, run: Uuid) -> bool {
        self.clients
            .values()
            .any(|c| c.run == run && c.inbox.ready())
    }
    fn active(&self, id: &str, run: Uuid) -> Result<&Client> {
        self.clients
            .get(id)
            .filter(|c| c.run == run && !c.inbox.closed)
            .context(CLOSED)
    }
    fn drain(&mut self, run: Uuid) -> Result<Value> {
        let mut batch = Batch::default();
        let allowed = |id: &str| self.contexts.values().any(|ctx| ctx == id);
        self.clients.retain(|id, c| {
            if c.run != run || !c.inbox.ready() {
                return true;
            }
            let previous = batch.rows.len();
            let closed = batch.drain(id, &mut c.inbox);
            if !c.page
                && let Some(row) = batch.rows.get_mut(previous)
            {
                row.events.retain(|event| {
                    visible_event(
                        &mut c.seen,
                        &mut row.lost,
                        &event.method,
                        &event.params,
                        allowed,
                    )
                });
            }
            !closed
        });
        Ok(serde_json::to_value(batch)?)
    }
}

impl State {
    fn cdp_session(&self, id: &str, run: Uuid) -> Result<(String, bool)> {
        let client = self.cdp.active(id, run)?;
        let guid = self
            .guid(id, "CDPSession")
            .map_err(|_| anyhow::anyhow!(CLOSED))?;
        Ok((guid.to_owned(), client.page))
    }
}

impl PlaywrightBrowser {
    // A browser-level subscription on another implementation can see
    // the whole process. Learn each native identity from an authorized
    // page attachment, never from a URL, tab order or a caller's ID.
    // Empty contexts have no such proof until their first page appears.
    async fn discover_contexts(&self, limit: Duration) -> Result<()> {
        let missing = self.rpc.state(|s| {
            self.contexts
                .values()
                .filter_map(|id| {
                    if s.cdp.contexts.contains_key(id) {
                        return None;
                    }
                    let parent = s.guid(id, "BrowserContext").ok()?;
                    let page = (*s.children(parent, "Page").first()?).to_owned();
                    Some((id.clone(), parent.to_owned(), page))
                })
                .collect::<Vec<_>>()
        });
        for (id, parent, page) in missing {
            let mut detach = self.rpc.reserve_release().await?;
            let result = self
                .rpc
                .call(
                    &parent,
                    "newCDPSession",
                    json!({"page":{"guid":page}}),
                    limit,
                )
                .await?;
            let session = self.rpc.state(|s| -> Result<_> {
                let o = s.target(&result, "session", "CDPSession")?;
                ensure!(
                    o.parent == parent && !s.cdp.clients.contains_key(&o.id),
                    "foreign CDP session"
                );
                detach.arm(o.id.clone(), "CDPSession", "detach", json!({}));
                Ok(s.guid(&o.id, "CDPSession")?.to_owned())
            })?;
            let response = self
                .rpc
                .call(
                    &session,
                    "send",
                    json!({"method":"Target.getTargetInfo","params":{}}),
                    limit,
                )
                .await?;
            let native = text(&response["result"]["targetInfo"], "browserContextId")?;
            self.rpc.state(|s| {
                if s.guid(&id, "BrowserContext").is_ok() {
                    s.cdp.contexts.insert(id, native.into());
                }
            });
        }
        Ok(())
    }

    async fn open_cdp(&self, tab: &str, p: &Value, run: Uuid, limit: Duration) -> Result<Value> {
        let page = p["browserWide"] != true;
        let (parent, method, args) = if page {
            let context = self.scope(tab, p)?;
            self.rpc.state(|s| -> Result<_> {
                let (page, frame) = s.destination(tab, p)?;
                let parent = s.guid(context, "BrowserContext")?;
                ensure!(
                    s.object(&page, "Page")?.parent == parent,
                    "page belongs to another context"
                );
                let args = if p["frameId"].is_string() {
                    json!({"frame":{"guid":frame}})
                } else {
                    json!({"page":{"guid":page}})
                };
                Ok((parent.to_owned(), "newCDPSession", args))
            })?
        } else {
            (self.root.clone(), "newBrowserCDPSession", json!({}))
        };
        ensure!(
            self.rpc.state(|s| s.cdp.clients.len() < 32),
            "too many live CDP sessions"
        );
        let result = self.rpc.call(&parent, method, args, limit).await?;
        self.rpc.state(|s| -> Result<Value> {
            let o = s.target(&result, "session", "CDPSession")?;
            ensure!(
                o.parent == parent && !s.cdp.clients.contains_key(&o.id),
                "foreign CDP session"
            );
            let id = o.id.clone();
            s.cdp.clients.insert(
                id.clone(),
                Client {
                    run,
                    page,
                    inbox: Inbox::default(),
                    seen: HashSet::new(),
                },
            );
            Ok(json!(id))
        })
    }

    pub(super) async fn cdp_command(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        ensure!(!self.engine.inspector(), "CDP sessions require Chromium");
        let run = run_id(p)?;
        if action.starts_with("cdp-tracing-") {
            return self.remote_trace(tab, p, run, action, limit).await;
        }
        if action == "cdp-new" {
            return self.open_cdp(tab, p, run, limit).await;
        }
        if action == "cdp-events" {
            let wait = p["waitMs"].as_u64().unwrap_or_default().min(200);
            if wait != 0
                && let Ok(result) = timeout(
                    Duration::from_millis(wait),
                    self.rpc.wait(|s| Ok(s.cdp.ready(run).then_some(()))),
                )
                .await
            {
                result?;
            }
            if self.rpc.state(|s| {
                s.cdp
                    .clients
                    .values()
                    .any(|c| c.run == run && !c.page && c.inbox.ready())
            }) {
                self.discover_contexts(limit).await?;
            }
            return self.rpc.state(|s| s.cdp.drain(run));
        }
        let id = text(p, "identifier")?;
        let (guid, page) = self.rpc.state(|s| s.cdp_session(id, run))?;
        if action == "cdp-detach" {
            let mut detach = self.rpc.reserve_release().await?;
            detach.arm(id.into(), "CDPSession", "detach", json!({}));
            self.rpc.state(|s| s.cdp.clients.remove(id));
            self.rpc.call(&guid, "detach", json!({}), limit).await?;
            detach.disarm();
            return Ok(Value::Null);
        }
        ensure!(action == "cdp-send", "unknown CDP operation");
        let method = text(p, "method")?;
        let params = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
        ensure!(
            params.is_object() && script_method(method, page, &params),
            "Unsupported CDP method for this script session: {method}"
        );
        if matches!(
            method,
            "Target.getTargets" | "Target.getBrowserContexts" | "Target.setDiscoverTargets"
        ) {
            self.discover_contexts(limit).await?;
        }
        let args = json!({"method":method,"params":params});
        let pending = async {
            tokio::select! {
                biased;
                _=self.rpc.wait(|s|Ok(s.cdp.active(id,run).is_err().then_some(())))=>bail!(CLOSED),
                r=self.rpc.call(&guid,"send",args,Duration::ZERO)=>r
            }
        };
        let mut reply = if limit.is_zero() {
            pending.await?
        } else {
            timeout(limit, pending).await.with_context(|| {
                format!("Timeout {}ms exceeded sending {method}", limit.as_millis())
            })??
        };
        let mut data = reply["result"].take();
        if method == "SystemInfo.getInfo"
            && let Some(info) = data.as_object_mut()
        {
            info.remove("commandLine");
        }
        if matches!(method, "Target.getTargets" | "Target.getBrowserContexts") {
            self.rpc.state(|s| {
                filter_discovery(&mut data, |id| s.cdp.contexts.values().any(|ctx| ctx == id))
            });
        }
        Ok(data)
    }

    pub(super) async fn release_cdp(&self, run: Option<Uuid>) {
        self.release_remote_trace(run).await;
        let ids = self.rpc.state(|s| {
            s.cdp
                .clients
                .extract_if(|_, c| run.is_none_or(|r| r == c.run))
                .filter_map(|(id, c)| (!c.inbox.closed).then_some(id))
                .collect::<Vec<_>>()
        });
        // Wait for the detach replies before a different script can
        // navigate the same tab past a Fetch interceptor or debugger.
        futures_util::future::join_all(ids.into_iter().map(|id| async move {
            let guid = self
                .rpc
                .state(|s| s.guid(&id, "CDPSession").map(String::from));
            if let Ok(guid) = guid {
                let _ = self
                    .rpc
                    .call(&guid, "detach", json!({}), Duration::from_secs(2))
                    .await;
            }
        }))
        .await;
    }
}
