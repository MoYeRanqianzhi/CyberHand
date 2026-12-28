//! Record a native browser context independently of the rolling network
//! journal. Capture a response on completion while its renderer is still
//! attached. The wire pump owns protocol IDs and never waits on itself.
use super::super::{
    Browser, HarArchive, HarContent, HarMode, HarOptions, events::Target, route::url_pattern,
    wire::Wire,
};
use super::{Request, Traffic, mime};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::Duration,
};
use uuid::Uuid;

const LIMIT: usize = 48 << 20;
const ROWS: usize = 10000;
const BUSY: usize = 32;

struct Capture {
    context: String,
    // A page-scoped recording includes requests made by its frames
    // and workers. Their target ID can differ from the owning page.
    tab: Option<String>,
    owner: Option<Uuid>,
    kind: String,
    explicit_content: bool,
    product: String,
    since: u64,
    options: HarOptions,
    filter: Option<Regex>,
    pages: Vec<Value>,
    page_started: HashMap<String, std::time::Instant>,
    entries: BTreeMap<u64, Value>,
    // Each interception has a separate identity, even for two requests
    // with identical URLs. Redirects can reuse a single network ID.
    reached: VecDeque<Hit>,
    destination: Option<Value>,
    extra: VecDeque<Supplement>,
    pending: usize,
    stopping: bool,
    bytes: usize,
    error: Option<String>,
}

struct Hit {
    session: String,
    native: String,
    edits: Value,
    bytes: usize,
}

// Chromium emits wire headers independently of the renderer event,
// sometimes before it. Keep each stream in redirect order under the
// originating attachment, only for this recording's lifetime.
struct Supplement {
    session: String,
    native: String,
    response: bool,
    headers: Value,
    bytes: usize,
}

/// An active recording. Dropping the handle discards it, including
/// outstanding response reads. A new recording never sees their replies.
#[must_use]
pub struct HarRecording {
    wire: Wire,
    id: Option<Uuid>,
}

impl Drop for HarRecording {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let effects = self.wire.state(|s| {
            s.hars.remove(id);
            for defaults in s.defaults.values_mut() {
                defaults.routes.forget_har("", id);
            }
            s.targets
                .iter_mut()
                .flat_map(|t| t.routes.forget_har(&t.session, id))
                .collect()
        });
        self.wire.release_all(effects);
    }
}

#[derive(Default)]
pub(crate) struct Recordings {
    captures: HashMap<Uuid, Capture>,
    queue: VecDeque<ReadBody>,
}

pub(crate) struct ReadBody {
    index: u64,
    owners: Vec<Uuid>,
    trace: Option<super::super::trace::Read>,
    pub session: String,
    pub native: String,
    pub post: bool,
}

fn size(text: &str, base64: bool) -> usize {
    if base64 {
        (text.len() / 4 * 3).saturating_sub(
            text.as_bytes()
                .iter()
                .rev()
                .take_while(|&&b| b == b'=')
                .count(),
        )
    } else {
        text.len()
    }
}

fn store(body: &mut Value, text: String, encoded: bool) {
    body["size"] = json!(size(&text, encoded));
    body["text"] = Value::String(text);
    if encoded {
        body["encoding"] = json!("base64");
    }
}

pub(in crate::browser) fn entity(entry: &mut Value, body: &str, base64: bool, mime: &str) {
    entry["request"]["bodySize"] = json!(size(body, base64));
    let mut post = json!({"mimeType":mime,"text":body});
    if base64 {
        post["encoding"] = json!("base64");
    }
    if !base64
        && mime
            .split(';')
            .next()
            .is_some_and(|v| v.eq_ignore_ascii_case("application/x-www-form-urlencoded"))
    {
        post["params"] = json!(
            url::form_urlencoded::parse(body.as_bytes())
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect::<Vec<_>>()
        );
    }
    entry["request"]["postData"] = post;
}

