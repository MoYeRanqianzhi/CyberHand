//! A trace belongs to one native context. Actions on views created for
//! suspended callbacks share it through the browser's event pump. A
//! never-reused chunk ID prevents a late reply from entering a new trace.
pub(super) mod api;
pub(super) mod coverage;
mod directory;
mod disk;
mod dom;
mod network;
pub(in crate::browser) use network::Read;

use super::{Browser, Page, actions::text, archive::Archive, wire::Wire};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::time::timeout;
use uuid::Uuid;

/// Archive entries for a stack frame's source, in preferred lookup order.
/// The trace format hashes the original spelling of the path. Consumers
/// can resolve both formats without opening any path named by the trace.
pub fn source_entries(file: &str) -> impl Iterator<Item = String> + use<> {
    let hash = sha1::Sha1::digest(file.as_bytes());
    let base = file.rsplit(['/', '\\']).next().unwrap_or_default();
    let ext = base
        .rfind('.')
        .filter(|&i| i > 0)
        .map(|i| &base[i..])
        .unwrap_or_default();
    let current = (ext.len() <= 24 && ext.bytes().skip(1).all(|c| c.is_ascii_alphanumeric()))
        .then(|| format!("src/{hash:x}{ext}"));
    current.into_iter().chain(std::iter::once_with(move || {
        format!("resources/src@{hash:x}.txt")
    }))
}

pub(super) fn source_name(file: &str) -> String {
    source_entries(file).next().unwrap()
}

const LIMIT: usize = 48 << 20;
fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Copy)]
struct Options {
    dom: bool,
    aria: bool,
    screen: bool,
    screenshots: bool,
    sources: bool,
    coverage: bool,
}

struct Chunk {
    id: Uuid,
    start: Instant,
    wall: u64,
    trace: Vec<u8>,
    writer: Option<disk::Writer>,
    groups: Vec<String>,
    resources: BTreeMap<String, Arc<[u8]>>,
    network: Vec<Arc<[u8]>>,
    coverage: Vec<String>,
    used: usize,
    actions: usize,
    truncated: bool,
}
pub(super) struct Trace {
    owner: Option<Uuid>,
    source: Option<(String, String)>,
    title: String,
    options: Options,
    since: u64,
    journal: Arc<Mutex<network::Journal>>,
    start: Instant,
    wall: u64,
    chunk: Option<Chunk>,
    disk: Option<disk::Recording>,
}

impl Trace {
    pub fn retain(&self, run: Option<Uuid>) -> bool {
        self.owner.is_none_or(|id| run.is_some_and(|run| run != id))
    }
    pub fn console(&mut self, tab: &str, row: &Value) {
        if let Some(chunk) = self.chunk.as_mut() {
            if row["exception"] == true {
                chunk.push(json!({"type":"event","time":chunk.time(),"pageId":tab,
                    "class":"BrowserContext","method":"pageError","params":{"error":{"error":{
                        "name":"Error","message":row["text"],"stack":row["text"]}}}}));
                return;
            }
            chunk.push(json!({"type":"console","time":chunk.time(),"pageId":tab,
                "messageType":row["type"],"text":row["text"],"location":{"url":row["url"].as_str().unwrap_or(""),
                "lineNumber":row["lineNumber"].as_u64().unwrap_or(0),"columnNumber":row["columnNumber"].as_u64().unwrap_or(0)}}))
        }
    }
    pub fn accepts_network(&self, sequence: u64) -> bool {
        self.options.dom && self.since < sequence && self.journal.lock().unwrap().accepts()
    }
    pub fn network(
        &mut self,
        started: f64,
        mut data: Value,
        synthetic: Option<&str>,
    ) -> Option<Read> {
        data["_monotonicTime"] = json!((started - self.wall as f64).max(0.));
        network::Journal::add(&self.journal, data, synthetic)
    }
}

