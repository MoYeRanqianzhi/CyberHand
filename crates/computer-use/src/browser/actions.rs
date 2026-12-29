//! Shared command surface. Transport-specific code is responsible for
//! resolving local paths, authorizing access and delivering binary results.
//! Every command in this module is scoped to an existing browser instance.
use super::{Browser, Locator, Page, SnapshotOptions};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// A CSS-pixel viewport for live monitoring or frozen review. The
/// optional accessibility tree is diagnostic and never replaces a
/// caller's incremental snapshot or grants new element references.
#[derive(Debug, serde::Serialize)]
pub struct ReviewFrame {
    pub document: String,
    pub mime: String,
    pub base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<super::Snapshot>,
}

pub(super) fn text<'a>(p: &'a Value, name: &str) -> Result<&'a str> {
    p[name]
        .as_str()
        .with_context(|| format!("expected string {name}"))
}
pub(super) fn background(p: &Value) -> Result<bool> {
    // Default to a foreground page only when the option was omitted.
    // A malformed request must not accidentally move the user's focus.
    p.get("background")
        .map(|v| v.as_bool().context("expected boolean background"))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn number(p: &Value, name: &str) -> Result<f64> {
    p[name]
        .as_f64()
        .with_context(|| format!("expected number {name}"))
}
// Apply the same checks before resolving selectors on either transport.
// A pasted locator may cross a frame boundary. The interpreter already
// supplies the individual steps for a structured target.
pub(super) fn prepare_command(p: &mut Value) -> Result<()> {
    // Do not turn a fractional timeout into an unlimited wait. Keep
    // the same integral millisecond value on both sides of the wire.
    if let Some(raw) = p.get_mut("timeout").filter(|value| !value.is_null()) {
        let ms = raw.as_f64().context("expected a timeout in milliseconds")?;
        ensure!(
            (0.0..=9_007_199_254_740_991.0).contains(&ms),
            "expected a non-negative timeout"
        );
        *raw = json!(ms.ceil() as u64);
    }
    // Legacy scripts can still name the original zero-request milestone.
    if p["waitUntil"] == "networkidle0" {
        p["waitUntil"] = json!("networkidle");
    }
    if p["action"] == "wait-for-load-state" && p["state"] == "networkidle0" {
        p["state"] = json!("networkidle");
    }
    if p["action"] == "wait-for-network-idle" {
        let ms = p
            .get("idleTime")
            .map_or(Some(500.), Value::as_f64)
            .context("expected idleTime in milliseconds")?;
        ensure!(
            (0.0..=9_007_199_254_740_991.0).contains(&ms),
            "expected a non-negative idleTime"
        );
        p["idleTime"] = json!(ms.ceil() as u64);
    }
    if matches!(
        p["action"].as_str(),
        Some("click" | "dblclick" | "hover" | "tap" | "check" | "uncheck" | "drag" | "drop")
    ) {
        ensure!(
            p.get("scroll")
                .is_none_or(|mode| mode == "auto" || mode == "none"),
            "scroll must be auto or none"
        );
        if let Some(position) = p.get("position") {
            number(position, "x")?;
            number(position, "y")?;
        }
    }
    if matches!(p["action"].as_str(), Some("add-script" | "add-style")) {
        ensure!(
            matches!((p.get("url"), p.get("content")), (Some(Value::String(s)), None) | (None, Some(Value::String(s))) if !s.is_empty()),
            "expected one nonempty URL or tag content"
        );
        ensure!(
            p.get("type").is_none_or(Value::is_string),
            "expected a script type"
        );
    }
    if p["action"] == "handle-wait"
        && let Some(interval) = p.get("polling")
        && interval != "raf"
    {
        let ms = interval
            .as_f64()
            .context("Unknown polling option. Expected raf or a positive interval")?;
        ensure!(ms > 0., "Cannot poll with non-positive interval");
    }
    if p["action"] == "select" {
        if let Some(items) = p.get("optionHandles") {
            let items = items.as_array().context("expected option handles")?;
            ensure!(
                p.get("values").is_none()
                    && !items.is_empty()
                    && items.len() <= 2048
                    && items.iter().all(Value::is_string),
                "expected up to 2048 option handles without values"
            );
        } else {
            validate_options(p.get("values").context("missing selection values")?)?;
        }
    }
    // Expand the destination before the source. A frame path pasted
    // into one argument must never change the base of the other.
    if p["action"] == "drag" && p["to"].is_string() {
        let mut dest = json!({"target":p["to"].take()});
        if let Some(base) = p.get("frames") {
            dest["frames"] = base.clone();
        }
        expand_target(&mut dest)?;
        p["to"] = dest["target"].take();
        expand_target(p)?;
        if dest["frames"] != p["frames"] {
            p["toFrames"] = dest
                .get_mut("frames")
                .map(Value::take)
                .unwrap_or_else(|| json!([]));
        }
        return Ok(());
    }
    expand_target(p)
}

fn expand_target(p: &mut Value) -> Result<()> {
    let Some(source) = p["target"].as_str() else {
        return Ok(());
    };
    if let Some(mut query) = super::server::parse_locator(source)? {
        p["target"] = query["target"].take();
        if let Some(frames) = query["frames"].as_array_mut().filter(|f| !f.is_empty()) {
            if p.get("frames").is_none() {
                p["frames"] = json!([]);
            }
            let path = p["frames"]
                .as_array_mut()
                .context("expected a frame path")?;
            ensure!(path.len() + frames.len() <= 32, "too many nested frames");
            path.append(frames);
        }
    }
    Ok(())
}

pub(super) fn target(p: &Value) -> Result<Locator> {
    Locator::from_value(
        p.get("target")
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("selector"))
            .context("expected target selector or snapshot ref")?,
    )
}

// Validate descriptors before dispatch. Silently discarding an invalid
// field could turn a misspelled choice into a match for the first option.
fn validate_options(values: &Value) -> Result<()> {
    let items = values
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(values));
    for (index, item) in items.iter().enumerate() {
        if item.is_string() {
            continue;
        }
        let fields = item
            .as_object()
            .with_context(|| format!("options[{index}]: expected a string or option descriptor"))?;
        ensure!(
            !fields.is_empty(),
            "options[{index}]: expected value, label or index"
        );
        for (name, value) in fields {
            match name.as_str() {
                "value" | "valueOrLabel" | "label" => ensure!(
                    value.is_string(),
                    "options[{index}].{name}: expected string"
                ),
                "index" => ensure!(
                    value.is_u64(),
                    "options[{index}].index: expected non-negative integer"
                ),
                _ => bail!("unknown selection field options[{index}].{name}"),
            }
        }
    }
    Ok(())
}