impl Capture {
    fn supplement(&mut self, t: &Target, native: &str, response: bool, headers: &Value) {
        if !self.accepts(t) || !headers.is_object() {
            return;
        }
        let bytes = headers.to_string().len() + native.len() + t.session.len();
        if self.extra.len() >= 2048
            && let Some(item) = self.extra.pop_front()
        {
            self.bytes -= item.bytes;
        }
        if self.reserve(bytes) {
            self.extra.push_back(Supplement {
                session: t.session.clone(),
                native: native.into(),
                response,
                headers: headers.clone(),
                bytes,
            });
        }
    }

    fn with_headers(&mut self, r: &Request) -> Option<Request> {
        if r.end == 0 || self.extra.is_empty() {
            return None;
        }
        let mut updated = None;
        for (response, field) in [(false, "requestHeaders"), (true, "responseHeaders")] {
            if let Some(i) = self.extra.iter().position(|h| {
                h.response == response && h.session == r.session && h.native == r.native
            }) {
                let item = self.extra.remove(i).unwrap();
                self.bytes -= item.bytes;
                if item.headers.as_object().is_some_and(|v| !v.is_empty()) {
                    updated.get_or_insert_with(|| r.clone()).data[field] = item.headers;
                }
            }
        }
        updated
    }

    fn accepts(&self, t: &Target) -> bool {
        !self.stopping && self.error.is_none() && self.context == t.info.context
    }

    fn page(&mut self, tab: &str, title: &str, at: &Value) {
        if self.options.mode == HarMode::Minimal || self.tab.as_deref().is_some_and(|id| id != tab)
        {
            return;
        }
        let title = &title[..title.floor_char_boundary(title.len().min(4096))];
        if self.page_started.contains_key(tab) {
            return;
        }
        if self.pages.len() >= ROWS {
            self.error = Some("HAR has too many pages".into());
            return;
        }
        self.page_started
            .insert(tab.to_owned(), std::time::Instant::now());
        self.pages
            .push(json!({"id":tab,"title":title,"startedDateTime":at,
            "pageTimings":{"onContentLoad":-1,"onLoad":-1}}));
    }

    fn reserve(&mut self, bytes: usize) -> bool {
        self.bytes += bytes;
        if self.bytes > LIMIT {
            self.error = Some("archive exceeds 48 MiB. Filter URLs or omit content".into());
            return false;
        }
        true
    }

