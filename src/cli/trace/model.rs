//! Join event logs by recording and call ID before applying user filters.
//! Different contexts in one ZIP may reuse numeric IDs. The ordinal is
//! stable across filtered queries and unambiguous across all contexts.
use super::source::Source;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or_default()
}
fn id(value: &Value) -> String {
    value
        .as_u64()
        .map(|i| format!("call@{i}"))
        .unwrap_or_else(|| value.as_str().unwrap_or_default().to_owned())
}
pub(super) fn resource(row: &Value) -> Option<&str> {
    ["file", "sha1", "_file", "_sha1"]
        .iter()
        .find_map(|key| row[key].as_str())
}
pub(super) fn content(source: &mut Source, row: &Value) -> Result<Vec<u8>> {
    if let Some(name) = resource(row) {
        return source.resource(name);
    }
    if let Some(data) = row["base64"].as_str() {
        return Ok(STANDARD.decode(data)?);
    }
    if let Some(text) = row["text"].as_str() {
        if row["encoding"] == "base64" {
            return Ok(STANDARD.decode(text)?);
        }
        return Ok(text.as_bytes().to_vec());
    }
    bail!("no recorded content for this entry")
}
pub(super) fn failed(row: &Value) -> bool {
    let response = &row["response"];
    !matches!(response["status"].as_u64(), Some(1..=399))
        || !field(response, "_failureText").is_empty()
}
pub(super) fn nth<T>(rows: &[T], ordinal: usize) -> Result<&T> {
    ordinal
        .checked_sub(1)
        .and_then(|i| rows.get(i))
        .context("unknown trace ordinal")
}

#[derive(Default)]
pub(super) struct Model {
    pub contexts: Vec<Value>,
    pub actions: Vec<Value>,
    pub requests: Vec<Value>,
    pub console: Vec<Value>,
    pub errors: Vec<Value>,
    pub attachments: Vec<Value>,
    pub frames: Vec<Value>,
    pub images: Vec<Value>,
    pub aria: Vec<Value>,
    pub coverage: Vec<String>,
    pub partial: bool,
    start: f64,
    end: f64,
}

#[derive(Default)]
struct Log {
    scope: usize,
    calls: BTreeMap<String, usize>,
    phases: BTreeMap<String, (String, &'static str)>,
    offset: f64,
    count: usize,
}

impl Model {
    pub fn load(source: &mut Source) -> Result<Self> {
        let names = source.entries()?;
        let mut model = Self::default();
        let mut budget = 192 << 20;
        let mut known = BTreeSet::new();
        let mut total = 0;
        for (scope, name) in names.into_iter().enumerate() {
            let prefix = name.strip_suffix(".trace").unwrap();
            let mut log = Log {
                scope,
                ..Default::default()
            };
            let data = source
                .log(&name, &mut budget)?
                .context("missing trace log")?;
            model.events(&mut log, &data, matches!(source, Source::Live { .. }))?;
            if let Some(data) = source.log(&format!("{prefix}.stacks"), &mut budget)? {
                model.stacks(&log, &serde_json::from_slice(&data)?)?;
            }
            let network = if matches!(source, Source::Live { .. }) {
                prefix
                    .rsplit_once("-chunk")
                    .filter(|(_, n)| n.parse::<u32>().is_ok())
                    .map_or(prefix, |(base, _)| base)
            } else {
                prefix
            };
            if known.insert(network.to_owned())
                && let Some(data) = source.log(&format!("{network}.network"), &mut budget)?
            {
                model.events(&mut log, &data, matches!(source, Source::Live { .. }))?;
            }
            if matches!(source, Source::Zip(_)) {
                let file = format!("{prefix}.coverage");
                if let Some(bytes) = source.log(&file, &mut budget)? {
                    let data: Value = serde_json::from_slice(&bytes)?;
                    if let Some(entries) = data.as_object() {
                        model.coverage.extend(entries.keys().cloned());
                    }
                }
            }
            total += log.count;
            ensure!(total <= 300_000, "too many trace events");
        }
        ensure!(
            !model.contexts.is_empty() || !model.actions.is_empty(),
            "no trace events"
        );
        model.coverage.sort();
        model.coverage.dedup();
        model
            .actions
            .sort_by(|a, b| number(&a["startTime"]).total_cmp(&number(&b["startTime"])));
        model
            .requests
            .sort_by(|a, b| number(&a["_monotonicTime"]).total_cmp(&number(&b["_monotonicTime"])));
        model
            .console
            .sort_by(|a, b| number(&a["timestamp"]).total_cmp(&number(&b["timestamp"])));
        for (index, row) in model.actions.iter_mut().enumerate() {
            row["ordinal"] = json!(index + 1);
            if !row["error"].is_null() {
                model.errors.push(
                    json!({"type":"assertion","message":row["error"]["message"],"ordinal":index+1,
                    "stack":row["stack"],"location":location(&row["stack"][0])}),
                );
            }
            if let Some(items) = row.get_mut("attachments").and_then(Value::as_array_mut) {
                for mut item in items.drain(..).filter(Value::is_object) {
                    item["actionOrdinal"] = json!(index + 1);
                    item["ordinal"] = json!(model.attachments.len() + 1);
                    // Host paths in trace metadata are never valid sources
                    // for extraction. Only inline data or a resource is.
                    item.as_object_mut().unwrap().remove("path");
                    model.attachments.push(item);
                }
            }
        }
        Ok(model)
    }

