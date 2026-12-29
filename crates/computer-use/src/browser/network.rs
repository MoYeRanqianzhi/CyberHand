//! Keep browser metadata in a bounded journal. Network bytes stay in the
//! browser. Synthetic responses are retained here because the browser's
//! durable store only sees real transfers. A request number never points
//! at a different request after navigation, clearing or eviction.
pub(super) mod har;
mod idle;

use super::{
    Page,
    actions::text,
    events::{State, Target},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Traffic {
    activity: idle::Activity,
    requests: VecDeque<Request>,
    // Chromium can pause Fetch before Network announces the request.
    // The paused request's native ID is scoped to its attachment.
    early: VecDeque<EarlyBody>,
    // A channel route can publish a Request before the Network event.
    // Reserve its index until the matching native request arrives.
    reserved: VecDeque<(String, String, u64)>,
    // Chromium reuses a network ID on redirects. The two ordered
    // header streams can arrive before the matching response. Only
    // hops marked hasExtraInfo may consume a pair from these queues.
    pending_headers: VecDeque<WireHeaders>,
    header_bytes: usize,
    entries: VecDeque<Entry>,
    next: u64,
    bytes: usize,
    entry_bytes: usize,
}

#[derive(Clone)]
struct WireHeaders {
    session: String,
    native: String,
    response: bool,
    fields: Value,
    text_size: Option<usize>,
    bytes: usize,
}

struct EarlyBody {
    session: String,
    native: String,
    content: std::sync::Arc<str>,
}

#[derive(Clone)]
struct Request {
    index: u64,
    cleared: bool,
    session: String,
    native: String,
    start: u64,
    response: u64,
    end: u64,
    data: Value,
    synthetic: Option<std::sync::Arc<str>>,
    body_bytes: u64,
    expects_headers: bool,
    // Keep wire-only fields out of the normal event stream and the
    // synchronous headers() snapshot. Explicit reads and HAR opt in.
    raw: [Option<WireHeaders>; 2],
    bytes: usize,
}

impl Request {
    fn weight(&self) -> usize {
        self.data.to_string().len()
            + self.synthetic.as_deref().map_or(0, str::len)
            + self.raw.iter().flatten().map(|h| h.bytes).sum::<usize>()
    }

    fn full_headers(&self, data: &mut Value) {
        if let Some(request) = &self.raw[0] {
            data["requestHeaders"] = request.fields.clone()
        }
        if let Some(response) = &self.raw[1] {
            data["responseHeaders"] = response.fields.clone();
            if let Some(n) = response.text_size {
                data["responseHeadersSize"] = json!(n)
            }
        }
    }

    // Archive views can carry fields omitted by normal page events.
    // Borrow the journal when the engine already supplied every field.
    fn archive_data(&self) -> std::borrow::Cow<'_, Value> {
        let mut row = std::borrow::Cow::Borrowed(&self.data);
        if self.raw.iter().any(Option::is_some) {
            self.full_headers(row.to_mut());
        }
        row
    }

    fn summary(&self) -> Value {
        let r = &self.data;
        json!({"index":self.index,"url":r["url"],"method":r["method"],"resourceType":r["resourceType"],
            "status":r["status"],"statusText":r["statusText"],"failure":r["failure"],"finished":self.end>0,
            "mime":r["mime"],"bytes":r["bytes"],"time":r["time"]})
    }

    fn response(&mut self, r: &Value, sequence: u64) {
        self.response = sequence;
        if r["requestHeaders"]
            .as_object()
            .is_some_and(|h| !h.is_empty())
        {
            self.data["requestHeaders"] = r["requestHeaders"].clone();
        }
        for (key, field) in [
            ("status", "status"),
            ("statusText", "statusText"),
            ("responseHeaders", "headers"),
            ("mime", "mimeType"),
            ("protocol", "protocol"),
            ("fromDiskCache", "fromDiskCache"),
            ("fromServiceWorker", "fromServiceWorker"),
            ("address", "remoteIPAddress"),
            ("port", "remotePort"),
            ("timing", "timing"),
            ("securityDetails", "securityDetails"),
        ] {
            if let Some(v) = r.get(field) {
                self.data[key] = v.clone();
            }
        }
    }
}

struct Entry {
    // Only public data is copied to journals, CLI receipts and traces.
    // The protocol arguments share this entry's eviction budget.
    arguments: Option<(i64, Value)>,
    session: String,
    kind: &'static str,
    sequence: u64,
    data: Value,
    bytes: usize,
}

impl State {
    // The sequence comes only from the already authorized native journal.
    // Never accept object identifiers or a sequence supplied by a script.
    pub(super) fn console_handles(&mut self, run: uuid::Uuid, data: &Value) -> Option<Vec<Value>> {
        let seq = data["sequence"].as_u64()?;
        let entry = self
            .traffic
            .entries
            .iter()
            .rev()
            .find(|e| e.sequence == seq)?;
        let (world, values) = entry.arguments.as_ref()?;
        let target = self
            .targets
            .iter_mut()
            .find(|t| t.session == entry.session)?;
        let frame = target.worlds.iter().find(|(_, id)| *id == world)?.0;
        let frame = (!frame.is_empty() && (target.info.kind != "page" || frame != &target.native))
            .then_some(frame.as_str());
        Some(
            target
                .handles
                .console(run, *world, frame, values.as_array()?),
        )
    }
}

pub(super) fn level(kind: &str) -> u8 {
    match kind {
        "debug" | "trace" => 0,
        "warning" | "warn" => 2,
        "error" | "assert" | "exception" => 3,
        _ => 1,
    }
}