    fn entry(&mut self, r: &Request, t: &Target, page: &str) -> Result<bool> {
        if !self.accepts(t)
            || r.start <= self.since
            || self.tab.as_deref().is_some_and(|id| id != page)
        {
            return Ok(false);
        }
        let mut updated = self.with_headers(r);
        if self.kind == "update" {
            // Either Fetch or Network may announce the request first.
            // The first response (or failure) follows the route decision.
            // Pair the streams in hop order and retain the decision until
            // the last event, including a redirect's implicit completion.
            if r.response == 0 && r.end == 0 {
                return Ok(false);
            }
            if let Some(pos) = self
                .reached
                .iter()
                .position(|hit| hit.session == r.session && hit.native == r.native)
            {
                let edits = &self.reached[pos].edits;
                if edits.is_object() {
                    let data = &mut updated.get_or_insert_with(|| r.clone()).data;
                    for key in ["url", "method"] {
                        if let Some(value) = edits.get(key) {
                            data[key] = value.clone()
                        }
                    }
                    if let Some(pairs) = edits["headers"].as_array() {
                        data["requestHeaders"] = json!({});
                        for pair in pairs {
                            data["requestHeaders"][pair["name"].as_str().unwrap()] =
                                pair["value"].clone();
                        }
                    }
                    if let Some(body) = edits.get("postData") {
                        data["requestBodyBase64"] = body.clone();
                        data["requestBody"] = Value::Null;
                    }
                }
                if r.end != 0 {
                    self.bytes -= self.reached.remove(pos).unwrap().bytes;
                }
            } else if !r.data["redirectedFrom"]
                .as_u64()
                .is_some_and(|prior| self.entries.contains_key(&prior))
            {
                return Ok(false);
            }
        }
        let r = updated.as_ref().unwrap_or(r);
        let url = r.data["url"].as_str().unwrap_or_default();
        if url
            .split(['?', '#'])
            .next()
            .is_some_and(|v| v.ends_with("/favicon.ico"))
            || self.kind != "update" && self.filter.as_ref().is_some_and(|re| !re.is_match(url))
        {
            return Ok(false);
        }
        let Some(mut row) = super::har_metadata(&r.data)? else {
            return Ok(false);
        };
        if self.options.content != HarContent::Omit {
            let mime = mime(&r.data["requestHeaders"]);
            if let Some(data) = r.data["requestBodyBase64"].as_str() {
                entity(&mut row, data, true, mime);
            } else if let Some(data) = r.data["requestBody"].as_str() {
                entity(&mut row, data, false, mime);
            }
        }
        if !page.is_empty() {
            self.page(
                page,
                if page == t.info.id { &t.info.title } else { "" },
                &row["startedDateTime"],
            );
            row["pageref"] = json!(page);
        }
        let was = self.entries.remove(&r.index);
        if let Some(old) = was {
            self.bytes -= old.to_string().len();
        }
        ensure!(self.entries.len() < ROWS, "archive has too many requests");
        // A fulfilled response already has its entire payload. A page
        // may close after commit and before a loadingFinished event.
        // A real transfer is readable only when the network reports EOF.
        let read = (r.end > 0 || r.synthetic.is_some())
            && r.response > 0
            && self.options.content != HarContent::Omit
            && r.data["failure"].is_null()
            && r.data["redirectedTo"].is_null()
            && r.data["status"].as_u64().is_some_and(|v| {
                v >= 200
                    && v != 204
                    && v != 205
                    && v != 304
                    && !(300..=303).contains(&v)
                    && v != 307
                    && v != 308
            })
            && r.data["method"] != "HEAD";
        if read && let Some(body) = &r.synthetic {
            store(&mut row["response"]["content"], body.to_string(), true)
        }
        if !self.reserve(row.to_string().len()) {
            return Ok(false);
        }
        self.entries.insert(r.index, row);
        Ok(read && r.synthetic.is_none())
    }
}

impl Recordings {
    // Channel peers report which request hit a route before sending
    // the actual continuation. Associate its final overrides with that
    // hop while the renderer is still paused.
    pub fn continued(&mut self, session: &str, network: &Value, args: &Value) {
        let Some(native) = network.as_str() else {
            return;
        };
        if !self.active()
            || !["url", "headers", "postData", "method"]
                .iter()
                .any(|k| args.get(k).is_some())
        {
            return;
        }
        let size = args.to_string().len();
        for c in self.captures.values_mut() {
            if let Some(index) = c
                .reached
                .iter()
                .position(|h| h.session == session && h.native == native && h.edits.is_null())
                && c.reserve(size)
            {
                let hit = &mut c.reached[index];
                hit.bytes += size;
                hit.edits = args.clone();
            }
        }
    }

    pub fn reached(&mut self, id: Uuid, session: &str, native: String, edits: Value) {
        let Some(c) = self.captures.get_mut(&id) else {
            return;
        };
        if c.stopping || c.error.is_some() {
            return;
        }
        if c.reached.len() >= ROWS {
            c.error = Some("too many outstanding HAR interceptions".into());
            return;
        }
        let bytes = session.len() + native.len() + edits.to_string().len();
        if c.reserve(bytes) {
            c.reached.push_back(Hit {
                session: session.into(),
                native,
                edits,
                bytes,
            });
        }
    }

    pub fn active(&self) -> bool {
        !self.captures.is_empty()
    }