impl Chunk {
    fn new(title: &str, viewport: &Value, family: &str, start: Instant, wall: u64) -> Self {
        let mut c = Self {
            id: Uuid::new_v4(),
            start,
            wall,
            trace: Vec::new(),
            writer: None,
            groups: Vec::new(),
            resources: BTreeMap::new(),
            network: Vec::new(),
            coverage: Vec::new(),
            used: 0,
            actions: 0,
            truncated: false,
        };
        let mut options = json!({});
        if viewport["width"].is_number() {
            options["viewport"] = viewport.clone()
        }
        c.push(json!({"version":9,"type":"context-options","origin":"library","browserName":family,
            "platform":std::env::consts::OS,"wallTime":now(),"monotonicTime":c.time(),"title":title,"sdkLanguage":"javascript",
            "testIdAttributeName":"data-testid","options":options}));
        c
    }
    fn time(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.
    }
    fn reserve(&mut self, bytes: usize) -> bool {
        if self.used + bytes > LIMIT {
            self.truncated = true;
            return false;
        }
        self.used += bytes;
        true
    }
    fn push(&mut self, event: Value) {
        let Ok(mut line) = serde_json::to_vec(&event) else {
            return;
        };
        if self.reserve(line.len() + 1) {
            line.push(b'\n');
            self.trace.extend_from_slice(&line);
            if let Some(writer) = &self.writer {
                writer.action(line.into())
            }
        }
    }
    fn store(&mut self, bytes: &[u8], folder: &str, suffix: &str) -> Option<String> {
        // Trace events carry a complete path relative to the archive.
        // The viewer uses the same spelling in a live trace directory.
        let hash = Sha256::digest(bytes);
        let name = if self.writer.is_some() && folder != "resources" {
            format!("{folder}/{}-{hash:x}.{suffix}", self.id)
        } else {
            format!("resources/{hash:x}.{suffix}")
        };
        if !self.resources.contains_key(&name) {
            if !self.reserve(bytes.len() + name.len() + 160) {
                return None;
            }
            let data: Arc<[u8]> = bytes.into();
            if let Some(writer) = &self.writer {
                writer.resource(&name, data.clone())
            }
            self.resources.insert(name.clone(), data);
        }
        Some(name)
    }
    fn begin(
        &mut self,
        class: &str,
        title: &str,
        method: &str,
        params: Value,
        location: Option<&Value>,
    ) -> String {
        self.actions += 1;
        let id = format!("call@{}", self.actions);
        let mut row = json!({"type":"before","callId":id,"startTime":self.time(),"class":class,
            "title":title,"method":method,"params":params});
        if let Some(parent) = self.groups.last() {
            row["parentId"] = json!(parent)
        }
        if let Some(at) = location.filter(|at| at["file"].is_string()) {
            row["stack"] = json!([{"file":at["file"],"line":at["line"],"column":at["column"]}])
        }
        self.push(row);
        id
    }
    fn end(&mut self, id: &str, error: Option<String>) {
        let mut row = json!({"type":"after","callId":id,"endTime":self.time()});
        if let Some(message) = error {
            row["error"] = json!({"name":"Error","message":message})
        }
        self.push(row)
    }
    fn source(&mut self, (file, code): &(String, String)) {
        if self.reserve(code.len()) {
            let name = source_name(file);
            self.resources.insert(name, code.as_bytes().into());
        }
    }
    fn close_groups(&mut self) {
        while let Some(id) = self.groups.pop() {
            self.end(&id, None)
        }
    }
    fn pack(mut self) -> Result<Value> {
        let coverage = self.coverage_bytes()?;
        let network = self.network.concat();
        let mut archive = Archive::default();
        archive.add("trace.trace", &self.trace)?;
        archive.add("trace.network", &network)?;
        if let Some(data) = coverage {
            archive.add("trace.coverage", &data)?;
        }
        for (name, bytes) in self.resources {
            archive.add(&name, &bytes)?
        }
        // Never interpolate a URL, selector or captured document into
        // executable HTML. The reader only displays decoded data as text.
        let reader = include_str!("viewer.html")
            .replace("__TRACE__", &STANDARD.encode(&self.trace))
            .replace("__NETWORK__", &STANDARD.encode(&network))
            .replace(
                "__TRUNCATED__",
                if self.truncated { "true" } else { "false" },
            );
        archive.add("index.html", reader.as_bytes())?;
        let bytes = archive.finish();
        Ok(
            json!({"mime":"application/zip","base64":STANDARD.encode(bytes),"truncated":self.truncated,"actions":self.actions}),
        )
    }
}