    fn events(&mut self, log: &mut Log, bytes: &[u8], live: bool) -> Result<()> {
        let mut lines = bytes.split(|b| *b == b'\n').peekable();
        while let Some(line) = lines.next() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let mut row: Value = match serde_json::from_slice(line) {
                Ok(row) => row,
                Err(e) if live && lines.peek().is_none() && e.is_eof() => {
                    self.partial = true;
                    break;
                }
                Err(e) => return Err(e).context("invalid trace event"),
            };
            log.count += 1;
            ensure!(
                log.count <= 300_000 && row.is_object(),
                "invalid trace events"
            );
            let kind = field(&row, "type").to_owned();
            if kind == "context-options" {
                // Separate renderer processes have unrelated monotonic
                // clocks. Align them by the recorded wall-time anchor.
                let anchor = number(&row["monotonicTime"]);
                if let Some(first) = self.contexts.first() {
                    if first["wallTime"].is_number() && row["wallTime"].is_number() {
                        log.offset = number(&row["wallTime"]) - number(&first["wallTime"])
                            + number(&first["monotonicTime"])
                            - anchor;
                    }
                } else {
                    self.start = anchor;
                    self.end = anchor
                }
                row["scope"] = json!(log.scope);
                self.contexts.push(row);
                continue;
            }
            if matches!(kind.as_str(), "resource-snapshot" | "frame-snapshot") {
                row = row["snapshot"].take();
                ensure!(row.is_object(), "invalid trace snapshot");
            }
            row["scope"] = json!(log.scope);
            let fields: &[&str] = match kind.as_str() {
                "resource-snapshot" => &["_monotonicTime"],
                "action" | "before" | "after" => &["startTime", "endTime"],
                "event" | "console" | "log" => &["time"],
                _ => &["timestamp"],
            };
            for key in fields {
                if let Some(value) = row[*key].as_f64() {
                    let time = value + log.offset;
                    row[*key] = json!(time);
                    self.start = self.start.min(time);
                    self.end = self.end.max(time);
                }
            }
            let call = id(&row["callId"]);
            match kind.as_str(){
                "action"|"before"=>{
                    ensure!(!call.is_empty() && call.len()<=512,"invalid trace call ID");
                    log.calls.insert(call.clone(),self.actions.len());
                    row["callId"]=json!(call);
                    row["log"]=json!([]);
                    let mut title=field(&row,"title").to_owned();
                    if title.is_empty(){title=format!("{}.{}",field(&row,"class"),field(&row,"method"))}
                    if let Some(detail)=row["subtitle"].as_str().or_else(||row["params"]["selector"].as_str()).or_else(||row["params"]["url"].as_str())
                        && !detail.is_empty() && !title.contains(detail){
                        title.push(' ');
                        title.push_str(detail);
                    }
                    row["title"]=json!(title);
                    if let Some(name)=row["beforeSnapshot"].as_str(){
                        log.phases.insert(name.into(),(call,"before"));
                    }
                    self.actions.push(row);
                }
                "after"|"input"|"log"=>{
                    let Some(index)=log.calls.get(&call) else {continue};
                    let action=&mut self.actions[*index];
                    if kind=="log"{
                        action["log"].as_array_mut().unwrap().push(row);
                    }else{
                        for key in ["endTime","point","box","error","result","annotations","attachments"]{
                            if let Some(value)=row.get_mut(key){action[key]=value.take()}
                        }
                        if let Some(name)=row["afterSnapshot"].as_str().or_else(||row["inputSnapshot"].as_str()){
                            log.phases.insert(name.into(),(call,if kind=="input"{"action"}else{"after"}));
                        }
                    }
                }
                "frame-snapshot"=>{
                    if let Some((key,phase))=log.phases.get(field(&row,"snapshotName")){
                        row["phase"]=json!(phase);
                        row["callId"]=json!(key);
                    }else{
                        row["callId"]=json!(call);
                        if row["phase"].is_null()
                            && let Some((part,_))=field(&row,"snapshotName").split_once('@')
                            && matches!(part,"before"|"action"|"after"|"input"){
                            row["phase"]=json!(if part=="input"{"action"}else{part});
                        }
                    }
                    self.frames.push(row);
                }
                "resource-snapshot"=>self.requests.push(row),
                "screenshot"|"screencast-frame"|"aria-snapshot"=>{
                    if !call.is_empty(){row["callId"]=json!(call)}
                    if kind=="aria-snapshot"{self.aria.push(row)}else{self.images.push(row)}
                }
                "error"=>self.errors.push(json!({"type":"assertion","message":row["message"],"stack":row["stack"],"location":location(&row["stack"][0])})),
                "event" if row["method"]=="pageError"=>{
                    let error=&row["params"]["error"];
                    let message=error["error"]["message"].as_str().or_else(||error["value"]["s"].as_str())
                        .or_else(||error["value"].as_str()).unwrap_or_default();
                    self.console.push(json!({"type":"browser","level":"error","timestamp":row["time"],"text":message}));
                    self.errors.push(json!({"type":"pageError","message":message,"stack":error["error"]["stack"],"location":null}));
                }
                "console"|"stdout"|"stderr"=>{
                    let (source,level,time)=match kind.as_str(){
                        "console"=>("browser",field(&row,"messageType"),&row["time"]),
                        "stderr"=>("stderr","error",&row["timestamp"]),
                        _=>("stdout","info",&row["timestamp"]),
                    };
                    let message=if let Some(text)=row["base64"].as_str(){String::from_utf8_lossy(&STANDARD.decode(text)?).into_owned()}else{field(&row,"text").to_owned()};
                    let position=&row["location"];
                    let location=position["url"].as_str().filter(|v|!v.is_empty()).map(|url|format!("{url}:{}",position["lineNumber"]));
                    self.console.push(json!({"type":source,"level":level,"text":message,"location":location,"timestamp":time}));
                    if level=="error"{
                        self.errors.push(json!({"type":kind,"message":message,"location":location}));
                    }
                }
                _=>{}
            }
        }
        Ok(())
    }