    fn remove(&mut self, id: Uuid) {
        self.captures.remove(&id);
        self.queue.retain_mut(|item| {
            item.owners.retain(|v| *v != id);
            !item.owners.is_empty() || item.trace.as_ref().is_some_and(|t| t.active())
        });
    }

    pub fn release(&mut self, run: Option<Uuid>) {
        self.captures
            .retain(|_, c| c.owner.is_none_or(|id| run.is_some_and(|r| id != r)));
        self.queue.retain(|item| {
            item.trace.as_ref().is_some_and(|t| t.active())
                || item.owners.iter().any(|id| self.captures.contains_key(id))
        });
    }

    pub fn forget(&mut self, context: &str) {
        self.captures.retain(|_, c| c.context != context);
        self.queue.retain(|item| {
            item.trace.as_ref().is_some_and(|t| t.active())
                || item.owners.iter().any(|id| self.captures.contains_key(id))
        });
    }

    pub fn opened(&mut self, t: &Target) {
        if t.info.kind != "page" || t.storage_document || !self.active() {
            return;
        }
        let now = json!(
            time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        );
        for c in self.captures.values_mut().filter(|c| c.accepts(t)) {
            c.page(&t.info.id, &t.info.title, &now);
        }
    }

    pub fn hidden(&mut self, tab: &str) {
        for c in self.captures.values_mut() {
            c.page_started.remove(tab);
            c.pages.retain(|p| p["id"] != tab);
        }
    }

    pub fn lifecycle(&mut self, t: &Target, event: &Value) {
        let key = match event.as_str() {
            Some("DOMContentLoaded") => "onContentLoad",
            Some("load") => "onLoad",
            _ => return,
        };
        for c in self.captures.values_mut().filter(|c| c.accepts(t)) {
            if let Some(start) = c.page_started.get(&t.info.id)
                && let Some(row) = c.pages.iter_mut().find(|p| p["id"] == t.info.id)
            {
                row["pageTimings"][key] = json!(start.elapsed().as_secs_f64() * 1000.);
            }
        }
    }

    pub fn title(&mut self, tab: &str, title: &str) {
        for c in self.captures.values_mut() {
            if let Some(row) = c.pages.iter_mut().find(|v| v["id"] == tab) {
                row["title"] = json!(&title[..title.floor_char_boundary(title.len().min(4096))]);
            }
        }
    }

    pub fn event(
        &mut self,
        traffic: &Traffic,
        t: &Target,
        owner: Option<&str>,
        sequence: u64,
        method: &str,
        p: &Value,
    ) {
        if matches!(
            method,
            "Network.requestWillBeSentExtraInfo" | "Network.responseReceivedExtraInfo"
        ) {
            if let Some(native) = p["requestId"].as_str() {
                for c in self
                    .captures
                    .values_mut()
                    .filter(|c| c.tab.as_deref().is_none_or(|id| Some(id) == owner))
                {
                    c.supplement(
                        t,
                        native,
                        method == "Network.responseReceivedExtraInfo",
                        &p["headers"],
                    );
                }
            }
            return;
        }
        if !matches!(
            method,
            "Network.requestWillBeSent"
                | "Network.responseReceived"
                | "Network.loadingFinished"
                | "Network.loadingFailed"
        ) {
            return;
        }
        let Some(native) = p["requestId"].as_str() else {
            return;
        };
        // A redirect may finish a previous row while announcing a new
        // request under the same native identifier.
        let mut hops = traffic
            .requests
            .iter()
            .rev()
            .filter(|r| r.session == t.session && r.native == native);
        let last = hops.next();
        let previous = if p.get("redirectResponse").is_some() {
            hops.next()
        } else {
            None
        };
        for r in previous.into_iter().chain(last) {
            if r.start != sequence && r.end != sequence && r.response != sequence {
                continue;
            }
            let mut responses = Vec::new();
            let mut posts = Vec::new();
            let page = owner.unwrap_or_default();
            for (&id, c) in &mut self.captures {
                match c.entry(r, t, page) {
                    Ok(true) => responses.push(id),
                    Err(error) => c.error = Some(error.to_string()),
                    _ => {}
                }
                if r.end > 0
                    && r.data["hasPostData"] == true
                    && c.entries
                        .get(&r.index)
                        .is_some_and(|entry| entry["request"]["postData"].is_null())
                    && c.options.content != HarContent::Omit
                    && c.accepts(t)
                {
                    posts.push(id);
                }
            }
            for (post, owners) in [(false, responses), (true, posts)] {
                if owners.is_empty() {
                    continue;
                }
                for id in &owners {
                    self.captures.get_mut(id).unwrap().pending += 1;
                }
                self.queue.push_back(ReadBody {
                    owners,
                    trace: None,
                    index: r.index,
                    session: t.session.clone(),
                    native: native.into(),
                    post,
                });
            }
        }
    }

