//! A trace belongs to one native context. Actions on views created for
//! suspended callbacks share it through the browser's event pump. A
//! never-reused chunk ID prevents a late reply from entering a new trace.
pub(super) mod api;
mod dom;

use super::{Browser, Page, actions::text, archive::Archive, wire::Wire};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::time::timeout;
use uuid::Uuid;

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
}

struct Resource {
    session: String,
    request: String,
    data: Value,
    synthetic: Option<Arc<str>>,
}

struct Chunk {
    id: Uuid,
    start: Instant,
    wall: u64,
    since: u64,
    trace: Vec<u8>,
    groups: Vec<String>,
    resources: BTreeMap<String, Vec<u8>>,
    network: Vec<Resource>,
    used: usize,
    actions: usize,
    truncated: bool,
}
pub(super) struct Trace {
    owner: Option<Uuid>,
    source: Option<(String, String)>,
    title: String,
    options: Options,
    chunk: Option<Chunk>,
}

impl Trace {
    pub fn retain(&self, run: Option<Uuid>) -> bool {
        self.owner.is_none_or(|id| run.is_some_and(|run| run != id))
    }
    pub fn console(&mut self, tab: &str, row: &Value) {
        if let Some(chunk) = self.chunk.as_mut() {
            chunk.push(json!({"type":"console","time":chunk.time(),"pageId":tab,
                "messageType":row["type"],"text":row["text"],"location":{"url":row["url"].as_str().unwrap_or(""),
                "lineNumber":row["lineNumber"].as_u64().unwrap_or(0),"columnNumber":row["columnNumber"].as_u64().unwrap_or(0)}}))
        }
    }
    pub fn accepts_network(&self, sequence: u64) -> bool {
        self.options.dom
            && self
                .chunk
                .as_ref()
                .is_some_and(|c| !c.truncated && c.since < sequence)
    }
    pub fn network(
        &mut self,
        session: &str,
        request: &str,
        started: f64,
        mut data: Value,
        synthetic: Option<Arc<str>>,
    ) {
        let Some(c) = self.chunk.as_mut() else { return };
        data["_monotonicTime"] = json!((started - c.wall as f64).max(0.));
        if c.network.len() >= 2048
            || !c.reserve(data.to_string().len() + synthetic.as_ref().map_or(0, |s| s.len()) + 128)
        {
            c.truncated = true;
            return;
        }
        c.network.push(Resource {
            session: session.into(),
            request: request.into(),
            data,
            synthetic,
        })
    }
}