// Both transports execute a form as one input sequence. Validate the
// complete set of instructions before touching the first control. Build
// a fresh action for each field so nested data cannot change the page,
// run identity, or access policy of its enclosing command.
pub(super) fn form_actions(p: &Value) -> Result<Vec<(&'static str, Value)>> {
    let fields = p["fields"].as_array().context("expected a fields array")?;
    ensure!(fields.len() <= 256, "at most 256 fields");
    let mut actions = Vec::with_capacity(fields.len());
    for (index, field) in fields.iter().enumerate() {
        let locator =
            target(field).with_context(|| format!("invalid target for form field {index}"))?;
        let value = field
            .get("value")
            .with_context(|| format!("missing value for form field {index}"))?;
        let mut params = json!({"target":locator});
        let action = match field["type"].as_str().unwrap_or("textbox") {
            "text" | "textbox" | "slider" => {
                params["text"] = if field["type"] == "slider" && value.is_number() {
                    json!(value.to_string())
                } else {
                    json!(text(field, "value")?)
                };
                "fill"
            }
            "checkbox" | "radio" => match (value.as_bool(), value.as_str()) {
                (Some(true), _) | (_, Some("true")) => "check",
                (Some(false), _) | (_, Some("false")) => "uncheck",
                _ => bail!("expected a boolean for form field {index}"),
            },
            "combobox" | "select" => {
                validate_options(value)?;
                params["values"] = value.clone();
                "select"
            }
            _ => bail!("unsupported field type at index {index}"),
        };
        actions.push((action, params));
    }
    Ok(actions)
}

fn validate_load_state(state: &str) -> Result<()> {
    ensure!(
        matches!(
            state,
            "load" | "domcontentloaded" | "commit" | "networkidle"
        ),
        "unknown wait state"
    );
    Ok(())
}

pub(super) fn duration(p: &Value) -> Duration {
    Duration::from_millis(p["timeout"].as_u64().unwrap_or(30_000))
}

// A zero action timeout disables its local timer. The task still
// belongs to its controller and is dropped on cancellation or close.
pub(super) async fn timed<F: Future>(
    limit: Duration,
    task: F,
) -> std::result::Result<F::Output, tokio::time::error::Elapsed> {
    if limit.is_zero() {
        Ok(task.await)
    } else {
        timeout(limit, task).await
    }
}

/// Whether a browser command uses the page's input sequence. Hosts
/// should stamp these actions with the script identity, including DOM
/// preparation that can focus or scroll a target before the first down.
pub fn uses_input(action: &str) -> bool {
    matches!(
        action,
        "click"
            | "dblclick"
            | "tap"
            | "hover"
            | "check"
            | "uncheck"
            | "fill"
            | "clear"
            | "fill-form"
            | "focus"
            | "blur"
            | "dispatch"
            | "drag"
            | "drop"
            | "select"
            | "select-text"
            | "upload"
            | "scroll"
            | "press"
            | "keydown"
            | "keyup"
            | "type"
            | "insert-text"
            | "mousedown"
            | "mouseup"
            | "mousemove"
            | "mousewheel"
    )
}

impl Browser {
    /// Add an observation delay after input and navigation commands
    /// sent through [Self::execute]. Internal waits, dialog replies and
    /// renderer events continue at full speed during the delay.
    pub fn set_slow_mo(&self, duration: Duration) {
        self.wire.state(|s| s.slow_mo = duration);
    }

    /// Execute a JSON browser command. The returned object identifies the
    /// instance and tab alongside the result. An explicit ID always wins
    /// over selection and a stale explicit ID never falls back to it.
    pub async fn execute(&mut self, mut request: Value) -> Result<Value> {
        prepare_command(&mut request)?;
        // The app may not have a renderer yet. Main-process calls never
        // fall back to the selected page or enter a page's tracing data.
        if let Some(action) = request["action"]
            .as_str()
            .filter(|s| s.starts_with("electron-"))
        {
            let result = Box::pin(self.electron_command(action, &request)).await?;
            return Ok(json!({"browserId":self.id,"result":result}));
        }
        let pause = request["action"].as_str().is_some_and(|action| {
            uses_input(action) || matches!(action, "goto" | "go-back" | "go-forward" | "reload")
        });
        if !self.inspectors.is_empty() && (request["_inspector"] == true || pause) {
            Box::pin(self.inspector_before(&request)).await?;
        }
        let trace = self.begin_trace(&request);
        if let Some(action) = &trace {
            Box::pin(action.capture(self, "before")).await;
        }
        let result = Box::pin(self.dispatch(request, trace.as_ref())).await;
        if let Some(action) = trace {
            Box::pin(action.finish(self, &result)).await;
        }
        if pause && result.is_ok() {
            let duration = self.wire.state(|s| s.slow_mo);
            if !duration.is_zero() {
                sleep(duration).await;
            }
        }
        result
    }