    // The network journal has already allocated the unique request
    // number. Share the queued renderer read if a HAR covers this hop.
    pub(super) fn trace(&mut self, r: &Request, trace: super::super::trace::Read) {
        if let Some(read) = self
            .queue
            .iter_mut()
            .rev()
            .take_while(|read| read.index == r.index)
            .find(|read| !read.post)
        {
            read.trace = Some(trace);
        } else {
            self.queue.push_back(ReadBody {
                owners: Vec::new(),
                trace: Some(trace),
                index: r.index,
                session: r.session.clone(),
                native: r.native.clone(),
                post: false,
            });
        }
    }

    pub fn next(&mut self, pending: usize) -> Option<ReadBody> {
        if pending >= BUSY {
            return None;
        }
        while let Some(read) = self.queue.pop_front() {
            if !read.owners.is_empty() || read.trace.as_ref().is_some_and(|t| t.active()) {
                return Some(read);
            }
        }
        None
    }

    pub fn detached(&mut self, sessions: &[String]) {
        for c in self.captures.values_mut() {
            c.reached.retain(|hit| {
                if sessions.contains(&hit.session) {
                    c.bytes -= hit.bytes;
                    return false;
                }
                true
            });
            c.extra.retain(|item| {
                if !sessions.contains(&item.session) {
                    return true;
                }
                c.bytes -= item.bytes;
                false
            });
        }
        let mut queued = std::mem::take(&mut self.queue);
        for read in queued.drain(..) {
            if sessions.contains(&read.session) {
                self.complete(read, &Value::Null)
            } else {
                self.queue.push_back(read)
            }
        }
    }

    pub fn complete(&mut self, read: ReadBody, data: &Value) {
        if let Some(trace) = read.trace {
            trace.complete(&data["result"])
        }
        for id in read.owners {
            let Some(c) = self.captures.get_mut(&id) else {
                continue;
            };
            c.pending -= 1;
            if c.error.is_some() {
                continue;
            }
            let result = &data["result"];
            let body = result[if read.post { "postData" } else { "body" }].as_str();
            if !c.reserve(body.map_or(0, str::len) + 128) {
                continue;
            }
            let Some(row) = c.entries.get_mut(&read.index) else {
                continue;
            };
            if read.post {
                if let Some(body) = body {
                    let mime = row["request"]["headers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|pair| {
                            pair["name"]
                                .as_str()
                                .is_some_and(|n| n.eq_ignore_ascii_case("content-type"))
                        })
                        .and_then(|h| h["value"].as_str())
                        .unwrap_or("application/octet-stream")
                        .to_owned();
                    entity(row, body, false, &mime)
                } else {
                    row["request"]["_error"] = json!("request body unavailable");
                }
            } else if let Some(body) = body {
                store(
                    &mut row["response"]["content"],
                    body.into(),
                    result["base64Encoded"] == true,
                );
            } else {
                row["response"]["content"]["_error"] = json!("response body unavailable");
            }
        }
    }
}

pub(in crate::browser) fn zipped(p: &Value) -> bool {
    p["filename"]
        .as_str()
        .or_else(|| p["path"].as_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".zip"))
}