// Recording a diagnostic must neither change the public snapshot cursor
// nor turn a completed action into an apparent failure. Keep a short
// deadline when the page is navigating, unresponsive or showing a dialog.
pub(super) struct Action {
    wire: Wire,
    context: String,
    tab: String,
    id: String,
    chunk: Uuid,
    options: Options,
    leaving: bool,
    ended: bool,
}
impl Action {
    fn apply(&self, f: impl FnOnce(&mut Chunk)) {
        self.wire.state(|s| {
            if let Some(c) = s
                .traces
                .get_mut(&self.context)
                .and_then(|t| t.chunk.as_mut())
                .filter(|c| c.id == self.chunk)
            {
                f(c)
            }
        })
    }
    pub fn needs_input(&self) -> bool {
        self.options.dom || self.options.aria || self.options.screen
    }

    // Input belongs to the action that resolved the target. A suspended
    // locator handler can start an independent operation on this same tab,
    // so no mutable "current action" is stored in the shared event pump.
    pub async fn input(
        &self,
        browser: &Browser,
        point: Option<(f64, f64)>,
        bounds: &Value,
    ) -> bool {
        self.apply(|c| {
            let mut row = json!({"type":"input","callId":self.id,"pageId":self.tab});
            if let Some((x, y)) = point {
                row["point"] = json!({"x":x,"y":y})
            }
            if bounds.is_object() {
                row["box"] = bounds.clone()
            }
            c.push(row)
        });
        if self.needs_input() {
            self.capture(browser, "action").await;
            true
        } else {
            false
        }
    }
    pub async fn capture(&self, browser: &Browser, phase: &str) {
        let Ok(page) = browser.page(Some(&self.tab)) else {
            return;
        };
        if !page
            .attached(|t| t.dialog.is_none() && t.info.context == self.context)
            .unwrap_or(false)
        {
            return;
        }
        let opts = self.options;
        if opts.coverage && (phase == "after" || phase == "before" && self.leaving) {
            coverage::collect(&self.wire, &self.context, self.chunk, Some(&self.tab)).await;
        }
        if !(opts.dom || opts.aria || opts.screen || opts.screenshots) {
            return;
        }
        let result = timeout(Duration::from_secs(3), self.observe(&page, phase)).await;
        let error = match result {
            Ok(Ok(())) => return,
            Ok(Err(e)) => format!("Snapshot unavailable: {e}"),
            Err(_) => "Snapshot timed out".to_owned(),
        };
        self.apply(|c| {
            c.push(json!({"type":"log","callId":self.id,"time":c.time(),"message":error}))
        })
    }
    async fn observe(&self, page: &Page<'_>, phase: &str) -> Result<()> {
        let started = Instant::now();
        let opts = self.options;
        let layout = page.call("Page.getLayoutMetrics", json!({})).await?;
        let viewport = &layout["cssLayoutViewport"];
        let width = viewport["clientWidth"].as_u64().unwrap_or(0);
        let height = viewport["clientHeight"].as_u64().unwrap_or(0);
        if opts.screenshots || opts.screen {
            let shot = page
                .call(
                    "Page.captureScreenshot",
                    json!({"format":"jpeg","quality":73,"fromSurface":true}),
                )
                .await?;
            let bytes = STANDARD.decode(text(&shot, "data")?)?;
            self.apply(|c|{
                if opts.screenshots && let Some(file)=c.store(&bytes,"screencast","jpg"){
                    c.push(json!({"type":"screencast-frame","pageId":self.tab,"timestamp":c.time(),"file":file,"width":width,"height":height}));
                }
                if opts.screen && let Some(file)=c.store(&bytes,"screenshots","jpg"){
                    c.push(json!({"type":"screenshot","pageId":self.tab,"timestamp":c.time(),"file":file,"callId":self.id,"phase":phase}));
                }
            });
        }
        if opts.aria {
            let snap = page.read_snapshot(Default::default(), false).await?;
            let mut aria = String::new();
            for n in snap.nodes {
                aria.push_str(&"  ".repeat(n.depth.min(64) as usize));
                aria.push_str("- ");
                aria.push_str(&n.role);
                if !n.name.is_empty() {
                    aria.push(' ');
                    aria.push_str(&json!(n.name).to_string())
                }
                if let Some(states) = n.states.as_object() {
                    for (key, val) in states {
                        aria.push_str(&format!(" [{key}={val}]"))
                    }
                }
                aria.push('\n');
            }
            self.apply(|c|{
                if let Some(file)=c.store(aria.as_bytes(),"aria","yml"){
                    c.push(json!({"type":"aria-snapshot","callId":self.id,"phase":phase,"pageId":self.tab,"timestamp":c.time(),"file":file}))
                }
            });
        }
        if opts.dom {
            let main = page.attached(|t| t.native.clone())?;
            let publish = |mut frame: Value| {
                let mut data = json!({"callId":self.id,"phase":phase,"pageId":self.tab,
                    "isMainFrame":frame["frameId"]==main,
                    "viewport":{"width":width,"height":height},"collectionTime":started.elapsed().as_secs_f64()*1000.});
                let obj = frame.as_object_mut().unwrap();
                obj.append(data.as_object_mut().unwrap());
                self.apply(|c| {
                    frame["timestamp"] = json!(c.time());
                    let mut event = json!({"type":"frame-snapshot"});
                    event["snapshot"] = frame;
                    c.push(event)
                })
            };
            if page.browser.inspector() {
                let mut budget = 8 << 20;
                for frame in page.frames().into_iter().take(128) {
                    if budget < 64 {
                        break;
                    }
                    // A disappearing subframe must not discard snapshots
                    // of its parent or other independent frames.
                    let Ok(child) = page.frame_by_id(&frame.id).await else {
                        continue;
                    };
                    match dom::inspect(&child, &frame.id, &mut budget).await {
                        Ok(frames) => frames.into_iter().for_each(&publish),
                        Err(error) if frame.id == main => return Err(error),
                        Err(_) => continue,
                    }
                }
                return Ok(());
            }
            let sessions = self.wire.state(|s| {
                s.targets
                    .iter()
                    .filter(|t| {
                        matches!(t.info.kind.as_str(), "page" | "iframe")
                            && s.under(t, &page.session)
                    })
                    .map(|t| t.session.clone())
                    .collect::<Vec<_>>()
            });
            for session in sessions {
                let tree = self
                    .wire
                    .call(
                        &session,
                        "DOMSnapshot.captureSnapshot",
                        json!({"computedStyles":[]}),
                    )
                    .await?;
                dom::documents(&tree).into_iter().for_each(&publish);
            }
        }
        Ok(())
    }
    pub async fn finish(mut self, browser: &Browser, result: &Result<Value>) {
        if let Ok(row) = result
            && let Some(tab) = row["tab"].as_str()
        {
            self.tab = tab.to_owned()
        }
        self.capture(browser, "after").await;
        self.apply(|c| c.end(&self.id, result.as_ref().err().map(|e| e.to_string())));
        self.ended = true;
    }
}
impl Drop for Action {
    fn drop(&mut self) {
        if !self.ended {
            self.apply(|c| c.end(&self.id, Some("Cancelled".into())))
        }
    }
}