fn console(p: &Value, exception: bool) -> Value {
    if exception {
        let e = &p["exceptionDetails"];
        let message = e["exception"]["description"]
            .as_str()
            .or_else(|| e["text"].as_str())
            .unwrap_or("Exception");
        return json!({"type":"error","text":message,"url":e["url"],"lineNumber":e["lineNumber"],"columnNumber":e["columnNumber"],"timestamp":p["timestamp"],"exception":true});
    }
    let args = p["args"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            item.get("value")
                .or_else(|| item.get("unserializableValue"))
                .or_else(|| item.get("description"))
                .unwrap_or(&item["type"])
                .clone()
        })
        .collect::<Vec<_>>();
    let message = args
        .iter()
        .map(|arg| {
            arg.as_str()
                .map(String::from)
                .unwrap_or_else(|| arg.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ");
    let location = &p["stackTrace"]["callFrames"][0];
    json!({"type":p["type"],"text":message,"args":args,"url":location["url"],"lineNumber":location["lineNumber"],
        "columnNumber":location["columnNumber"],"timestamp":p["timestamp"]})
}

// Chromium's text field can be a Latin-1 view of binary bytes. The
// encoded entries preserve each segment. A file-backed entry may omit
// its contents, in which case a partial concatenation would be misleading.
pub(super) fn post_bytes(input: &Value) -> Option<String> {
    if let Some(raw) = input["postDataBase64"].as_str() {
        return Some(raw.to_owned());
    }
    let entries = input["postDataEntries"].as_array()?;
    if entries.is_empty() {
        return None;
    }
    let mut bytes = Vec::new();
    for entry in entries {
        STANDARD
            .decode_vec(entry["bytes"].as_str()?, &mut bytes)
            .ok()?;
    }
    (input["postData"].as_str().map(str::as_bytes) != Some(&bytes)).then(|| STANDARD.encode(bytes))
}

impl Traffic {
    // Journal events can omit large POST bodies. Expand only a native
    // index retained in this browser, never a number supplied by a peer.
    pub(super) fn record_data(&self, index: u64) -> Option<Value> {
        self.requests
            .iter()
            .rev()
            .find(|r| r.index == index)
            .map(|r| r.data.clone())
    }

    pub(super) fn intercepted(&mut self, session: &str, paused: &Value) -> Value {
        let native = paused["networkId"].as_str().filter(|v| !v.is_empty());
        if let Some(id) = native
            && let Some(row) =
                self.requests.iter().rev().find(|r| {
                    r.session == session && r.native == id && r.response == 0 && r.end == 0
                })
        {
            return row.data.clone();
        }
        let index = if let Some((_, _, index)) = self
            .reserved
            .iter()
            .find(|(sid, id, _)| sid == session && native == Some(id.as_str()))
        {
            *index
        } else {
            self.next += 1;
            if let Some(id) = native {
                if self.reserved.len() >= 512 {
                    self.reserved.pop_front();
                }
                self.reserved
                    .push_back((session.to_owned(), id.to_owned(), self.next));
            }
            self.next
        };
        let req = &paused["request"];
        json!({"index":index,"url":req["url"],"method":req["method"],"requestHeaders":req["headers"],
            "resourceType":paused["resourceType"],"frameId":paused["frameId"],
            "requestBody":req["postData"],"requestBodyBase64":post_bytes(req)})
    }

    pub fn synthetic(&mut self, session: &str, network: &Value, body: &Value) {
        let (Some(native), Some(data)) = (network.as_str(), body.as_str()) else {
            return;
        };
        if native.is_empty() || data.len() > 24 << 20 {
            return;
        }
        if let Some(row) =
            self.requests.iter_mut().rev().find(|r| {
                r.session == session && r.native == native && r.end == 0 && r.response == 0
            })
        {
            self.bytes -= row.bytes;
            row.synthetic = Some(data.into());
            row.bytes = row.weight();
            self.bytes += row.bytes;
        } else {
            // Never match by URL. Parallel requests for the same path
            // can be served different bytes, including in sibling tabs.
            self.early_body(session, native);
            self.bytes += data.len();
            self.early.push_back(EarlyBody {
                session: session.into(),
                native: native.into(),
                content: data.into(),
            });
            if self.early.len() > 256 {
                self.bytes -= self.early.pop_front().unwrap().content.len();
            }
        }
        self.trim();
    }

    fn early_body(&mut self, session: &str, native: &str) -> Option<std::sync::Arc<str>> {
        let index = self
            .early
            .iter()
            .position(|entry| entry.session == session && entry.native == native)?;
        let entry = self.early.remove(index)?;
        self.bytes -= entry.content.len();
        Some(entry.content)
    }

    // A redirect delivers the previous response, completion and the next
    // request in a single wire event. Consumers see three ordered records.
    pub(super) fn notices(
        &self,
        session: &str,
        sequence: u64,
        method: &str,
        p: &Value,
    ) -> Vec<(&'static str, Value)> {
        if let Some(entry) = self.entries.back().filter(|e| e.sequence == sequence) {
            let name = if entry.kind == "websocket" {
                match entry.data["event"].as_str() {
                    Some("Created") => "websocket",
                    // Only complete text and binary data are application
                    // messages. The Close frame has its own event below.
                    Some("FrameSent") if matches!(entry.data["opcode"].as_u64(), Some(1 | 2)) => {
                        "framesent"
                    }
                    Some("FrameReceived")
                        if matches!(entry.data["opcode"].as_u64(), Some(1 | 2)) =>
                    {
                        "framereceived"
                    }
                    Some("FrameError") => "socketerror",
                    Some("Closed") => "socketclosed",
                    _ => return vec![],
                }
            } else if entry.data["exception"] == true {
                "pageerror"
            } else {
                "console"
            };
            return vec![(name, entry.data.clone())];
        }
        if !matches!(
            method,
            "Network.requestWillBeSent"
                | "Network.responseReceived"
                | "Network.loadingFinished"
                | "Network.loadingFailed"
        ) {
            return vec![];
        }
        let mut events = Vec::new();
        for row in self
            .requests
            .iter()
            .rev()
            .filter(|r| r.session == session && p["requestId"] == r.native)
            .take(2)
        {
            if row.start == sequence {
                events.push(("request", row.data.clone()))
            }
            if row.end == sequence {
                events.push((
                    if row.data["failure"].is_string() {
                        "requestfailed"
                    } else {
                        "requestfinished"
                    },
                    row.data.clone(),
                ));
            }
            if row.response == sequence {
                events.push(("response", row.data.clone()))
            }
        }
        events.reverse();
        events
    }

    pub(super) fn forget_console(&mut self, session: &str, world: Option<i64>) {
        for entry in self.entries.iter_mut().filter(|e| e.session == session) {
            if entry
                .arguments
                .as_ref()
                .is_some_and(|(id, _)| world.is_none_or(|world| world == *id))
            {
                entry.arguments = None;
            }
        }
    }
    fn log(
        &mut self,
        session: &str,
        sequence: u64,
        kind: &'static str,
        mut data: Value,
        mut arguments: Option<(i64, Value)>,
    ) {
        data["sequence"] = json!(sequence);
        let mut bytes = data.to_string().len();
        if let Some((_, refs)) = &arguments {
            let size = refs.to_string().len();
            if size + bytes <= 256 << 10 {
                bytes += size
            } else {
                arguments = None
            }
        }
        if bytes > 256 << 10 {
            return;
        }
        self.entry_bytes += bytes;
        self.entries.push_back(Entry {
            arguments,
            session: session.into(),
            kind,
            sequence,
            data,
            bytes,
        });
        while self.entries.len() > 2048 || self.entry_bytes > 4 << 20 {
            self.entry_bytes -= self.entries.pop_front().unwrap().bytes;
        }
    }
    pub fn remove(&mut self, sessions: &[String]) {
        self.activity.remove(sessions);
        self.discard_headers(sessions);
        self.early.retain(|r| !sessions.contains(&r.session));
        self.reserved
            .retain(|(session, _, _)| !sessions.contains(session));
        self.requests.retain(|r| !sessions.contains(&r.session));
        self.entries.retain(|r| !sessions.contains(&r.session));
        self.recount();
    }
    // Chromium reports requestWillBeSent and often the response headers
    // through the outgoing renderer. The incoming one owns the body and
    // loadingFinished. Match only this frame under the same attachment.
    pub fn move_documents(&mut self, from: &str, to: &str, frame: &str) {
        self.activity.move_documents(from, to, frame);
        for r in &mut self.requests {
            if r.session == from
                && r.data["frameId"] == frame
                && r.data["resourceType"] == "Document"
                && r.end == 0
            {
                r.session = to.to_owned();
            }
        }
    }
    fn recount(&mut self) {
        self.bytes = self.requests.iter().map(|r| r.bytes).sum::<usize>()
            + self.early.iter().map(|r| r.content.len()).sum::<usize>();
        self.entry_bytes = self.entries.iter().map(|r| r.bytes).sum();
    }
    fn discard_headers(&mut self, sessions: &[String]) {
        self.pending_headers.retain(|h| {
            if sessions.contains(&h.session) {
                self.header_bytes -= h.bytes;
                false
            } else {
                true
            }
        })
    }

    fn attach_headers(&mut self, session: &str, native: &str) {
        if self.pending_headers.is_empty() {
            return;
        }
        for request in self
            .requests
            .iter_mut()
            .filter(|r| r.session == session && r.native == native && r.expects_headers)
        {
            for (i, slot) in request.raw.iter_mut().enumerate() {
                if slot.is_some() {
                    continue;
                }
                if let Some(index) = self.pending_headers.iter().position(|h| {
                    h.session == session && h.native == native && h.response == (i == 1)
                }) {
                    let item = self.pending_headers.remove(index).unwrap();
                    self.header_bytes -= item.bytes;
                    request.bytes += item.bytes;
                    self.bytes += item.bytes;
                    *slot = Some(item)
                }
            }
            request.expects_headers = request.raw.iter().any(Option::is_none);
        }
    }

    pub fn record(&mut self, target: &mut Target, method: &str, p: &Value, sequence: u64) {
        self.activity.record(target, method, p);
        let session = target.session.as_str();
        let native = p["requestId"].as_str().unwrap_or_default();
        match method {
            "Network.requestWillBeSentExtraInfo" | "Network.responseReceivedExtraInfo" => {
                let fields = &p["headers"];
                if native.is_empty() || !fields.is_object() {
                    return;
                }
                let bytes = fields.to_string().len() + session.len() + native.len();
                if bytes > 1 << 20 {
                    return;
                }
                self.pending_headers.push_back(WireHeaders {
                    session: session.into(),
                    native: native.into(),
                    response: method == "Network.responseReceivedExtraInfo",
                    fields: fields.clone(),
                    text_size: p["headersText"].as_str().map(str::len),
                    bytes,
                });
                self.header_bytes += bytes;
                while self.pending_headers.len() > 2048 || self.header_bytes > 4 << 20 {
                    self.header_bytes -= self.pending_headers.pop_front().unwrap().bytes
                }
                self.attach_headers(session, native);
            }
            "Runtime.consoleAPICalled" | "Runtime.exceptionThrown" => {
                let arguments = p["args"]
                    .as_array()
                    .filter(|args| !args.is_empty() && args.len() <= 128)
                    .and_then(|args| {
                        let world = p["executionContextId"].as_i64().or_else(|| {
                            // Some WebKit events omit the world. A unique
                            // default world is the only unambiguous owner.
                            if target.worlds.len() == 1 {
                                target.worlds.values().next().copied()
                            } else {
                                None
                            }
                        })?;
                        if !target.worlds.values().any(|id| *id == world) {
                            return None;
                        }
                        let refs = args
                            .iter()
                            .map(|arg| {
                                let mut desc = super::handles::argument(arg);
                                desc["type"] = arg.get("subtype").unwrap_or(&arg["type"]).clone();
                                desc
                            })
                            .collect();
                        Some((world, Value::Array(refs)))
                    });
                self.log(
                    session,
                    sequence,
                    "console",
                    console(p, method == "Runtime.exceptionThrown"),
                    arguments,
                );
                return;
            }
            "Log.entryAdded" => {
                let e = &p["entry"];
                // Most JavaScript entries are also Runtime events. Keep
                // deprecations and network failures reported by the browser.
                if e["source"] != "javascript" {
                    self.log(
                        session,
                        sequence,
                        "console",
                        json!({"type":e["level"],"source":e["source"],"text":e["text"],
                        "url":e["url"],"lineNumber":e["lineNumber"],"timestamp":e["timestamp"]}),
                        None,
                    );
                }
                return;
            }
            "Network.webSocketCreated"
            | "Network.webSocketFrameSent"
            | "Network.webSocketFrameReceived"
            | "Network.webSocketFrameError"
            | "Network.webSocketClosed"
            | "Network.webSocketHandshakeResponseReceived" => {
                // Request numbers are local to the debugger target. A
                // worker can reuse an ID that is live in the main frame.
                let id = format!("{}:{native}", target.info.id);
                if method == "Network.webSocketCreated" && target.sockets.len() < 1024 {
                    target.sockets.insert(id.clone());
                }
                if method == "Network.webSocketClosed" {
                    target.sockets.remove(&id);
                }
                self.log(
                    session,
                    sequence,
                    "websocket",
                    json!({"event":method.trim_start_matches("Network.webSocket"),
                    "id":id,"url":p["url"],"timestamp":p["timestamp"],"opcode":p["response"]["opcode"],
                    "data":p["response"]["payloadData"],"error":p["errorMessage"],"status":p["response"]["status"]}),
                    None,
                );
                return;
            }
            "Page.frameNavigated" if p["frame"]["parentId"].is_null() => {
                let loader = &p["frame"]["loaderId"];
                target.navigation = self
                    .requests
                    .iter()
                    .rev()
                    .find(|r| r.session == session && r.data["loaderId"] == *loader)
                    .map(|r| r.start)
                    .unwrap_or(sequence);
                return;
            }
            "Network.requestWillBeSent" => {
                let synthetic = self.early_body(session, native);
                let index = if let Some(i) = self
                    .reserved
                    .iter()
                    .position(|(sid, id, _)| sid == session && id == native)
                {
                    self.reserved.remove(i).unwrap().2
                } else {
                    self.next += 1;
                    self.next
                };
                let mut redirected = None;
                if let Some(response) = p.get("redirectResponse")
                    && let Some(previous) = self
                        .requests
                        .iter_mut()
                        .rev()
                        .find(|r| r.native == native && r.session == session)
                {
                    self.bytes -= previous.bytes;
                    previous.response(response, sequence);
                    previous.expects_headers = p["redirectHasExtraInfo"] == true;
                    previous.end = sequence;
                    redirected = Some(previous.index);
                    previous.data["redirectedTo"] = json!(index);
                    previous.bytes = previous.weight();
                    self.bytes += previous.bytes;
                }
                if redirected.is_some() {
                    self.attach_headers(session, native)
                }
                // Juggler starts a distinct native request for each
                // redirect. Keep the original completion and link the
                // new entry without duplicating the previous response.
                if let Some(prior) = p["redirectedFrom"].as_str()
                    && let Some(previous) = self
                        .requests
                        .iter_mut()
                        .rev()
                        .find(|r| r.session == session && r.native == prior)
                {
                    redirected = Some(previous.index);
                    self.bytes -= previous.bytes;
                    previous.data["redirectedTo"] = json!(index);
                    previous.bytes = previous.weight();
                    self.bytes += previous.bytes;
                }
                let input = &p["request"];
                let mut data = json!({"index":index,"url":input["url"],"method":input["method"],"time":p["wallTime"],
                    "timestamp":p["timestamp"],"loaderId":p["loaderId"],"resourceType":p["type"],"requestHeaders":input["headers"],
                    "hasPostData":input["hasPostData"]==true,"redirectedFrom":redirected,"frameId":p["frameId"],
                    "initiator":p["initiator"]["type"],"worker":target.info.kind.contains("worker")});
                if let Some(body) = input.get("postData") {
                    data["requestBody"] = body.clone();
                }
                if let Some(raw) = post_bytes(input) {
                    data["requestBodyBase64"] = json!(raw)
                }
                let bytes = data.to_string().len();
                if bytes > 1 << 20 {
                    self.trim();
                    return;
                }
                let bytes = bytes + synthetic.as_deref().map_or(0, str::len);
                self.bytes += bytes;
                self.requests.push_back(Request {
                    index,
                    cleared: false,
                    session: session.into(),
                    native: native.into(),
                    start: sequence,
                    response: 0,
                    end: 0,
                    data,
                    synthetic,
                    body_bytes: 0,
                    expects_headers: false,
                    raw: Default::default(),
                    bytes,
                });
            }
            "Network.dataReceived" => {
                // CDP's loadingFinished count includes response headers.
                // Sum wire body chunks separately for Request.sizes().
                if let Some(n) = p["encodedDataLength"].as_u64().filter(|v| *v > 0)
                    && let Some(row) = self
                        .requests
                        .iter_mut()
                        .rev()
                        .find(|r| r.native == native && r.session == session && r.end == 0)
                {
                    row.body_bytes = row.body_bytes.saturating_add(n);
                }
                return;
            }
            "Network.responseReceived"
            | "Network.loadingFailed"
            | "Network.loadingFinished"
            | "Network.requestServedFromCache" => {
                if matches!(method, "Network.loadingFailed" | "Network.loadingFinished") {
                    self.early_body(session, native);
                }
                let Some(row) = self
                    .requests
                    .iter_mut()
                    .rev()
                    .find(|r| r.native == native && r.session == session)
                else {
                    return;
                };
                self.bytes -= row.bytes;
                match method {
                    "Network.responseReceived" => {
                        row.response(&p["response"], sequence);
                        row.expects_headers = p["hasExtraInfo"] == true;
                        if let (Some(end), Some(start)) =
                            (p["timestamp"].as_f64(), row.data["timestamp"].as_f64())
                        {
                            row.data["responseStart"] = json!(((end - start) * 1000.).max(0.));
                        }
                    }
                    "Network.requestServedFromCache" => row.data["fromCache"] = json!(true),
                    _ => {
                        row.end = sequence;
                        // A connection failure may be preceded by request
                        // headers with no response or hasExtraInfo flag.
                        if method == "Network.loadingFailed" && row.response == 0 {
                            row.expects_headers = true;
                        }
                        if p["requestHeaders"]
                            .as_object()
                            .is_some_and(|h| !h.is_empty())
                        {
                            row.data["requestHeaders"] = p["requestHeaders"].clone();
                        }
                        row.data["bytes"] = p["encodedDataLength"].clone();
                        if let Some(body) = p["encodedBodySize"]
                            .as_u64()
                            .or((row.body_bytes > 0).then_some(row.body_bytes))
                        {
                            row.data["encodedBodySize"] = json!(body);
                        }
                        for key in [
                            "protocol",
                            "address",
                            "port",
                            "securityDetails",
                            "responseHeadersSize",
                        ] {
                            if let Some(value) = p.get(key).filter(|v| !v.is_null()) {
                                row.data[key] = value.clone();
                            }
                        }
                        row.data["failure"] = p["errorText"].clone();
                        row.data["duration"] = json!(
                            (p["timestamp"].as_f64().unwrap_or(0.)
                                - row.data["timestamp"].as_f64().unwrap_or(0.))
                                * 1000.
                        );
                        if let (Some(end), Some(start)) = (
                            p["responseEndTime"].as_f64(),
                            row.data["timing"]["startTime"].as_f64(),
                        ) && end > 0.
                        {
                            row.data["duration"] = json!((end / 1000. - start).max(0.));
                        }
                    }
                }
                row.bytes = row.weight();
                self.bytes += row.bytes;
                if row.expects_headers {
                    self.attach_headers(session, native)
                }
            }
            _ => return,
        }
        self.trim();
    }
    fn trim(&mut self) {
        while self.requests.len() > 1000 || self.bytes > 32 << 20 {
            if let Some(r) = self.requests.pop_front() {
                self.bytes -= r.bytes;
            } else {
                self.bytes -= self.early.pop_front().unwrap().content.len();
            }
        }
    }
}

#[test]
fn wire_headers_follow_each_hop_and_attachment() {
    let mut s = State::default();
    for sid in ["a", "b"] {
        s.event(
            json!({"method":"Target.attachedToTarget","params":{"sessionId":sid,
            "targetInfo":{"type":"page","targetId":sid}}}),
        );
    }
    let mut emit = |sid: &str, name: &str, mut p: Value| {
        p["requestId"] = json!("1");
        s.event(json!({"sessionId":sid,"method":format!("Network.{name}"),"params":p}));
    };
    emit(
        "a",
        "requestWillBeSent",
        json!({"request":{"url":"http://localhost/first"}}),
    );
    // Cached redirects contribute no extra fields even if a subsequent
    // hop's response header event has already reached the reader.
    emit(
        "a",
        "responseReceivedExtraInfo",
        json!({"headers":{"X-Step":"two"},"headersText":"abc"}),
    );
    emit(
        "b",
        "requestWillBeSentExtraInfo",
        json!({"headers":{"Host":"b"}}),
    );
    emit(
        "a",
        "requestWillBeSent",
        json!({"redirectResponse":{"status":302},
        "redirectHasExtraInfo":false,"request":{"url":"http://localhost/second"}}),
    );
    emit(
        "a",
        "requestWillBeSent",
        json!({"redirectResponse":{"status":302},
        "redirectHasExtraInfo":true,"request":{"url":"http://localhost/third"}}),
    );
    emit(
        "a",
        "requestWillBeSentExtraInfo",
        json!({"headers":{"Host":"two"}}),
    );
    emit(
        "a",
        "responseReceived",
        json!({"response":{"status":200},"hasExtraInfo":true}),
    );
    emit(
        "a",
        "requestWillBeSentExtraInfo",
        json!({"headers":{"Host":"three"}}),
    );
    emit(
        "a",
        "responseReceivedExtraInfo",
        json!({"headers":{"X-Step":"three"}}),
    );
    emit(
        "b",
        "requestWillBeSent",
        json!({"request":{"url":"http://localhost/failed"}}),
    );
    emit("b", "loadingFailed", json!({"errorText":"cancelled"}));
    emit(
        "b",
        "requestWillBeSentExtraInfo",
        json!({"headers":{"Host":"pending"}}),
    );
    let rows = &s.traffic.requests;
    assert!(rows[0].raw.iter().all(Option::is_none));
    assert!(rows[1].data["responseHeaders"]["X-Step"].is_null());
    assert_eq!(rows[1].archive_data()["responseHeadersSize"], 3);
    for (i, name) in [(1, "two"), (2, "three")] {
        let d = rows[i].archive_data();
        assert_eq!(d["requestHeaders"]["Host"], name);
        assert_eq!(d["responseHeaders"]["X-Step"], name);
    }
    assert_eq!(rows[3].archive_data()["requestHeaders"]["Host"], "b");
    assert_eq!(s.traffic.pending_headers.len(), 1);
    s.traffic.remove(&["b".into()]);
    assert_eq!(s.traffic.header_bytes, 0);
    assert_eq!(
        s.traffic.bytes,
        s.traffic
            .requests
            .iter()
            .map(Request::weight)
            .sum::<usize>()
    );
}

#[test]
fn fulfilled_bytes_follow_the_native_request_in_either_event_order() {
    let mut s = State::default();
    for session in ["a", "b"] {
        s.event(
            json!({"method":"Target.attachedToTarget","params":{"sessionId":session,
            "targetInfo":{"type":"page","targetId":session}}}),
        );
    }
    let announce = |session: &str| {
        json!({"method":"Network.requestWillBeSent","sessionId":session,
        "params":{"requestId":"1","type":"Fetch","request":{"url":"http://localhost/same"}}})
    };
    let pause = json!({"networkId":"1","request":{"url":"http://localhost/same"}});
    let first = s.traffic.intercepted("a", &pause);
    assert_eq!(s.traffic.intercepted("a", &pause)["index"], first["index"]);
    s.traffic.synthetic("a", &json!("1"), &json!("QQ=="));
    s.event(announce("b"));
    let second = s.traffic.intercepted("b", &pause);
    assert_ne!(first["index"], second["index"]);
    s.traffic.synthetic("b", &json!("1"), &json!("Qg=="));
    s.traffic.recount();
    s.event(announce("a"));
    assert_eq!(s.traffic.requests[1].index, first["index"]);
    assert_eq!(s.traffic.requests[0].index, second["index"]);
    assert!(s.traffic.reserved.is_empty());
    assert_eq!(s.traffic.requests[0].synthetic.as_deref(), Some("Qg=="));
    assert_eq!(s.traffic.requests[1].synthetic.as_deref(), Some("QQ=="));
    assert!(s.traffic.early.is_empty());
    let weight = s.traffic.bytes;
    s.traffic.recount();
    assert_eq!(weight, s.traffic.bytes);
    for id in 0..300 {
        s.traffic
            .synthetic("a", &json!(format!("mock-{id}")), &json!("eA=="));
    }
    assert_eq!(s.traffic.early.len(), 256);
    s.traffic.remove(&["a".to_owned()]);
    assert!(s.traffic.early.is_empty());
    assert_eq!(s.traffic.bytes, s.traffic.requests[0].weight());
}

// A page sees its subframes, dedicated workers and service workers in
// the same context and origin. A different signed-in origin must not
// leak through a shared browser connection.
pub(super) fn scope(s: &State, id: &str, extension: bool) -> Vec<String> {
    let mut ids = vec![id.to_owned()];
    let Some(page) = s.find(id) else { return ids };
    let origin = |url: &str| {
        url::Url::parse(url)
            .ok()
            .map(|v| v.origin().ascii_serialization())
            .filter(|o| o != "null")
    };
    let own = origin(&page.info.url);
    for t in &s.targets {
        if t.info.kind == "page" || t.storage_document {
            continue;
        }
        if ids.contains(&t.parent)
            || (!extension
                && page.info.kind == "page"
                && t.info.kind == "service_worker"
                && page.info.context == t.info.context
                && own.is_some()
                && origin(&t.info.url) == own)
        {
            ids.push(t.session.clone());
        }
    }
    ids
}

impl Page<'_> {
    // Keep the finished flag alongside the headers so a response listener
    // can inspect status immediately and defer reading the body until EOF.
    pub(super) async fn request_metadata(&self, p: &Value) -> Result<Value> {
        let wait = match p["detail"].as_str() {
            Some("serverAddr" | "securityDetails")
                if self.browser.engine() == super::Engine::WebKit =>
            {
                "finished"
            }
            _ => p["until"].as_str().unwrap_or(""),
        };
        let index = p["index"].as_u64();
        let document = p["document"] == true;
        ensure!(document || index.is_some(), "supply a request number");
        self.browser
            .wire
            .wait(|s| {
                let Some(t) = s.find(&self.top) else {
                    return Some(Err(anyhow::anyhow!("tab closed")));
                };
                let sessions = scope(s, &self.top, self.browser.extension.is_some());
                let loader = p["loaderId"].as_str().or(t.loader.as_deref());
                let r = s.traffic.requests.iter().rev().find(|r| {
                    if r.cleared {
                        return false;
                    }
                    if document {
                        sessions.contains(&r.session)
                            && r.data["frameId"] == self.frame.as_deref().unwrap_or(&t.native)
                            && r.data["resourceType"] == "Document"
                            && r.data["loaderId"].as_str() == loader
                    } else {
                        Some(r.index) == index && sessions.contains(&r.session)
                    }
                });
                let Some(r) = r else {
                    return Some(if document {
                        Ok(Value::Null)
                    } else {
                        Err(anyhow::anyhow!(
                            "request expired or belongs to a different page"
                        ))
                    });
                };
                // An abandoned Fetch body need not produce loadingFinished
                // after its document disappears. The browser may still
                // have the bytes in its bounded durable response store.
                let departed =
                    r.start < t.navigation && r.data["loaderId"].as_str() != t.loader.as_deref();
                if !departed
                    && r.end == 0
                    && (wait == "finished" || wait == "response" && r.response == 0)
                {
                    return None;
                }
                let mut data = r.data.clone();
                if p["detail"].is_string() {
                    r.full_headers(&mut data)
                }
                data["finished"] = json!(r.end > 0);
                Some(Ok(data))
            })
            .await?
    }

    pub(super) async fn request_detail(&self, p: &Value) -> Result<Value> {
        let data = self.request_metadata(p).await?;
        let Some(method) = p["detail"].as_str() else {
            return Ok(data);
        };
        if method == "sizes" {
            ensure!(
                data["status"].is_number(),
                "Unable to fetch sizes for failed request"
            );
        }
        metadata(method, &data)
    }

    fn requests(&self, p: &Value) -> Result<Vec<Request>> {
        let filter = p["filter"]
            .as_str()
            .map(|text| regex::RegexBuilder::new(text).size_limit(1 << 20).build())
            .transpose()?;
        let since = p["since"].as_u64().unwrap_or_default();
        let limit = p["limit"].as_u64().unwrap_or(1000).min(1000) as usize;
        let all = p["all"] == true;
        let resources = p["static"] == true;
        self.attached(|_| ())?;
        Ok(self.browser.wire.state(|s| {
            let ids = scope(s, &self.session, self.browser.extension.is_some());
            let threshold = if all {
                0
            } else {
                s.find(&self.session)
                    .map(|t| t.navigation)
                    .unwrap_or_default()
            };
            let mut out = s
                .traffic
                .requests
                .iter()
                .rev()
                .filter(|r| {
                    let row = &r.data;
                    if r.cleared
                        || !ids.contains(&r.session)
                        || r.start < threshold
                        || r.start <= since
                    {
                        return false;
                    }
                    if filter
                        .as_ref()
                        .is_some_and(|re| !re.is_match(row["url"].as_str().unwrap_or("")))
                    {
                        return false;
                    }
                    resources
                        || !matches!(
                            row["resourceType"].as_str(),
                            Some("Image" | "Font" | "Script" | "Stylesheet" | "Media" | "Manifest")
                        )
                        || row["failure"].is_string()
                        || row["status"].as_u64().is_some_and(|n| n >= 400)
                })
                .take(limit)
                .cloned()
                .collect::<Vec<_>>();
            out.reverse();
            if p["clear"] == true {
                // A clear removes public handles immediately. Keep only
                // the inflight metadata needed for a subscribed recorder.
                let recording = s.hars.active() || !s.traces.is_empty();
                s.traffic.requests.retain_mut(|r| {
                    if !ids.contains(&r.session) {
                        return true;
                    }
                    r.cleared = true;
                    recording && r.end == 0
                });
                if !recording {
                    s.traffic.discard_headers(&ids);
                    s.traffic.early.retain(|r| !ids.contains(&r.session));
                }
                s.traffic.recount();
            }
            out
        }))
    }

    async fn request_body(&self, r: &Request) -> Result<Value> {
        if let Some(content) = r.data.get("requestBody") {
            return Ok(content.clone());
        }
        if r.data["hasPostData"] != true {
            return Ok(Value::Null);
        }
        Ok(self
            .browser
            .wire
            .call(
                &r.session,
                "Network.getRequestPostData",
                json!({"requestId":r.native}),
            )
            .await?["postData"]
            .take())
    }

    async fn response_body(&self, r: &Request) -> Result<Value> {
        ensure!(
            r.data["redirectedTo"].is_null(),
            "a redirect has no readable response body"
        );
        ensure!(
            r.data["bytes"].as_u64().unwrap_or(0) <= 48 << 20,
            "large response. Use a browser download"
        );
        if let Some(content) = r.synthetic.as_deref() {
            let mime = r.data["mime"]
                .as_str()
                .unwrap_or("application/octet-stream");
            if (mime.starts_with("text/")
                || mime.ends_with("json")
                || mime.ends_with("xml")
                || mime.ends_with("javascript"))
                && let Ok(text) = String::from_utf8(STANDARD.decode(content)?)
            {
                return Ok(json!(text));
            }
            return Ok(json!({"base64":content,"mime":mime}));
        }
        let response = self
            .browser
            .wire
            .call(
                &r.session,
                "Network.getResponseBody",
                json!({"requestId":r.native}),
            )
            .await;
        let response = match response {
            Ok(reply) => reply,
            // A document moving back into its parent process may have
            // lost its Network body store along with the old renderer.
            // Page resources are URL-based, so verify the same document
            // on both sides of the call. Never issue another HTTP request.
            Err(error)
                if r.data["resourceType"] == "Document" && self.browser.extension.is_none() =>
            {
                let current = || {
                    self.frames().iter().any(|frame| {
                        frame.parent_id.is_some()
                            && r.data["frameId"] == frame.id
                            && frame.loader_id.as_deref() == r.data["loaderId"].as_str()
                            && frame.loader_id.is_some()
                            && r.data["url"] == frame.url
                    })
                };
                if !current() {
                    return Err(error);
                }
                let mut reply = self
                    .browser
                    .wire
                    .call(
                        &r.session,
                        "Page.getResourceContent",
                        json!({"frameId":r.data["frameId"],"url":r.data["url"]}),
                    )
                    .await?;
                ensure!(current(), "frame document changed during body retrieval");
                reply["body"] = reply["content"].take();
                reply
            }
            Err(error) => return Err(error),
        };
        let content = text(&response, "body")?;
        let mime = r.data["mime"]
            .as_str()
            .unwrap_or("application/octet-stream");
        Ok(if response["base64Encoded"] == true {
            json!({"base64":content,"mime":mime})
        } else {
            json!(content)
        })
    }

    pub(super) async fn network(&self, action: &str, p: &Value) -> Result<Value> {
        match action {
            "requests" => Ok(json!(
                self.requests(p)?
                    .into_iter()
                    .map(|mut r| if p["metadata"] == true {
                        r.data["finished"] = json!(r.end > 0);
                        r.data
                    } else {
                        r.summary()
                    })
                    .collect::<Vec<_>>()
            )),
            "request" | "request-headers" | "request-body" | "response-headers"
            | "response-body" => {
                let index = p["index"].as_u64().context("supply a request number")?;
                let r = self
                    .browser
                    .wire
                    .state(|s| {
                        let sessions = scope(s, &self.top, self.browser.extension.is_some());
                        s.traffic
                            .requests
                            .iter()
                            .find(|r| {
                                !r.cleared && r.index == index && sessions.contains(&r.session)
                            })
                            .cloned()
                    })
                    .context("request expired or belongs to a different page")?;
                let part = p["part"].as_str().unwrap_or(action);
                match part {
                    "request-headers" => Ok(r.raw[0]
                        .as_ref()
                        .map_or(&r.data["requestHeaders"], |h| &h.fields)
                        .clone()),
                    "request-body" => self.request_body(&r).await,
                    "response-headers" => Ok(r.raw[1]
                        .as_ref()
                        .map_or(&r.data["responseHeaders"], |h| &h.fields)
                        .clone()),
                    "response-body" => self.response_body(&r).await,
                    "request" => {
                        let mut data = r.data.clone();
                        r.full_headers(&mut data);
                        if let Ok(value) = self.request_body(&r).await {
                            data["requestBody"] = value;
                        }
                        if r.end > 0 && r.response > 0 && data["redirectedTo"].is_null() {
                            match self.response_body(&r).await {
                                Ok(value) => data["responseBody"] = value,
                                Err(e) => data["bodyError"] = json!(e.to_string()),
                            }
                        }
                        Ok(data)
                    }
                    _ => bail!("unknown part"),
                }
            }
            "console" | "page-errors" | "websockets" => {
                let min = level(p["level"].as_str().unwrap_or("info"));
                let kind = if action == "websockets" {
                    "websocket"
                } else {
                    "console"
                };
                Ok(self.browser.wire.state(|s| {
                    let ids = scope(s, &self.session, self.browser.extension.is_some());
                    let threshold = if p["all"] == true || p["filter"] == "all" {
                        0
                    } else {
                        s.find(&self.session)
                            .map(|t| t.navigation)
                            .unwrap_or_default()
                    };
                    let matches = |e: &Entry| {
                        ids.contains(&e.session)
                            && e.kind == kind
                            && (action != "page-errors" || e.data["exception"] == true)
                            && (p["onlyMessages"] != true || e.data["exception"] != true)
                    };
                    let mut out = s
                        .traffic
                        .entries
                        .iter()
                        .rev()
                        .filter(|e| {
                            matches(e)
                                && e.sequence >= threshold
                                && e.sequence > p["since"].as_u64().unwrap_or(0)
                                && level(e.data["type"].as_str().unwrap_or_default()) >= min
                        })
                        .take(p["limit"].as_u64().unwrap_or(2048).min(2048) as usize)
                        .map(|e| e.data.clone())
                        .collect::<Vec<_>>();
                    out.reverse();
                    if p["_console"] == true
                        && let Some(run) = self.run
                    {
                        for row in &mut out {
                            if let Some(args) = s.console_handles(run, row) {
                                row["handles"] = Value::Array(args)
                            }
                        }
                    }
                    if p["clear"] == true {
                        s.traffic.entries.retain(|e| !matches(e));
                        s.traffic.recount();
                    }
                    json!(out)
                }))
            }
            "response-base64" => {
                let index = p["index"].as_u64().context("supply a request number")?;
                let r = self
                    .requests(&json!({"all":true,"static":true}))?
                    .into_iter()
                    .find(|r| r.index == index)
                    .context("request no longer available")?;
                let value = self.response_body(&r).await?;
                Ok(if let Some(text) = value.as_str() {
                    json!(STANDARD.encode(text))
                } else {
                    value["base64"].clone()
                })
            }
            _ => bail!("unknown network query"),
        }
    }
}

// Native scripts and channel clients use the same byte counts and
// protocol spelling. A response body excludes the header block even
// when a browser reports only a combined transfer size.
fn version(d: &Value) -> &str {
    match d["protocol"].as_str() {
        None | Some("" | "http/1.1") => "HTTP/1.1",
        Some("h2") => "HTTP/2.0",
        Some(v) => v,
    }
}

fn sizes(d: &Value) -> Result<Value> {
    // The channel estimates sizes in JS string units when the browser
    // has no measurement. A repeated header contributes one line per value.
    let length = |s: &str| s.encode_utf16().count();
    let fields = |h: &Value| {
        h.as_object()
            .into_iter()
            .flatten()
            .map(|(name, value)| {
                let overhead = length(name) + 4;
                value
                    .as_str()
                    .unwrap_or_default()
                    .split('\n')
                    .map(|line| overhead + length(line))
                    .sum::<usize>()
            })
            .sum::<usize>()
    };
    let request = if let Some(encoded) = d["requestBodyBase64"].as_str() {
        STANDARD.decode(encoded)?.len()
    } else {
        d["requestBody"].as_str().map_or(0, str::len)
    };
    let path = url::Url::parse(d["url"].as_str().unwrap_or_default())
        .ok()
        .map_or(1, |u| length(u.path()));
    // The estimate uses a fixed eight-character protocol token. The
    // request counts the pathname without a query and no blank line.
    let req = fields(&d["requestHeaders"]) + d["method"].as_str().map_or(0, length) + path + 12;
    let res = fields(&d["responseHeaders"]) + 17 + d["statusText"].as_str().map_or(0, length);
    let res = d["responseHeadersSize"].as_u64().unwrap_or(res as u64);
    let body = d["encodedBodySize"]
        .as_u64()
        .or_else(|| {
            d["responseHeadersSize"]
                .as_u64()
                .and_then(|n| d["bytes"].as_u64()?.checked_sub(n))
        })
        .or_else(|| {
            d["responseHeaders"]
                .as_object()?
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))?
                .1
                .as_str()?
                .parse()
                .ok()
        })
        .unwrap_or(0);
    Ok(json!({"requestBodySize":request,"requestHeadersSize":req,
        "responseBodySize":body,"responseHeadersSize":res}))
}

