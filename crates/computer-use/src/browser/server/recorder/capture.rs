//! Windowless recording uses the same input reducer and source generator
//! as the inspector. Only the owner of the registration may read a batch.
use super::{Listener, Panel, program::Program, validate_attribute};
use crate::browser::{
    Engine, Tab,
    record::{Entry, Feed, Input, Observation, Recording, public_address},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// A complete multi-page replay program. Inputs name the values
/// deliberately left out of the generated source.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct RecordedProgram {
    pub language: String,
    pub code: String,
    pub actions: usize,
    pub inputs: Vec<String>,
}

impl RecordedProgram {
    fn from_reply(mut reply: Value) -> Result<Self> {
        let result = reply["result"].take();
        ensure!(
            result["truncated"] != true,
            "recording exceeded its event or program limit"
        );
        Ok(serde_json::from_value(result)?)
    }
}

// The two transports use identical commands and ownership checks.
// Keep the public interface independent of the protocol envelope.
macro_rules! recording_api {
    ($browser:ty) => {
        impl $browser {
            /// Record trusted input in this context, including future pages
            /// and popups, without opening a window. Only replay settings
            /// apply. The default output language is CyberHand script.
            pub async fn start_recording(&mut self, context: Option<&str>, options: super::RecorderOptions) -> Result<()> {
                self.execute(json!({"action":"recording-start","contextWide":true,
                    "context":context.unwrap_or_default(),"options":options})).await?;
                Ok(())
            }

            /// Render the accumulated actions without ending the recording.
            pub async fn read_recording(&mut self, context: Option<&str>) -> Result<RecordedProgram> {
                RecordedProgram::from_reply(self.execute(json!({"action":"recording-read",
                    "contextWide":true,"context":context.unwrap_or_default()})).await?)
            }

            /// Detach the context recording and render its final program.
            /// An incomplete sequence fails instead of returning runnable code.
            pub async fn stop_recording(&mut self, context: Option<&str>) -> Result<RecordedProgram> {
                RecordedProgram::from_reply(self.execute(json!({"action":"recording-stop",
                    "contextWide":true,"context":context.unwrap_or_default()})).await?)
            }
        }
    };
}
recording_api!(crate::browser::Browser);
recording_api!(crate::browser::PlaywrightBrowser);

pub(in crate::browser) struct ContextRecording {
    listener: Listener,
    language: String,
}

impl Feed {
    // Keep control signals in the same queue as input, so a popup can
    // only augment the click preceding it, even across a deferred read.
    pub(in crate::browser) fn page_event(&self, tab: &str, event: &str, data: &Value) {
        let (entry, extra) = match event {
            "framenavigated" if data["parentId"].is_null() => {
                let Some(address) = data["url"].as_str().and_then(public_address) else {
                    return;
                };
                let n = address.len();
                (Entry::Navigation(tab.into(), address), n)
            }
            "close" => (Entry::Closed(tab.into()), 0),
            "popup" => {
                let Some(id) = data["id"].as_str() else {
                    return;
                };
                (
                    Entry::Signal(tab.into(), "popup", Some(id.into())),
                    id.len(),
                )
            }
            "download" => (Entry::Signal(tab.into(), "download", None), 0),
            "dialog" => (Entry::Signal(tab.into(), "dialog", None), 0),
            _ => return,
        };
        self.push(Some(entry), tab.len() + extra);
    }

    // The remote source text, page aliases and filenames are untrusted.
    // Reconstruct only typed actions, always masking unclassified fills.
    pub(in crate::browser) fn remote_action(&self, tab: &Tab, data: &Value) {
        let size = data.to_string().len();
        let row = (|| {
            if size > 128 << 10 {
                return None;
            }
            let input = Input::remote(data)?;
            Some(Entry::Action(Observation {
                tab: tab.id.clone(),
                url: public_address(&tab.url),
                frames: Vec::new(),
                input,
            }))
        })();
        self.push(row, size + tab.id.len() + tab.url.len().min(8192));
    }
}

impl Recording {
    pub(in crate::browser) fn context(
        engine: Engine,
        id: Uuid,
        owner: Option<Uuid>,
        p: &Value,
    ) -> Result<Self> {
        let options = &p["options"];
        ensure!(
            options.is_null() || options.is_object(),
            "expected recorder options"
        );
        let attribute = options["testIdAttributeName"]
            .as_str()
            .unwrap_or("data-testid");
        validate_attribute(attribute)?;
        let language = options["language"].as_str().unwrap_or("cyberhand");
        ensure!(
            matches!(
                language,
                "cyberhand"
                    | "javascript"
                    | "playwright-test"
                    | "python"
                    | "python-async"
                    | "python-pytest"
                    | "java"
                    | "java-junit"
                    | "csharp"
                    | "csharp-mstest"
                    | "csharp-nunit"
                    | "csharp-xunit"
            ),
            "unsupported recording language"
        );
        let mut settings = if options.is_null() {
            json!({})
        } else {
            options.clone()
        };
        settings["language"] = json!(language);
        let program = Program::new(engine, attribute, &settings)?;
        let feed = Arc::new(Feed {
            ready: Default::default(),
            batch: Default::default(),
            attribute: attribute.into(),
            picker: None,
            auto_expect: false,
        });
        let mut history = Self::new("", owner);
        history.feed = Some(feed.clone());
        history.program = Some(Box::new(ContextRecording {
            language: language.into(),
            listener: Listener {
                registration: Some(id),
                panel: Some(Panel::document(id, program)),
                key: history.key.clone(),
                feed,
                overflow: false,
                pages: Default::default(),
                next_page: 0,
                last: None,
                next_signal: 0,
                language: super::Language::new(&settings["language"]),
                portable: language == "cyberhand",
            },
        }));
        Ok(history)
    }
}

impl ContextRecording {
    pub(in crate::browser) fn output(&mut self, p: &Value) -> Value {
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut dropped = false;
        self.listener.collect(|tab, mut row| {
            if p["recorderEvents"] != true || dropped {
                return;
            }
            row["tab"] = json!(tab);
            bytes += row.to_string().len();
            if bytes > 1 << 20 {
                dropped = true;
                return;
            }
            events.push(row)
        });
        self.listener.overflow |= dropped;
        let view = self.listener.panel.as_ref().unwrap().view.borrow();
        let truncated = self.listener.overflow || !view.error.is_empty();
        let mut result =
            json!({"actions":view.lines.len(),"truncated":truncated,"language":self.language});
        if p["recorderEvents"] == true {
            result["events"] = Value::Array(events)
        }
        if p["eventsOnly"] != true {
            // A missing step can submit a partially completed form. Report
            // the loss but never publish that sequence as a replay program.
            if !truncated {
                result["code"] = json!(view.source())
            }
            result["inputs"] = json!(
                ["secret", "files"]
                    .into_iter()
                    .filter(|key| {
                        let marker = format!("(inputs.{key})");
                        view.lines.iter().any(|line| line.contains(&marker))
                    })
                    .collect::<Vec<_>>()
            );
        }
        result
    }
}