impl Browser {
    pub(super) fn begin_trace(&self, p: &Value) -> Option<Action> {
        let action = p["action"].as_str()?;
        if action.starts_with("tracing-")
            || action.starts_with("cdp-")
            || matches!(
                action,
                "events"
                    | "event-cursor"
                    | "realms"
                    | "request-metadata"
                    | "binding-answer"
                    | "route-answer"
                    | "info"
                    | "tab-list"
                    | "context-new"
                    | "context-close"
                    | "tab-select"
            )
        {
            return None;
        }
        self.wire.state(|s| {
            if s.traces.is_empty() {
                return None;
            }
            let tab = p["tab"].as_str().unwrap_or(&self.selected);
            let target = s.targets.iter().find(|t| t.info.id == tab);
            let creating = action == "tab-new";
            let context = if creating || p["contextWide"] == true {
                if let Some(name) = p["context"].as_str().filter(|v| !v.is_empty()) {
                    self.contexts.get(name)?
                } else {
                    &s.targets
                        .iter()
                        .find(|t| {
                            t.info.kind == "page"
                                && !t.storage_document
                                && !self.contexts.values().any(|k| k == &t.info.context)
                        })?
                        .info
                        .context
                }
            } else {
                &target?.info.context
            };
            let trace = s.traces.get_mut(context)?;
            let c = trace.chunk.as_mut()?;
            if c.truncated || c.actions >= 8192 {
                c.truncated = true;
                return None;
            }
            let mut params = json!({});
            for key in [
                "target", "url", "button", "key", "frameId", "worker", "x", "y", "width", "height",
                "state", "timeout",
            ] {
                // A storage import may contain private test fixtures,
                // cookies and per-origin state. Only log named states.
                if let Some(v) = p.get(key)
                    && (key != "state" || v.is_string())
                {
                    params[key] = v.clone()
                }
            }
            let tab = if creating { "" } else { tab };
            let id = c.begin("Page", action, action, params, p.get("_site"));
            Some(Action {
                wire: self.wire.clone(),
                context: context.clone(),
                tab: tab.into(),
                id,
                chunk: c.id,
                options: trace.options,
                leaving: matches!(
                    action,
                    "tab-close"
                        | "goto"
                        | "run-before-unload"
                        | "go-back"
                        | "go-forward"
                        | "reload"
                        | "set-content"
                ),
                ended: false,
            })
        })
    }