pub(super) fn metadata(method: &str, d: &Value) -> Result<Value> {
    Ok(match method {
        "response" => d.clone(),
        "rawRequestHeaders" => json!({"headers":pairs(&d["requestHeaders"])}),
        "rawResponseHeaders" => json!({"headers":pairs(&d["responseHeaders"])}),
        "securityDetails" => {
            if d["securityDetails"].is_object() {
                let mut details = json!({});
                for key in ["issuer", "protocol", "subjectName", "validFrom", "validTo"] {
                    if let Some(v) = d["securityDetails"].get(key).filter(|v| !v.is_null()) {
                        details[key] = v.clone()
                    }
                }
                json!({"value":details})
            } else {
                json!({})
            }
        }
        "serverAddr" => match (d["address"].as_str(), d["port"].as_u64()) {
            (Some(ip), Some(port)) if !ip.is_empty() => {
                json!({"value":{"ipAddress":ip,"port":port}})
            }
            _ => json!({}),
        },
        "httpVersion" => json!({"value":version(d)}),
        "sizes" => json!({"sizes":sizes(d)?}),
        _ => bail!("unsupported response metadata"),
    })
}

// HAR captures are explicit. The archive contains request credentials and
// bodies and should be handled like a storage state file, never a log.
pub(super) fn pairs(headers: &Value) -> Vec<Value> {
    headers
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(name, value)| {
            value
                .as_str()
                .unwrap_or("")
                .split('\n')
                .map(move |v| json!({"name":name,"value":v}))
        })
        .collect()
}

