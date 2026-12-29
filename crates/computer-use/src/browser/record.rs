//! Record trusted document interactions as structured actions. Code
//! generation uses a closed set of methods and JSON-quoted arguments,
//! never JavaScript source supplied by a document or a recording file.
use super::{
    Frame,
    events::{Effect, State, Target},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use uuid::Uuid;

pub(super) const WORLD: &str = "CyberHand.Recorder";

#[derive(Deserialize)]
pub(super) struct Input {
    pub target: (String, String),
    // Only the typed channel decoder below may build a program expression.
    // Never deserialize it from the document's input binding.
    #[serde(skip)]
    pub portable: Option<String>,
    pub action: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub node: Value,
    #[serde(default)]
    pub modifiers: u8,
    #[serde(default)]
    pub position: Option<[f64; 2]>,
    #[serde(default)]
    pub count: u8,
}

// The registration is installed in all current and future documents of
// one native context. Every subscriber owns its own bounded input queue.
// A late subscriber cannot receive data queued for a previous binding.
pub(super) struct Observation {
    pub tab: String,
    // The first action can arrive before the inspector sees navigation
    // or on a tab already open when recording started. Capture the page
    // address at the action itself, never from a later active tab.
    pub url: Option<String>,
    pub frames: Vec<usize>,
    pub input: Input,
}

// Source files can be shared. Never retain local paths, credentials,
// query parameters or fragments in the panel's input queue.
pub(super) fn public_address(url: &str) -> Option<String> {
    if url.len() > 8192
        || !(url.starts_with("http://") || url.starts_with("https://"))
        || url.contains(['?', '#'])
    {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    (parsed.username().is_empty() && parsed.password().is_none()).then(|| parsed.into())
}

// A direct navigation is a boundary between inputs even if the
// recorder thread has not consumed the previous input yet. Queue it
// with those inputs, without retaining a potentially private address.
pub(super) enum Entry {
    Action(Observation),
    Direct(String),
    // Program output follows protocol order even if the host reads
    // only at the end of a long interaction across several pages.
    Navigation(String, String),
    Closed(String),
    Signal(String, &'static str, Option<String>),
}

#[derive(Default)]
pub(super) struct Batch {
    pub items: Vec<Entry>,
    pub overflow: bool,
    bytes: usize,
}

pub(super) struct Feed {
    pub ready: Arc<Notify>,
    pub batch: Mutex<Batch>,
    pub attribute: String,
    // A picker suppresses normal activation and emits just the chosen
    // locator or assertion. Regular recordings leave this unset.
    pub picker: Option<&'static str>,
    pub auto_expect: bool,
}

impl Feed {
    pub fn drain(&self) -> Batch {
        std::mem::take(&mut *self.batch.lock().unwrap())
    }
    pub fn push(&self, row: Option<Entry>, size: usize) {
        let mut batch = self.batch.lock().unwrap();
        if let Some(row) = row
            && !batch.overflow
            && batch.items.len() < 1024
            && batch.bytes + size <= 2 << 20
        {
            batch.items.push(row);
            batch.bytes += size;
        } else {
            batch.overflow = true;
        }
        self.ready.notify_one();
    }
}

// Preserve the channel bit order for both pointer and keyboard input.
// In particular a literal plus key does not have to be split out of a chord.
pub(super) fn modifier_names(flags: u8) -> Vec<&'static str> {
    ["Alt", "Control", "Meta", "Shift"]
        .into_iter()
        .enumerate()
        .filter_map(|(i, k)| (flags & (1 << i) != 0).then_some(k))
        .collect()
}

pub(super) fn chord(flags: u8, key: &str) -> String {
    let mut keys = modifier_names(flags);
    keys.push(key);
    keys.join("+")
}

struct Step {
    clicks: u8,
    target: String,
    action: &'static str,
    argument: String,
}

impl Step {
    fn click(
        target: String,
        button: &str,
        flags: u8,
        count: u64,
        position: Option<Value>,
    ) -> Option<Self> {
        let mut args = json!({});
        match button {
            "left" => {}
            "right" | "middle" => args["button"] = json!(button),
            _ => return None,
        }
        if flags != 0 {
            args["modifiers"] = json!(modifier_names(flags))
        }
        if let Some(point) = position {
            args["position"] = point
        }
        let action = match count {
            1 => "click",
            2 => "dblclick",
            3..=64 => {
                args["clickCount"] = json!(count);
                "click"
            }
            _ => return None,
        };
        let argument = if args.as_object()?.is_empty() {
            String::new()
        } else {
            args.to_string()
        };
        Some(Self {
            target,
            action,
            argument,
            clicks: count as u8,
        })
    }

    fn bytes(&self) -> usize {
        // Reserve room for syntax and input names in the interpreter's
        // source limit. Even a truncated recording must still compile.
        self.target.len() + self.argument.len() + 64
    }
}

// A click can cause multiple commits, including client-side redirects.
// A later address-bar navigation on the same page must not be suppressed
// forever. An explicit controller command ends the association immediately.
#[derive(Default)]
pub(super) struct Navigation {
    input: Option<Instant>,
}
impl Navigation {
    pub fn input(&mut self) {
        self.input = Some(Instant::now());
    }
    pub fn direct(&mut self) {
        self.input = None;
    }
    pub fn follows_input(&self) -> bool {
        self.input
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }
}

pub(super) struct Recording {
    pub key: String,
    pub run: Option<Uuid>,
    pub feed: Option<Arc<Feed>>,
    // Only an explicitly requested context export owns a program.
    // Inspectors and independent protocol subscriptions use their own
    // feeds and must never be readable through recording-read.
    pub program: Option<Box<super::server::ContextRecording>>,
    pub navigation: Navigation,
    steps: Vec<Step>,
    bytes: usize,
    truncated: bool,
}

impl Recording {
    pub fn new(url: &str, run: Option<Uuid>) -> Self {
        let mut result = Self {
            key: format!("__ch_record_{}", Uuid::new_v4().simple()),
            run,
            feed: None,
            program: None,
            navigation: Navigation::default(),
            steps: vec![],
            bytes: 0,
            truncated: false,
        };
        result.navigate(url);
        result
    }
    pub fn params(&self) -> Value {
        json!({"name":self.key,"executionContextName":WORLD})
    }
    pub fn source(&self) -> String {
        let options = self
            .feed
            .as_ref()
            .map(|f| {
                let collect = if f.picker == Some("assertSnapshot") {
                    include_str!("aria.js")
                } else {
                    "null"
                };
                format!(
                    ",{},{},{},({collect}\n)",
                    json!(f.attribute),
                    json!(f.picker),
                    f.auto_expect
                )
            })
            .unwrap_or_default();
        format!(
            "({})({},({})([], 'semantics', {{}}){options})",
            include_str!("recorder.js"),
            json!(self.key),
            include_str!("selectors.js"),
        )
    }
    pub fn cleanup(&self, target: &Target, effects: &mut Vec<Effect>) {
        effects.push((
            target.session.clone(),
            "Runtime.removeBinding",
            json!({"name":self.key}),
        ));
        for world in target.record_worlds.keys() {
            effects.push((target.session.clone(),"Runtime.callFunctionOn",json!({
                "executionContextId":world,"functionDeclaration":"function(key){globalThis[key]?.dispose?.()}",
                "arguments":[{"value":self.key}],"returnByValue":true
            })));
        }
    }
    fn append(&mut self, step: Step) {
        if self.truncated {
            return;
        }
        if let Some(last) = self.steps.last()
            && last.target == step.target
            && ((last.action == step.action
                && matches!(step.action, "fill" | "secret" | "selectOption" | "files"))
                || (last.clicks > 0 && step.clicks == last.clicks + 1)
                || (last.action == "click" && matches!(step.action, "fill" | "secret")))
        {
            self.bytes -= self.steps.pop().unwrap().bytes()
        }
        if self.bytes + step.bytes() > 126 << 10 || self.steps.len() >= 2048 {
            self.truncated = true;
            return;
        }
        if !matches!(step.action, "goto" | "address") {
            self.navigation.input();
        }
        self.bytes += step.bytes();
        self.steps.push(step)
    }

    pub fn navigate(&mut self, url: &str) {
        let Ok(address) = url::Url::parse(url) else {
            return;
        };
        if !matches!(address.scheme(), "https" | "http") {
            return;
        }
        if self.navigation.follows_input() {
            return;
        }
        let sensitive = !address.username().is_empty()
            || address.password().is_some()
            || address.query_pairs().any(|(name, _)| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "token"
                        | "access_token"
                        | "key"
                        | "api_key"
                        | "password"
                        | "code"
                        | "signature"
                )
            })
            || address.fragment().is_some();
        self.append(Step {
            clicks: 0,
            target: "page".into(),
            action: if sensitive { "address" } else { "goto" },
            argument: if sensitive {
                String::new()
            } else {
                json!(url).to_string()
            },
        });
    }
    fn record(&mut self, frames: &[Frame], frame: &str, payload: &str) {
        if payload.len() > 128 << 10 {
            self.truncated = true;
            return;
        }
        let Ok(input) = serde_json::from_str::<Input>(payload) else {
            return;
        };
        let Some(mut target) = frame_locator(frames, frame) else {
            return;
        };
        let (by, name) = &input.target;
        let arg = json!(name);
        target.push_str(&match by.as_str() {
            "label" => format!(".getByLabel({arg}, {{exact:true}})"),
            "test" => format!(".getByTestId({arg})"),
            "link" | "button" => format!(".getByRole(\"{by}\", {{name:{arg}, exact:true}})"),
            "css" => format!(".locator({arg})"),
            _ => return,
        });
        if let Some(step) = input.step(target) {
            self.append(step)
        }
    }

    /// Convert a structured Playwright action into this recorder's
    /// restricted replay format. The peer's code, file names, handles and
    /// expression strings are never evaluated or used as host paths.
    pub(super) fn remote(&mut self, data: &Value) {
        if self.truncated {
            return;
        }
        if let Some(step) = remote_step(data) {
            self.append(step);
        } else {
            // Keep a usable prefix when a peer sends an unsupported
            // action. Continuing across a missing step can target the
            // wrong document or submit a partially filled form.
            self.truncated = true;
        }
    }

    pub fn snapshot(&mut self, p: &Value) -> Value {
        match self.program.as_mut() {
            Some(program) => program.output(p),
            None => self.output(),
        }
    }

    pub fn output(&self) -> Value {
        let mut inputs = Vec::new();
        let mut lines = Vec::new();
        for step in &self.steps {
            let method = match step.action {
                "secret" => Some("fill"),
                "files" => Some("setInputFiles"),
                "address" => Some("goto"),
                _ => None,
            };
            let line = if let Some(method) = method {
                let key = format!("{}{}", step.action, inputs.len() + 1);
                inputs.push(key.clone());
                format!("await {}.{method}(inputs.{key})", step.target)
            } else {
                format!("await {}.{}({})", step.target, step.action, step.argument)
            };
            lines.push(line);
        }
        let params = if inputs.is_empty() {
            "page"
        } else {
            "page, inputs"
        };
        if !inputs.is_empty() {
            // Ask for all missing values before replaying even the first
            // navigation. An incomplete form may already have side effects.
            lines.insert(0,format!("for (const key of {}) if (inputs?.[key] == null) throw new Error('Missing input ' + key)",json!(inputs)));
        }
        let code = format!("async ({params}) => {{\n    {}\n}}", lines.join("\n    "));
        json!({"code":code,"actions":self.steps.len(),"inputs":inputs,"truncated":self.truncated})
    }
}