    pub(super) async fn trace_command(&self, tab: &str, p: &Value) -> Result<Value> {
        let context = self.setting_context(tab, p)?;
        let action = text(p, "action")?;
        let starting = matches!(action, "tracing-start" | "tracing-start-chunk");
        // Do all path validation and exclusive creates outside the pump.
        // A replaced or stopped recording cannot adopt these files.
        let stopping = matches!(action, "tracing-stop" | "tracing-stop-chunk");
        let previous = if action == "tracing-start-chunk" || stopping {
            Some(
                self.wire
                    .state(|s| {
                        s.traces.get(&context).map(|trace| {
                            (
                                Arc::downgrade(&trace.journal),
                                trace.chunk.as_ref().map(|c| c.id),
                                trace.disk.clone(),
                                trace.options.coverage,
                                trace.owner,
                            )
                        })
                    })
                    .context("start tracing in this context first")?,
            )
        } else {
            None
        };
        let retiring = previous
            .as_ref()
            .and_then(|(_, id, _, enabled, _)| id.filter(|_| *enabled));
        if let Some(id) = retiring
            && stopping
            && p["discard"] != true
        {
            // Authorize before evaluating in a shared renderer. The same
            // chunk and owner are verified again at the state transition.
            if self.guest {
                ensure!(
                    previous.as_ref().and_then(|v| v.4) == Some(super::callbacks::run_id(p)?),
                    "trace belongs to another controller"
                );
            }
            coverage::collect(&self.wire, &context, id, None).await;
        }
        let prepared = if starting {
            let root = self
                .artifacts
                .traces
                .as_ref()
                .or(self.artifacts.root.as_ref())
                .cloned();
            disk::Prepared::open(p, root, previous.as_ref().and_then(|v| v.2.clone())).await?
        } else {
            None
        };
        let (chunk, output, install) = self.wire.state(|s| -> Result<_> {
            let viewport = s
                .targets
                .iter()
                .find(|t| t.info.context == context && t.info.kind == "page")
                .map(|t| &t.settings.viewport)
                .unwrap_or(&Value::Null);
            if action == "tracing-start" {
                ensure!(
                    !s.traces.contains_key(&context),
                    "this context is already tracing"
                );
                let trace = Trace::start(p, s.sequence, viewport, s.engine.family(), prepared)?;
                let output = trace.disk.clone();
                let install = trace.coverage_registration(&context);
                s.traces.insert(context.clone(), trace);
                return Ok((None, output, install));
            }
            let trace = s
                .traces
                .get_mut(&context)
                .context("start tracing in this context first")?;
            // A published context can have several controllers. Only
            // the channel that started this trace may change or export
            // it. Check while holding the same lock as the transition.
            if self.guest {
                ensure!(
                    trace.owner == Some(super::callbacks::run_id(p)?),
                    "trace belongs to another controller"
                );
            }
            if let Some((previous, id, ..)) = previous {
                ensure!(
                    previous.ptr_eq(&Arc::downgrade(&trace.journal))
                        && id == trace.chunk.as_ref().map(|c| c.id),
                    "trace changed during chunk transition"
                );
            }
            let result = trace
                .change(p, viewport, s.engine.family(), prepared)?
                .map(|c| (c, network::Snapshot::new(&trace.journal)));
            let output = trace.disk.clone();
            let install = if starting {
                trace.coverage_registration(&context)
            } else {
                None
            };
            if action == "tracing-stop" {
                s.traces.remove(&context);
            }
            Ok((result, output, install))
        })?;
        let mut installation = coverage::Installing {
            browser: self,
            context: &context,
            id: install.as_ref().map(|script| script.id),
            script: install,
        };
        if let Some(id) = retiring {
            self.wire
                .release_all(self.wire.state(|s| s.remove_script(id)));
        }
        installation.install().await?;
        let chunk = if let Some((mut chunk, network)) = chunk {
            if p["discard"] != true || output.is_some() {
                network.collect(&self.wire, &mut chunk).await;
            }
            Some(chunk)
        } else {
            None
        };
        if let Some(record) = &output
            && let Err(error) = record.writer.sync().await
        {
            // An asynchronous file error is terminal only for the
            // writer that reported it. Another suspended operation
            // may already have opened a fresh recording here.
            self.wire.state(|s| {
                if s.traces
                    .get(&context)
                    .and_then(|t| t.disk.as_ref())
                    .is_some_and(|d| d.writer.same(&record.writer))
                {
                    s.traces.remove(&context);
                }
            });
            return Err(error);
        }
        installation.id = None;
        finish(p, chunk, output).await
    }

