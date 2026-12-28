//! Recording identities are local, just like page and element handles.
//! A script may choose a destination authorized by its host. That path
//! never crosses the browser connection, in either direction.
use super::{PlaywrightBrowser, commands::fields, state::State};
use crate::browser::{
    HarArchive, HarContent, HarFilter, HarMode, actions::text, archive, callbacks::run_id,
    events::Effect, network::har, read_har,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Recordings {
    traces: HashMap<String, Trace>,
    hars: HashMap<Uuid, Har>,
}
struct Trace {
    owner: Option<Uuid>,
    chunk: bool,
    source: Option<(String, String)>,
}
#[derive(Clone)]
struct Har {
    trace: String,
    remote: String,
    owner: Option<Uuid>,
    kind: String,
    route: Option<Value>,
    destination: Option<(String, Value)>,
    mode: HarMode,
    content: Option<HarContent>,
}
impl Recordings {
    pub fn forget(&mut self, id: &str) {
        self.traces.remove(id);
        self.hars.retain(|_, h| h.trace != id);
    }
}

impl State {
    fn tracing(&self, context: &str) -> Result<String> {
        let guid = self.guid(context, "BrowserContext")?;
        let trace = self.target(&self.objects[guid].init, "tracing", "Tracing")?;
        ensure!(trace.parent == guid, "tracing belongs to another context");
        Ok(trace.id.clone())
    }

    // Route processing must notify the recorder before the network
    // continuation. Resolve both IDs in the same connection generation.
    pub(super) fn har_hits(&self, hits: Vec<(Uuid, String, Value)>) -> Result<Vec<Effect>> {
        let mut effects = Vec::with_capacity(hits.len());
        for (key, request, _) in hits {
            if let Some(h) = self.recordings.hars.get(&key) {
                let trace = self.guid(&h.trace, "Tracing")?;
                let req = self.guid(&request, "Request")?;
                effects.push((
                    trace.into(),
                    "harRecordRequest",
                    json!({"harId":h.remote,"request":{"guid":req}}),
                ));
            }
        }
        Ok(effects)
    }
}

// Recompute resource names from their actual contents. A manifest may
// refer only to bytes carried inside the archive, never to a local file.
fn har_result(
    bytes: Vec<u8>,
    mode: HarMode,
    content: HarContent,
    zip: bool,
    filter: Option<regex::Regex>,
) -> Result<Value> {
    let mut manifest = read_har(&bytes, |_, _| bail!("expected a self-contained HAR"))?;
    let entries = manifest
        .pointer_mut("/log/entries")
        .context("missing HAR entries")?
        .take();
    let mut archive = HarArchive {
        manifest: json!({"log":manifest["log"].take()}),
        ..Default::default()
    };
    archive.manifest["log"]["entries"] = json!([]);
    for entry in entries.as_array().context("invalid HAR entries")? {
        let url = text(&entry["request"], "url")?;
        ensure!(entry["response"].is_object(), "invalid HAR response");
        if filter.as_ref().is_none_or(|re| re.is_match(url)) {
            archive.add(entry.clone(), mode, content)?;
        }
    }
    archive.result(zip)
}

impl PlaywrightBrowser {
    // A one-shot export reads the retained request journal. It does
    // not install a route or issue a fresh request to recover a body.
    pub(super) async fn save_har(&self, tab: &str, p: &Value, limit: Duration) -> Result<Value> {
        let options = har::options(p)?;
        let filter = options
            .url_filter
            .as_ref()
            .map(|f| crate::browser::route::url_pattern(&json!(f)))
            .transpose()?;
        let mut params = fields(p, "filter");
        params["all"] = json!(true);
        params["static"] = json!(true);
        let requests = self.network(tab, "requests", &params, limit).await?;
        let mut archive =
            HarArchive::new(self.engine.family(), &self.version, options.mode, vec![]);
        let mut size = 0;
        for row in requests.as_array().unwrap() {
            if filter
                .as_ref()
                .is_some_and(|re| !re.is_match(row["url"].as_str().unwrap_or_default()))
            {
                continue;
            }
            if !row["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("http://") || url.starts_with("https://"))
            {
                continue;
            }
            // Use the retained channel objects to read wire fields. The
            // lightweight list intentionally omits browser-added headers.
            let row = &self.network(tab, "har-metadata", row, limit).await?;
            let Some(mut entry) = crate::browser::network::har_metadata(row)? else {
                continue;
            };
            if options.content != HarContent::Omit {
                if let Some(body) = row["requestBodyBase64"].as_str() {
                    har::entity(
                        &mut entry,
                        body,
                        true,
                        crate::browser::network::mime(&row["requestHeaders"]),
                    );
                    entry["request"]["bodySize"] = json!(STANDARD.decode(body)?.len());
                }
                if row["finished"] == true
                    && row["status"].is_number()
                    && row["status"] != 204
                    && row["method"] != "HEAD"
                    && row["redirectedTo"].is_null()
                {
                    let content = &mut entry["response"]["content"];
                    match self.network(tab, "response-body", row, limit).await {
                        Ok(body) => {
                            let data = text(&body, "base64")?;
                            content["size"] = json!(STANDARD.decode(data)?.len());
                            content["encoding"] = json!("base64");
                            content["text"] = json!(data);
                        }
                        Err(e) => content["_error"] = json!(e.to_string()),
                    }
                }
            }
            size += entry.to_string().len();
            ensure!(
                size <= 48 << 20,
                "archive exceeds 48 MiB. Filter URLs or omit content"
            );
            archive.add(entry, options.mode, options.content)?;
        }
        let zip = har::zipped(p);
        tokio::task::spawn_blocking(move || archive.result(zip)).await?
    }

    async fn trace_rpc(
        &self,
        trace: &str,
        method: &str,
        p: Value,
        limit: Duration,
    ) -> Result<Value> {
        let guid = self
            .rpc
            .state(|s| s.guid(trace, "Tracing").map(String::from))?;
        self.rpc.call(&guid, method, p, limit).await
    }

    // Reserve disposal before requesting the export. Dropping a future
    // during a stream read closes the cursor before deleting its parent.
    async fn recording_bytes(
        &self,
        trace: &str,
        method: &str,
        args: Value,
        limit: Duration,
        discard: bool,
    ) -> Result<Vec<u8>> {
        let mut release = self.rpc.reserve_release().await?;
        let response = self.trace_rpc(trace, method, args, limit).await?;
        let id = self.rpc.state(|s| -> Result<_> {
            let artifact = s.target(&response, "artifact", "Artifact")?;
            ensure!(
                artifact.parent == s.guid(trace, "Tracing")?,
                "foreign recording artifact"
            );
            Ok(artifact.id.clone())
        })?;
        release.arm(id.clone(), "Artifact", "delete", json!({}));
        let mut bytes = Vec::new();
        if !discard {
            // Apply the ZIP reader's bound before allocating the whole
            // response. Large ordinary downloads stream directly to disk.
            self.copy_artifact(&id, &mut bytes, limit, 64 << 20).await?;
        }
        Ok(bytes)
    }

    pub(super) async fn release_recordings(&self, run: Option<Uuid>) {
        let owned = |owner: Option<Uuid>| owner.is_some() && (run.is_none() || run == owner);
        let (traces, hars) = self.rpc.state(|s| {
            let traces = s
                .recordings
                .traces
                .extract_if(|_, t| owned(t.owner))
                .collect::<Vec<_>>();
            let hars = s
                .recordings
                .hars
                .extract_if(|_, h| owned(h.owner))
                .map(|(_, h)| h)
                .collect::<Vec<_>>();
            (traces, hars)
        });
        if traces.is_empty() && hars.is_empty() {
            return;
        }
        let limit = Duration::from_secs(2);
        let close = traces.into_iter().map(|(trace, t)| async move {
            if t.chunk {
                let _ = self
                    .trace_rpc(&trace, "tracingStopChunk", json!({"mode":"discard"}), limit)
                    .await;
            }
            let _ = self
                .trace_rpc(&trace, "tracingStop", json!({}), limit)
                .await;
        });
        let discard = hars.into_iter().map(|h| async move {
            let _ = self
                .recording_bytes(
                    &h.trace,
                    "harExport",
                    json!({"harId":h.remote,"mode":"archive"}),
                    limit,
                    true,
                )
                .await;
        });
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(
                futures_util::future::join_all(close),
                futures_util::future::join_all(discard)
            );
        })
        .await;
    }

    pub(super) async fn recording(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        let selected = p
            .get("identifier")
            .map(|v| {
                Uuid::parse_str(v.as_str().context("invalid recording identifier")?)
                    .map_err(anyhow::Error::from)
            })
            .transpose()?;
        let trace = if let Some(id) = selected
            && action == "har-stop"
            && p.get("context").is_none()
        {
            self.rpc
                .state(|s| s.recordings.hars.get(&id).map(|h| h.trace.clone()))
                .context("recording no longer active")?
        } else {
            let ctx = self.scope(tab, p)?;
            self.rpc.state(|s| s.tracing(ctx))?
        };
        match action {
            "har-start" => return Box::pin(self.start_har(tab, &trace, p, owner, limit)).await,
            "har-stop" => return Box::pin(self.stop_har(&trace, p, owner, selected, limit)).await,
            _ => {}
        }
        if action == "tracing-start" {
            ensure!(
                !self.rpc.state(|s| s.recordings.traces.contains_key(&trace)),
                "context already tracing"
            );
            let snapshots = &p["snapshots"];
            let options = json!({"snapshotDom":snapshots==true||snapshots["dom"]==true,
                "snapshotAria":snapshots["aria"]==true||p["ariaSnapshots"]==true,
                "snapshotScreen":snapshots["screen"]==true||p["screenSnapshots"]==true,
                "screencast":p["screenshots"]==true,"live":p["live"]==true,
                "coverage":p["coverage"]==true||p["_coverage"]==true});
            self.trace_rpc(&trace, "tracingStart", options, limit)
                .await?;
            let source = if p["sources"] == true {
                p["_source"].as_str().map(|code| {
                    (
                        p["_site"]["file"].as_str().unwrap_or("run.js").to_string(),
                        code.to_string(),
                    )
                })
            } else {
                None
            };
            self.rpc.state(|s| {
                s.recordings.traces.insert(
                    trace.clone(),
                    Trace {
                        owner,
                        chunk: false,
                        source,
                    },
                )
            });
        }
        let chunk = self
            .rpc
            .state(|s| {
                s.recordings
                    .traces
                    .get(&trace)
                    .filter(|r| r.owner == owner)
                    .map(|r| r.chunk)
            })
            .context("start tracing in this context and run first")?;
        match action {
            "tracing-start" | "tracing-start-chunk" => {
                let mut opts = json!({});
                if let Some(title) = p.get("title").or_else(|| p.get("name")) {
                    opts["title"] = title.clone()
                }
                if let Err(e) = self
                    .trace_rpc(&trace, "tracingStartChunk", opts, limit)
                    .await
                {
                    if action == "tracing-start" {
                        self.rpc.state(|s| s.recordings.traces.remove(&trace));
                        let _ = self
                            .trace_rpc(&trace, "tracingStop", json!({}), limit)
                            .await;
                    }
                    return Err(e);
                }
                self.rpc.state(|s| {
                    if let Some(record) = s.recordings.traces.get_mut(&trace) {
                        record.chunk = true
                    }
                });
            }
            "tracing-group" | "tracing-group-end" => {
                ensure!(chunk, "start a trace chunk first");
                let (method, args) = if action == "tracing-group" {
                    ("tracingGroup", fields(p, "name location"))
                } else {
                    ("tracingGroupEnd", json!({}))
                };
                self.trace_rpc(&trace, method, args, limit).await?;
            }
            "tracing-stop" | "tracing-stop-chunk" => {
                let stop = action == "tracing-stop";
                ensure!(stop || chunk, "no active trace chunk");
                let bytes = if !chunk {
                    Ok(None)
                } else if p["discard"] == true {
                    self.trace_rpc(&trace, "tracingStopChunk", json!({"mode":"discard"}), limit)
                        .await
                        .map(|_| None)
                } else {
                    self.recording_bytes(
                        &trace,
                        "tracingStopChunk",
                        json!({"mode":"archive"}),
                        limit,
                        false,
                    )
                    .await
                    .map(Some)
                };
                let source = self.rpc.state(|s| {
                    s.recordings.traces.get_mut(&trace).and_then(|t| {
                        t.chunk = false;
                        t.source.clone()
                    })
                });
                if stop {
                    self.trace_rpc(&trace, "tracingStop", json!({}), limit)
                        .await?;
                    self.rpc.state(|s| s.recordings.traces.remove(&trace));
                }
                if let Some(data) = bytes? {
                    return tokio::task::spawn_blocking(move || trace_result(data, source)).await?;
                }
            }
            _ => bail!("unsupported trace operation"),
        }
        Ok(Value::Null)
    }

    async fn start_har(
        &self,
        tab: &str,
        trace: &str,
        p: &Value,
        owner: Option<Uuid>,
        limit: Duration,
    ) -> Result<Value> {
        let kind = p["recordingKind"].as_str().unwrap_or("manual");
        let routed = kind == "update";
        ensure!(
            matches!(kind, "manual" | "context" | "update"),
            "invalid recording kind"
        );
        self.rpc.state(|s| -> Result<()> {
            ensure!(
                s.recordings.hars.len() < 16,
                "too many active HAR recordings"
            );
            ensure!(
                routed
                    || !s
                        .recordings
                        .hars
                        .values()
                        .any(|h| h.trace == trace && h.kind == kind),
                "archive already recording in this context"
            );
            Ok(())
        })?;
        let opts = har::options(p)?;
        let mut options = json!({"mode":opts.mode,"content":opts.content,"recordOnRoute":routed});
        match opts.url_filter {
            Some(HarFilter::Regex { regex, flags }) => {
                options["urlRegexSource"] = json!(regex);
                options["urlRegexFlags"] = json!(flags);
            }
            Some(HarFilter::Glob(g)) => options["urlGlob"] = json!(g),
            None => {}
        }
        let id = Uuid::new_v4();
        let mut args = json!({"options":options});
        let destination = if routed {
            ensure!(owner.is_some(), "HAR update requires a running script");
            if p["contextWide"] != true {
                args["page"] = self
                    .rpc
                    .state(|s| s.guid(tab, "Page").map(|guid| json!({"guid":guid})))?;
            }
            Some((text(p, "path")?.to_owned(), p["_harOriginal"].clone()))
        } else {
            None
        };
        let result = self.trace_rpc(trace, "harStart", args, limit).await?;
        let remote = text(&result, "harId")?;
        ensure!(
            !remote.is_empty() && remote.len() <= 256,
            "invalid HAR handle"
        );
        let record = Har {
            trace: trace.into(),
            remote: remote.into(),
            owner,
            kind: kind.into(),
            route: None,
            destination,
            mode: opts.mode,
            content: (p.get("content").is_some() || p["omitContent"] == true || owner.is_some())
                .then_some(opts.content),
        };
        self.rpc.state(|s| s.recordings.hars.insert(id, record));
        let mut result = json!({"identifier":id.to_string()});
        if routed {
            let mut rule = fields(p, "context contextWide handler _script");
            rule["action"] = json!("record-har-route");
            rule["identifier"] = result["identifier"].clone();
            rule["pattern"] = p.get("urlFilter").cloned().unwrap_or_else(|| json!("**/*"));
            let route = match self.routing(tab, "route", &rule, limit).await {
                Ok(route) => route,
                Err(error) => {
                    // No identifier will reach the caller. Retain ownership
                    // until export has finished so a cancelled setup can be
                    // reclaimed with the rest of the run.
                    let _ = self
                        .recording_bytes(
                            trace,
                            "harExport",
                            json!({"harId":remote,"mode":"archive"}),
                            Duration::from_secs(2),
                            true,
                        )
                        .await;
                    self.rpc.state(|s| s.recordings.hars.remove(&id));
                    return Err(error);
                }
            };
            rule["id"] = route["id"].clone();
            rule.as_object_mut().unwrap().remove("pattern");
            rule["tab"] = json!(tab);
            self.rpc.state(|s| -> Result<()> {
                s.recordings
                    .hars
                    .get_mut(&id)
                    .context("recorder closed during setup")?
                    .route = Some(rule);
                Ok(())
            })?;
            result["route"] = route["id"].clone();
        }
        Ok(result)
    }

    async fn stop_har(
        &self,
        trace: &str,
        p: &Value,
        owner: Option<Uuid>,
        selected: Option<Uuid>,
        limit: Duration,
    ) -> Result<Value> {
        let zip = har::zipped(p);
        let custom = (p.get("content").is_some()
            || p["omitContent"] == true
            || p.get("resourcesDir").is_some())
        .then(|| har::options(p))
        .transpose()?
        .map(|o| o.content);
        let filter = p["filter"]
            .as_str()
            .map(|re| regex::RegexBuilder::new(re).size_limit(1 << 20).build())
            .transpose()?;
        let (id, record) = self.rpc.state(|s| -> Result<_> {
            let hars = &s.recordings.hars;
            let id = selected
                .or_else(|| {
                    hars.iter().find_map(|(&id, h)| {
                        (h.trace == trace && h.kind == "manual" && h.owner == owner).then_some(id)
                    })
                })
                .context("start an archive first")?;
            let h = hars.get(&id).context("recording no longer active")?;
            ensure!(
                h.trace == trace && h.owner == owner,
                "recording belongs to another context or run"
            );
            if let Some((path, original)) = &h.destination {
                ensure!(
                    p["recordingKind"] == "update"
                        && p["path"] == *path
                        && p["_harOriginal"] == *original,
                    "recording destination changed"
                );
            }
            // Unsubscription and export can both be interrupted. Until
            // the server has consumed the handle the run still owns it.
            Ok((id, h.clone()))
        })?;
        if let Some(rule) = record.route {
            // A closed tab already retired its page-specific policy.
            let page = text(&rule, "tab")?;
            if rule["contextWide"] == true || self.page(Some(page)).is_ok() {
                self.routing(page, "unroute", &rule, limit).await?;
            }
        }
        let export = self
            .recording_bytes(
                trace,
                "harExport",
                json!({"harId":record.remote,"mode":"archive"}),
                limit,
                false,
            )
            .await;
        self.rpc.state(|s| s.recordings.hars.remove(&id));
        let bytes = export?;
        let content = custom.or(record.content).unwrap_or(if zip {
            HarContent::Attach
        } else {
            HarContent::Embed
        });
        let mut value = tokio::task::spawn_blocking(move || {
            har_result(bytes, record.mode, content, zip, filter)
        })
        .await??;
        if let Some((_, original)) = record.destination
            && original.is_string()
        {
            value["_harOriginal"] = original;
        }
        Ok(value)
    }
}

// Validate archive bounds and member paths before publication. Include
// only source bytes supplied by this host, never a path named in a stack.
fn trace_result(bytes: Vec<u8>, source: Option<(String, String)>) -> Result<Value> {
    let mut entries = archive::members(&bytes)?;
    let trace = entries.get("trace.trace").context("trace data missing")?;
    let mut actions = 0;
    let mut truncated = false;
    for row in trace.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let event: Value = serde_json::from_slice(row)?;
        if event["type"] == "before" {
            actions += 1
        }
        truncated |= event["truncated"] == true || event["snapshot"]["truncated"] == true;
    }
    let bytes = if let Some((name, code)) = source {
        entries.insert(crate::browser::trace::source_name(&name), code.into_bytes());
        let mut archive = archive::Archive::default();
        for (name, bytes) in entries {
            archive.add(&name, &bytes)?;
        }
        archive.finish()
    } else {
        bytes
    };
    Ok(
        json!({"mime":"application/zip","base64":STANDARD.encode(bytes),"actions":actions,"truncated":truncated}),
    )
}