fn replayable(parts: &Value) -> bool {
    let Some(steps) = parts.as_array() else {
        return false;
    };
    !steps.is_empty()
        && steps.iter().all(|s| match s["by"].as_str() {
            Some(
                "css" | "xpath" | "text" | "label" | "testId" | "placeholder" | "altText" | "title"
                | "nth" | "role" | "ariaTemplate",
            ) => true,
            Some("and" | "or" | "within") => replayable(&s["value"]),
            Some("filter") => ["has", "hasNot"]
                .iter()
                .all(|key| s["value"].get(*key).is_none_or(replayable)),
            _ => false,
        })
}

impl Input {
    pub(super) fn remote(data: &Value) -> Option<Self> {
        let selector = data["selector"].as_str()?;
        let locator = super::server::read_portable(selector).ok()?;
        let mut target = String::new();
        for frame in locator["frames"].as_array()? {
            target.push_str(&format!(".frameLocator({frame})"));
        }
        // Combinators and has/hasNot carry their own selectors. A custom
        // selector anywhere in the tree would depend on a foreign factory.
        if !locator["frames"]
            .as_array()?
            .iter()
            .chain([&locator["target"]])
            .all(replayable)
        {
            return None;
        }
        target.push_str(&format!(".locator({})", locator["target"]));
        let flags = data["modifiers"].as_u64().unwrap_or(0);
        if flags > 15 {
            return None;
        }
        let mut count = 1;
        let mut position = None;
        // Some recorders send cleartext for every control. Values
        // with no sensitivity flag must always be substituted.
        let (action, value) = match data["name"].as_str()? {
            "click" => {
                count = u8::try_from(data["clickCount"].as_u64().unwrap_or(1)).ok()?;
                if !(1..=64).contains(&count) {
                    return None;
                }
                if let Some(p) = data.get("position") {
                    position = Some([p["x"].as_f64()?, p["y"].as_f64()?]);
                }
                let button = data["button"].as_str().unwrap_or("left");
                if !matches!(button, "left" | "middle" | "right") {
                    return None;
                }
                ("click", json!(button))
            }
            "fill" if data["sensitive"] == false => ("fill", json!(data["text"].as_str()?)),
            "fill" => ("secret", Value::Null),
            "setInputFiles" => ("files", Value::Null),
            "press" => ("press", json!(data["key"].as_str()?)),
            "select" if data["options"].as_array()?.iter().all(Value::is_string) => {
                ("select", data["options"].clone())
            }
            op @ ("check" | "uncheck") => (op, Value::Null),
            _ => return None,
        };
        Some(Self {
            action: action.into(),
            value,
            node: Value::Null,
            modifiers: flags as u8,
            position,
            count,
            target: ("css".into(), selector.into()),
            portable: Some(target),
        })
    }