pub(in crate::browser) fn options(p: &Value) -> Result<HarOptions> {
    let mut options: HarOptions =
        serde_json::from_value(p.clone()).context("invalid HAR options")?;
    if p["omitContent"] == true {
        options.content = HarContent::Omit;
    } else if p.get("content").is_none() && zipped(p) {
        options.content = HarContent::Attach
    }
    if p.get("resourcesDir").is_some() {
        ensure!(
            !zipped(p),
            "resourcesDir option is not compatible with a .zip har file"
        );
        ensure!(
            options.content == HarContent::Attach,
            "resourcesDir requires content attach"
        );
    }
    Ok(options)
}

fn late_filter(p: &Value) -> Result<Option<Regex>> {
    p["filter"]
        .as_str()
        .map(|s| regex::RegexBuilder::new(s).size_limit(1 << 20).build())
        .transpose()
        .map_err(Into::into)
}

impl Browser {
    /// Begin recording the named context, or the default browser
    /// context. A named context does not need an existing page.
    pub fn start_har(&self, context: Option<&str>, options: HarOptions) -> Result<HarRecording> {
        let id = self.setting_context("", &json!({"context":context.unwrap_or("")}))?;
        let id = self.register_har(id, options, None, "manual", true, None)?;
        Ok(HarRecording {
            wire: self.wire.clone(),
            id: Some(id),
        })
    }

    fn register_har(
        &self,
        context: String,
        options: HarOptions,
        owner: Option<Uuid>,
        kind: &str,
        explicit_content: bool,
        tab: Option<String>,
    ) -> Result<Uuid> {
        let filter = options
            .url_filter
            .as_ref()
            .map(|f| url_pattern(&json!(f)))
            .transpose()?;
        ensure!(
            matches!(kind, "manual" | "context" | "update" | "channel"),
            "unknown recording kind"
        );
        let id = Uuid::new_v4();
        self.wire.state(|s| {
            ensure!(s.hars.captures.len() < 16, "too many HAR recordings");
            ensure!(
                matches!(kind, "update" | "channel")
                    || !s
                        .hars
                        .captures
                        .values()
                        .any(|c| c.context == context && c.kind == kind),
                "archive already recording in this context"
            );
            s.hars.captures.insert(
                id,
                Capture {
                    context,
                    tab,
                    kind: kind.into(),
                    explicit_content,
                    product: self.product.clone(),
                    page_started: HashMap::new(),
                    owner,
                    options,
                    filter,
                    since: s.sequence,
                    pages: vec![],
                    entries: Default::default(),
                    reached: Default::default(),
                    destination: None,
                    extra: VecDeque::new(),
                    bytes: 0,
                    stopping: false,
                    pending: 0,
                    error: None,
                },
            );
            let c = s.hars.captures.get_mut(&id).unwrap();
            let now = json!(
                time::OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default()
            );
            for t in s
                .targets
                .iter()
                .filter(|t| !t.storage_document && t.info.kind == "page")
            {
                if c.accepts(t) {
                    c.page(&t.info.id, &t.info.title, &now);
                }
            }
            Ok(id)
        })
    }

