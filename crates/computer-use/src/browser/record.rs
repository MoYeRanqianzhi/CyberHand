//! Record trusted document interactions as structured actions. Code
//! generation uses a closed set of methods and JSON-quoted arguments,
//! never JavaScript source supplied by a document or a recording file.
use super::{
    Frame,
    events::{Effect, State, Target},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

pub(super) const WORLD: &str = "CyberHand.Recorder";

#[derive(Deserialize)]
pub(super) struct Input {
    pub target: (String, String),
    pub action: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub node: Value,
    #[serde(default)]
    pub modifiers: u8,
}

// The registration is installed in all current and future documents of
// one native context. Every subscriber owns its own bounded input queue.
// A late subscriber cannot receive data queued for a previous binding.
pub(super) struct Observation {
    pub tab: String,
    pub frames: Vec<usize>,
    pub input: Input,
}

#[derive(Default)]
pub(super) struct Batch {
    pub items: Vec<Observation>,
    pub overflow: bool,
    bytes: usize,
}

pub(super) struct Feed {
    pub ready: Arc<Notify>,
    pub batch: Mutex<Batch>,
    pub attribute: String,
}

impl Feed {
    pub fn drain(&self) -> Batch {
        std::mem::take(&mut *self.batch.lock().unwrap())
    }
    fn push(&self, row: Option<Observation>, size: usize) {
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

struct Step {
    target: String,
    action: &'static str,
    argument: String,
}

impl Step {
    fn bytes(&self) -> usize {
        // Reserve room for syntax and input names in the interpreter's
        // source limit. Even a truncated recording must still compile.
        self.target.len() + self.argument.len() + 64
    }
}

pub(super) struct Recording {
    pub key: String,
    pub run: Option<Uuid>,
    pub feed: Option<Arc<Feed>>,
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
                format!(
                    ",({})([], 'semantics', {{}}),{}",
                    include_str!("selectors.js"),
                    json!(f.attribute)
                )
            })
            .unwrap_or_default();
        format!(
            "({})({}{options})",
            include_str!("recorder.js"),
            json!(self.key)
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
                || (last.action == "click"
                    && matches!(step.action, "dblclick" | "fill" | "secret")))
        {
            self.bytes -= self.steps.pop().unwrap().bytes()
        }
        if self.bytes + step.bytes() > 126 << 10 || self.steps.len() >= 2048 {
            self.truncated = true;
            return;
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
        if self.steps.last().is_some_and(|s| {
            matches!(
                s.action,
                "click" | "dblclick" | "press" | "check" | "uncheck"
            )
        }) {
            // The preceding user action already triggered this navigation.
            // Replaying it separately can submit a form a second time.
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
        let (by, name) = input.target;
        let arg = json!(name);
        target.push_str(&match by.as_str() {
            "label" => format!(".getByLabel({arg}, {{exact:true}})"),
            "test" => format!(".getByTestId({arg})"),
            "link" | "button" => format!(".getByRole(\"{by}\", {{name:{arg}, exact:true}})"),
            "css" => format!(".locator({arg})"),
            _ => return,
        });
        let (action, argument) = match input.action.as_str() {
            "click" | "dblclick" => {
                let button = match input.value.as_str() {
                    Some("middle" | "right") => format!("{{button:{}}}", input.value),
                    _ => String::new(),
                };
                (
                    if input.action == "dblclick" {
                        "dblclick"
                    } else {
                        "click"
                    },
                    button,
                )
            }
            "check" => ("check", String::new()),
            "uncheck" => ("uncheck", String::new()),
            "fill" => ("fill", input.value.to_string()),
            "secret" => ("secret", String::new()),
            "files" => ("files", String::new()),
            "select" => ("selectOption", input.value.to_string()),
            "press" => ("press", input.value.to_string()),
            _ => return,
        };
        self.append(Step {
            target,
            action,
            argument,
        });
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
                        tab,
                        frames: frame_path(&frames, &frame)?,
                        input: serde_json::from_str(payload).ok()?,
                    })
                })();
                feed.push(row, payload.len());
            } else if p["overflow"] == true {
                recorder.truncated = true
            } else if let Some(payload) = p["payload"].as_str() {
                recorder.record(&frames, &frame, payload)
            }
        }
    }
}
