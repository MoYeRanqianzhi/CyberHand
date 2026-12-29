//! Renderer identities have three different lifetimes. A browser target
//! survives navigation, a debugger session ends on revocation, and a DOM
//! reference belongs to a document. Never address a new owner by tab index.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use uuid::Uuid;

/// A stable handle for one attachment. Closing, revoking or transferring a
/// tab invalidates the handle even if the browser reuses its native tab ID.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    pub context: String,
    pub opener: Option<String>,
    pub kind: String,
}

pub(super) type Effect = (String, &'static str, Value);

// document.open() can replace a document without changing its loader.
// A generation separates those lifecycle events from the preceding
// document and lets a protocol connection retire old load states.
#[derive(Clone, Copy)]
pub(super) struct Load {
    pub generation: u64,
    // History entries can change without a new document. Each frame
    // keeps its own position, even if two entries have identical URLs.
    pub history_position: u64,
    pub opened: tokio::time::Instant,
    // Once reached, a load milestone survives further traffic until a
    // different document replaces this one in the same frame.
    pub idle: bool,
    pub ready: bool,
    pub loaded: bool,
}

impl Default for Load {
    fn default() -> Self {
        Self {
            generation: 0,
            history_position: 0,
            opened: tokio::time::Instant::now(),
            idle: false,
            ready: false,
            loaded: false,
        }
    }
}

impl Load {
    pub fn reached(&self, phase: &str) -> bool {
        match phase {
            "domcontentloaded" => self.ready,
            "load" => self.loaded,
            _ => true,
        }
    }
}

impl Target {
    pub fn load_state(&self, id: &str) -> Option<Load> {
        if id == self.native {
            Some(self.load)
        } else {
            self.child_loads.get(id).copied()
        }
    }

    pub fn load_mut(&mut self, id: &str) -> Option<&mut Load> {
        if id == self.native {
            Some(&mut self.load)
        } else {
            self.child_loads.get_mut(id)
        }
    }

    pub fn begin_document(&mut self, id: &str, generation: u64) {
        let state = Load {
            history_position: self.load_state(id).map_or(0, |s| s.history_position),
            generation,
            ..Load::default()
        };
        if id == self.native {
            self.load = state;
        } else {
            self.child_loads.insert(id.to_owned(), state);
        }
    }
}

pub(super) struct Target {
    pub info: Tab,
    pub frames: Vec<super::Frame>,
    pub session: String,
    pub native: String,
    pub parent: String,
    pub dialog: Option<Value>,
    pub dialog_owner: Option<Uuid>,
    pub chooser: Option<Value>,
    pub loader: Option<String>,
    pub load: Load,
    child_loads: HashMap<String, Load>,
    // Browser attachment may precede the popup's first real document.
    // Page and popup listeners share one delivery point per target.
    pub announced: bool,
    pub worlds: HashMap<String, i64>,
    // Inspector engines bootstrap their utility world independently
    // from the page world. Either one may be announced first.
    pub utility_worlds: HashMap<String, i64>,
    pub record_worlds: HashMap<i64, String>,
    pub sockets: std::collections::HashSet<String>,
    pub handles: super::handles::Handles,
    pub cache: super::snapshot::Cache,
    pub coverage: super::coverage::Coverage,
    pub authenticator: Option<super::credentials::Replica>,
    pub input: super::input::Input,
    pub input_navigation: super::input::InputNavigation,
    pub settings: super::settings::Settings,
    pub video: Option<super::video::Video>,
    pub auto_video: bool,
    pub decorations: HashMap<Option<Uuid>, Value>,
    pub overlay_worlds: HashMap<Uuid, i64>,
    // A navigation may overtake installation in a cold renderer even
    // when the protocol messages were written in the correct order.
    pub initializing: usize,
    pub initialization_error: Option<String>,
    // Only internal, hidden targets created for local storage reads use a
    // synthetic response. No application page can opt into interception.
    pub storage_document: bool,
    pub navigation: u64,
    pub routes: super::route::Routes,
    pub webmcp: super::webmcp::Registry,
}

#[derive(Default)]
pub(super) struct State {
    pub disconnected: Option<String>,
    pub targets: Vec<Target>,
    // Native CDP connections observe the default profile and the
    // contexts allocated on their own connection. The extension and
    // inspector transports already constrain the stream at its source.
    pub cdp_default: Option<String>,
    // A socket on localhost can still be a forward to another machine.
    // Only the host can opt an attached browser into native file paths.
    pub local_files: bool,
    // An upload grant alone must never enable file: navigations.
    pub allow_file_navigation: bool,
    pub default_downloads: bool,
    pub denied_downloads: std::collections::HashSet<String>,
    pub cdp_contexts: std::collections::HashSet<String>,
    pub guest_contexts: std::collections::HashSet<String>,
    pub sessions: super::session::Sessions,
    pub owned: bool,
    pub slow_mo: std::time::Duration,
    pub engine: super::Engine,
    pub launch_proxy: Option<std::sync::Arc<super::Proxy>>,
    pub origin_policy: Option<super::OriginPolicy>,
    pub user_agent: String,
    pub defaults: HashMap<String, super::context::Defaults>,
    pub credentials: HashMap<String, super::credentials::Store>,
    pub scripts: Vec<super::init::Registration>,
    pub clock_busy: std::collections::HashSet<(String, Option<String>)>,
    pub calls: super::binding::Calls,
    pub sequence: u64,
    pub lifecycle_sequence: u64,
    pub traffic: super::network::Traffic,
    pub traces: HashMap<String, super::trace::Trace>,
    pub pickers: HashMap<String, super::picker::Picker>,
    pub hars: super::network::har::Recordings,
    pub recordings: super::video::Recordings,
    pub downloads: Vec<super::download::Item>,
    pub journal: super::observe::Journal,
    // A short rolling journal supports waits registered immediately before
    // an action, including popups whose event precedes the action receipt.
    pub history: VecDeque<(u64, Value)>,
    history_bytes: usize,
}

impl State {
    pub fn find(&self, session: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.session == session)
    }

    fn remember(&mut self, data: Value) {
        let bytes = data.to_string().len();
        if bytes > 256 << 10 {
            return;
        }
        self.history_bytes += bytes;
        self.history.push_back((self.sequence, data));
        while self.history_bytes > 4 << 20 || self.history.len() > 1024 {
            if let Some((_, removed)) = self.history.pop_front() {
                self.history_bytes -= removed.to_string().len();
            }
        }
    }

    pub fn event(&mut self, data: Value) -> Vec<Effect> {
        let mut effects = Vec::new();
        let method = data["method"].as_str().unwrap_or_default();
        let session = data["sessionId"].as_str().unwrap_or_default();
        let p = &data["params"];
        let info = &p["targetInfo"];
        let field = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
        if let Some(default) = self.cdp_default.as_deref()
            && info.is_object()
            && method.starts_with("Target.")
        {
            let context = info["browserContextId"]
                .as_str()
                .or_else(|| {
                    self.targets
                        .iter()
                        .find(|t| t.session == session)
                        .map(|t| t.info.context.as_str())
                })
                .unwrap_or_default();
            // A guest target is valid automation traffic but may be
            // outside the scope of a process-wide performance recorder.
            self.sessions
                .trace_target(context, default, &self.cdp_contexts);
            // A server's guests use this same native socket. Accept
            // their events for dispatch without granting the owner's
            // script CDP sessions visibility into those targets.
            if context != default
                && !self.cdp_contexts.contains(context)
                && !self.guest_contexts.contains(context)
            {
                // Detach before installing domains, running scripts or
                // writing target metadata to any listener's history.
                if method == "Target.attachedToTarget" && p["sessionId"].is_string() {
                    effects.push((
                        session.to_owned(),
                        "Target.detachFromTarget",
                        json!({"sessionId":p["sessionId"]}),
                    ));
                }
                return effects;
            }
        }
        self.sequence += 1;
        match method {
            // Virtual test keys must never enter the journal, traffic
            // log, ordinary event stream or tracing history.
            name if name.starts_with("WebAuthn.") => {
                return self.credential_event(session, name, p);
            }
            "Page.screencastFrame" => {
                if let Some(t) = self.targets.iter_mut().find(|t| t.session == session) {
                    t.screencast(p);
                    if t.auto_video {
                        self.recordings.frame(&t.info.id, p);
                    }
                    effects.push((
                        session.to_owned(),
                        "Page.screencastFrameAck",
                        json!({"sessionId":p["sessionId"]}),
                    ));
                }
                // Encoded frames do not belong in the event history.
                return effects;
            }
            "Runtime.bindingCalled"
                if p["name"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("__ch_record_")) =>
            {
                self.record_action(session, p);
                return effects;
            }
            "Runtime.bindingCalled"
                if p["name"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("__ch_coverage_")) =>
            {
                self.coverage_event(session, p);
                return effects;
            }
            "Runtime.bindingCalled" => return self.binding_called(session, p),
            "Browser.downloadWillBegin" | "Browser.downloadProgress" => {
                // A download can replace the requested navigation
                // without ever creating a document.
                if method == "Browser.downloadWillBegin"
                    && let Some(t) = self
                        .targets
                        .iter_mut()
                        .find(|t| t.info.kind == "page" && p["frameId"] == t.native)
                {
                    t.input_navigation.commit();
                }
                return self.download_event(method, p);
            }
            "Target.attachedToTarget" => {
                let kind = field(info, "type");
                let sid = field(p, "sessionId");
                if sid.is_empty() || self.find(&sid).is_some() {
                    return effects;
                }
                let opener = self
                    .targets
                    .iter()
                    .find(|t| info["openerId"] == t.native)
                    .map(|t| t.info.id.clone());
                let tab = Tab {
                    id: Uuid::new_v4().to_string(),
                    url: field(info, "url"),
                    title: field(info, "title"),
                    context: info["browserContextId"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| self.find(session).map(|t| t.info.context.clone()))
                        .unwrap_or_default(),
                    opener,
                    kind: kind.clone(),
                };
                if kind == "iframe" && self.find(session).is_some() {
                    self.traffic
                        .move_documents(session, &sid, &field(info, "targetId"));
                }
                self.targets.push(Target {
                    info: tab,
                    frames: Vec::new(),
                    native: field(info, "targetId"),
                    parent: session.to_owned(),
                    session: sid.clone(),
                    dialog: None,
                    dialog_owner: None,
                    chooser: None,
                    loader: None,
                    announced: false,
                    load: Load {
                        generation: self.sequence,
                        ..Load::default()
                    },
                    child_loads: HashMap::new(),
                    worlds: HashMap::new(),
                    record_worlds: Default::default(),
                    utility_worlds: Default::default(),
                    sockets: Default::default(),
                    handles: Default::default(),
                    cache: Default::default(),
                    coverage: Default::default(),
                    authenticator: None,
                    input: Default::default(),
                    input_navigation: Default::default(),
                    settings: Default::default(),
                    video: None,
                    auto_video: false,
                    decorations: HashMap::new(),
                    overlay_worlds: HashMap::new(),
                    initializing: 0,
                    initialization_error: None,
                    storage_document: false,
                    navigation: 0,
                    routes: Default::default(),
                    webmcp: Default::default(),
                });
                let mut enable = |method, params| effects.push((sid.clone(), method, params));
                if self.engine.inspector() && kind == "worker" {
                    // The worker shares the page's network and context
                    // settings. Only WebKit pauses it for initialization.
                    if self.engine == super::Engine::WebKit {
                        enable("Inspector.worker", json!({}));
                    }
                    self.observe(session, method, p);
                    self.remember(data);
                    return effects;
                }
                if self.engine.inspector() {
                    enable("Inspector.initialize", json!({}));
                } else {
                    if matches!(kind.as_str(), "page" | "iframe") {
                        enable("Page.enable", json!({}));
                        enable("Page.setLifecycleEventsEnabled", json!({"enabled":true}));
                        enable(
                            "Page.setInterceptFileChooserDialog",
                            json!({"enabled":true}),
                        );
                        // Chromium also offers a registration to every
                        // controlled tab. Only the browser-level session
                        // owns context workers. Attaching a second time
                        // duplicates network IDs and ties a live worker
                        // to the lifetime of an arbitrary document.
                        enable(
                            "Target.setAutoAttach",
                            json!({"autoAttach":true,"flatten":true,"waitForDebuggerOnStart":self.owned,
                                "filter":[{"type":"service_worker","exclude":true},
                                    {"type":"shared_worker","exclude":true},{}]}),
                        );
                    }
                    enable("Runtime.enable", json!({}));
                    enable("Log.enable", json!({}));
                    enable("Network.enable", json!({"maxPostDataSize":65536}));
                }
                // Out-of-process children can attach after the initial
                // subscription. Follow only descendants of this page.
                let listen = kind == "iframe"
                    && self
                        .find(session)
                        .is_some_and(|parent| parent.webmcp.enabled);
                let target = self.targets.last_mut().unwrap();
                if listen {
                    target.webmcp.enabled = true;
                    enable("WebMCP.enable", json!({}));
                }
                self.hars.opened(target);
                if let Some(defaults) = self.defaults.get(&target.info.context) {
                    defaults.inherit(self.engine, target, &mut enable);
                }
                // Apply the host filter before the initial renderer
                // resumes, even in a popup or a newly reused context.
                // A user route never owns this interception lifetime.
                if matches!(kind.as_str(), "page" | "iframe" | "service_worker")
                    && let Some(policy) = &self.origin_policy
                {
                    let enabled = target.routes.active();
                    target.routes.origin_policy = Some(policy.clone());
                    if !enabled {
                        enable("Fetch.enable", target.routes.enable());
                        enable("Network.setCacheDisabled", json!({"cacheDisabled":true}));
                    }
                }
                if kind == "page" {
                    match self.recordings.attach(target) {
                        Ok(Some(options)) => enable("Page.startScreencast", options),
                        Err(e) => target.initialization_error = Some(e.to_string()),
                        _ => {}
                    }
                }
                // A newly opened window can synchronously block its
                // opener until the initial renderer resumes, even when
                // the attachment did not report a paused debugger.
                let resume = self.engine.inspector()
                    || p["waitingForDebugger"] == true
                    || info["openerId"].is_string();
                let deferred = self
                    .credentials
                    .get(&target.info.context)
                    .is_some_and(|store| target.inherit_credentials(store, resume, &mut effects));
                if resume && !deferred {
                    effects.push((sid.clone(), "Runtime.runIfWaitingForDebugger", json!({})));
                }
                // Separate from Network.enable so a paused target can
                // start before the browser allocates durable payloads.
                if !self.engine.inspector() && kind == "page" {
                    effects.push((
                        sid.clone(),
                        "Network.configureDurableMessages",
                        json!({"maxTotalBufferSize":16<<20,"maxResourceBufferSize":4<<20}),
                    ));
                }
            }
            "Target.detachedFromTarget" => {
                let mut retired = vec![field(p, "sessionId")];
                self.target_closed(&retired[0]);
                if let Some(t) = self
                    .targets
                    .iter()
                    .find(|t| t.session == retired[0] && t.info.kind == "iframe")
                {
                    self.traffic
                        .move_documents(&t.session, &t.parent, &t.native);
                }
                // A disappearing parent can take down worker and iframe
                // sessions without producing a separate event for each.
                for target in &self.targets {
                    if retired.contains(&target.parent) {
                        retired.push(target.session.clone());
                    }
                }
                for target in self
                    .targets
                    .iter()
                    .filter(|t| t.auto_video && retired.contains(&t.session))
                {
                    self.recordings.finish(&target.info.id);
                }
                self.targets.retain_mut(|t| {
                    if retired.contains(&t.session) {
                        t.finish_cast();
                        return false;
                    }
                    true
                });
                for sid in &retired {
                    self.calls.destroyed(sid, None);
                }
                self.retire_scripts(&retired);
                self.hars.detached(&retired);
                self.traffic.remove(&retired);
                self.history
                    .retain(|(_, e)| !retired.iter().any(|s| e["sessionId"] == *s));
                self.history_bytes = self.history.iter().map(|(_, v)| v.to_string().len()).sum();
            }
            "Target.targetInfoChanged" => {
                if let Some(t) = self
                    .targets
                    .iter_mut()
                    .find(|t| info["targetId"] == t.native)
                {
                    t.info.url = field(info, "url");
                    t.info.title = field(info, "title");
                    self.hars.title(&t.info.id, &t.info.title);
                }
            }
            _ => {
                if matches!(
                    method,
                    "Network.requestWillBeSent"
                        | "Page.frameAttached"
                        | "Page.frameDetached"
                        | "Page.frameNavigated"
                        | "Page.documentOpened"
                ) {
                    let frame = if method == "Page.frameAttached" {
                        p["parentFrameId"].as_str()
                    } else {
                        p["frameId"].as_str().or_else(|| p["frame"]["id"].as_str())
                    };
                    self.retain_idle(session, frame);
                }
                let capture = self.hars.active() && method.starts_with("Network.");
                let owner = if capture {
                    self.page_owner(session)
                } else {
                    None
                };
                let Some(t) = self.targets.iter_mut().find(|t| t.session == session) else {
                    if session.is_empty() {
                        self.remember(data);
                    }
                    return effects;
                };
                if method == "Network.loadingFailed" {
                    t.routes.certificates.cancel(&p["requestId"]);
                }
                if t.info.kind == "page" {
                    t.input_navigation
                        .observe(&t.native, self.sequence, method, p);
                }
                if !t.storage_document {
                    self.traffic.record(t, method, p, self.sequence);
                    if capture {
                        self.hars.event(
                            &self.traffic,
                            t,
                            owner.as_deref(),
                            self.sequence,
                            method,
                            p,
                        );
                    }
                    if let Some(trace) = self.traces.get_mut(&t.info.context) {
                        self.traffic
                            .trace_event(trace, &mut self.hars, t, self.sequence, method, p)
                    }
                }
                let removed = t.frame_event(method, p);
                for id in &removed {
                    t.webmcp.forget(&json!(id));
                    t.child_loads.remove(id);
                }
                // The load state belongs to the frame's own document.
                // A same-document history entry retains it. Nested and
                // out-of-process frames report independent load events.
                match method {
                    "Page.frameNavigated" | "Page.documentOpened" => {
                        if let Some(id) = p["frame"]["id"].as_str() {
                            t.begin_document(id, self.sequence);
                            self.lifecycle_sequence = self.sequence;
                        }
                    }
                    "Page.frameAttached" => {
                        if let Some(id) = p["frameId"].as_str().filter(|id| *id != t.native) {
                            t.child_loads.entry(id.into()).or_insert_with(|| Load {
                                generation: self.sequence,
                                ..Load::default()
                            });
                        }
                        self.lifecycle_sequence = self.sequence;
                    }
                    "Network.loadingFinished"
                    | "Network.loadingFailed"
                    | "Page.javascriptDialogClosed" => {
                        self.lifecycle_sequence = self.sequence;
                    }
                    "Page.frameDetached" => {
                        if let Some(id) = p["frameId"].as_str() {
                            t.child_loads.remove(id);
                        }
                        self.lifecycle_sequence = self.sequence;
                    }
                    "Page.lifecycleEvent"
                        if matches!(
                            p["name"].as_str(),
                            Some("load" | "DOMContentLoaded" | "commit")
                        ) =>
                    {
                        self.lifecycle_sequence = self.sequence;
                    }
                    _ => {}
                }
                if method == "Page.frameNavigated" {
                    t.webmcp.forget(&p["frame"]["id"]);
                    // This includes local child frames and Chromium's
                    // separate iframe targets. Keep the marker after
                    // detach, even if no child frame remains at reset.
                    if !t.storage_document
                        && self.guest_contexts.contains(&t.info.context)
                        && (t.info.kind == "iframe"
                            || p["frame"]["parentId"].is_string()
                            || p["frame"]["url"]
                                .as_str()
                                .is_some_and(|url| url.starts_with("file:")))
                    {
                        self.defaults
                            .entry(t.info.context.clone())
                            .or_default()
                            .partitioned_storage = true;
                    }
                }
                if method == "Page.frameDetached" {
                    t.webmcp.forget(&p["frameId"]);
                }
                let mut new_page_document = false;
                match method {
                    name if name.starts_with("WebMCP.") => {
                        t.webmcp.event(name, p);
                        if matches!(name, "WebMCP.toolsAdded" | "WebMCP.toolsRemoved")
                            && !t.storage_document
                            && let Some(id) = self.page_owner(session)
                            && let Some(owner) =
                                self.targets.iter().find(|target| target.info.id == id)
                        {
                            // A batch can contain multiple registrations
                            // from one frame. Publish its identity once,
                            // never a tool description or invocation data.
                            let ids = p["tools"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|v| v["frameId"].as_str())
                                .collect::<std::collections::BTreeSet<_>>();
                            for id in ids {
                                self.journal.push(
                                    &owner.info,
                                    "webmcptoolsupdated",
                                    json!({"frameId":id}),
                                );
                            }
                        }
                        return effects;
                    }
                    "Fetch.requestPaused" if t.storage_document => {
                        // Verify the actual response with a per-attachment
                        // marker before reading or restoring any origin.
                        let html = format!(
                            r#"<!doctype html><meta name="cyberhand-storage" content="{}"><link rel="icon" href="data:,">"#,
                            t.info.id
                        );
                        effects.push((session.to_owned(),"Fetch.fulfillRequest",json!({
                            "requestId":p["requestId"],"responseCode":200,
                            "responseHeaders":[{"name":"Content-Type","value":"text/html"},{"name":"Cache-Control","value":"no-store"},
                                {"name":"Content-Security-Policy","value":"default-src 'none'; img-src data:"}],
                            "body":STANDARD.encode(html)
                        })));
                        return effects;
                    }
                    "Fetch.requestPaused" | "Fetch.authRequired" => {
                        let decision = t.routes.handle(session, method, p);
                        t.routes.record_hits(session, &mut self.hars);
                        let Some(effect) = decision else {
                            return effects;
                        };
                        if effect.1 == "Fetch.fulfillRequest" {
                            self.traffic
                                .synthetic(session, &p["networkId"], &effect.2["body"]);
                        }
                        effects.push(effect);
                        return effects;
                    }
                    "Page.navigatedWithinDocument" => {
                        if p["frameId"] == t.native {
                            t.load.history_position = self.sequence;
                            t.info.url = field(p, "url");
                            if t.info.kind == "page"
                                && let Some(recorder) =
                                    self.scripts.iter_mut().find_map(|s| s.recorder(&t.info.id))
                            {
                                recorder.navigate(&t.info.url)
                            }
                        } else if let Some(id) = p["frameId"].as_str()
                            && let Some(load) = t.child_loads.get_mut(id)
                        {
                            load.history_position = self.sequence;
                        }
                    }
                    "Page.javascriptDialogOpening" => {
                        let mut data = p.clone();
                        data["identifier"] = json!(self.sequence);
                        t.dialog = Some(data);
                        t.dialog_owner = None;
                    }
                    "Page.javascriptDialogClosed" => {
                        // Some protocols only identify the closing
                        // prompt by page. Preserve the original fields
                        // and the exact opening identity for listeners.
                        if let Some(data) = t.dialog.take() {
                            self.journal.push(&t.info, "dialogclosed", data)
                        }
                        t.dialog_owner = None;
                    }
                    "Page.fileChooserOpened" => {
                        let mut chooser = p.clone();
                        chooser["chooserId"] = json!(self.sequence);
                        t.chooser = Some(chooser)
                    }
                    "Page.frameNavigated"
                        if p["frame"]["id"] != t.native && p["frame"]["parentId"].is_string() =>
                    {
                        if let Some(id) = p["frame"]["id"].as_str()
                            && let Some(load) = t.child_loads.get_mut(id)
                        {
                            load.history_position = self.sequence;
                        }
                    }
                    "Page.frameNavigated" => {
                        let frame = &p["frame"];
                        new_page_document = t.info.kind == "page"
                            && (frame["loaderId"].is_null()
                                || frame["loaderId"].as_str() != t.loader.as_deref());
                        t.loader = frame["loaderId"].as_str().map(str::to_owned);
                        t.cache = Default::default();
                        t.info.url = field(frame, "url");
                        if self.engine.inspector() {
                            t.info.title.clear()
                        }
                        if t.info.kind == "page"
                            && let Some(recorder) =
                                self.scripts.iter_mut().find_map(|s| s.recorder(&t.info.id))
                        {
                            recorder.navigate(&t.info.url)
                        }
                        if let Ok(url) = url::Url::parse(&t.info.url) {
                            let origin = url.origin().ascii_serialization();
                            if !t.storage_document
                                && t.info.kind == "page"
                                && matches!(url.scheme(), "https" | "http")
                            {
                                self.defaults
                                    .entry(t.info.context.clone())
                                    .or_default()
                                    .visited(origin.clone());
                            }
                            if let Some(identifier) = t.settings.session_scripts.remove(&origin) {
                                effects.push((
                                    session.to_owned(),
                                    "Page.removeScriptToEvaluateOnNewDocument",
                                    json!({"identifier":identifier}),
                                ));
                            }
                        }
                        t.load.history_position = self.sequence;
                        t.chooser = None;
                    }
                    // For a fast first navigation Page.enable can race
                    // the commit. Chrome then replays lifecycle events
                    // without a corresponding frameNavigated notification.
                    "Page.lifecycleEvent"
                        if p["name"] == "commit"
                            && p["frameId"] == t.native
                            && t.loader.as_deref() != p["loaderId"].as_str() =>
                    {
                        t.loader = p["loaderId"].as_str().map(str::to_owned);
                        new_page_document = t.info.kind == "page";
                        t.cache = Default::default();
                        t.load = Load {
                            generation: self.sequence,
                            history_position: self.sequence,
                            ..Load::default()
                        };
                        t.chooser = None;
                    }
                    // A newly attached Chromium tab can replay subframe
                    // milestones before the full frame tree is available.
                    // Only a commit can introduce such a document.
                    "Page.lifecycleEvent" if p["name"] == "commit" => {
                        if let Some(id) = p["frameId"].as_str().filter(|id| *id != t.native) {
                            let frame = t.frame_info(id);
                            if frame.loader_id.as_deref() != p["loaderId"].as_str() {
                                frame.loader_id = p["loaderId"].as_str().map(String::from);
                                t.begin_document(id, self.sequence);
                            }
                        }
                    }
                    "Page.lifecycleEvent" => {
                        let Some(frame) = p["frameId"].as_str() else {
                            return effects;
                        };
                        let Some(phase @ ("DOMContentLoaded" | "load")) = p["name"].as_str() else {
                            return effects;
                        };
                        let load = if frame == t.native {
                            if t.loader.as_deref() != p["loaderId"].as_str() {
                                return effects;
                            }
                            // WebKit can report the load and DOM notifications
                            // out of order for an already parsed document. Load
                            // implies DOM readiness. Publish each transition
                            // once, using the flags scoped to this document.
                            if self.engine.inspector() && t.announced && !t.storage_document {
                                if !t.load.ready {
                                    self.journal.push(&t.info, "domcontentloaded", Value::Null)
                                }
                                if !t.load.loaded && phase == "load" {
                                    self.journal.push(&t.info, "load", Value::Null)
                                }
                            }
                            self.hars.lifecycle(t, &p["name"]);
                            &mut t.load
                        } else {
                            // A late event for a detached iframe cannot
                            // recreate it or satisfy its replacement.
                            if !t.frames.iter().any(|f| {
                                f.id == frame && f.loader_id.as_deref() == p["loaderId"].as_str()
                            }) {
                                return effects;
                            }
                            t.child_loads.entry(frame.into()).or_insert(Load {
                                generation: self.sequence,
                                ..Load::default()
                            })
                        };
                        load.ready = true;
                        load.loaded |= phase == "load";
                    }
                    "Runtime.executionContextCreated" => {
                        let c = &p["context"];
                        if self.engine.inspector()
                            && c["name"] == "CyberHand"
                            && let Some(id) = c["id"].as_i64()
                        {
                            t.utility_worlds.insert(field(&c["auxData"], "frameId"), id);
                        }
                        if c["name"] == super::record::WORLD
                            && let Some(id) = c["id"].as_i64()
                        {
                            t.record_worlds.insert(id, field(&c["auxData"], "frameId"));
                        }
                        if (c["auxData"]["isDefault"] == true || t.info.kind.contains("worker"))
                            && let Some(id) = c["id"].as_i64()
                        {
                            let frame = if t.info.kind.contains("worker") {
                                String::new()
                            } else {
                                field(&c["auxData"], "frameId")
                            };
                            t.worlds.insert(frame, id);
                        }
                        return effects;
                    }
                    "Runtime.executionContextsCleared" => {
                        t.coverage.navigate();
                        self.calls.destroyed(session, None);
                        t.worlds.clear();
                        t.utility_worlds.clear();
                        t.record_worlds.clear();
                        t.overlay_worlds.clear();
                        t.handles.clear(None);
                        self.traffic.forget_console(session, None);
                        return effects;
                    }
                    "Runtime.executionContextDestroyed" => {
                        self.calls
                            .destroyed(session, p["executionContextId"].as_i64());
                        t.worlds.retain(|_, id| p["executionContextId"] != *id);
                        t.utility_worlds
                            .retain(|_, id| p["executionContextId"] != *id);
                        t.record_worlds
                            .retain(|id, _| p["executionContextId"] != *id);
                        t.overlay_worlds
                            .retain(|_, world| p["executionContextId"] != *world);
                        t.handles.clear(p["executionContextId"].as_i64());
                        self.traffic
                            .forget_console(session, p["executionContextId"].as_i64());
                        return effects;
                    }
                    "Debugger.scriptParsed"
                    | "CSS.styleSheetAdded"
                    | "DOM.setChildNodes"
                    | "Network.dataReceived"
                    | "Network.requestWillBeSentExtraInfo"
                    | "Network.responseReceivedExtraInfo" => return effects,
                    _ => {}
                }
                if new_page_document && !self.scripts.is_empty() {
                    let tab = t.info.id.clone();
                    effects.extend(self.release_evaluations(&tab));
                }
                // A renderer swap may only announce the replacement
                // document. Mirror the implicit removals in the public
                // journal, with descendants detached before parents.
                for frame in removed.into_iter().rev() {
                    self.observe(
                        session,
                        "Page.frameDetached",
                        &json!({"frameId":frame,"reason":"remove"}),
                    );
                }
            }
        }
        self.observe(session, method, p);
        self.remember(data);
        effects
    }
}