    fn step(self, target: String) -> Option<Step> {
        let (action, argument) = match self.action.as_str() {
            "click" => {
                let point = self.position.map(|[x, y]| json!({"x":x,"y":y}));
                return Step::click(
                    target,
                    self.value.as_str().unwrap_or(""),
                    self.modifiers,
                    self.count.into(),
                    point,
                );
            }
            "check" => ("check", String::new()),
            "uncheck" => ("uncheck", String::new()),
            "fill" => ("fill", self.value.to_string()),
            "secret" => ("secret", String::new()),
            "files" => ("files", String::new()),
            "select" => ("selectOption", self.value.to_string()),
            "press" => {
                let key = self.value.as_str()?;
                ("press", json!(chord(self.modifiers, key)).to_string())
            }
            _ => return None,
        };
        Some(Step {
            clicks: 0,
            target,
            action,
            argument,
        })
    }
}

fn remote_step(data: &Value) -> Option<Step> {
    let mut input = Input::remote(data)?;
    let target = format!("page{}", input.portable.take()?);
    input.step(target)
}

// The sibling index comes from the tab's frame tree, never from a page-
// supplied selector. Nested frames remain addressable across origins.
fn frame_path(frames: &[Frame], id: &str) -> Option<Vec<usize>> {
    let mut frame = frames.iter().find(|f| f.id == id)?;
    let mut path = Vec::new();
    while let Some(parent) = &frame.parent_id {
        if path.len() >= 128 {
            return None;
        }
        let index = frames
            .iter()
            .filter(|f| f.parent_id.as_ref() == Some(parent))
            .position(|f| f.id == frame.id)?;
        path.push(index);
        frame = frames.iter().find(|f| f.id == *parent)?;
    }
    path.reverse();
    Some(path)
}

