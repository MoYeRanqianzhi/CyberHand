//! Shared command surface. Transport-specific code is responsible for
//! resolving local paths, authorizing access and delivering binary results.
//! Every command in this module is scoped to an existing browser instance.
use super::{Browser, Locator, Page, SnapshotOptions};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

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
pub(super) fn number(p: &Value, name: &str) -> Result<f64> {
    p[name]
        .as_f64()
        .with_context(|| format!("expected number {name}"))
}
pub(super) fn target(p: &Value) -> Result<Locator> {
    Locator::from_value(
        p.get("target")
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("selector"))
            .context("expected target selector or snapshot ref")?,
    )
}
pub(super) fn duration(p: &Value) -> Duration {
    Duration::from_millis(p["timeout"].as_u64().unwrap_or(30_000).min(300_000))
}

impl Browser {
    /// Execute a JSON browser command. The returned object identifies the
    /// instance and tab alongside the result. An explicit ID always wins
    /// over selection and a stale explicit ID never falls back to it.
    pub async fn execute(&mut self, request: Value) -> Result<Value> {
        let trace = self.begin_trace(&request);
        if let Some(action) = &trace {
            Box::pin(action.capture(self, "before")).await;
        }
        let result = Box::pin(self.dispatch(request)).await;
        if let Some(action) = trace {
            Box::pin(action.finish(self, &result)).await;
        }
        result
    }

