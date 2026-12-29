//! A remote GUID is a wire address, not a public handle. Remap each
//! creation to a new local UUID. Even if a server reuses a GUID after a
//! disposal, an earlier page or frame cannot start addressing it again.
use crate::browser::{Frame, Tab, actions::text, observe::Journal};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(super) struct Object {
    pub id: String,
    pub kind: String,
    pub parent: String,
    pub init: Value,
    // A host marks only handles it actually delivered to a script.
    // Unsolicited remote objects cannot invent a script identity.
    pub owner: Option<Uuid>,
    children: HashSet<String>,
    pub order: u64,
    // First request in the current top-level navigation. Same-document
    // history updates leave this boundary intact.
    pub navigation: u64,
    bytes: usize,
    retired: bool,
    loader: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    pub error: Option<String>,
    pub android: super::android::Events,
    pub journal: Journal,
    pub callbacks: super::callbacks::Callbacks,
    pub cdp: super::cdp::Store,
    pub tools: crate::browser::webmcp::Catalog,
    pub tool_listeners: HashMap<String, HashSet<Uuid>>,
    // A page and stop method identify the independently active CSS
    // and JS collectors. An absent owner is a persistent CLI session.
    pub collectors: HashMap<(String, &'static str), Option<Uuid>>,
    pub routes: HashMap<String, crate::browser::route::Routes>,
    pub recorder: super::recorder::Store,
    pub debuggers: HashMap<String, super::debugger::Subscription>,
    pub recordings: super::recording::Recordings,
    pub movies: super::video::Movies,
    pub casts: super::screencast::Casts,
    pub sockets: super::socket::Sockets,
    pub choosers: HashMap<String, super::upload::Chooser>,
    pub engines: HashMap<String, super::selector::Engines>,
    pub reusable_engines: Option<super::selector::Engines>,
    pub pickers: HashMap<String, super::selector::Pick>,
    pub downloads: HashMap<String, std::sync::Arc<super::artifact::Item>>,
    // Replies to events without a waiting host task. The reader sends
    // them before consuming the next message or any reused wire GUID.
    pub effects: Vec<(String, &'static str, Value)>,
    pub objects: HashMap<String, Object>,
    // A console event and its history can refer to the same peer object.
    // Each reader owns only a local alias, tied to the original creation
    // ID so a later reuse of the wire GUID cannot revive a stale value.
    pub console_args: HashMap<String, (Uuid, String)>,
    pub views: HashMap<String, super::snapshot::View>,
    pub transfers: std::collections::BTreeMap<u64, super::network::Transfer>,
    pub activity: HashMap<String, super::network::Activity>,
    remote: HashMap<String, String>,
    pub sequence: u64,
    bytes: usize,
}

fn reference<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key]["guid"].as_str()
}

