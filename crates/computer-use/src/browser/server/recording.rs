//! Recordings are scoped to their tracing dispatcher. A client chooses
//! matching rules. Only the trusted local driver grants file access.
//! Remote clients receive a stream even if their options include paths.
use super::{
    channel::{Channel, Command, Object, Outcome},
    operations::copy,
};
use crate::browser::{ApiTracing, HarOptions, HarRecording, actions::text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Store {
    hars: HashMap<Uuid, (String, HarRecording)>,
    pub files: Option<super::driver::files::Files>,
    targets: Arc<std::sync::Mutex<HashMap<Uuid, (String, Value)>>>,
    pub api: HashMap<String, Arc<RwLock<ApiTracing>>>,
}
impl Store {
    pub fn retire_api(&mut self, parent: &str) {
        if self.api.get(parent).is_some_and(|journal| {
            Arc::strong_count(journal) == 1 && journal.try_read().is_ok_and(|t| !t.is_active())
        }) {
            self.api.remove(parent);
        }
    }

    pub fn forget(&mut self, guid: &str, parent: &str) {
        self.hars.retain(|_, (owner, _)| owner != guid);
        self.targets
            .lock()
            .unwrap()
            .retain(|_, (owner, _)| owner != guid);
        self.api.remove(parent);
    }
}

pub(super) fn options(p: &Value) -> Result<HarOptions> {
    let mut settings = json!({});
    copy(p, &mut settings, "mode content");
    if let Some(pattern) = p.get("urlGlob") {
        settings["urlFilter"] = json!(pattern.as_str().context("expected a glob")?);
    } else if let Some(source) = p.get("urlRegexSource") {
        settings["urlFilter"] =
            json!({"regex":source,"flags":p["urlRegexFlags"].as_str().unwrap_or_default()});
    }
    Ok(serde_json::from_value(settings)?)
}

// Keep filenames out of the host's writer and the client's stack path.
// Trace titles and group locations are inert metadata. Group locations
// cannot implicitly grant access to source files.
pub(super) fn trace_command(method: &str, p: &Value, local: bool) -> Result<Value> {
    let mut out = json!({});
    out["action"] = json!(match method {
        "tracingStart" => {
            out["snapshots"] = json!({"dom":p["snapshotDom"]==true,"aria":p["snapshotAria"]==true,"screen":p["snapshotScreen"]==true});
            out["screenshots"] = json!(p["screencast"] == true);
            out["coverage"] = json!(p["coverage"] == true);
            "tracing-start"
        }
        "tracingStartChunk" => {
            if let Some(title) = p.get("title").or_else(|| p.get("name")) {
                out["title"] = title.clone();
            }
            "tracing-start-chunk"
        }
        "tracingGroup" => {
            copy(p, &mut out, "name location");
            "tracing-group"
        }
        "tracingGroupEnd" => "tracing-group-end",
        "tracingStopChunk" => {
            ensure!(
                matches!(p["mode"].as_str(), Some("archive" | "discard"))
                    || local && p["mode"] == "entries",
                "remote traces require archive mode"
            );
            out["discard"] = json!(p["mode"] == "discard");
            "tracing-stop-chunk"
        }
        "tracingStop" => {
            out["discard"] = json!(true);
            "tracing-stop"
        }
        _ => bail!("unknown tracing command"),
    });
    Ok(out)
}

impl Channel {
    pub(super) fn recording(
        &mut self,
        guid: &str,
        object: &Object,
        method: &str,
        p: &Value,
    ) -> Result<Command> {
        let parent = self
            .objects
            .get(&object.parent)
            .context("recording owner closed")?;
        let api = parent.kind == "APIRequestContext";
        let context = &object.scope.context;
        let mut options = if method == "harStart" {
            Some(options(&p["options"])?)
        } else {
            None
        };
        let export = method == "harExport";
        let files = self.recordings.files.clone();
        let entries = files.clone().filter(|_| p["mode"] == "entries");
        if export {
            ensure!(
                p["mode"] == "archive" || entries.is_some(),
                "remote HAR requires archive mode"
            );
        }
        let target = files
            .as_ref()
            .and(options.as_ref())
            .map(|_| (guid.to_owned(), p["options"].clone()));
        let targets = self.recordings.targets.clone();
        if !api {
            if let Some(options) = options.take() {
                let tab = if let Some(target) = p.get("page") {
                    let page = self
                        .objects
                        .get(text(target, "guid")?)
                        .context("page closed")?;
                    ensure!(
                        page.kind == "Page" && page.scope.context == *context,
                        "page belongs to another context"
                    );
                    Some(page.scope.tab.clone())
                } else {
                    None
                };
                let (id, handle) = self.browser.channel_har(
                    context,
                    tab,
                    options,
                    self.run,
                    p["options"]["recordOnRoute"] == true,
                )?;
                self.recordings.hars.insert(id, (guid.into(), handle));
                if let Some(target) = target {
                    targets.lock().unwrap().insert(id, target);
                }
                return Ok(Command::Reply(json!({"harId":id.to_string()})));
            }
            if export || method == "harRecordRequest" {
                let id = Uuid::parse_str(text(p, "harId")?)?;
                let (_, har) = self
                    .recordings
                    .hars
                    .get(&id)
                    .filter(|(owner, _)| owner == guid)
                    .context("unknown HAR recording")?;
                if !export {
                    let request = self
                        .objects
                        .get(text(&p["request"], "guid")?)
                        .context("request expired")?;
                    ensure!(
                        request.kind == "Request" && request.scope.context == *context,
                        "request belongs to another context"
                    );
                    har.record_request(request.data["index"].as_u64().context("unknown request")?)?;
                    return Ok(Command::Reply(Value::Null));
                }
                let (_, har) = self.recordings.hars.remove(&id).unwrap();
                return Ok(Command::Work(Box::pin(async move {
                    let archive = har.stop().await?;
                    let target = targets.lock().unwrap().remove(&id);
                    if let Some(files) = entries {
                        let (_, target) = target.context("missing HAR target")?;
                        return Ok(Outcome::Value(files.har(archive, target).await?));
                    }
                    Ok(Outcome::Archive(
                        tokio::task::spawn_blocking(move || archive.zip()).await??,
                    ))
                })));
            }
        }
        let args = if options.is_none() && !export {
            Some(trace_command(method, p, files.is_some())?)
        } else {
            None
        };
        let archive = if export {
            Some(Uuid::parse_str(text(p, "harId")?)?)
        } else {
            None
        };
        let trace = api.then(|| {
            self.recordings
                .api
                .entry(object.parent.clone())
                .or_default()
                .clone()
        });
        let browser = self.browser.view();
        let scope = object.scope.clone();
        let run = self.run;
        Ok(Command::Work(Box::pin(async move {
            let mut args = args.unwrap_or_default();
            let result = if let Some(trace) = trace {
                let mut trace = trace.write().await;
                if let Some(options) = options {
                    let id = trace.start_har(options)?;
                    if let Some(target) = target {
                        targets.lock().unwrap().insert(id, target);
                    }
                    return Ok(Outcome::Value(json!({"harId":id.to_string()})));
                }
                if let Some(id) = archive {
                    let har = trace.stop_har(id)?;
                    drop(trace);
                    let target = targets.lock().unwrap().remove(&id);
                    if let Some(files) = entries {
                        let (_, target) = target.context("missing API HAR target")?;
                        return Ok(Outcome::Value(files.har(har, target).await?));
                    }
                    return Ok(Outcome::Archive(
                        tokio::task::spawn_blocking(move || har.zip()).await??,
                    ));
                }
                Box::pin(trace.command(&args)).await?
            } else {
                args["context"] = json!(scope.context);
                args["_script"] = json!(run.to_string());
                Box::pin(browser.trace_command("", &args)).await?
            };
            if args["action"] == "tracing-start-chunk" {
                return Ok(Outcome::Value(
                    json!({"traceName":Uuid::new_v4().simple().to_string()}),
                ));
            }
            if let Some(encoded) = result["base64"].as_str() {
                let body = STANDARD.decode(encoded)?;
                if let Some(files) = entries {
                    return Ok(Outcome::Value(files.entries(body).await?));
                }
                return Ok(Outcome::Archive(body));
            }
            // A discarded chunk still has a structured response. The
            // client validates the object even when both fields are
            // absent, before resolving its pending stop operation.
            Ok(Outcome::Value(if args["action"] == "tracing-stop-chunk" {
                json!({})
            } else {
                Value::Null
            }))
        })))
    }
}