impl Chunk {
    fn new(title: &str, since: u64, viewport: &Value, family: &str) -> Self {
        let mut c = Self {
            id: Uuid::new_v4(),
            start: Instant::now(),
            wall: now(),
            since,
            trace: Vec::new(),
            groups: Vec::new(),
            resources: BTreeMap::new(),
            network: Vec::new(),
            used: 0,
            actions: 0,
            truncated: false,
        };
        let mut options = json!({});
        if viewport["width"].is_number() {
            options["viewport"] = viewport.clone()
        }
        c.push(json!({"version":9,"type":"context-options","origin":"library","browserName":family,
            "platform":std::env::consts::OS,"wallTime":c.wall,"monotonicTime":0,"title":title,"sdkLanguage":"javascript",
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
        let Ok(line) = serde_json::to_vec(&event) else {
            return;
        };
        if self.reserve(line.len() + 1) {
            self.trace.extend(line);
            self.trace.push(b'\n');
        }
    }
    fn store(&mut self, bytes: Vec<u8>, suffix: &str) -> Option<String> {
        // Trace events carry a complete path relative to the archive.
        // The viewer uses the same spelling in a live trace directory.
        let name = format!("resources/{:x}.{suffix}", Sha256::digest(&bytes));
        if !self.resources.contains_key(&name) {
            if !self.reserve(bytes.len() + name.len() + 160) {
                return None;
            }
            self.resources.insert(name.clone(), bytes);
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
            // The viewer indexes source by the SHA-1 of the stack
            // filename, not the file contents. The original spelling
            // stays in the stack and never becomes a filesystem path.
            let hash = sha1::Sha1::digest(file.as_bytes());
            let base = file.rsplit(['/', '\\']).next().unwrap_or_default();
            let ext = base
                .rfind('.')
                .filter(|&i| i > 0)
                .map(|i| &base[i..])
                .unwrap_or_default();
            let name = if ext.len() <= 24 && ext.bytes().skip(1).all(|c| c.is_ascii_alphanumeric())
            {
                format!("src/{hash:x}{ext}")
            } else {
                format!("resources/src@{hash:x}.txt")
            };
            self.resources.insert(name, code.as_bytes().to_vec());
        }
    }
    fn close_groups(&mut self) {
        while let Some(id) = self.groups.pop() {
            self.end(&id, None)
        }
    }
    async fn fill_bodies(&mut self, wire: &Wire, context: &str) {
        // Never replay requests. If the renderer no longer has a body,
        // preserve the request, response metadata and the reason instead.
        for i in 0..self.network.len() {
            if self.truncated {
                break;
            }
            let r = &self.network[i];
            let response = &r.data["response"];
            if response["status"]
                .as_u64()
                .is_none_or(|v| v == 0 || v == 204 || (300..400).contains(&v))
                || response["bodySize"].as_u64().is_some_and(|n| n > 8 << 20)
                || r.data["request"]["method"] == "HEAD"
            {
                continue;
            }
            let data = if let Some(bytes) = &r.synthetic {
                STANDARD.decode(bytes.as_bytes()).ok()
            } else if wire.state(|s| {
                s.find(&r.session)
                    .is_some_and(|t| t.info.context == context)
            }) {
                match wire
                    .call(
                        &r.session,
                        "Network.getResponseBody",
                        json!({"requestId":r.request}),
                    )
                    .await
                {
                    Ok(value) if value["base64Encoded"] == true => {
                        value["body"].as_str().and_then(|v| STANDARD.decode(v).ok())
                    }
                    Ok(mut value) => match value["body"].take() {
                        Value::String(v) => Some(v.into_bytes()),
                        _ => None,
                    },
                    Err(_) => None,
                }
            } else {
                None
            };
            let Some(bytes) = data else {
                self.network[i].data["response"]["content"]["_error"] =
                    json!("response body unavailable");
                continue;
            };
            let size = bytes.len();
            if let Some(file) = self.store(bytes, "bin") {
                let content = &mut self.network[i].data["response"]["content"];
                content["_file"] = json!(file);
                content["size"] = json!(size)
            }
        }
    }
    fn pack(self) -> Result<Value> {
        let mut network = vec![];
        for r in self.network {
            serde_json::to_writer(
                &mut network,
                &json!({"type":"resource-snapshot","snapshot":r.data}),
            )?;
            network.push(b'\n');
        }
        let mut archive = Archive::default();
        archive.add("trace.trace", &self.trace)?;
        archive.add("trace.network", &network)?;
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
                if let Some(file)=c.store(bytes,"jpg"){
                    if opts.screenshots{
                        c.push(json!({"type":"screencast-frame","pageId":self.tab,"timestamp":c.time(),"file":file,"width":width,"height":height}));
                    }
                    if opts.screen{
                        c.push(json!({"type":"screenshot","pageId":self.tab,"timestamp":c.time(),"file":file,"callId":self.id,"phase":phase}));
                    }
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
                if let Some(file)=c.store(aria.into_bytes(),"yml"){
                    c.push(json!({"type":"aria-snapshot","callId":self.id,"phase":phase,"pageId":self.tab,"timestamp":c.time(),"file":file}))
                }
            });
        }
        if opts.dom {
            let main = page.attached(|t| t.native.clone())?;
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
                for mut frame in dom::documents(&tree) {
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
                }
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
                ended: false,
            })
        })
    }

    pub(super) async fn trace_command(&self, tab: &str, p: &Value) -> Result<Value> {
        let context = self.setting_context(tab, p)?;
        let action = text(p, "action")?;
        let chunk = self.wire.state(|s| -> Result<Option<Chunk>> {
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

                let trace = Trace::start(p, s.sequence, viewport, s.engine.family())?;
                s.traces.insert(context.clone(), trace);
                return Ok(None);
            }
            let trace = s
                .traces
                .get_mut(&context)
                .context("start tracing in this context first")?;
            let result = trace.change(p, s.sequence, viewport, s.engine.family())?;
            if action == "tracing-stop" {
                s.traces.remove(&context);
            }
            Ok(result)
        })?;
        let Some(mut chunk) = chunk else {
            return Ok(Value::Null);
        };
        if p["discard"] == true {
            return Ok(Value::Null);
        }
        chunk.close_groups();
        if timeout(
            Duration::from_secs(8),
            chunk.fill_bodies(&self.wire, &context),
        )
        .await
        .is_err()
        {
            chunk.truncated = true
        }
        tokio::task::spawn_blocking(move || chunk.pack()).await?
    }
}

// Browser and API traces share grouping, chunk boundaries, source
// capture and archive format. Only a browser can supply page snapshots.
impl Trace {
    fn start(p: &Value, sequence: u64, viewport: &Value, family: &str) -> Result<Self> {
        let label = || p["title"].as_str().or_else(|| p["name"].as_str());
        let snapshots = &p["snapshots"];
        let options = Options {
            screenshots: p["screenshots"] == true,
            dom: *snapshots == true || snapshots["dom"] == true,
            aria: snapshots["aria"] == true || p["ariaSnapshots"] == true,
            screen: snapshots["screen"] == true || p["screenSnapshots"] == true,
            sources: p["sources"] == true,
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
        let mut c = Chunk::new(title, sequence, viewport, family);
        if let Some(code) = &source {
            c.source(code)
        }

        Ok(Self {
            options,
            owner,
            source,
            title: title.into(),
            chunk: Some(c),
        })
    }
    fn change(
        &mut self,
        p: &Value,
        sequence: u64,
        viewport: &Value,
        family: &str,
    ) -> Result<Option<Chunk>> {
        let action = text(p, "action")?;
        let label = || p["title"].as_str().or_else(|| p["name"].as_str());
        if action == "tracing-start-chunk" {
            let title = label().unwrap_or(&self.title);
            ensure!(title.len() <= 4096, "trace title too long");
            let mut c = Chunk::new(title, sequence, viewport, family);
            if let Some(code) = &self.source {
                c.source(code)
            }
            self.chunk = Some(c);
            return Ok(None);
        }
        if action == "tracing-stop" {
            return Ok(self.chunk.take());
        }
        if action == "tracing-stop-chunk" {
            return self.chunk.take().context("no active trace chunk").map(Some);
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