    // Close always waits for queued artifact writes, including an
    // implicit discard. Return the first error after draining every
    // writer so one broken destination cannot strand another context.
    pub(super) async fn finish_traces(&self, context: Option<&str>) -> Result<()> {
        let traces = self.wire.state(|s| {
            s.traces
                .extract_if(|key, _| context.is_none_or(|c| c == key))
                .map(|(_, t)| t)
                .collect::<Vec<_>>()
        });
        let mut result = Ok(());
        for mut trace in traces {
            if trace.options.coverage
                && let Some(c) = &trace.chunk
            {
                self.wire
                    .release_all(self.wire.state(|s| s.remove_script(c.id)));
            }
            if let Some(disk) = trace.disk {
                if let Some(c) = trace.chunk.as_mut() {
                    c.close_groups();
                    disk.writer.end(false);
                    network::Snapshot::new(&trace.journal)
                        .collect(&self.wire, c)
                        .await;
                }
                result = result.and(disk.writer.sync().await)
            }
        }
        result
    }
}

async fn finish(p: &Value, chunk: Option<Chunk>, output: Option<disk::Recording>) -> Result<Value> {
    if let Some(record) = output
        && matches!(
            p["action"].as_str(),
            Some("tracing-start" | "tracing-start-chunk")
        )
    {
        return Ok(record.receipt());
    }
    if let Some(chunk) = chunk
        && p["discard"] != true
    {
        return tokio::task::spawn_blocking(move || chunk.pack()).await?;
    }
    Ok(Value::Null)
}

// Browser and API traces share grouping, chunk boundaries, source
// capture and archive format. Only a browser can supply page snapshots.
impl Trace {
    fn coverage_registration(&self, context: &str) -> Option<super::init::Registration> {
        let chunk = self.chunk.as_ref()?;
        self.options.coverage.then(|| {
            super::init::Registration::for_coverage(context.to_owned(), self.owner, chunk.id)
        })
    }