impl State {
    pub fn object(&self, guid: &str, kind: &str) -> Result<&Object> {
        self.objects
            .get(guid)
            .filter(|o| !o.retired && o.kind == kind)
            .with_context(|| format!("unknown or closed Playwright {kind}"))
    }
    pub fn guid(&self, id: &str, kind: &str) -> Result<&str> {
        let guid = self
            .remote
            .get(id)
            .context("object closed or belongs to another Playwright connection")?;
        self.object(guid, kind)?;
        Ok(guid)
    }
    pub fn target(&self, object: &Value, key: &str, kind: &str) -> Result<&Object> {
        self.object(
            reference(object, key).context("missing Playwright object reference")?,
            kind,
        )
    }
    pub fn main(&self, page: &str) -> Result<&str> {
        let frame = reference(&self.object(page, "Page")?.init, "mainFrame")
            .context("missing main frame")?;
        ensure!(
            self.object(frame, "Frame")?.parent == page,
            "foreign main frame"
        );
        Ok(frame)
    }
    pub fn frame(&self, guid: &str) -> Result<Frame> {
        let o = self.object(guid, "Frame")?;
        Ok(Frame {
            id: o.id.clone(),
            parent_id: self
                .target(&o.init, "parentFrame", "Frame")
                .ok()
                .map(|p| p.id.clone()),
            url: text(&o.init, "url")?.into(),
            name: text(&o.init, "name")?.into(),
            loader_id: o.loader.clone(),
        })
    }
    pub fn tab(&self, page: &str) -> Result<Tab> {
        let o = self.object(page, "Page")?;
        let context = &self.object(&o.parent, "BrowserContext")?.id;
        let main = self.object(self.main(page)?, "Frame")?;
        Ok(Tab {
            id: o.id.clone(),
            context: context.clone(),
            url: text(&main.init, "url")?.into(),
            title: String::new(),
            kind: "page".into(),
            opener: self
                .target(&o.init, "opener", "Page")
                .ok()
                .map(|opener| opener.id.clone()),
        })
    }
    pub fn children(&self, parent: &str, kind: &str) -> Vec<&str> {
        let Some(object) = self.objects.get(parent) else {
            return Vec::new();
        };
        let mut children = object
            .children
            .iter()
            .filter(|key| self.object(key, kind).is_ok())
            .map(String::as_str)
            .collect::<Vec<_>>();
        children.sort_unstable_by_key(|key| self.objects[*key].order);
        children
    }
    pub fn tabs(&self, browser: &str) -> Vec<Tab> {
        self.children(browser, "BrowserContext")
            .into_iter()
            .flat_map(|context| self.children(context, "Page"))
            .filter_map(|page| self.tab(page).ok())
            .collect()
    }
    pub fn frames(&self, page: &str) -> Vec<Frame> {
        self.children(page, "Frame")
            .into_iter()
            .filter_map(|key| self.frame(key).ok())
            .collect()
    }
    pub fn worker(&self, key: &str) -> Result<Tab> {
        let o = self.object(key, "Worker")?;
        let (kind, opener, context) = if let Ok(ctx) = self.object(&o.parent, "BrowserContext") {
            ("service_worker", None, ctx.id.clone())
        } else {
            let tab = self.tab(&o.parent)?;
            ("worker", Some(tab.id), tab.context)
        };
        Ok(Tab {
            id: o.id.clone(),
            kind: kind.into(),
            url: text(&o.init, "url")?.into(),
            title: String::new(),
            opener,
            context,
        })
    }
    // A service worker never acquires a page parent, even when a
    // page was the first target to announce one of its requests.
    fn page_workers(&self, page: &str) -> impl Iterator<Item = &str> {
        self.children(page, "Worker")
            .into_iter()
            .chain(self.children(&self.objects[page].parent, "Worker"))
    }
    fn worker_source(&self, key: &str) -> Result<Tab> {
        let worker = self.object(key, "Worker")?;
        if self.object(&worker.parent, "BrowserContext").is_ok() {
            self.worker(key)
        } else {
            self.tab(&worker.parent)
        }
    }
    pub fn workers(&self, page: &str) -> Vec<Tab> {
        self.page_workers(page)
            .filter_map(|key| self.worker(key).ok())
            .collect()
    }

    // A worker's socket belongs to its enclosing page for event cursors,
    // but retains the worker identity for worker-specific subscriptions.
    pub fn sockets(&self, page: &str) -> Vec<&str> {
        std::iter::once(page)
            .chain(self.page_workers(page))
            .flat_map(|owner| self.children(owner, "WebSocket"))
            .map(|guid| self.objects[guid].id.as_str())
            .collect()
    }

    fn socket_event(&mut self, guid: &str, method: &str, p: &Value) -> Result<()> {
        let socket = if method == "webSocket" {
            let socket = self.target(p, "webSocket", "WebSocket")?;
            // The same object is announced by the worker and then by
            // its page. A single journal row serves both subscriptions.
            if self
                .object(&socket.parent, "Worker")
                .is_ok_and(|w| w.parent == guid)
            {
                return Ok(());
            }
            ensure!(socket.parent == guid, "foreign WebSocket");
            socket
        } else {
            self.object(guid, "WebSocket")?
        };
        let mut data = json!({"id":socket.id,"url":socket.init["url"]});
        let source = if let Ok(worker) = self.object(&socket.parent, "Worker") {
            data["workerId"] = json!(worker.id);
            self.worker_source(&socket.parent)
        } else {
            self.tab(&socket.parent)
        };
        let Ok(tab) = source else {
            return Ok(());
        };
        let event = match method {
            "webSocket" => "websocket",
            "frameSent" | "frameReceived" => {
                data["opcode"] = p["opcode"].clone();
                data["data"] = p["data"].clone();
                if method == "frameSent" {
                    "framesent"
                } else {
                    "framereceived"
                }
            }
            "socketError" => {
                data["error"] = p["error"].clone();
                "socketerror"
            }
            "close" => {
                // The official server can retain a closed channel until
                // its parent scope is disposed. isClosed changes now.
                self.objects.get_mut(guid).unwrap().retired = true;
                "socketclosed"
            }
            _ => return Ok(()),
        };
        self.journal.push(&tab, event, data);
        Ok(())
    }