    pub(in super::super) async fn har_command(&self, tab: &str, p: &Value) -> Result<Value> {
        let owner = if p.get("_script").is_some() {
            Some(super::super::callbacks::run_id(p)?)
        } else {
            None
        };
        if p["action"] == "har-start" {
            let context = self.setting_context(tab, p)?;
            let kind = p["recordingKind"].as_str().unwrap_or("manual");
            let id = self.register_har(
                context,
                options(p)?,
                owner,
                kind,
                p.get("content").is_some(),
                None,
            )?;
            if kind == "update" {
                // If protocol installation fails or the future is dropped,
                // retire the partially installed rule and its capture.
                let mut installing = HarRecording {
                    wire: self.wire.clone(),
                    id: Some(id),
                };
                let owner = owner.context("HAR update requires a running script")?;
                let path = p["path"].as_str().context("missing HAR path")?;
                let dest = json!({"path":path,"original":p["_harOriginal"]});
                self.wire.state(|s| -> Result<()> {
                    s.hars
                        .captures
                        .get_mut(&id)
                        .context("recording no longer active")?
                        .destination = Some(dest);
                    Ok(())
                })?;
                let rule = json!({"_script":owner.to_string(),"identifier":id.to_string(),
                    "action":"record-har-route","contextWide":p["contextWide"],"context":p["context"],"handler":p["handler"],
                    "pattern":p.get("urlFilter").cloned().unwrap_or_else(||json!("**/*"))});
                let rule = self.routing(tab, "route", &rule).await?;
                installing.id = None;
                return Ok(json!({"identifier":id.to_string(),"route":rule["id"]}));
            }
            return Ok(json!({"identifier":id.to_string()}));
        }
        let filter = late_filter(p)?;
        let id = if let Some(token) = p.get("identifier") {
            let id = Uuid::parse_str(token.as_str().context("expected HAR identifier")?)?;
            // A disposable can outlive its last tab. Bind it to the
            // original native context and script even with no selection.
            let context = if let Some(name) = p["context"].as_str().filter(|s| !s.is_empty()) {
                Some(self.contexts.get(name).context("unknown browser context")?)
            } else {
                None
            };
            self.wire.state(|s| -> Result<_> {
                let c = s
                    .hars
                    .captures
                    .get(&id)
                    .context("recording no longer active")?;
                ensure!(
                    c.owner == owner && context.is_none_or(|ctx| ctx == &c.context),
                    "recording belongs to another run or context"
                );
                if let Some(dest) = &c.destination {
                    ensure!(
                        p["recordingKind"] == "update"
                            && p["path"] == dest["path"]
                            && p["_harOriginal"] == dest["original"],
                        "HAR destination changed during recording"
                    );
                } else {
                    ensure!(
                        p["recordingKind"] != "update",
                        "expected an update recording"
                    );
                }
                Ok(id)
            })?
        } else {
            let context = self.setting_context(tab, p)?;
            self.wire
                .state(|s| {
                    s.hars.captures.iter().find_map(|(&id, c)| {
                        (c.context == context && c.kind == "manual" && c.owner == owner)
                            .then_some(id)
                    })
                })
                .context("start an archive first")?
        };
        let custom = if p.get("content").is_some()
            || p["omitContent"] == true
            || p.get("resourcesDir").is_some()
            || (owner.is_none()
                && zipped(p)
                && self.wire.state(|s| {
                    s.hars
                        .captures
                        .get(&id)
                        .is_some_and(|c| !c.explicit_content)
                })) {
            Some(options(p)?.content)
        } else {
            None
        };
        // Query titles only for this context. A blocked tab cannot
        // prevent another live tab from contributing to the recording.
        let tabs = self.wire.state(|s| {
            let Some(c) = s.hars.captures.get(&id) else {
                return vec![];
            };
            s.targets
                .iter()
                .filter(|t| {
                    t.info.context == c.context
                        && t.info.kind == "page"
                        && !t.storage_document
                        && t.dialog.is_none()
                        && t.ready
                })
                .map(|t| t.info.id.clone())
                .collect::<Vec<_>>()
        });
        let titles = tabs
            .iter()
            .filter_map(|id| self.page(Some(id)).ok())
            .map(|page| async move {
                let _ = page.title().await;
            });
        let _ = tokio::time::timeout(
            Duration::from_millis(300),
            futures_util::future::join_all(titles),
        )
        .await;
        let capture = HarRecording {
            wire: self.wire.clone(),
            id: Some(id),
        };
        let archive = capture.finish(filter, custom).await?;
        let zip = zipped(p);
        let mut result = tokio::task::spawn_blocking(move || archive.result(zip)).await??;
        if p["recordingKind"] == "update"
            && p.get("identifier").is_some()
            && p["_harOriginal"].is_string()
        {
            result["_harOriginal"] = p["_harOriginal"].clone();
        }
        Ok(result)
    }
}