    async fn dispatch(
        &mut self,
        request: Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<Value> {
        // Locate the owner frames, document and node in one attempt.
        // A missing target is retryable, while an explicit Frame or
        // ElementHandle must never turn into its replacement.
        let action = text(&request, "action")?;
        let label = match action {
            "handle-wait" if request.get("target").is_some() => "locator.waitForFunction",
            "handle-wait" => "frame.waitForFunction",
            "handle-node" if request["optional"] != true => "waitForSelector",
            "wait-for" => "waitFor",
            _ => return Box::pin(self.dispatch_once(request, trace)).await,
        };
        let limit = duration(&request);
        let waiting = async {
            loop {
                match Box::pin(self.dispatch_once(request.clone(), trace)).await {
                    Ok(mut row) => {
                        if row["result"] != false && !row["result"].is_null() {
                            if action == "handle-wait" && request.get("target").is_some() {
                                row["result"] = Value::Null;
                            }
                            return Ok(row);
                        }
                    }
                    Err(error)
                        if matches!(
                            error.root_cause().to_string().as_str(),
                            "Cannot find context with specified id"
                                | "Inspected target navigated or closed"
                                | "Execution context was destroyed."
                                | "frame has no active document"
                                | "Document changed during lookup"
                        ) => {}
                    Err(error) => return Err(error),
                }
                if action == "handle-wait" {
                    sleep(Duration::from_millis(16)).await;
                } else {
                    sleep(Duration::from_millis(50)).await;
                    self.check_locators().await;
                }
            }
        };
        if limit.is_zero() {
            waiting.await
        } else {
            timeout(limit, waiting).await.with_context(|| {
                format!(
                    "Timeout {}ms exceeded waiting for {label}",
                    limit.as_millis()
                )
            })?
        }
    }

    async fn dispatch_once(
        &mut self,
        mut request: Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<Value> {
        let action = text(&request, "action")?.to_owned();
        let realms = request["_realms"] == true;
        let pages_since = request["_pagesSince"].as_u64();
        let selected = request
            .get("tab")
            .map(|v| v.as_str().context("tab must be a stable ID"))
            .transpose()?;
        let mut tab = selected.unwrap_or(&self.selected).to_owned();
        let result = match action.as_str() {
            name if name.starts_with("cdp-") => {
                Box::pin(self.cdp_command(&tab, name, &request)).await?
            }
            name if name.starts_with("credentials-") => {
                Box::pin(self.credential_command(&tab, name, &request)).await?
            }
            name if name.starts_with("clock-") => timed(
                duration(&request),
                Box::pin(self.clock_command(&tab, &request)),
            )
            .await
            .context("clock command timed out")??,
            "page-video-path" | "page-video-save" | "page-video-delete" => {
                Box::pin(self.video_artifact(&tab, &action)).await?
            }
            "download" | "download-save" | "download-cancel" | "download-delete"
            | "download-read" | "download-path" => timed(
                duration(&request),
                Box::pin(self.download(&tab, &action, &request)),
            )
            .await
            .context("download operation timed out")??,
            name if name.starts_with("tracing-") => {
                Box::pin(self.trace_command(&tab, &request)).await?
            }
            "har-start" | "har-stop" => Box::pin(self.har_command(&tab, &request)).await?,
            "show-recorder" | "close-recorder" => {
                Box::pin(self.recorder_command(&tab, &request)).await?
            }
            "inspector-pause" => Value::Null,
            "route"
            | "route-answer"
            | "route-from-har"
            | "route-list"
            | "unroute"
            | "set-http-credentials" => self.routing(&tab, &action, &request).await?,
            "events" | "event-cursor" | "wait-for-event" => {
                self.event_command(&tab, &action, &request).await?
            }
            "expect-screenshot" => {
                request["tab"] = json!(tab);
                Box::pin(super::server::expect::capture(self, &request)).await?
            }
            "info" | "tab-list" => {
                let tabs = self.refresh_tabs().await;
                if !tabs.iter().any(|t| t.id == self.selected) {
                    self.selected.clear();
                    if selected.is_none() {
                        tab.clear()
                    }
                }
                json!({"product":self.product,"engine":self.engine().family(),"userAgent":self.user_agent(),
                "extension":self.extension,"tabs":tabs,
                "selected":self.selected,"contexts":self.contexts,"reusableContext":self.reuse.name})
            }
            "grant-permissions" | "clear-permissions" => {
                Box::pin(self.permissions(&tab, &action, &request)).await?
            }
            "cookie-list" | "cookie-add" | "cookie-clear" | "state-load" | "state-save"
                if request["contextWide"] == true =>
            {
                Box::pin(self.context_storage(&tab, &action, &request)).await?
            }
            "binding-answer" => Box::pin(self.answer_binding(&request)).await?,
            "recording-start" | "recording-stop" | "recording-read" | "route-websocket"
            | "expose-binding" | "add-init-script" | "remove-init-script"
            | "expose-console-api" => Box::pin(self.init_script(&tab, &request)).await?,
            "resize"
            | "set-touch"
            | "emulate-media"
            | "set-media"
            | "clear-media"
            | "set-color-scheme"
            | "clear-color-scheme"
            | "set-reduced-motion"
            | "clear-reduced-motion"
            | "set-forced-colors"
            | "clear-forced-colors"
            | "set-contrast"
            | "clear-contrast"
            | "set-geolocation"
            | "clear-geolocation"
            | "set-timezone"
            | "set-locale"
            | "set-user-agent"
            | "set-headers"
            | "network-state-set"
            | "bypass-csp"
            | "javascript" => self.configure(&tab, &action, &request).await?,
            "context-new" if request["reuse"] == true => {
                let options = request.get("options").cloned().unwrap_or_else(|| json!({}));
                json!(
                    Box::pin(self.new_context_for_reuse(text(&request, "name")?, &options)).await?
                )
            }
            "context-new" => {
                let proxy = request["options"]
                    .get("proxy")
                    .or_else(|| request.get("proxy"))
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?;
                json!(Box::pin(self.new_context_with_proxy(text(&request, "name")?, proxy)).await?)
            }
            "context-close" => {
                let name = text(&request, "name")?;
                if request["release"] == true {
                    Box::pin(self.disconnect_from_reused_context(name)).await?;
                } else {
                    self.close_context(name).await?;
                }
                Value::Null
            }
            "tab-new" => {
                tab = self
                    .create_page(request["context"].as_str(), background(&request)?)
                    .await?;
                if let Some(url) = request["url"].as_str() {
                    self.page(Some(&tab))?.goto(url).await?;
                }
                json!({"id":tab})
            }
            "tab-select" | "tab-close" => {
                let id = if let Some(index) = request["index"].as_u64() {
                    let tabs = self.tabs();
                    tabs.get(index as usize)
                        .context("no tab at that index")?
                        .id
                        .clone()
                } else {
                    tab.clone()
                };
                if action == "tab-select" {
                    self.select(&id).await?;
                } else {
                    self.close_page(&id).await?;
                }
                tab = self.selected.clone();
                json!({"id":id})
            }
            _ => {
                // Include lookup of every frame owner in the deadline.
                // Predicate retries and explicit sleeps have one timer of
                // their own across all attempts.
                let limit = if matches!(
                    action.as_str(),
                    "handle-wait" | "wait-for-timeout" | "wait-for" | "handle-node"
                ) {
                    Duration::ZERO
                } else {
                    duration(&request)
                };
                timed(
                    limit,
                    Box::pin(self.page_command(&tab, &action, request, trace)),
                )
                .await
                .with_context(|| {
                    format!("{action} timed out. Inspect the page before repeating it")
                })??
            }
        };
        let mut response = json!({"browserId":self.id,"tab":tab});
        if let Some(url) = self.wire.state(|s| {
            s.targets
                .iter()
                .find(|t| t.info.id == tab)
                .map(|t| t.info.url.clone())
        }) {
            response["url"] = json!(url);
        }
        response["result"] = result;
        if realms {
            if self.recorded_video(&tab).is_some() {
                response["recordVideo"] = json!(true);
            }
            if matches!(
                action.as_str(),
                "info" | "tab-list" | "tab-new" | "tab-select"
            ) && let Ok(page) = self.page(Some(&tab))
            {
                let _ = timeout(Duration::from_secs(2), page.refresh_tree()).await;
            }
            response["realms"] = self.realm_data(&tab);
            if let Some(since) = pages_since {
                self.wire.state(|s| {
                    s.journal
                        .script_pages(since, &mut response, &self.contexts, || {
                            self.visible_tabs(s)
                        })
                });
            }
        }
        if let Some(dialog) = self.wire.state(|s| {
            s.targets
                .iter()
                .find(|t| t.info.id == tab)
                .and_then(|t| t.dialog.clone())
        }) {
            response["dialog"] = dialog;
        }
        Ok(response)
    }

    async fn page_command(
        &self,
        tab: &str,
        action: &str,
        mut request: Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<Value> {
        // A service worker belongs to its context. It need not
        // have a live tab, and changing the selected page must
        // never redirect an evaluation or a network read.
        let context_worker = request["contextWide"] == true && request["worker"].is_string();
        let mut page = if context_worker {
            ensure!(
                matches!(action, "eval" | "request-metadata" | "response-body")
                    || action.starts_with("handle-"),
                "expected worker evaluation or request details"
            );
            let name = text(&request, "context")?;
            Box::pin(self.service_worker(Some(name), text(&request, "worker")?)).await?
        } else {
            self.page(Some(tab))?
        };
        if request.get("_script").is_some() {
            page.run = Some(super::callbacks::run_id(&request)?);
            // Keep executable factories separate from the plain
            // selector steps and from options visible to the page.
            if let Some(sources) = request.as_object_mut().unwrap().remove("_selectorEngines") {
                page.engines = Some(std::sync::Arc::new(serde_json::from_value(sources)?));
            }
        }
        if context_worker {
            ensure!(
                request.get("frameId").is_none()
                    && request.get("frame").is_none()
                    && request.get("target").is_none()
                    && request["frames"].as_array().is_none_or(Vec::is_empty),
                "service workers do not have a DOM"
            );
        } else if let Some(id) = request["worker"].as_str() {
            ensure!(
                action.starts_with("handle-") || action == "eval",
                "expected worker evaluation"
            );
            page = page.worker(id).await?;
        } else if let Some(id) = request["frameId"].as_str() {
            page = page.frame_by_id(id).await?;
        }
        if let Some(frame) = request.get("frame")
            && !action.starts_with("webmcp-")
        {
            page = page
                .frame_with_timeout(&Locator::from_value(frame)?, &request["timeout"])
                .await?;
        }
        // An empty collection still calls evaluateAll once in
        // the initiating frame, even when an intermediate
        // iframe no longer exists. Never evaluate a trailing
        // selector in an ancestor that happened to survive.
        let collection = (action == "handle-eval"
            && request["all"] == true
            && request["frames"]
                .as_array()
                .is_some_and(|frames| !frames.is_empty()))
        .then(|| page.clone());
        for frame in request["frames"].as_array().into_iter().flatten() {
            let owner = Locator::from_value(frame)?;
            // An immediate presence probe must not auto-wait for a
            // frame that has already been removed by its handler.
            let absent = match action {
                "visible" | "attached" | "handle-wait" => Some(json!(false)),
                "hidden" | "detached" => Some(json!(true)),
                "count" => Some(json!(0)),
                "texts" | "handle-nodes" => Some(json!([])),
                "handle-node" => Some(Value::Null),
                "handle-eval" if collection.is_some() => Some(Value::Null),
                "wait-for" if matches!(request["state"].as_str(), Some("hidden" | "detached")) => {
                    Some(json!(true))
                }
                "wait-for" => Some(json!(false)),
                "aria-snapshot-json" if request["_expect"] == true => Some(Value::Null),
                "assertion-value" if request["list"] == true => Some(json!({"value":[]})),
                "assertion-value" => Some(json!({"missing":true})),
                _ => None,
            };
            page = if let Some(result) = absent {
                let node = page.resolve(&owner, "node", &json!({})).await?;
                if node.get("retry").is_some() {
                    if let Some(origin) = collection {
                        page = origin;
                        request.as_object_mut().unwrap().remove("target");
                        break;
                    }
                    return Ok(result);
                }
                page.frame_from_node(&node).await?
            } else {
                page.frame_with_timeout(&owner, &request["timeout"]).await?
            };
        }
        if page.frame.is_none()
            && request.get("worker").is_none()
            && (request.get("target").is_some()
                || request.get("ref").is_some()
                || request.get("selector").is_some())
            && let Ok(locator) = target(&request)
            && let Some(reference) = locator
                .leading_reference()
                .and_then(|name| page.aria_reference(name))
            && page.frame_id().await? != reference.frame
        {
            page = page.frame_by_id(&reference.frame).await?;
        }
        Box::pin(page.perform(action, &mut request, trace)).await
    }
}

impl Page<'_> {
    async fn perform(
        &self,
        action: &str,
        p: &mut Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<Value> {
        if action != "fill-form" {
            return Box::pin(self.perform_one(action, p, trace)).await;
        }
        // Validate the entire form first and reserve input for the whole
        // sequence. Poll one ordinary field at a time, without nesting
        // two full page dispatchers on the native thread stack.
        let fields = form_actions(p)?;
        let _input = self.sequence()?;
        Box::pin(self.decorate(action, None, &Value::Null)).await?;
        if let Some(trace) = trace {
            Box::pin(trace.input(self.browser, None, &Value::Null)).await;
        }
        for (index, (action, mut field)) in fields.into_iter().enumerate() {
            Box::pin(self.perform_one(action, &mut field, None))
                .await
                .with_context(|| format!("form field {index} failed"))?;
        }
        Ok(Value::Null)
    }

    async fn perform_one(
        &self,
        action: &str,
        p: &mut Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<Value> {
        let until = p["waitUntil"].as_str().unwrap_or("load");
        let has_target = p
            .get("target")
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("selector"))
            .is_some();
        let delay = p["delay"].as_u64().unwrap_or(0);
        // A detailed debugger can park the request after resolving its
        // target. A parked request must not claim the tab's input or
        // press temporary modifiers. Gestures own the sequence around
        // their actual dispatch, including when called from the Rust API.
        if matches!(
            action,
            "click" | "dblclick" | "hover" | "drag" | "check" | "uncheck" | "tap"
        ) {
            let query = has_target.then(|| target(p)).transpose()?;
            if action == "drag" && p.get("sourcePosition").is_some() {
                p["position"] = p["sourcePosition"].take();
            }
            self.gesture(query.as_ref(), action, p, trace).await?;
            return Ok(Value::Null);
        }
        if (self.browser.debug_input.is_some()
            || trace.is_some_and(super::trace::Action::needs_input))
            && matches!(
                action,
                "fill" | "press" | "type" | "clear" | "select" | "upload" | "drop"
            )
        {
            // Keep the pre-input probe read-only. The real operation
            // resolves the selector again after the debugger lets go.
            if has_target {
                self.query(&target(p)?, "debug-input", p.clone()).await?;
            }
            if let Some(debug) = &self.browser.debug_input {
                debug.reached(None).await?;
            }
        }
        let _input = uses_input(action).then(|| self.sequence()).transpose()?;
        if matches!(
            action,
            "fill"
                | "type"
                | "press"
                | "clear"
                | "focus"
                | "blur"
                | "select"
                | "upload"
                | "mousewheel"
                | "mousedown"
                | "mouseup"
                | "insert-text"
                | "keydown"
                | "keyup"
                | "scroll"
        ) {
            Box::pin(self.decorate(action, None, &Value::Null)).await?;
        }
        if let Some(trace) = trace
            && matches!(
                action,
                "fill"
                    | "press"
                    | "type"
                    | "clear"
                    | "select"
                    | "upload"
                    | "drop"
                    | "select-text"
                    | "insert-text"
                    | "keydown"
                    | "keyup"
                    | "mousedown"
                    | "mouseup"
                    | "mousewheel"
                    | "dispatch"
                    | "focus"
                    | "blur"
            )
        {
            Box::pin(trace.input(self.browser, None, &Value::Null)).await;
        }
        match action {
            name if name.starts_with("video-") => return Box::pin(self.video(p)).await,
            "coverage-start" | "coverage-stop" => return Box::pin(self.coverage(p)).await,
            "goto" => {
                let result = self
                    .navigate_document(text(p, "url")?, until, p["referer"].as_str())
                    .await?;
                if p["response"] == true {
                    if result["loaderId"].is_null() {
                        return Ok(Value::Null);
                    }
                    return self
                        .request_metadata(&json!({"document":true,"loaderId":result["loaderId"]}))
                        .await;
                }
                return Ok(result);
            }
            "run-before-unload" => self.run_before_unload().await?,
            "title" => return Ok(json!(self.title().await?)),
            "pick-locator" => {
                return Ok(json!(
                    Box::pin(self.pick_locator(p["attribute"].as_str().unwrap_or("data-testid")))
                        .await?
                ));
            }
            "cancel-pick-locator" => self.cancel_pick_locator()?,
            "normalize-locator" => {
                let input = p["_classifyInput"] == true;
                let (locator, sensitive) = self
                    .describe_locator(
                        &target(p)?,
                        p["attribute"].as_str().unwrap_or("data-testid"),
                        input,
                    )
                    .await?;
                let mut value = json!(locator);
                if input {
                    value["sensitive"] = json!(sensitive);
                }
                return Ok(value);
            }
            "url" => return Ok(json!(self.url().await?)),
            "content" => {
                let include = p
                    .get("includeShadow")
                    .map(|value| value.as_bool().context("expected a boolean includeShadow"))
                    .transpose()?
                    .unwrap_or(false);
                return Ok(json!(self.content(include).await?));
            }
            "set-content" => {
                self.replace_content(text(p, "html")?, until).await?;
            }
            "go-back" | "go-forward" | "reload" => {
                validate_load_state(until)?;
                let mut cursor = self.browser.event_cursor();
                let (previous, before) =
                    self.attached(|t| (t.loader.clone(), t.load.history_position))?;
                if action == "reload" {
                    self.call("Page.reload", json!({"ignoreCache":p["ignoreCache"]==true}))
                        .await?;
                } else if self.browser.inspector() {
                    let method = if action == "go-back" {
                        "Page.goBack"
                    } else {
                        "Page.goForward"
                    };
                    if self.call(method, json!({})).await?["success"] == false {
                        return Ok(Value::Null);
                    }
                } else {
                    let history = self.call("Page.getNavigationHistory", json!({})).await?;
                    let current = history["currentIndex"]
                        .as_i64()
                        .context("no history index")?;
                    let index = current + if action == "go-back" { -1 } else { 1 };
                    let Some(entry) = history["entries"].get(index as usize) else {
                        return Ok(Value::Null);
                    };
                    self.call(
                        "Page.navigateToHistoryEntry",
                        json!({"entryId":entry["id"]}),
                    )
                    .await?;
                }
                // Two history entries can have identical URLs and
                // different state. Only this tab's navigation event
                // confirms which entry the browser actually selected.
                self.browser
                    .wire
                    .wait(|s| match s.find(&self.session) {
                        Some(t) => {
                            if let Err(error) =
                                s.journal
                                    .check_navigation(&mut cursor, &t.info.id, &t.native)
                            {
                                return Some(Err(error));
                            }
                            (t.load.history_position != before || t.dialog.is_some())
                                .then_some(Ok(()))
                        }
                        None => Some(Err(anyhow::anyhow!("page closed during navigation"))),
                    })
                    .await??;
                self.wait_ready(until).await?;
                if p["response"] == true && self.attached(|t| t.loader != previous)? {
                    return self.request_metadata(&json!({"document":true})).await;
                }
            }
            "bring-to-front" => {
                self.call("Page.bringToFront", json!({})).await?;
            }
            "realms" => {
                self.refresh_tree().await?;
                return Ok(self.browser.realm_data(&self.id));
            }
            "workers" => return Ok(json!(self.workers())),
            "content-frame" => return Ok(self.node(&target(p)?).await?["frameId"].clone()),
            "frames" => {
                return Ok(self.call("Page.getFrameTree", json!({})).await?["frameTree"].take());
            }
            "aria-snapshot" | "aria-snapshot-json" => {
                if has_target {
                    p["root"] = json!(target(p)?);
                }
                let options = serde_json::from_value(p.clone())?;
                let tree = Box::pin(self.read_aria(options, p["_expect"] == true)).await?;
                if action == "aria-snapshot-json" || tree.is_null() {
                    return Ok(tree);
                }
                return Ok(json!(super::aria::render(&tree)));
            }
            "snapshot" | "find" => {
                if has_target {
                    p["root"] = json!(target(p)?);
                }
                if action == "find" {
                    text(p, "query")?;
                }
                let options: SnapshotOptions = serde_json::from_value(p.clone())?;
                return Ok(serde_json::to_value(self.snapshot(options).await?)?);
            }
            a if a.starts_with("handle-") => return Box::pin(self.handle(a, p)).await,
            "eval" => {
                let code = text(p, "code")?;
                if has_target || p.get("arg").is_some() || p["function"] == true {
                    let query = has_target.then(|| target(p)).transpose()?;
                    return self
                        .evaluate_on(query.as_ref(), code, p["arg"].clone())
                        .await;
                }
                return self.evaluate(code).await;
            }
            "add-script" | "add-style" => {
                // Inline scripts (including modules) have no reliable load
                // event. Give the document a task to report an enforced
                // policy violation without using its possibly paused timers.
                // Linked resources and stylesheets can load imports and
                // must finish loading before the caller inspects the DOM.
                const INSERT: &str = r#"async p=>{
                    const node=document.createElement(p.script?"script":p.url?"link":"style")
                    if(p.script)node.type=p.type||(p.url?"":"text/javascript")
                    else if(!p.url)node.type="text/css"
                    if(p.url){
                        if(p.script)node.src=p.url
                        else {node.rel="stylesheet";node.href=p.url}
                    }else node.textContent=p.content
                    const kind=p.script?"script":"style"
                    const turn=p.script&&!p.url?new MessageChannel():null
                    let violation
                    try{
                        await new Promise((ok,fail)=>{
                            // Firefox can block an inline stylesheet without
                            // delivering either load or error to the node.
                            if(!p.url){
                                violation=e=>{
                                    if(e.disposition==="enforce"&&e.blockedURI==="inline"&&
                                        e.effectiveDirective.startsWith(kind+"-src")&&
                                        (e.target===node||e.target===document))
                                        fail(Error("Content Security Policy blocked inline "+kind))
                                }
                                document.addEventListener("securitypolicyviolation",violation,true)
                            }
                            if(turn)turn.port1.onmessage=()=>ok()
                            else node.onload=()=>ok()
                            node.onerror=()=>fail(Error("Failed to load "+(node.src||node.href||"inline "+kind)))
                            document.head.append(node)
                            turn?.port2.postMessage(null)
                        })
                    }finally{
                        if(violation)document.removeEventListener("securitypolicyviolation",violation,true)
                        turn?.port1.close()
                        turn?.port2.close()
                        node.onload=node.onerror=null
                    }
                    if(p.retain)return node
                }"#;
                let spec = json!({"script":action=="add-script","url":p["url"],"type":p["type"],
                    "content":p["content"],"retain":p["remote"]==true});
                if p["remote"] == true {
                    let request = json!({"code":INSERT,"arg":["value",spec],"remote":true});
                    return Box::pin(self.handle("handle-eval", &request)).await;
                }
                self.evaluate_on(None, INSERT, spec).await?;
            }
            "request-gc" => return self.call("HeapProfiler.collectGarbage", json!({})).await,
            "dialog" => return Ok(json!(self.attached(|t| t.dialog.clone())?)),
            "dialog-accept" | "dialog-dismiss" => {
                if let Some(id) = p.get("identifier") {
                    ensure!(
                        self.attached(|t| t
                            .dialog
                            .as_ref()
                            .is_some_and(|d| d["identifier"] == *id))?,
                        "dialog already closed"
                    );
                }
                let mut params = json!({"accept":action=="dialog-accept"});
                if let Some(v) = p.get("text") {
                    params["promptText"] = v.clone();
                }
                self.call("Page.handleJavaScriptDialog", params).await?;
                if let Some(id) = p.get("identifier") {
                    // Juggler can acknowledge the command before reporting
                    // dismissal. A second synchronous prompt may already
                    // have opened when the first one's handler resumes.
                    self.browser
                        .wire
                        .wait(|s| {
                            s.find(&self.session)
                                .and_then(|t| t.dialog.as_ref())
                                .is_none_or(|dialog| dialog["identifier"] != *id)
                                .then_some(())
                        })
                        .await?;
                }
            }
            "wait-for-timeout" => {
                let ms = number(p, "ms")?;
                ensure!(
                    (0.0..=9_007_199_254_740_991.0).contains(&ms),
                    "expected a non-negative delay in milliseconds"
                );
                // Do not narrow the delay to a signed 32-bit timer.
                // Closing the page ends the wait without another input.
                tokio::select! {
                    _=sleep(Duration::from_millis(ms.ceil() as u64))=>{},
                    result=self.browser.wire.wait(|s|s.find(&self.session).is_none().then_some(()))=>{
                        result?;
                        bail!("Target page, context or browser has been closed")
                    }
                }
            }
            "wait-for-network-idle" => {
                self.wait_for_network_idle(Duration::from_millis(
                    p["idleTime"].as_u64().unwrap_or(500),
                ))
                .await?
            }
            "wait-for-load-state" => {
                self.wait_ready(p["state"].as_str().unwrap_or("load"))
                    .await?
            }
            "wait-for-url" => {
                // An opener can expose its child before the first real
                // document commits. Match navigation events even while the
                // old JavaScript world is disappearing, then wait for the
                // requested load state of the matching document.
                validate_load_state(until)?;
                let pattern = super::route::url_pattern(&p["url"])?;
                let mut after = self.browser.event_cursor();
                let mut matches = |s: &super::events::State| -> Result<bool> {
                    let top = s.find(&self.top).context("tab closed during URL wait")?;
                    s.journal.check_navigation(
                        &mut after,
                        &top.info.id,
                        self.frame.as_deref().unwrap_or(&top.native),
                    )?;
                    if let Some(id) = &self.frame {
                        let frames = s.frames_for(&self.top);
                        let frame = frames
                            .iter()
                            .find(|f| f.id == *id)
                            .context("frame detached")?;
                        Ok(pattern.is_match(&frame.url))
                    } else {
                        Ok(pattern.is_match(&top.info.url))
                    }
                };
                loop {
                    self.browser
                        .wire
                        .wait(|s| match matches(s) {
                            Ok(false) => None,
                            result => Some(result),
                        })
                        .await??;
                    self.wait_ready(until).await?;
                    if self.browser.wire.state(|s| matches(s))? {
                        return Ok(json!(true));
                    }
                }
            }
            "wait-for" | "wait-for-function" => {
                if let Some(text) = p["text"].as_str() {
                    p["target"] = json!(Locator::text(text, false));
                }
                let state = p["state"].as_str().unwrap_or("visible");
                ensure!(
                    matches!(
                        state,
                        "visible"
                            | "hidden"
                            | "attached"
                            | "detached"
                            | "enabled"
                            | "disabled"
                            | "checked"
                            | "stable"
                            | "editable"
                    ),
                    "unknown wait state"
                );
                if action == "wait-for" {
                    let result = self.resolve(&target(p)?, state, p).await?;
                    return Ok(json!(result == true));
                }
                loop {
                    let result = self
                        .evaluate_on(None, text(p, "code")?, p["arg"].clone())
                        .await?;
                    if !result.is_null() && result != false && result != "" && result != 0 {
                        return Ok(result);
                    }
                    sleep(Duration::from_millis(50)).await;
                    self.browser.check_locators().await;
                }
            }
            "bounding-box" => {
                let mut rect = self.query(&target(p)?, "bounding-box", p.take()).await?;
                self.transform.map_box(&mut rect)?;
                return Ok(rect);
            }
            "highlight" if p["disposable"] == true => {
                let id = uuid::Uuid::new_v4().to_string();
                p["identifier"] = json!(id);
                self.query(&target(p)?, action, p.take()).await?;
                return Ok(json!(id));
            }
            "focus" | "blur" | "select-text" | "scroll" | "dispatch" | "highlight"
            | "generate-locator" | "count" | "all" | "texts" | "visible" | "hidden"
            | "attached" | "detached" | "enabled" | "disabled" | "editable" | "checked"
            | "focused" | "text-content" | "inner-text" | "inner-html" | "outer-html"
            | "attribute" | "css" | "input-value" | "accessible-name" | "role" | "read"
            | "select" | "assertion-value" => {
                return self.query(&target(p)?, action, p.take()).await;
            }
            "hide-highlight" => {
                if has_target {
                    return self.query(&target(p)?, action, p.take()).await;
                }
                self.call(
                    "Runtime.callFunctionOn",
                    json!({"executionContextId":self.world(false).await?,
                    "functionDeclaration":"id=>globalThis.__chHighlights?.forEach(remove=>{if(id===null||id===remove.id)remove()})",
                    "arguments":[{"value":p["identifier"]}]}),
                )
                .await?;
            }
            "fill" | "clear" => {
                self.fill_with(
                    &target(p)?,
                    if action == "clear" {
                        ""
                    } else {
                        text(p, "text")?
                    },
                    p,
                )
                .await?
            }
            "press" | "keydown" | "keyup" | "type" | "insert-text" => {
                if has_target {
                    self.query(&target(p)?, "focus-input", p.clone()).await?;
                }
                match action {
                    "press" => {
                        let after = if has_target {
                            self.navigation_start(p)
                        } else {
                            None
                        };
                        self.press_delayed(text(p, "key")?, delay).await?;
                        self.after_input(after, p).await?;
                    }
                    "keydown" | "keyup" => self.key(text(p, "key")?, action == "keydown").await?,
                    "type" => self.type_text(text(p, "text")?, delay).await?,
                    _ => self.insert_text(text(p, "text")?).await?,
                }
                if p["submit"] == true {
                    self.press("Enter").await?;
                }
            }
            "mousemove" => {
                self.move_to(
                    number(p, "x")?,
                    number(p, "y")?,
                    p["steps"].as_u64().unwrap_or(1) as usize,
                )
                .await?
            }
            "mousewheel" => self.wheel(number(p, "dx")?, number(p, "dy")?).await?,
            "mousedown" | "mouseup" => {
                self.mouse_button(
                    p["button"].as_str().unwrap_or("left"),
                    action == "mousedown",
                    p["clickCount"].as_u64().unwrap_or(1) as u32,
                )
                .await?
            }
            "cancel-file-chooser" => {
                // The chooser is intercepted before any OS dialog opens.
                // Cancelling preserves the previous FileList. Setting it
                // to an empty list instead would silently clear the input.
                let node = self.chooser_node(p)?;
                let group = super::locator::Group {
                    page: self,
                    name: uuid::Uuid::new_v4().to_string(),
                };
                let resolved = self
                    .call(
                        "DOM.resolveNode",
                        json!({"backendNodeId":node["backendNodeId"],"objectGroup":group.name}),
                    )
                    .await?;
                let object = text(&resolved["object"], "objectId")?;
                let reply = self.call("Runtime.callFunctionOn",json!({
                    "objectId":object,"functionDeclaration":"function(){this.dispatchEvent(new Event('cancel',{bubbles:true}))}"
                })).await;
                super::value(reply?)?;
                self.browser.wire.state(|s| {
                    if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session)
                        && t.chooser.as_ref() == Some(&node)
                    {
                        t.chooser = None
                    }
                });
            }
            "upload" | "drop" => {
                let locator = has_target.then(|| target(p)).transpose()?;
                Box::pin(self.file_input(locator.as_ref(), action == "drop", p)).await?;
            }
            "screenshot" | "pdf" => return Box::pin(self.capture(action, p)).await,
            "downloads" => return Ok(json!(self.downloads())),
            "accept-downloads" => {
                self.accept_downloads(p["enabled"].as_bool().context("expected enabled")?)
                    .await?
            }
            "webmcp-list" | "webmcp-call" => {
                let mut result = Box::pin(self.webmcp(action, p)).await?;
                if action == "webmcp-list" && p["frameOnly"] == true {
                    let tools = result["tools"]
                        .as_array()
                        .context("expected WebMCP tools")?;
                    result["tools"] = Value::Array(
                        tools
                            .iter()
                            .map(super::webmcp::description)
                            .collect::<Result<_>>()?,
                    );
                }
                return Ok(result);
            }
            "request-metadata" => return self.request_detail(p).await,
            "har-save" => return Box::pin(self.har(p)).await,

            "requests" | "request" | "request-headers" | "request-body" | "response-headers"
            | "response-body" | "response-base64" | "console" | "page-errors" | "websockets" => {
                return self.network(action, p).await;
            }
            _ => return self.settings(action, p).await,
        }
        Ok(Value::Null)
    }

    /// Serialize this frame as HTML, including its document type.
    /// When requested, include open shadow trees as declarative templates.
    /// Closed roots and the contents of child frames stay private.
    pub async fn content(&self, include_shadow: bool) -> Result<String> {
        // Use the native HTML serializer in the isolated world so page
        // overrides cannot supply a different document. XML serialization
        // is useful for the doctype alone. Applying it to the entire
        // document would insert namespaces and rewrite void elements.
        const READ: &str = r#"function(include){
            const prefix=document.doctype?new XMLSerializer().serializeToString(document.doctype):""
            const root=document.documentElement
            if(!root)return prefix
            if(!include)return prefix+root.outerHTML
            // Walk each tree iteratively. The explicit list also keeps
            // serializable but closed roots out of the result.
            const roots=[]
            for(let i=-1;i<roots.length;i++){
                const tree=document.createTreeWalker(i<0?document:roots[i],NodeFilter.SHOW_ELEMENT)
                for(let host=tree.nextNode();host;host=tree.nextNode()){
                    if(host.shadowRoot)roots.push(host.shadowRoot)
                }
            }
            if(!roots.length)return prefix+root.outerHTML
            if(!root.getHTML)throw Error("This browser cannot serialize open shadow roots")
            const contents=root.getHTML({shadowRoots:roots})
            // Preserve root attributes and their browser-specific
            // escaping. Use a callback so dollar signs stay literal.
            const shell=root.cloneNode(false).outerHTML
            return prefix+shell.replace(/<\/[^<>]+>$/,end=>contents+end)
        }"#;
        let world = self.world(false).await?;
        let reply = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world,"functionDeclaration":READ,
                    "arguments":[{"value":include_shadow}],"returnByValue":true
                }),
            )
            .await?;
        match super::value(reply)? {
            Value::String(html) => Ok(html),
            _ => bail!("unable to read the document during navigation"),
        }
    }

    /// Replace the document in this frame. Check the requested load
    /// milestone before changing anything on the page.
    pub async fn set_content(&self, html: &str, until: &str) -> Result<()> {
        timeout(Duration::from_secs(30), self.replace_content(html, until))
            .await
            .context("setting page content timed out")?
    }

    async fn replace_content(&self, html: &str, until: &str) -> Result<()> {
        validate_load_state(until)?;
        let frame = self.frame_id().await?;
        // Resolve the utility world before changing load state. Page code
        // can replace document methods in the main world. An unavailable
        // renderer must not turn the current document back into a pending one.
        let world = self.world(false).await?;
        let wire = &self.browser.wire;
        // Firefox and WebKit can reuse the loader without an explicit
        // documentOpened event. Arm the new generation before writing
        // since an inline document can also finish synchronously.
        let (previous, generation) = wire.state(|s| -> Result<_> {
            let t = s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session && t.info.id == self.id)
                .context("page closed before opening document")?;
            let previous = t.load_state(&frame).unwrap_or_default();
            s.sequence += 1;
            s.lifecycle_sequence = s.sequence;
            t.begin_document(&frame, s.sequence);
            Ok((previous, s.sequence))
        })?;
        wire.wake();
        // A write failure after open still belongs to the new document.
        // Keep the sequence synchronous so another navigation cannot
        // redirect the write between two protocol commands.
        const WRITE: &str = r#"function(html) {
            document.open();
            try { document.write(html); }
            catch (error) { return String(error); }
            finally { document.close(); }
        }"#;
        let written = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world,"functionDeclaration":WRITE,
                    "arguments":[{"value":html}],"returnByValue":true
                }),
            )
            .await
            .and_then(super::value);
        match written {
            Ok(Value::String(error)) => bail!("document.write failed: {error}"),
            Ok(_) => {}
            Err(error) => {
                // Never restore an obsolete generation over a real
                // documentOpened event, a commit or another setContent.
                wire.state(|s| {
                    if let Some(load) = s
                        .targets
                        .iter_mut()
                        .find(|t| t.session == self.session && t.info.id == self.id)
                        .and_then(|t| t.load_mut(&frame))
                        && load.generation == generation
                        && !load.ready
                    {
                        *load = previous;
                        s.sequence += 1;
                        s.lifecycle_sequence = s.sequence;
                    }
                });
                wire.wake();
                return Err(error);
            }
        }
        self.wait_ready(until).await
    }

    /// Wait for this frame's current document to reach a browser load
    /// milestone. Same-document history entries retain earlier milestones.
    pub async fn wait_for_load_state(&self, state: &str) -> Result<()> {
        timeout(Duration::from_secs(30), self.wait_ready(state))
            .await
            .with_context(|| format!("waiting for {state} timed out"))?
    }

    pub(super) async fn wait_ready(&self, state: &str) -> Result<()> {
        validate_load_state(state)?;
        if state == "networkidle" {
            return self.wait_network_idle(None).await;
        }
        // readyState can say complete while an image is still loading
        // after document.write(). Only the frame's lifecycle event
        // establishes the requested milestone.
        self.browser
            .wire
            .wait(|s| {
                let Some(t) = s.find(&self.top) else {
                    return Some(Err(anyhow::anyhow!("page closed during load wait")));
                };
                let Some((_, load)) = s.frame_load(&self.top, self.frame.as_deref()) else {
                    return Some(Err(anyhow::anyhow!("frame detached during load wait")));
                };
                (t.dialog.is_some() || load.reached(state)).then_some(Ok(()))
            })
            .await?
    }

    /// Capture a JPEG preview or a lossless review image with its ARIA
    /// tree. Discard a capture that crosses a document navigation.
    pub async fn review_frame(&self, annotate: bool) -> Result<ReviewFrame> {
        let document = self.document_id()?;
        let options = if annotate {
            json!({"scale":"css"})
        } else {
            json!({"scale":"css","type":"jpeg","quality":68})
        };
        let (mut image, snapshot) = tokio::try_join!(self.preview(&options), async {
            if !annotate {
                return Ok(None);
            }
            self.read_snapshot(
                SnapshotOptions {
                    boxes: true,
                    ..Default::default()
                },
                false,
            )
            .await
            .map(Some)
        })?;
        ensure!(
            self.document_id()? == document,
            "document changed during review capture"
        );
        let Value::String(base64) = image["base64"].take() else {
            bail!("browser returned an empty review frame")
        };
        Ok(ReviewFrame {
            document,
            mime: text(&image, "mime")?.to_owned(),
            base64,
            snapshot,
        })
    }
}