    fn start(
        p: &Value,
        sequence: u64,
        viewport: &Value,
        family: &str,
        prepared: Option<disk::Prepared>,
    ) -> Result<Self> {
        let label = || p["title"].as_str().or_else(|| p["name"].as_str());
        let snapshots = &p["snapshots"];
        let options = Options {
            screenshots: p["screenshots"] == true,
            dom: *snapshots == true || snapshots["dom"] == true,
            aria: snapshots["aria"] == true || p["ariaSnapshots"] == true,
            screen: snapshots["screen"] == true || p["screenSnapshots"] == true,
            sources: p["sources"] == true,
            coverage: !family.is_empty() && (p["coverage"] == true || p["_coverage"] == true),
        };
        let title = label().unwrap_or("CyberHand");
        ensure!(title.len() <= 4096, "trace title too long");
        let owner = super::callbacks::run_id(p).ok();
        let source = if options.sources {
            p["_source"].as_str().map(|code| {
                (
                    p["_site"]["file"].as_str().unwrap_or("run.js").to_owned(),
                    code.to_owned(),
                )
            })
        } else {
            None
        };
        let mut c = Chunk::new(title, viewport, family, Instant::now(), now());
        if let Some(code) = &source {
            c.source(code)
        }

        let mut trace = Self {
            options,
            since: sequence,
            journal: Default::default(),
            start: c.start,
            wall: c.wall,
            owner,
            source,
            title: title.into(),
            chunk: None,
            disk: None,
        };
        trace.activate(c, prepared, family.is_empty());
        Ok(trace)
    }

    fn activate(&mut self, mut c: Chunk, prepared: Option<disk::Prepared>, api: bool) {
        if let Some(old) = &mut self.chunk {
            old.close_groups()
        }
        if let Some(prepared) = prepared {
            let mut journal = self.journal.lock().unwrap();
            let disk = prepared.install(api, &journal.rows);
            let writer = &disk.writer;
            writer.action(c.trace.as_slice().into());
            for (name, bytes) in &c.resources {
                writer.resource(name, bytes.clone())
            }
            c.writer = Some(writer.clone());
            journal.writer = Some(writer.clone());
            self.disk = Some(disk);
        }
        self.chunk = Some(c);
    }

    fn change(
        &mut self,
        p: &Value,
        viewport: &Value,
        family: &str,
        prepared: Option<disk::Prepared>,
    ) -> Result<Option<Chunk>> {
        let action = text(p, "action")?;
        let label = || p["title"].as_str().or_else(|| p["name"].as_str());
        if action == "tracing-start-chunk" {
            let title = label().unwrap_or(&self.title);
            ensure!(title.len() <= 4096, "trace title too long");
            let mut c = Chunk::new(title, viewport, family, self.start, self.wall);
            if let Some(code) = &self.source {
                c.source(code)
            }
            self.activate(c, prepared, family.is_empty());
            return Ok(None);
        }
        if matches!(action, "tracing-stop" | "tracing-stop-chunk") {
            ensure!(
                action == "tracing-stop" || self.chunk.is_some(),
                "no active trace chunk"
            );
            if let Some(c) = &mut self.chunk {
                c.close_groups();
                if let Some(writer) = &c.writer {
                    writer.end(p["discard"] != true)
                }
            }
            return Ok(self.chunk.take());
        }
        let c = self.chunk.as_mut().context("start a new chunk first")?;
        match action {
            "tracing-group" => {
                ensure!(
                    c.groups.len() < 128 && c.actions < 8192 && !c.truncated,
                    "trace group limit"
                );
                let name = text(p, "name")?;
                ensure!(name.len() <= 4096, "group name too long");
                let id = c.begin(
                    "Tracing",
                    name,
                    "tracingGroup",
                    json!({"name":name}),
                    p.get("location").or_else(|| p.get("_site")),
                );
                c.groups.push(id);
            }
            "tracing-group-end" => {
                let id = c.groups.pop().context("no open trace group")?;
                c.end(&id, None)
            }
            _ => bail!("unknown tracing command"),
        }
        Ok(None)
    }
}