    async fn dispatch(&mut self, mut request: Value) -> Result<Value> {
        let action = text(&request, "action")?.to_owned();
        let realms = request["_realms"] == true;
        let selected = request
            .get("tab")
            .map(|v| v.as_str().context("tab must be a stable ID"))
            .transpose()?;
        let mut tab = selected.unwrap_or(&self.selected).to_owned();
        let result = match action.as_str() {
            name if name.starts_with("credentials-") => {
                Box::pin(self.credential_command(&tab, name, &request)).await?
            }
            name if name.starts_with("clock-") => timeout(
                duration(&request),
                Box::pin(self.clock_command(&tab, &request)),
            )
            .await
            .context("clock command timed out")??,
            "page-video-path" | "page-video-save" | "page-video-delete" => {
                Box::pin(self.video_artifact(&tab, &action)).await?
            }
            name if name.starts_with("tracing-") => {
                Box::pin(self.trace_command(&tab, &request)).await?
            }
            "route"
            | "route-answer"
            | "route-from-har"
            | "route-list"
            | "unroute"
            | "set-http-credentials" => self.routing(&tab, &action, &request).await?,
            "events" | "event-cursor" | "wait-for-event" => {
                self.event_command(&tab, &action, &request).await?
            }
            "info" | "tab-list" => {
                json!({"product":self.product,"extension":self.extension,"tabs":self.refresh_tabs().await,
                "selected":self.selected,"contexts":self.contexts})
            }
            "cookie-list" | "cookie-add" | "cookie-clear" | "grant-permissions"
            | "clear-permissions" | "state-load" | "state-save"
                if request["contextWide"] == true =>
            {
                Box::pin(self.context_storage(&tab, &action, &request)).await?
            }
            "binding-answer" => Box::pin(self.answer_binding(&request)).await?,
            "recording-start" | "recording-stop" | "recording-read" | "route-websocket"
            | "expose-binding" | "add-init-script" | "remove-init-script" => {
                Box::pin(self.init_script(&tab, &request)).await?
            }
            "resize"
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
            "context-new" => json!(self.new_context(text(&request, "name")?).await?),
            "context-close" => {
                self.close_context(text(&request, "name")?).await?;
                Value::Null
            }
            "tab-new" => {
                tab = self.new_page(request["context"].as_str()).await?;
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
                let mut page = self.page(Some(&tab))?;
                if request.get("_script").is_some() {
                    page.run = Some(super::callbacks::run_id(&request)?);
                }
                if let Some(id) = request["worker"].as_str() {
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
                    page = page.frame(&Locator::from_value(frame)?).await?;
                }
                for frame in request["frames"].as_array().into_iter().flatten() {
                    page = page.frame(&Locator::from_value(frame)?).await?;
                }
                // The same operation deadline covers lookup, hit testing,
                // protocol calls and waits. Keeping a small cleanup margin
                // lets the more specific locator timeout reach the caller.
                let limit = duration(&request) + Duration::from_millis(100);
                timeout(limit, Box::pin(page.perform(&action, &mut request)))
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
}

impl Page<'_> {
    async fn perform(&self, action: &str, p: &mut Value) -> Result<Value> {
        let until = p["waitUntil"].as_str().unwrap_or("load");
        let has_target = p
            .get("target")
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("selector"))
            .is_some();
        let delay = p["delay"].as_u64().unwrap_or(0);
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
                | "fill-form"
        ) {
            Box::pin(self.decorate(action, None, &Value::Null)).await?;
        }
        match action {
            name if name.starts_with("video-") => return Box::pin(self.video(p)).await,
            "coverage-start" | "coverage-stop" => return Box::pin(self.coverage(p)).await,
            "goto" => {
                let result = self.navigate(text(p, "url")?, until).await?;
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
            "title" => return Ok(json!(self.title().await?)),
            "url" => return Ok(json!(self.url().await?)),
            "content" => {
                return self
                    .evaluate("new XMLSerializer().serializeToString(document)")
                    .await;
            }
            "set-content" => {
                self.evaluate_on(
                    None,
                    "html => {document.open();document.write(html);document.close()}",
                    p["html"].clone(),
                )
                .await?;
                self.wait_ready(until).await?;
            }
            "go-back" | "go-forward" | "reload" => {
                let previous = self.attached(|t| t.loader.clone())?;
                let before = self.url().await?;
                if action == "reload" {
                    self.call("Page.reload", json!({"ignoreCache":p["ignoreCache"]==true}))
                        .await?;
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
                loop {
                    if self.attached(|t| t.loader != previous || t.dialog.is_some())?
                        || self.url().await.is_ok_and(|url| url != before)
                    {
                        break;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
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
                let script = action == "add-script";
                self.evaluate_on(None,r#"async p=>{
                    const element=document.createElement(p.script?'script':p.url?'link':'style')
                    if (p.type) element.type=p.type
                    if(p.url){
                       if(p.script) element.src=p.url
                       else {element.rel='stylesheet';element.href=p.url}
                    } else element.textContent=p.content
                    const ready=p.url?new Promise((ok,no)=>{element.onload=()=>ok();element.onerror=()=>no(new Error('resource failed'))}):null
                    document.head.append(element)
                    if(ready) await ready
                }"#,json!({"script":script,"url":p["url"],"type":p["type"],"content":p["content"]})).await?;
            }
            "request-gc" => return self.call("HeapProfiler.collectGarbage", json!({})).await,
            "dialog" => return Ok(json!(self.attached(|t| t.dialog.clone())?)),
            "dialog-accept" | "dialog-dismiss" => {
                let mut params = json!({"accept":action=="dialog-accept"});
                if let Some(v) = p.get("text") {
                    params["promptText"] = v.clone();
                }
                self.call("Page.handleJavaScriptDialog", params).await?;
            }
            "wait-for-timeout" => {
                let ms = p["ms"].as_u64().context("expected ms")?;
                ensure!(ms <= 300_000, "wait exceeds 300000 ms");
                sleep(Duration::from_millis(ms)).await;
            }
            "wait-for-load-state" => {
                self.wait_ready(p["state"].as_str().unwrap_or("load"))
                    .await?
            }
            "wait-for" | "wait-for-function" | "wait-for-url" => {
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
                            | "editable"
                    ),
                    "unknown wait state"
                );
                loop {
                    let result = match action {
                        "wait-for-url" => {
                            json!(
                                super::route::url_pattern(&p["url"])?.is_match(&self.url().await?)
                            )
                        }
                        "wait-for-function" => {
                            self.evaluate_on(None, text(p, "code")?, p["arg"].clone())
                                .await?
                        }
                        _ => self.query(&target(p)?, state, p.clone()).await?,
                    };
                    if !result.is_null() && result != false && result != "" && result != 0 {
                        return Ok(result);
                    }
                    sleep(Duration::from_millis(50)).await;
                }
            }
            "click" | "dblclick" | "hover" | "drag" | "check" | "uncheck" | "tap" => {
                let query = has_target.then(|| target(p)).transpose()?;
                self.gesture(query.as_ref(), action, p).await?;
            }
            "bounding-box" => {
                let mut rect = self.query(&target(p)?, "bounding-box", p.take()).await?;
                if let Some(x) = rect["x"].as_f64() {
                    rect["x"] = json!(x + self.offset[0])
                }
                if let Some(y) = rect["y"].as_f64() {
                    rect["y"] = json!(y + self.offset[1])
                }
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
            | "select" => return self.query(&target(p)?, action, p.take()).await,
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
            "fill-form" => {
                let fields = p["fields"].as_array().context("expected a fields array")?;
                ensure!(fields.len() <= 256, "at most 256 fields");
                for (i, field) in fields.iter().enumerate() {
                    let locator = target(field)?;
                    let value = &field["value"];
                    let result=match field["type"].as_str().unwrap_or("textbox") {
                        "textbox"|"text"=>self.fill(&locator,text(field,"value")?).await,
                        "checkbox"|"radio"=>self.gesture(Some(&locator),if value==false || value=="false" {"uncheck"}else{"check"},field).await,
                        "combobox"|"select"=>self.query(&locator,"select",json!({"values":value})).await.map(|_|()),
                        "slider"=>self.evaluate_on(Some(&locator),"(el,v)=>{el.value=v;el.dispatchEvent(new Event('input',{bubbles:true}));el.dispatchEvent(new Event('change',{bubbles:true}))}",value.clone()).await.map(|_|()),
                        _=>bail!("unsupported field type at index {i}")
                    };
                    result.with_context(|| format!("form field {i} failed"))?;
                }
            }
            "press" | "keydown" | "keyup" | "type" | "insert-text" => {
                if has_target {
                    self.query(&target(p)?, "focus", p.clone()).await?;
                }
                match action {
                    "press" => self.press_delayed(text(p, "key")?, delay).await?,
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
                let node = self
                    .attached(|t| t.chooser.clone())?
                    .context("no pending file chooser")?;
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
                let files = p["files"]
                    .as_array()
                    .map(|v| v.as_slice())
                    .unwrap_or_default();
                ensure!(
                    files.len() <= 256
                        && files.iter().all(|v| v
                            .as_str()
                            .is_some_and(|s| std::path::Path::new(s).is_absolute())),
                    "provide absolute file paths"
                );
                if action == "upload" {
                    let node = if has_target {
                        self.node(&target(p)?).await?
                    } else {
                        self.attached(|t| t.chooser.clone())?
                            .context("no pending file chooser. Provide the file input target")?
                    };
                    ensure!(
                        node["backendNodeId"].is_number(),
                        "file input not available"
                    );
                    self.call(
                        "DOM.setFileInputFiles",
                        json!({"backendNodeId":node["backendNodeId"],"files":files}),
                    )
                    .await?;
                    self.browser.wire.state(|s| {
                        if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                            t.chooser = None
                        }
                    });
                } else {
                    let point = self.query(&target(p)?, "drop", p.clone()).await?;
                    let items = p["data"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(mime, data)| json!({"mimeType":mime,"data":data}))
                        .collect::<Vec<_>>();
                    for kind in ["dragEnter", "dragOver", "drop"] {
                        self.browser.wire.call(&self.top,"Input.dispatchDragEvent",json!({"type":kind,"x":number(&point,"x")?+self.offset[0],"y":number(&point,"y")?+self.offset[1],
                            "data":{"items":items,"files":files,"dragOperationsMask":1}})).await?;
                    }
                }
            }
            "screenshot" | "pdf" => return self.capture(action, p).await,
            "downloads" | "download" | "download-save" | "download-cancel" | "download-delete" => {
                return self.download(action, p).await;
            }
            "accept-downloads" => {
                self.accept_downloads(p["enabled"].as_bool().context("expected enabled")?)
                    .await?
            }
            "webmcp-list" | "webmcp-call" => return self.webmcp(action, p).await,
            "request-metadata" => return self.request_metadata(p).await,
            "har-save" | "har-start" | "har-stop" => return self.har(action, p).await,

            "requests" | "request" | "request-headers" | "request-body" | "response-headers"
            | "response-body" | "response-base64" | "console" | "page-errors" | "websockets" => {
                return self.network(action, p).await;
            }
            _ => return self.settings(action, p).await,
        }
        Ok(Value::Null)
    }

    async fn wait_ready(&self, state: &str) -> Result<()> {
        ensure!(
            matches!(
                state,
                "load" | "domcontentloaded" | "commit" | "networkidle"
            ),
            "unknown wait state"
        );
        let mut idle = Instant::now();
        let mut count = 0;
        loop {
            if self.attached(|t| t.dialog.is_some())? {
                return Ok(());
            }
            if let Ok(ready) = self.evaluate("document.readyState").await {
                if state == "commit"
                    || state == "domcontentloaded" && ready != "loading"
                    || state == "load" && ready == "complete"
                {
                    return Ok(());
                }
                if state == "networkidle" && ready == "complete" {
                    let requests = self.browser.wire.state(|s| {
                        s.history
                            .iter()
                            .rfind(|(_, e)| {
                                e["sessionId"] == self.session
                                    && matches!(
                                        e["method"].as_str(),
                                        Some(
                                            "Network.requestWillBeSent"
                                                | "Network.loadingFinished"
                                                | "Network.loadingFailed"
                                        )
                                    )
                            })
                            .map(|(id, _)| *id)
                            .unwrap_or(0)
                    });
                    if requests != count {
                        count = requests;
                        idle = Instant::now();
                    }
                    if idle.elapsed() >= Duration::from_millis(500) {
                        return Ok(());
                    }
                }
            }
            sleep(Duration::from_millis(50)).await;
        }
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
        let (mut image, snapshot) =
            tokio::try_join!(self.capture("screenshot", &options), async {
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

    async fn capture(&self, action: &str, p: &Value) -> Result<Value> {
        if action == "pdf" {
            let mut params = json!({});
            for name in [
                "landscape",
                "displayHeaderFooter",
                "printBackground",
                "scale",
                "paperWidth",
                "paperHeight",
                "marginTop",
                "marginBottom",
                "marginLeft",
                "marginRight",
                "pageRanges",
                "headerTemplate",
                "footerTemplate",
                "preferCSSPageSize",
                "generateTaggedPDF",
                "generateDocumentOutline",
            ] {
                if let Some(v) = p.get(name) {
                    params[name] = v.clone();
                }
            }
            let mut output = self.call("Page.printToPDF", params).await?;
            return Ok(json!({"mime":"application/pdf","base64":output["data"].take()}));
        }
        let format = p["type"].as_str().unwrap_or("png");
        ensure!(
            matches!(format, "png" | "jpeg" | "webp"),
            "expected png, jpeg or webp"
        );
        let mut params = json!({"format":format,"captureBeyondViewport":true,"fromSurface":true});
        if let Some(quality) = p.get("quality") {
            params["quality"] = quality.clone();
        }
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let view = &metrics["cssLayoutViewport"];
        let mut clip = if p["fullPage"] == true {
            metrics["cssContentSize"].clone()
        } else if p.get("target").or_else(|| p.get("ref")).is_some() {
            let l = target(p)?;
            self.query(&l, "scroll", p.clone()).await?;
            let mut rect = self.query(&l, "bounding-box", p.clone()).await?;
            let scroll = self.call("Page.getLayoutMetrics", json!({})).await?;
            for (key, offset, axis) in [("x", "pageX", 0), ("y", "pageY", 1)] {
                rect[key] = json!(
                    number(&rect, key)?
                        + number(&scroll["cssLayoutViewport"], offset)?
                        + self.offset[axis]
                );
            }
            rect
        } else if let Some(rect) = p.get("clip") {
            rect.clone()
        } else {
            json!({"x":view["pageX"],"y":view["pageY"],"width":view["clientWidth"],"height":view["clientHeight"]})
        };
        let (width, height) = (number(&clip, "width")?, number(&clip, "height")?);
        ensure!(
            width > 0. && height > 0. && width * height <= 100_000_000.,
            "invalid or oversized screenshot"
        );
        clip["scale"] = json!(if p["scale"] == "css" {
            1. / self
                .evaluate("devicePixelRatio")
                .await?
                .as_f64()
                .unwrap_or(1.)
        } else {
            1.
        });
        params["clip"] = clip;
        let _background = if p["omitBackground"] == true {
            self.call(
                "Emulation.setDefaultBackgroundColorOverride",
                json!({"color":{"r":0,"g":0,"b":0,"a":0}}),
            )
            .await?;
            Some(Background(self))
        } else {
            None
        };
        let mut output = self.call("Page.captureScreenshot", params).await?;
        Ok(json!({"mime":format!("image/{format}"),"base64":output["data"].take()}))
    }
}

struct Background<'a, 'b>(&'a Page<'b>);
impl Drop for Background<'_, '_> {
    fn drop(&mut self) {
        self.0.browser.wire.release(
            &self.0.session,
            "Emulation.setDefaultBackgroundColorOverride",
            json!({}),
        );
    }
}