impl Browser {
    // A channel owns the handle, not a destination. Several peers may
    // record a published context without receiving each other's IDs.
    pub(in crate::browser) fn channel_har(
        &self,
        name: &str,
        tab: Option<String>,
        options: HarOptions,
        run: Uuid,
        routed: bool,
    ) -> Result<(Uuid, HarRecording)> {
        let context = self.context_id(Some(name))?;
        let id = self.register_har(
            context,
            options,
            Some(run),
            if routed { "update" } else { "channel" },
            true,
            tab,
        )?;
        Ok((
            id,
            HarRecording {
                wire: self.wire.clone(),
                id: Some(id),
            },
        ))
    }
}

impl HarRecording {
    // The client reports acceptance of a route before continuing it.
    // An intercepted network ID can still be reserved at this point.
    pub(in crate::browser) fn record_request(&self, index: u64) -> Result<()> {
        let id = self.id.context("recording closed")?;
        self.wire.state(|s| {
            let capture = s.hars.captures.get(&id).context("recording closed")?;
            ensure!(capture.kind == "update", "expected a route recording");
            let (session, native) = s
                .traffic
                .requests
                .iter()
                .find(|r| r.index == index)
                .map(|r| (r.session.clone(), r.native.clone()))
                .or_else(|| {
                    s.traffic
                        .reserved
                        .iter()
                        .find(|r| r.2 == index)
                        .map(|r| (r.0.clone(), r.1.clone()))
                })
                .context("request expired")?;
            ensure!(
                s.find(&session)
                    .is_some_and(|t| t.info.context == capture.context)
                    && capture
                        .tab
                        .as_ref()
                        .is_none_or(|tab| s.page_owner(&session).as_ref() == Some(tab)),
                "request is outside this recording"
            );
            s.hars.reached(id, &session, native, Value::Null);
            Ok(())
        })
    }

    /// Finish outstanding response reads and return the recorded data.
    /// No request is issued to the original HTTP server during export.
    pub async fn stop(self) -> Result<HarArchive> {
        self.finish(None, None).await
    }

    async fn finish(
        self,
        filter: Option<Regex>,
        content: Option<HarContent>,
    ) -> Result<HarArchive> {
        let id = self.id.expect("active HAR handle");
        self.wire.state(|s| -> Result<()> {
            let c = s
                .hars
                .captures
                .get_mut(&id)
                .context("recording no longer active")?;
            ensure!(!c.stopping, "recording is stopping");
            c.stopping = true;
            Ok(())
        })?;
        tokio::time::timeout(
            Duration::from_secs(8),
            self.wire.wait(|s| {
                s.hars
                    .captures
                    .get(&id)
                    .is_none_or(|c| c.pending == 0 || c.error.is_some())
                    .then_some(())
            }),
        )
        .await
        .context("timed out collecting response bodies")??;
        let (engine, c) = self
            .wire
            .state(|s| (s.engine.family(), s.hars.captures.remove(&id)));
        let c = c.context("recording no longer active")?;
        if let Some(error) = c.error {
            bail!("{error}")
        }
        tokio::task::spawn_blocking(move || {
            let content = if c.options.content == HarContent::Omit {
                HarContent::Omit
            } else {
                content.unwrap_or(c.options.content)
            };
            let mut archive = HarArchive::new(engine, &c.product, c.options.mode, c.pages);
            for entry in c.entries.into_values() {
                if filter
                    .as_ref()
                    .is_none_or(|re| re.is_match(entry["request"]["url"].as_str().unwrap_or("")))
                {
                    archive.add(entry, c.options.mode, content)?;
                }
            }
            Ok(archive)
        })
        .await?
    }
}