fn frame_locator(frames: &[Frame], id: &str) -> Option<String> {
    let mut result = String::from("page");
    for i in frame_path(frames, id)? {
        result.push_str(&format!(".frameLocator(\"iframe,frame\").nth({i})"));
    }
    Some(result)
}

impl State {
    // This runs on the wire just before sending the command so an
    // earlier trusted click cannot consume the explicit request.
    pub fn recording_navigation(&mut self, session: &str, frame: &Value) {
        if self.scripts.is_empty() {
            return;
        }
        let Some(page) = self.targets.iter().find(|t| {
            t.session == session && t.info.kind == "page" && (frame.is_null() || frame == &t.native)
        }) else {
            return;
        };
        for recorder in self
            .scripts
            .iter_mut()
            .filter(|s| {
                s.context == page.info.context
                    && s.tab.as_ref().is_none_or(|id| *id == page.info.id)
            })
            .filter_map(|s| s.recording.as_mut())
        {
            if let Some(feed) = &recorder.feed {
                if feed.picker.is_none() {
                    feed.push(
                        Some(Entry::Direct(page.info.id.clone())),
                        page.info.id.len(),
                    );
                }
            } else {
                recorder.navigation.direct();
            }
        }
    }

    pub fn record_action(&mut self, session: &str, p: &Value) {
        let Some(target) = self.find(session) else {
            return;
        };
        let Some(frame) = p["executionContextId"]
            .as_i64()
            .and_then(|id| target.record_worlds.get(&id))
            .cloned()
        else {
            return;
        };
        let Some(tab) = self.page_owner(session) else {
            return;
        };
        let Some(page) = self.targets.iter().find(|t| t.info.id == tab) else {
            return;
        };
        let frames = self.frames_for(&page.session);
        let Some(name) = p["name"].as_str() else {
            return;
        };
        let context = &page.info.context;
        if let Some(recorder) = self
            .scripts
            .iter_mut()
            .filter(|s| s.context == *context && s.tab.as_ref().is_none_or(|id| *id == tab))
            .filter_map(|s| s.recording.as_mut())
            .find(|rec| rec.key == name)
        {
            if let Some(feed) = &recorder.feed {
                let payload = p["payload"].as_str().unwrap_or_default();
                let row = (|| {
                    if p["overflow"] == true || payload.len() > 128 << 10 {
                        return None;
                    }
                    Some(Observation {
                        url: public_address(&page.info.url),
                        tab,
                        frames: frame_path(&frames, &frame)?,
                        input: serde_json::from_str(payload).ok()?,
                    })
                })();
                let size = payload.len()
                    + row
                        .as_ref()
                        .and_then(|r| r.url.as_ref())
                        .map_or(0, String::len);
                feed.push(row.map(Entry::Action), size);
            } else if p["overflow"] == true {
                recorder.truncated = true
            } else if let Some(payload) = p["payload"].as_str() {
                recorder.record(&frames, &frame, payload)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_actions_use_only_typed_arguments_and_mask_unclassified_fields() {
        let mut capture = Recording::new("", None);
        capture.remote(
            &json!({"name":"fill","selector":"internal:role=textbox","text":"never export"}),
        );
        capture.remote(
            &json!({"name":"fill","selector":"internal:role=textbox","text":"no export either"}),
        );
        capture.remote(&json!({"name":"click","selector":"iframe >> nth=1 >> internal:control=enter-frame >> internal:role=button[name=\"A\"i]","button":"right","clickCount":2,"code":"untrustedSource()"}));
        capture.remote(&json!({"name":"setInputFiles","selector":"input","files":["privatePath"]}));
        let result = capture.output();
        assert_eq!(result["actions"], 3);
        assert_eq!(result["truncated"], false);
        assert_eq!(result["inputs"], json!(["secret1", "files2"]));
        let code = result["code"].as_str().unwrap();
        assert!(code.contains(".frameLocator(") && code.contains(".dblclick("));
        for value in ["export", "untrustedSource", "privatePath"] {
            assert!(!code.contains(value));
        }
        assert!(
            remote_step(
                &json!({"name":"click","selector":r#"span >> internal:has="foreign=button""#})
            )
            .is_none()
        );
        capture.remote(&json!({"name":"evaluate","selector":"input","code":"untrustedSource()"}));
        assert_eq!(capture.output()["truncated"], true);
    }
}