pub(super) fn mime(headers: &Value) -> &str {
    headers
        .as_object()
        .into_iter()
        .flatten()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or("application/octet-stream")
}

// Both channel peers and native event pumps normalize to the same
// request fields. Keep timing, redirect and cookie conversion together.
pub(super) fn har_metadata(d: &Value) -> Result<Option<Value>> {
    let url = d["url"].as_str().unwrap_or_default();
    let Ok(parsed) = url::Url::parse(url) else {
        return Ok(None);
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Ok(None);
    }
    let date = time::OffsetDateTime::from_unix_timestamp_nanos(
        (d["time"].as_f64().unwrap_or(0.) * 1e9) as i128,
    )?
    .format(&time::format_description::well_known::Rfc3339)?;
    let query = parsed
        .query_pairs()
        .map(|(k, v)| json!({"name":k,"value":v}))
        .collect::<Vec<_>>();
    let version = match d["protocol"].as_str().unwrap_or("HTTP/1.1") {
        "h2" => "HTTP/2.0".into(),
        "h3" => "HTTP/3.0".into(),
        other => other.to_ascii_uppercase(),
    };
    let request = json!({"method":d["method"],"url":url,"httpVersion":version,"cookies":[],
                "headers":pairs(&d["requestHeaders"]),"queryString":query,"headersSize":-1,"bodySize":0});
    let content = json!({"mimeType":d["mime"].as_str().unwrap_or(""),"size":0});
    let redirect = d["responseHeaders"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or_default();
    let duration = d["duration"].as_f64().unwrap_or(0.).max(0.);
    let mut entry = json!({"startedDateTime":date,"time":duration,"request":request,
                "response":{"status":d["status"].as_u64().unwrap_or(0),"statusText":d["statusText"].as_str().unwrap_or(""),
                    "httpVersion":version,"cookies":[],"headers":pairs(&d["responseHeaders"]),"content":content,"redirectURL":redirect,
                    "headersSize":-1,"bodySize":d["bytes"].as_u64().unwrap_or(0)},
                "cache":{},"timings":{"send":0,"wait":duration,"receive":0},"_resourceType":d["resourceType"]});
    super::har::details(&mut entry, d);
    if d["status"].is_number() {
        let counts = if d["sizes"].is_object() {
            std::borrow::Cow::Borrowed(&d["sizes"])
        } else {
            std::borrow::Cow::Owned(sizes(d)?)
        };
        entry["request"]["headersSize"] = counts["requestHeadersSize"].clone();
        entry["request"]["bodySize"] = counts["requestBodySize"].clone();
        entry["response"]["headersSize"] = counts["responseHeadersSize"].clone();
        if d["sizes"].is_object()
            || d["encodedBodySize"].is_number()
            || (d["responseHeadersSize"].is_number() && d["bytes"].is_number())
        {
            entry["response"]["bodySize"] = counts["responseBodySize"].clone();
        }
    }
    if let Some(failure) = d["failure"].as_str() {
        entry["response"]["_failureText"] = json!(failure);
    }
    Ok(Some(entry))
}

impl Traffic {
    // Freeze metadata before a tab closes or a caller clears their own
    // request list. Body retrieval stays scoped to the issuing renderer.
    pub(super) fn trace_event(
        &self,
        trace: &mut super::trace::Trace,
        bodies: &mut har::Recordings,
        t: &Target,
        sequence: u64,
        method: &str,
        p: &Value,
    ) {
        if matches!(
            method,
            "Runtime.consoleAPICalled" | "Runtime.exceptionThrown" | "Log.entryAdded"
        ) {
            if let Some(entry) = self.entries.back().filter(|e| e.sequence == sequence) {
                trace.console(&t.info.id, &entry.data);
            }
            return;
        }
        if !matches!(
            method,
            "Network.loadingFinished" | "Network.loadingFailed" | "Network.requestWillBeSent"
        ) {
            return;
        }
        let Some(native) = p["requestId"].as_str() else {
            return;
        };
        if let Some(r) = self
            .requests
            .iter()
            .rev()
            .find(|r| r.end == sequence && r.session == t.session && r.native == native)
            && trace.accepts_network(r.start)
            && let Ok(Some(mut entry)) = har_metadata(&r.archive_data())
        {
            if let Some(body) = r.data["requestBodyBase64"].as_str() {
                har::entity(&mut entry, body, true, mime(&r.data["requestHeaders"]));
            } else if let Some(body) = r.data["requestBody"].as_str() {
                har::entity(&mut entry, body, false, mime(&r.data["requestHeaders"]));
            }
            entry["_frameref"] = r.data["frameId"].clone();
            if let Some(read) = trace.network(
                r.data["time"].as_f64().unwrap_or_default() * 1000.,
                entry,
                r.synthetic.as_deref(),
            ) {
                bodies.trace(r, read);
            }
        }
    }
}

impl Page<'_> {
    // A one-shot archive is deliberately limited to the page's current
    // journal. Continuous context recordings use the event stream.
    pub(super) async fn har(&self, p: &Value) -> Result<Value> {
        let settings = har::options(p)?;
        let filter = settings
            .url_filter
            .as_ref()
            .map(|v| super::route::url_pattern(&json!(v)))
            .transpose()?;
        let mut options = json!({"static":true,"all":true});
        if let Some(filter) = p.get("filter") {
            options["filter"] = filter.clone();
        }
        let requests = self.requests(&options)?;
        let mut archive = super::HarArchive::new(
            self.browser.engine().family(),
            self.browser.product(),
            settings.mode,
            vec![],
        );
        let mut bytes = 0;
        for r in requests {
            if filter
                .as_ref()
                .is_some_and(|re| !re.is_match(r.data["url"].as_str().unwrap_or("")))
            {
                continue;
            }
            let d = r.archive_data();
            let Some(mut entry) = har_metadata(&d)? else {
                continue;
            };
            let request = &mut entry["request"];
            if d["hasPostData"] == true && settings.content != super::HarContent::Omit {
                if let Some(encoded) = d["requestBodyBase64"].as_str() {
                    request["bodySize"] = json!(STANDARD.decode(encoded)?.len());
                    request["postData"] = json!({"encoding":"base64","text":encoded,"mimeType":mime(&d["requestHeaders"])});
                } else {
                    let post = self.request_body(&r).await?;
                    request["bodySize"] = json!(post.as_str().map(str::len).unwrap_or(0));
                    request["postData"] =
                        json!({"mimeType":mime(&d["requestHeaders"]),"text":post});
                }
            }
            let content = &mut entry["response"]["content"];
            if r.end != 0
                && r.response != 0
                && d["redirectedTo"].is_null()
                && settings.content != super::HarContent::Omit
                && d["status"] != 204
                && d["method"] != "HEAD"
            {
                match self.response_body(&r).await {
                    Ok(Value::String(body)) => {
                        content["size"] = json!(body.len());
                        content["text"] = json!(body);
                    }
                    Ok(value) => {
                        content["encoding"] = json!("base64");
                        content["text"] = value["base64"].clone();
                        content["size"] = json!(STANDARD.decode(text(content, "text")?)?.len());
                    }
                    Err(e) => content["_error"] = json!(e.to_string()),
                }
            }
            bytes += entry.to_string().len();
            ensure!(
                bytes <= 48 << 20,
                "archive exceeds 48 MiB. Filter URLs or omit content"
            );
            archive.add(entry, settings.mode, settings.content)?;
        }
        let zip = har::zipped(p);
        tokio::task::spawn_blocking(move || archive.result(zip)).await?
    }
}