    fn create(&mut self, parent: &str, mut params: Value) -> Result<()> {
        let guid = text(&params, "guid")?.to_owned();
        let kind = text(&params, "type")?.to_owned();
        ensure!(
            !guid.is_empty()
                && guid.len() <= 512
                && kind.len() <= 80
                && !self.objects.contains_key(&guid),
            "invalid or duplicate Playwright object"
        );
        let init = params["initializer"].take();
        ensure!(init.is_object(), "invalid Playwright initializer");
        let bytes = init.to_string().len();
        ensure!(
            self.objects.len() < 32768 && self.bytes + bytes <= 64 << 20,
            "too many remote browser objects"
        );
        if !parent.is_empty() {
            self.objects
                .get_mut(parent)
                .context("missing browser object parent")?
                .children
                .insert(guid.clone());
        }
        let id = Uuid::new_v4().to_string();
        if kind == "AndroidSocket" {
            self.android.open(&id)?;
        }
        self.remote.insert(id.clone(), guid.clone());
        self.sequence += 1;
        self.bytes += bytes;
        let loader = (kind == "Frame").then(|| Uuid::new_v4().to_string());
        self.objects.insert(
            guid,
            Object {
                id,
                kind,
                parent: parent.into(),
                init,
                owner: None,
                children: HashSet::new(),
                order: self.sequence,
                navigation: 0,
                bytes,
                retired: false,
                loader,
            },
        );
        Ok(())
    }
    fn adopt(&mut self, parent: &str, child: &str) -> Result<()> {
        let mut next = parent;
        // Do not accept cyclic ownership from a peer. Teardown is
        // iterative and proportional to the number of owned children.
        while !next.is_empty() {
            ensure!(next != child, "cyclic Playwright object adoption");
            next = &self.objects.get(next).context("unknown parent")?.parent;
        }
        let previous = std::mem::replace(
            &mut self.objects.get_mut(child).context("unknown child")?.parent,
            parent.into(),
        );
        if let Some(old) = self.objects.get_mut(&previous) {
            old.children.remove(child);
        }
        self.objects
            .get_mut(parent)
            .context("unknown parent")?
            .children
            .insert(child.into());
        Ok(())
    }
    fn expire_engines(&mut self, frame: &str) {
        for group in self.engines.values_mut() {
            group.navigation(frame);
        }
    }
    fn dispose(&mut self, guid: &str) {
        let mut pending = vec![guid.to_owned()];
        while let Some(id) = pending.pop() {
            self.views.remove(&id);
            if let Some(o) = self.objects.remove(&id) {
                if o.kind == "AndroidSocket" {
                    self.android.sockets.remove(&o.id);
                }
                self.callbacks.disposed(&id, &o);
                self.movies.forget(&o.kind, &o.id);
                if o.kind == "Page" {
                    self.close_recorder(&id);
                    self.tool_listeners.remove(&id);
                    self.collectors.retain(|(page, _), _| page != &id);
                    self.close_cast(&o.id);
                    self.choosers.remove(&id);
                }
                if o.kind == "Debugger" {
                    self.debuggers.remove(&id);
                }
                if o.kind == "CDPSession" {
                    self.cdp.close(&o.id);
                }
                if o.kind == "BrowserContext" {
                    self.recorder.close_context(&id);
                    self.cdp.forget_context(&o.id);
                    self.engines.remove(&id);
                }
                if o.kind == "Frame" {
                    self.activity.remove(&o.id);
                    self.tools.forget(&o.id);
                    self.expire_engines(&id);
                }
                if o.kind == "Artifact" {
                    self.downloads.remove(&o.id);
                }
                if o.kind == "Tracing" {
                    self.recordings.forget(&o.id);
                }
                if matches!(
                    o.kind.as_str(),
                    "WebSocketRoute" | "Page" | "BrowserContext"
                ) {
                    self.sockets.disposed(&id, &o.id);
                }
                self.routes.remove(&id);
                if o.kind == "Route" {
                    for rules in self.routes.values_mut() {
                        rules.retire(&o.id);
                    }
                }
                if o.kind == "Request" {
                    if let Some(frame) =
                        reference(&o.init, "frame").and_then(|id| self.objects.get(id))
                        && let Some(activity) = self.activity.get_mut(&frame.id)
                    {
                        activity.finish(o.order);
                    }
                    self.transfers.remove(&o.order);
                }
                self.remote.remove(&o.id);
                self.bytes -= o.bytes;
                if let Some(parent) = self.objects.get_mut(&o.parent) {
                    parent.children.remove(&id);
                }
                pending.extend(o.children);
            }
        }
    }