    fn stacks(&mut self, log: &Log, data: &Value) -> Result<()> {
        let mut budget = 32usize << 20;
        for stack in data["stacks"].as_array().into_iter().flatten() {
            let Some(&index) = log.calls.get(&id(&stack[0])) else {
                continue;
            };
            if self.actions[index]["stack"].is_array() {
                continue;
            }
            let mut frames = Vec::new();
            for f in stack[1].as_array().into_iter().flatten().take(256) {
                let Some(i) = f[0].as_u64() else { continue };
                let file = data["files"][i as usize].as_str().unwrap_or_default();
                budget = budget
                    .checked_sub(file.len() + 128)
                    .context("trace stack limit exceeded")?;
                frames.push(json!({"file":file,"line":f[1],"column":f[2],"function":f[3]}));
            }
            self.actions[index]["stack"] = Value::Array(frames);
        }
        Ok(())
    }
    pub fn action(&self, key: &str) -> Result<&Value> {
        if let Ok(ordinal) = key.parse() {
            return nth(&self.actions, ordinal);
        }
        let mut matches = self.actions.iter().filter(|a| a["callId"] == key);
        let row = matches.next().context("unknown trace action")?;
        ensure!(
            matches.next().is_none(),
            "duplicate call ID in different contexts, use the action ordinal"
        );
        Ok(row)
    }
    pub fn brief(&self, row: &Value) -> Value {
        let start = number(&row["startTime"]);
        json!({"ordinal":row["ordinal"],"callId":row["callId"],"title":row["title"],"startTime":start-self.start,
            "duration":row["endTime"].as_f64().map(|end|(end-start).max(0.)),
            "status":if row["error"].is_null(){"passed"}else{"failed"},"error":row["error"]["message"]})
    }
    pub fn summary(&self) -> Value {
        let ctx = self
            .contexts
            .iter()
            .find(|v| !field(v, "browserName").is_empty())
            .or_else(|| self.contexts.first())
            .unwrap_or(&Value::Null);
        let failed_actions = self.actions.iter().filter(|a| !a["error"].is_null());
        let first = failed_actions
            .clone()
            .next()
            .map(|a| json!({"ordinal":a["ordinal"],"title":a["title"]}));
        let count = failed_actions.count();
        json!({"metadata":{"browser":ctx["browserName"],"viewport":ctx["options"]["viewport"],"platform":ctx["platform"],"testTitle":ctx["title"],"duration":(self.end-self.start).max(0.)},
            "actions":{"total":self.actions.len(),"passed":self.actions.len()-count,"failed":count,"firstFailed":first},
            "network":{"total":self.requests.len(),"ok":self.requests.iter().filter(|v|!failed(v)&&v["response"]["status"].as_u64().is_some_and(|s|s>=200)).count(),
                "errors":self.requests.iter().filter(|v|failed(v)).count()},
            "console":{"errors":self.errors.iter().filter(|v|v["type"]=="console").count()},
            "errors":{"total":self.errors.len(),"pageErrors":self.errors.iter().filter(|v|v["type"]=="pageError").count()},
            "contexts":self.contexts.len(),"attachments":self.attachments.len(),"frames":self.frames.len(),
            "images":self.images.len(),"coverageFiles":self.coverage.len(),"partial":self.partial})
    }
}

fn location(frame: &Value) -> Option<String> {
    frame["file"]
        .as_str()
        .map(|file| format!("{file}:{}:{}", frame["line"], frame["column"]))
}