    // Process lifecycle events before delivering the corresponding
    // command result. Reading pages() immediately after newPage() must
    // already see the adopted main frame and any synchronous navigation.
    pub fn event(&mut self, mut message: Value) -> Result<bool> {
        let p = message["params"].take();
        let guid = text(&message, "guid")?;
        let method = text(&message, "method")?;
        match method {
            "__create__" => {
                self.create(guid, p)?;
                return Ok(true);
            }
            "__adopt__" => {
                self.adopt(guid, text(&p, "guid")?)?;
                return Ok(true);
            }
            "__dispose__" => {
                let terminal = self.objects.get(guid).is_some_and(|o| {
                    matches!(o.kind.as_str(), "Browser" | "Playwright" | "AndroidDevice")
                });
                self.dispose(guid);
                return Ok(!terminal);
            }
            _ => {}
        }
        let Some(source) = self.objects.get(guid) else {
            return Ok(true);
        };
        match (source.kind.as_str(), method) {
            ("Browser" | "AndroidDevice", "close") => return Ok(false),
            ("AndroidDevice", "webViewAdded" | "webViewRemoved") => {
                self.android.view(&source.id, method, &p)?
            }
            ("AndroidSocket", "data") => self.android.data(&source.id, &p)?,
            ("AndroidSocket", "close") => {
                self.android.sockets.remove(&source.id);
            }
            ("CDPSession", "close") => self.cdp.close(&source.id),
            ("CDPSession", "event") => self.cdp.event(&source.id, p)?,
            ("Page", "screencastFrame") => self.screencast_frame(guid, p)?,
            ("Page", "locatorHandlerTriggered") => self.locator_trigger(guid, &p)?,
            ("Page", "download") => self.download_event(guid, &p)?,
            ("Page", "fileChooser") => self.file_chooser(guid, &p)?,
            ("Page", "webmcpToolsUpdated") => {
                if let Ok(frame) = self.target(&p, "frame", "Frame")
                    && frame.parent == guid
                    && let Ok(tab) = self.tab(guid)
                {
                    let frame = frame.id.clone();
                    self.tools.forget(&frame);
                    self.journal
                        .push(&tab, "webmcptoolsupdated", json!({"frameId":frame}));
                }
            }
            ("Page" | "Worker", "webSocket") | ("WebSocket", _) => {
                self.socket_event(guid, method, &p)?
            }
            ("Debugger", "apiCallsUpdated" | "pausedStateChanged") => {
                if let Some(subscription) = self.debuggers.get_mut(guid) {
                    subscription.push(method, p);
                }
            }
            ("BrowserContext", "recorderEvent") => {
                let tab = reference(&p, "page")
                    .filter(|page| self.objects.get(*page).is_some_and(|o| o.parent == guid))
                    .and_then(|page| self.tab(page).ok());
                self.recorder.event(guid, &p, tab)
            }
            ("BrowserContext", "dialog" | "dialogClosed") => self.prompt(guid, method, &p)?,
            ("BrowserContext" | "Page", "bindingCall") => self.binding(guid, &p)?,
            ("BrowserContext" | "Page", "route") => self.intercept(guid, &p)?,
            ("BrowserContext" | "Page", "webSocketRoute") => self.socket_open(guid, &p)?,
            (
                "WebSocketRoute",
                "messageFromPage" | "messageFromServer" | "closePage" | "closeServer",
            ) => self.socket_message(guid, method, &p)?,
            ("BrowserContext", "request" | "response" | "requestFailed" | "requestFinished") => {
                self.traffic(method, &p)?
            }
            ("BrowserContext", "console") if reference(&p, "page").is_none() => {
                if let Some(key) = reference(&p, "worker")
                    && self.object(key, "Worker").is_ok_and(|o| o.parent == guid)
                    && let Ok(worker) = self.worker(key)
                {
                    let mut data = self.notice(method, &p);
                    data["workerId"] = json!(worker.id);
                    self.journal.push(&worker, "console", data);
                }
            }
            ("BrowserContext", "console" | "pageError") => {
                if let Some(page) = reference(&p, "page")
                    && let Ok(tab) = self.tab(page)
                {
                    let mut data = self.notice(method, &p);
                    // A dedicated worker's message can arrive via the
                    // context with references to both page and worker.
                    if let Ok(worker) = self.target(&p, "worker", "Worker")
                        && worker.parent == page
                    {
                        data["workerId"] = json!(worker.id);
                    }
                    self.journal.push(
                        &tab,
                        if method == "console" {
                            "console"
                        } else {
                            "pageerror"
                        },
                        data,
                    );
                }
            }
            ("BrowserContext", "page") => {
                if let Some(page) = reference(&p, "page")
                    && let Ok(tab) = self.tab(page)
                {
                    self.page_video(page, guid)?;
                    self.journal.push(&tab, "page", json!(tab));
                    if let Some(opener) = reference(&self.objects[page].init, "opener")
                        && let Ok(parent) = self.tab(opener)
                    {
                        self.journal.push(&parent, "popup", json!(tab))
                    }
                }
            }
            ("BrowserContext", "close") => self.objects.get_mut(guid).unwrap().retired = true,
            ("Page", "close" | "crash") => {
                self.close_cast(&source.id.clone());
                if let Ok(tab) = self.tab(guid) {
                    self.journal.push(&tab, method, Value::Null)
                }
                if method == "close" {
                    self.invalidate_views(guid);
                    self.close_recorder(guid);
                    self.collectors.retain(|(page, _), _| page != guid);
                    self.objects.get_mut(guid).unwrap().retired = true
                }
            }
            ("Page", "viewportSizeChanged") => {
                let size = &p["viewportSize"];
                let viewport = if size.is_null() {
                    Value::Null
                } else {
                    json!(serde_json::from_value::<crate::browser::Viewport>(
                        size.clone()
                    )?)
                };
                self.objects.get_mut(guid).unwrap().init["viewportSize"] = viewport;
            }
            ("BrowserContext", "serviceWorker") => {
                if let Some(key) = reference(&p, "worker")
                    && self.object(key, "Worker").is_ok_and(|o| o.parent == guid)
                    && let Ok(worker) = self.worker(key)
                {
                    self.journal.push(&worker, "serviceworker", json!(worker));
                    for event in ["console", "webSocket"] {
                        self.effects.push((
                            key.into(),
                            "updateSubscription",
                            json!({"event":event,"enabled":true}),
                        ));
                    }
                }
            }
            ("Page", "worker") => {
                if let Some(key) = reference(&p, "worker")
                    && let Ok(worker) = self.worker(key)
                    && let Ok(tab) = self.tab(guid)
                {
                    self.journal.push(&tab, "worker", json!(worker));
                    for event in ["console", "webSocket"] {
                        self.effects.push((
                            key.to_owned(),
                            "updateSubscription",
                            json!({"event":event,"enabled":true}),
                        ));
                    }
                }
            }
            ("Worker", "console") => {
                if let Ok(tab) = self.worker_source(guid) {
                    let mut data = self.notice(method, &p);
                    data["workerId"] = json!(source.id);
                    self.journal.push(&tab, "console", data);
                }
            }
            ("Worker", "close") => {
                if let Ok(worker) = self.worker(guid)
                    && let Ok(tab) = self.worker_source(guid)
                {
                    self.journal.push(&tab, "workerclosed", json!(worker));
                }
                self.objects.get_mut(guid).unwrap().retired = true;
            }
            ("Page", "frameAttached" | "frameDetached") => {
                if let Some(key) = reference(&p, "frame")
                    && let Ok(frame) = self.frame(key)
                {
                    let event = if method == "frameAttached" {
                        "frameattached"
                    } else {
                        "framedetached"
                    };
                    if let Ok(tab) = self.tab(guid) {
                        self.journal.push(
                            &tab,
                            event,
                            json!({"frameId":frame.id,"parentFrameId":frame.parent_id}),
                        )
                    }
                    if method == "frameDetached" {
                        self.tools.forget(&frame.id);
                        self.expire_engines(key);
                        self.invalidate_views(guid);
                        self.expire_chooser(guid, Some(key));
                        self.objects.get_mut(key).unwrap().retired = true
                    }
                }
            }
            ("Frame", "navigated") if p["error"].is_string() => {
                // A failed navigation leaves the document and all its
                // active bindings intact. Only the waiters should fail.
                if let Ok(tab) = self.tab(&source.parent) {
                    let data = json!({"id":source.id,"main":source.init["parentFrame"].is_null(),
                        "error":p["error"],"name":source.init["name"],"url":source.init["url"]});
                    self.journal.push(&tab, "navigationfailed", data);
                }
            }
            ("Frame", "navigated") if p["error"].is_null() => {
                let page = source.parent.clone();
                if p["newDocument"].is_object() {
                    self.expire_engines(guid);
                    let navigation = self
                        .target(&p["newDocument"], "request", "Request")
                        .map_or(self.sequence + 1, |request| request.order);
                    if let Some(activity) = self.activity.get_mut(&self.objects[guid].id) {
                        activity.navigate(navigation);
                    }
                    self.invalidate_views(&page);
                    if self.main(&page).ok() == Some(guid) {
                        self.objects.get_mut(&page).unwrap().navigation = navigation;
                        self.expire_chooser(&page, None);
                        self.retire_document(&page);
                    } else {
                        self.expire_chooser(&page, Some(guid));
                    }
                }
                let frame = self.objects.get_mut(guid).unwrap();
                if p["newDocument"].is_object() {
                    self.tools.forget(&frame.id);
                    frame.loader = Some(Uuid::new_v4().to_string())
                }
                let url = text(&p, "url")?;
                let name = text(&p, "name")?;
                ensure!(
                    url.len() + name.len() <= 4 << 20,
                    "frame metadata too large"
                );
                frame.init["name"] = json!(name);
                if frame.init.get("parentFrame").is_none_or(Value::is_null) {
                    self.recorder.navigate(&page, url);
                }
                frame.init["url"] = json!(url);
                self.bytes -= frame.bytes;
                frame.bytes = frame.init.to_string().len();
                self.bytes += frame.bytes;
                ensure!(self.bytes <= 64 << 20, "too much remote browser state");
                if let Ok(request) = self.target(&p["newDocument"], "request", "Request") {
                    let index = request.order;
                    if let Some(transfer) = self.transfers.get_mut(&index) {
                        transfer.loader = self.objects[guid].loader.clone()
                    }
                }
                if let Ok(tab) = self.tab(&page) {
                    // Same-document updates retain the frame loader, but
                    // a navigation waiter must not return its old response.
                    let mut data = json!(self.frame(guid)?);
                    if !p["newDocument"].is_object() {
                        data["sameDocument"] = json!(true);
                    }
                    self.journal.push(&tab, "framenavigated", data)
                }
            }
            ("Frame", "loadstate") => {
                let page = source.parent.clone();
                let frame = self.objects.get_mut(guid).unwrap();
                let states = frame.init["loadStates"]
                    .as_array_mut()
                    .context("missing frame lifecycle")?;
                if let Some(removed) = p.get("remove") {
                    states.retain(|v| v != removed)
                }
                if let Some(added) = p["add"].as_str() {
                    ensure!(
                        added.len() <= 64 && states.len() < 32,
                        "invalid frame lifecycle"
                    );
                    if !states.contains(&p["add"]) {
                        states.push(json!(added))
                    }
                    if matches!(added, "load" | "domcontentloaded")
                        && self.main(&page).ok() == Some(guid)
                        && let Ok(tab) = self.tab(&page)
                    {
                        self.journal.push(&tab, added, Value::Null)
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposing_a_parent_retires_local_handles_even_after_guid_reuse() -> Result<()> {
        let mut data = State::default();
        let params = |key: &str| json!({"type":"Page","guid":key,"initializer":{}});
        data.create("", params("root"))?;
        data.create("", params("child"))?;
        data.adopt("root", "child")?;
        assert!(data.adopt("child", "root").is_err());
        let id = data.objects["child"].id.clone();
        data.dispose("root");
        assert!(data.objects.is_empty());
        assert_eq!(data.bytes, 0);
        data.create("", params("child"))?;
        assert!(data.guid(&id, "Page").is_err());
        Ok(())
    }
}
