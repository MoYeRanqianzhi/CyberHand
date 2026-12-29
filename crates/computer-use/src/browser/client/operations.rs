//! Per-page protocol operations. Locator paths are resolved by the
//! browser at action time. Methods that exist only on an ElementHandle
//! borrow one for the shortest possible time and dispose it on return.
use super::serialized::argument;
use super::{PlaywrightBrowser, commands::fields, plain, selector, serialized, state::State};
use crate::browser::{actions::text, callbacks::run_id, route};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

impl State {
    fn handle(&self, id: &str, owner: Uuid, page: &str) -> Result<String> {
        let borrowed = self.console_args.get(id);
        let id = borrowed.map_or(id, |(_, target)| target.as_str());
        let key = self
            .guid(id, "ElementHandle")
            .or_else(|_| self.guid(id, "JSHandle"))?;
        let object = &self.objects[key];
        ensure!(
            borrowed.map_or(object.owner, |(run, _)| Some(*run)) == Some(owner),
            "expired handle or handle belongs to another script"
        );
        let parent = &object.parent;
        ensure!(
            parent == page || self.objects.get(parent).is_some_and(|o| o.parent == page),
            "handle belongs to another page"
        );
        Ok(key.into())
    }
    pub(super) fn publish(&mut self, item: &Value, owner: Uuid) -> Result<Value> {
        if item.is_null() {
            return Ok(Value::Null);
        }
        let guid = text(item, "guid")?;
        let object = self
            .objects
            .get_mut(guid)
            .context("remote handle already disposed")?;
        ensure!(
            matches!(object.kind.as_str(), "JSHandle" | "ElementHandle")
                && object.owner.is_none_or(|id| id == owner),
            "unexpected Playwright handle"
        );
        object.owner = Some(owner);
        Ok(Self::descriptor(object, &object.id))
    }

    pub(super) fn descriptor(object: &super::state::Object, id: &str) -> Value {
        let preview = object.init["preview"].as_str().unwrap_or_default();
        let kind = preview.strip_prefix("JSHandle@").unwrap_or("object");
        json!({"id":id,"element":object.kind=="ElementHandle","type":kind,"preview":preview.strip_prefix("JSHandle:")})
    }
}

impl PlaywrightBrowser {
    // Disposing handles also drops the server's references to remote
    // objects. A run can finish after navigation has already reaped them.
    pub async fn release(&self, run: Option<Uuid>) {
        self.release_owned_input(run);
        self.release_callbacks(run).await;
        Box::pin(self.release_debuggers(run)).await;
        self.release_cdp(run).await;
        self.release_recordings(run).await;
        use futures_util::{StreamExt, stream};
        let ids = self.rpc.state(|s| {
            s.console_args
                .retain(|_, (owner, _)| run.is_some_and(|id| id != *owner));
            s.objects
                .iter_mut()
                .filter_map(|(guid, o)| {
                    let owner = o.owner?;
                    if run.is_some_and(|id| owner != id) {
                        return None;
                    }
                    o.owner = None;
                    Some(guid.clone())
                })
                .collect::<Vec<_>>()
        });
        let cleanup = stream::iter(ids).for_each_concurrent(16, |id| async move {
            let _ = self
                .rpc
                .call(&id, "dispose", json!({}), Duration::from_secs(1))
                .await;
        });
        let _ = tokio::time::timeout(Duration::from_secs(3), cleanup).await;
    }

    // A server only sees a single Page channel. Keep separate local
    // ownership for scripts and for long-lived CLI collectors. Starts
    // and stops are serialized with tab changes by the command owner.
    pub(super) async fn coverage(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        ensure!(!self.engine.inspector(), "coverage requires Chromium");
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        let (start, stop, opts) = match text(p, "kind")? {
            "js" => (
                "startJSCoverage",
                "stopJSCoverage",
                "resetOnNavigation reportAnonymousScripts",
            ),
            "css" => ("startCSSCoverage", "stopCSSCoverage", "resetOnNavigation"),
            _ => bail!("expected js or css coverage"),
        };
        let starting = action == "coverage-start";
        let page = self.rpc.state(|s| -> Result<String> {
            let (page, frame) = s.destination(tab, p)?;
            ensure!(s.main(&page)? == frame, "coverage requires a page");
            let key = (page.clone(), stop);
            if starting {
                ensure!(
                    !s.collectors.contains_key(&key),
                    "coverage already started on this page"
                );
            } else {
                let active = s
                    .collectors
                    .get(&key)
                    .context("coverage is not running on this page")?;
                ensure!(*active == owner, "coverage is in use by another operation");
            }
            Ok(page)
        })?;
        let mut cleanup = self.rpc.reserve_release().await?;
        cleanup.arm(tab.to_owned(), "Page", stop, json!({}));
        let key = (page.clone(), stop);
        if starting {
            let result = self.rpc.call(&page, start, fields(p, opts), limit).await;
            // A rejection did not transfer a collector to this client.
            // A cancelled or unanswered request may have reached the
            // renderer and retains the reserved cleanup command.
            if let Err(error) = result {
                if !error.is::<tokio::time::error::Elapsed>() {
                    cleanup.disarm()
                }
                return Err(error);
            }
            self.rpc.state(|s| -> Result<()> {
                ensure!(s.guid(tab, "Page")? == page, "coverage target closed");
                s.collectors.insert(key, owner);
                Ok(())
            })?;
            cleanup.disarm();
            return Ok(Value::Null);
        }
        self.rpc.state(|s| s.collectors.remove(&key));
        let mut result = self.rpc.call(&page, stop, json!({}), limit).await?;
        cleanup.disarm();
        ensure!(
            result["entries"].is_array(),
            "invalid Playwright coverage report"
        );
        Ok(result["entries"].take())
    }

    // evalOnSelectorAll on a Playwright peer forces even content-script
    // selectors into the main world. Resolve those collections in their
    // declared world and adopt the elements for the page callback. Keep
    // the original serialized argument and its handle indices intact.
    async fn isolated_collection(
        &self,
        receiver: &str,
        frame: &str,
        mut args: Value,
        limit: Duration,
    ) -> Result<Value> {
        let mut lease = self.rpc.temporary().await?;
        let result = self
            .rpc
            .call(
                receiver,
                "querySelectorAll",
                json!({"selector":args["selector"]}),
                limit,
            )
            .await?;
        let nodes = result["elements"]
            .as_array()
            .context("expected element handles")?;
        let mut values = vec![];
        let mut arg = args["arg"].take();
        let handles = arg["handles"]
            .as_array_mut()
            .context("expected argument handles")?;
        self.rpc.state(|s| -> Result<()> {
            for node in nodes {
                let guid = text(node, "guid")?;
                let item = s.object(guid, "ElementHandle")?;
                ensure!(
                    item.owner.is_none() && item.parent == frame,
                    "foreign selector result"
                );
                lease.track(item.id.clone(), guid.to_owned());
                values.push(json!({"h":handles.len()}));
                handles.push(node.clone());
            }
            Ok(())
        })?;
        ensure!(
            nodes.len() <= 2048,
            "narrow the locator to at most 2048 elements"
        );
        let value = arg["value"].take();
        arg["value"] = json!({"a":[{"a":values},value]});
        let expression = text(&args, "expression")?;
        let wrapper = format!("([nodes,arg])=>(\n{expression}\n)(nodes,arg)");
        self.call(
            frame,
            "evaluateExpression",
            json!({"expression":wrapper,"isFunction":true,"arg":arg}),
            limit,
        )
        .await
    }

    // Keep frame identity local to this connection. The peer addresses
    // tools by name only. Recheck the exact document and registration
    // after every await before forwarding a name from a saved CLI ID.
    pub(super) async fn webmcp(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        use crate::browser::webmcp;
        let frames = self
            .rpc
            .state(|s| -> Result<_> { Ok(s.frames(s.guid(tab, "Page")?)) })?;
        let mut tools = vec![];
        let mut bytes = 0;
        for frame in webmcp::select_frames(&frames, p)? {
            let guid = self
                .rpc
                .state(|s| s.guid(&frame.id, "Frame").map(String::from))?;
            let result = self
                .rpc
                .call(&guid, "webmcpTools", json!({}), limit)
                .await?;
            bytes += result.to_string().len();
            ensure!(bytes <= 2 << 20, "WebMCP catalog exceeds 2 MiB");
            let mut rows = result["tools"]
                .as_array()
                .context("expected remote WebMCP tools")?
                .iter()
                .map(webmcp::description)
                .collect::<Result<Vec<_>>>()?;
            self.rpc.state(|s| -> Result<_> {
                let current = s.frame(&guid)?;
                ensure!(
                    current.id == frame.id && current.loader_id == frame.loader_id,
                    "WebMCP document changed"
                );
                s.tools.identify(&frame.id, &mut rows)
            })?;
            tools.extend(rows.into_iter().filter(|t| webmcp::matches(t, p)));
        }
        if action == "webmcp-list" {
            if p["frameOnly"] == true {
                tools = tools
                    .iter()
                    .map(webmcp::description)
                    .collect::<Result<_>>()?
            }
            return Ok(json!({"untrusted":true,"tools":tools}));
        }
        let tool = webmcp::choose(&tools, p)?;
        let frame = text(tool, "frameId")?;
        let guid = self.rpc.state(|s| -> Result<_> {
            ensure!(s.tools.current(tool)?, "WebMCP document changed");
            let guid = s.guid(frame, "Frame")?;
            ensure!(
                s.object(guid, "Frame")?.parent == s.guid(tab, "Page")?,
                "foreign WebMCP frame"
            );
            Ok(guid.to_owned())
        })?;
        let args = json!({"name":tool["name"],"input":{"value":argument(&webmcp::input(p)?),"handles":[]}});
        let result = self.rpc.call(&guid, "webmcpCallTool", args, limit).await?;
        let output = plain(&serialized::decode(&result["result"], 0)?)?;
        ensure!(
            output.to_string().len() <= 2 << 20,
            "WebMCP output exceeds 2 MiB"
        );
        Ok(json!({"untrusted":true,"output":output}))
    }

    // Evaluation and event dictionaries use the same graph encoding.
    // Only this interpreter's objects in the destination page can be
    // turned back into peer references.
    fn graph_argument(&self, page: &str, p: &Value) -> Result<Value> {
        let owner = run_id(p)?;
        let mut handles = vec![];
        for id in p["handles"].as_array().into_iter().flatten() {
            let id = id.as_str().context("expected handle identifier")?;
            handles.push(json!({"guid":self.rpc.state(|s|s.handle(id,owner,page))?}))
        }
        Ok(json!({"value":serialized::encode(&p["arg"])?,"handles":handles}))
    }

    pub(super) async fn operation(
        &self,
        page: &str,
        frame: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        if matches!(action, "handle-chooser" | "cancel-file-chooser")
            || (action == "upload" && p.get("chooserId").is_some())
        {
            return Box::pin(self.choose_files(page, action, p, limit)).await;
        }
        if action == "expect-screenshot" {
            return Box::pin(self.expect_capture(page, frame, p, limit)).await;
        }
        if action == "expect" {
            let selector = self.target(frame, p)?;
            return Ok(json!(self.expect_frame(frame, selector, p, limit).await?));
        }
        // The assertion deadline controls retries. A one-millisecond
        // assertion still needs one actual observation, including the
        // round trip to the renderer. Keep a bound on an unresponsive
        // peer independently of the remaining polling budget.
        let limit = if action == "assertion-value" || p["_expect"] == true {
            limit.max(Duration::from_secs(1))
        } else {
            limit
        };
        let mut receiver = frame.to_owned();
        // A returned handle already identifies the remote document.
        // Replaying its original frame selector could select a later
        // replacement or fail after the owner element was renamed.
        let mut path = if p["handle"].is_string() || p["target"][0]["by"] == "handle" {
            None
        } else {
            self.target(frame, p)?
        };
        let handle = p["handle"].as_str().or_else(|| {
            (p["target"][0]["by"] == "handle")
                .then(|| p["target"][0]["value"].as_str())
                .flatten()
        });
        if let Some(id) = handle {
            let owner = run_id(p)?;
            let target = self.rpc.state(|s| -> Result<_> {
                let target = s.handle(id, owner, page)?;
                if action == "handle-dispose" && s.console_args.remove(id).is_some() {
                    return Ok(None);
                }
                Ok(Some(target))
            })?;
            let Some(target) = target else {
                return Ok(Value::Null);
            };
            receiver = target;
            if let Some(steps) = p["target"].as_array().filter(|steps| steps.len() > 1) {
                path = Some(selector::path(&json!(&steps[1..]), 0, &|key| {
                    self.resolve(frame, p, key)
                })?)
            }
        }
        let mut args = fields(
            p,
            "position modifiers force trial delay button clickCount noWaitAfter waitUntil steps scroll",
        );
        if let Some(path) = &path {
            args["selector"] = json!(path);
            args["strict"] = json!(true)
        }
        let has_target = path.is_some() || handle.is_some();
        let mut element = false;
        let mut page_op = false;
        let method = match action {
            "goto" => {
                self.rpc.state(|s| {
                    if s.main(page).ok() == Some(frame) {
                        s.recording_direct(page);
                    }
                });
                args = fields(p, "url waitUntil referer");
                "goto"
            }
            "go-back" | "go-forward" | "reload" => {
                self.rpc.state(|s| s.recording_direct(page));
                page_op = true;
                match action {
                    "go-back" => "goBack",
                    "go-forward" => "goForward",
                    _ => "reload",
                }
            }
            "run-before-unload" => {
                ensure!(
                    self.rpc.state(|s| s.main(page).ok() == Some(frame)),
                    "close requires a page"
                );
                if self.engine == crate::browser::Engine::WebKit {
                    let setup = json!({"expression":crate::browser::WEBKIT_UNLOAD,"isFunction":false,
                        "arg":{"value":{"v":"undefined"},"handles":[]}});
                    self.rpc
                        .call(frame, "evaluateExpression", setup, limit)
                        .await?;
                }
                page_op = true;
                "runBeforeUnload"
            }
            "title" => "title",
            "content" => {
                args = fields(p, "includeShadow");
                "content"
            }
            "set-content" => {
                args = fields(p, "html waitUntil");
                "setContent"
            }
            "add-script" | "add-style" => {
                args = fields(p, "content url type");
                if action == "add-script" {
                    "addScriptTag"
                } else {
                    "addStyleTag"
                }
            }
            "set-headers" => {
                page_op = true;
                args = json!({"headers":route::headers(&p["headers"])?});
                "setExtraHTTPHeaders"
            }
            "resize" => {
                page_op = true;
                args = json!({"viewportSize":fields(p,"width height")});
                "setViewportSize"
            }
            "emulate-media" => {
                page_op = true;
                args = fields(p, "media colorScheme reducedMotion forcedColors contrast");
                "emulateMedia"
            }
            "request-gc" => {
                page_op = true;
                "requestGC"
            }
            "wait-for-timeout" => {
                args = json!({"waitTimeout":p["ms"]});
                "waitForTimeout"
            }
            "keydown" | "keyup" | "mousedown" | "mouseup" => {
                if has_target {
                    self.call(&receiver, "focus", args, limit).await?;
                }
                return self.input_event(page, action, p, limit).await;
            }
            "click" | "dblclick" | "tap" | "press" | "type" | "insert-text" | "mousemove"
            | "mousewheel"
                if !has_target =>
            {
                page_op = true;
                args = fields(p, "x y key text delay steps button clickCount");
                match action {
                    "click" => "mouseClick",
                    "dblclick" => {
                        args["clickCount"] = json!(2);
                        "mouseClick"
                    }
                    "tap" => "touchscreenTap",
                    "press" => "keyboardPress",
                    "type" => "keyboardType",
                    "insert-text" => "keyboardInsertText",
                    "mousemove" => "mouseMove",
                    _ => {
                        args = json!({"deltaX":p["dx"],"deltaY":p["dy"]});
                        "mouseWheel"
                    }
                }
            }
            "click" | "dblclick" | "tap" | "check" | "uncheck" | "focus" | "hover" | "blur" => {
                action
            }
            "press" => {
                args["key"] = p["key"].clone();
                "press"
            }
            "type" => {
                args["text"] = p["text"].clone();
                "type"
            }
            "fill" | "clear" => {
                args["value"] = if action == "fill" {
                    p["text"].clone()
                } else {
                    json!("")
                };
                "fill"
            }
            "drag" => {
                let mut dest = p.clone();
                dest["target"] = p["to"].clone();
                if let Some(frames) = p.get("toFrames") {
                    dest["frames"] = frames.clone();
                }
                args["source"] = args["selector"].take();
                args["target"] = json!(
                    self.target(frame, &dest)?
                        .context("missing drag destination")?
                );
                for k in ["sourcePosition", "targetPosition"] {
                    if let Some(v) = p.get(k) {
                        args[k] = v.clone()
                    }
                }
                "dragAndDrop"
            }
            "select" if p["optionHandles"].is_array() => {
                let owner = run_id(p)?;
                // Resolve local IDs through this run's handle table. A
                // channel GUID must never come directly from script data.
                args["elements"] = self.rpc.state(|s| -> Result<Value> {
                    let mut elements = Vec::new();
                    for item in p["optionHandles"].as_array().unwrap() {
                        let guid = s.handle(
                            item.as_str().context("expected option handle")?,
                            owner,
                            page,
                        )?;
                        s.object(&guid, "ElementHandle")?;
                        elements.push(json!({"guid":guid}));
                    }
                    Ok(Value::Array(elements))
                })?;
                "selectOption"
            }
            "select" => {
                let values = &p["values"];
                let items = values
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(values));
                args["options"] = Value::Array(
                    items
                        .iter()
                        .map(|v| {
                            if v.is_string() {
                                json!({"valueOrLabel":v})
                            } else {
                                fields(v, "valueOrLabel value label index")
                            }
                        })
                        .collect(),
                );
                "selectOption"
            }
            "drop" | "upload" => {
                Box::pin(self.files(page, p, &mut args, limit)).await?;
                if action == "drop" {
                    "drop"
                } else {
                    "setInputFiles"
                }
            }
            "dispatch" => {
                args["type"] = p["type"].clone();
                args["eventInit"] = if p.get("arg").is_some() {
                    self.graph_argument(page, p)?
                } else {
                    json!({"value":argument(&p["init"]),"handles":[]})
                };
                "dispatchEvent"
            }
            "select-text" => {
                element = true;
                "selectText"
            }
            "scroll" => {
                element = true;
                "scrollIntoViewIfNeeded"
            }
            "bounding-box" => {
                element = true;
                "boundingBox"
            }
            "normalize-locator" | "generate-locator" => {
                ensure!(path.is_some(), "expected a locator to normalize");
                "resolveSelector"
            }
            "pick-locator" | "cancel-pick-locator" => {
                return Box::pin(self.pick(page, p, limit, action == "cancel-pick-locator")).await;
            }
            "handle-owner-frame" => "ownerFrame",
            "content-frame" => {
                element = true;
                "contentFrame"
            }
            "count" => "queryCount",
            "visible" => "isVisible",
            "hidden" => "isHidden",
            "enabled" => "isEnabled",
            "disabled" => "isDisabled",
            "editable" => "isEditable",
            "checked" => "isChecked",
            "inner-text" => "innerText",
            "inner-html" => "innerHTML",
            "text-content" => "textContent",
            "input-value" => "inputValue",
            "attribute" => {
                args["name"] = p["name"].clone();
                "getAttribute"
            }
            "wait-for" | "handle-node" => {
                if action == "handle-node" && p["optional"] == true {
                    "querySelector"
                } else {
                    args["state"] =
                        json!(p["state"].as_str().unwrap_or(if action == "handle-node" {
                            "attached"
                        } else {
                            "visible"
                        }));
                    if handle.is_some() && path.is_none() {
                        "waitForElementState"
                    } else {
                        args["omitReturnValue"] = json!(action == "wait-for");
                        "waitForSelector"
                    }
                }
            }
            "handle-nodes" => "querySelectorAll",
            "handle-frame-owner" => {
                let id = text(p, "child")?;
                receiver = self.rpc.state(|s| -> Result<_> {
                    let guid = s.guid(id, "Frame")?;
                    ensure!(s.objects[guid].parent == page, "foreign frame");
                    Ok(guid.to_owned())
                })?;
                "frameElement"
            }
            "handle-dispose" => "dispose",
            "handle-properties" => "getPropertyList",
            "handle-property" | "handle-json" => {
                ensure!(handle.is_some(), "expected an object handle");
                if action == "handle-property" {
                    args = json!({"name":text(p,"name")?});
                    "getProperty"
                } else {
                    args = json!({});
                    "jsonValue"
                }
            }
            "assertion-value" | "all" | "outer-html" | "focused" | "attached" | "detached" => {
                // Use a single lookup, including the empty match set.
                // A separate presence check could observe a different
                // document from the one used to read the property.
                ensure!(
                    path.is_some() || handle.is_some(),
                    "expected an assertion target"
                );
                let options = fields(p, "property list items name inner pseudo timeout");
                let values = if path.is_some() { "items" } else { "[items]" };
                args["expression"] = json!(format!(
                    "(items,args)=>({})(null,args[0],args[1],{values})",
                    include_str!("../selectors.js")
                ));
                args["isFunction"] = json!(true);
                args["arg"] = json!({"value":argument(&json!([action,options])),"handles":[]});
                if path.is_some() {
                    "evalOnSelectorAll"
                } else {
                    "evaluateExpression"
                }
            }
            "handle-eval" | "handle-wait" | "eval" | "texts" => {
                let (expression, is_function, arg) = if action == "texts" {
                    (
                        if p["inner"] == true {
                            "els=>els.map(el=>el.innerText)"
                        } else {
                            "els=>els.map(el=>el.textContent)"
                        },
                        true,
                        json!({"value":{"v":"undefined"},"handles":[]}),
                    )
                } else if action == "eval" {
                    (
                        text(p, "code")?,
                        p["function"] == true || p.get("arg").is_some() || has_target,
                        json!({"value":argument(&p["arg"]),"handles":[]}),
                    )
                } else {
                    (
                        text(p, "code")?,
                        p["expression"] != true,
                        self.graph_argument(page, p)?,
                    )
                };
                args["expression"] = json!(expression);
                args["isFunction"] = json!(is_function);
                args["arg"] = arg;
                if action == "handle-wait" {
                    if p["polling"].is_number() {
                        args["pollingInterval"] = p["polling"].clone()
                    }
                    "waitForFunction"
                } else if p["remote"] == true {
                    element = path.is_some();
                    "evaluateExpressionHandle"
                } else if action == "texts" || p["all"] == true {
                    "evalOnSelectorAll"
                } else if path.is_some() {
                    "evalOnSelector"
                } else {
                    "evaluateExpression"
                }
            }
            "aria-snapshot" | "aria-snapshot-json" | "snapshot" | "find" => {
                return self.read_tree(frame, p, action, args, limit).await;
            }
            "screenshot" => {
                page_op = !has_target;
                element = has_target;
                args = self.screenshot_params(page, p)?;
                "screenshot"
            }
            "pdf" => {
                page_op = true;
                args = fields(
                    p,
                    "scale displayHeaderFooter headerTemplate footerTemplate printBackground landscape pageRanges format width height preferCSSPageSize margin tagged outline omitBackground",
                );
                "pdf"
            }
            "highlight" => {
                if let Some(style) = p.get("style") {
                    args["style"] = style.clone()
                };
                "highlight"
            }
            "hide-highlight" => {
                page_op = !has_target;
                "hideHighlight"
            }
            "console" | "page-errors" => {
                page_op = true;
                // The transport exposes separate read and clear calls.
                // A tool requesting both needs the pre-clear messages.
                match (action, p["clear"] == true && p["onlyMessages"] == true) {
                    ("console", true) => "clearConsoleMessages",
                    ("console", false) => "consoleMessages",
                    (_, true) => "clearPageErrors",
                    _ => "pageErrors",
                }
            }
            name if name.starts_with("localstorage-") || name.starts_with("sessionstorage-") => {
                page_op = true;
                let (kind, op) = name.split_once("storage-").unwrap();
                args = json!({"kind":kind});
                if let Some(v) = p.get("key") {
                    args["name"] = v.clone()
                }
                if let Some(v) = p.get("value") {
                    args["value"] = v.clone()
                }
                match op {
                    "list" => "webStorageItems",
                    "get" => "webStorageGetItem",
                    "set" => "webStorageSetItem",
                    "delete" => "webStorageRemoveItem",
                    "clear" => "webStorageClear",
                    _ => bail!("unknown storage action"),
                }
            }
            _ => bail!("unsupported Playwright client operation {action}"),
        };
        if page_op {
            receiver = page.into()
        }
        let temporary = if element && let Some(selector) = path {
            let mut lease = self.rpc.temporary().await?;
            let result = self
                .rpc
                .call(
                    &receiver,
                    "waitForSelector",
                    json!({"selector":selector,"state":"attached","strict":true}),
                    limit,
                )
                .await?;
            receiver = text(&result["element"], "guid")?.to_owned();
            let id = self.rpc.state(|s| -> Result<_> {
                let item = s.object(&receiver, "ElementHandle")?;
                ensure!(item.owner.is_none(), "unexpected shared element handle");
                Ok(item.id.clone())
            })?;
            lease.track(id, receiver.clone());
            args.as_object_mut().unwrap().remove("selector");
            Some(lease)
        } else {
            None
        };
        let mime = if method == "pdf" {
            "application/pdf".to_owned()
        } else {
            format!("image/{}", args["type"].as_str().unwrap_or("png"))
        };
        let result = if p["_isolatedSelector"] == true && method == "evalOnSelectorAll" {
            Box::pin(self.isolated_collection(&receiver, frame, args, limit)).await
        } else {
            self.call(&receiver, method, args, limit).await
        };
        drop(temporary);
        let mut result = result?;
        Ok(match action {
            "goto" | "reload" | "go-back" | "go-forward" => {
                self.rpc.state(|s| s.navigation(page, &result))?
            }
            "handle-json" => serialized::decode(&result["value"], 0)?,
            "handle-eval" if p["remote"] != true => serialized::decode(&result["value"], 0)?,
            "eval" | "texts" | "assertion-value" | "all" | "outer-html" | "focused"
            | "attached" | "detached" => plain(&serialized::decode(&result["value"], 0)?)?,
            // The selector overload returns void. Only frame-level
            // waitForFunction transfers a remote handle to the script.
            "handle-wait" if has_target => Value::Null,
            "add-script" | "add-style" => {
                let node = &result["element"];
                if p["remote"] == true {
                    let owner = run_id(p)?;
                    self.rpc.state(|s| s.publish(node, owner))?
                } else {
                    // Command-only insertions return no handle. Dispose
                    // the protocol wrapper while leaving the node intact.
                    let guid = text(node, "guid")?;
                    self.rpc.state(|s| -> Result<()> {
                        let object = s.object(guid, "ElementHandle")?;
                        ensure!(
                            object.parent == frame && object.owner.is_none(),
                            "unexpected tag handle"
                        );
                        Ok(())
                    })?;
                    self.rpc.call(guid, "dispose", json!({}), limit).await?;
                    Value::Null
                }
            }
            "handle-eval" | "handle-property" | "handle-wait" | "handle-node"
            | "handle-frame-owner" => self.rpc.state(|s| {
                s.publish(
                    if matches!(action, "handle-node" | "handle-frame-owner") {
                        &result["element"]
                    } else {
                        &result["handle"]
                    },
                    run_id(p)?,
                )
            })?,
            "handle-nodes" | "handle-properties" => {
                let list = action == "handle-nodes";
                let owner = run_id(p)?;
                let values = result[if list { "elements" } else { "properties" }]
                    .as_array()
                    .context("expected browser handles")?;
                self.rpc.state(|s| -> Result<_> {
                    let mut items = vec![];
                    for item in values {
                        items.push(if list {
                            s.publish(item, owner)?
                        } else {
                            json!([item["name"], s.publish(&item["value"], owner)?])
                        })
                    }
                    Ok(Value::Array(items))
                })?
            }
            "normalize-locator" | "generate-locator" => {
                let mut locator =
                    Box::pin(self.portable(page, text(&result, "resolvedSelector")?, p, limit))
                        .await?;
                if action == "generate-locator" {
                    locator["target"].take()
                } else {
                    locator
                }
            }
            "content-frame" | "handle-owner-frame" => self.rpc.state(|s| -> Result<Value> {
                if result.get("frame").is_none() {
                    return Ok(Value::Null);
                }
                let owner = s.target(&result, "frame", "Frame")?;
                ensure!(owner.parent == page, "frame belongs to another page");
                Ok(json!(owner.id))
            })?,
            "select" => result["values"].take(),
            "set-content" => {
                self.rpc.state(|s| s.invalidate_views(page));
                Value::Null
            }
            "screenshot" | "pdf" => {
                let key = if action == "pdf" { "pdf" } else { "binary" };
                ensure!(result[key].is_string(), "empty remote capture");
                let mut capture = json!({"mime":mime});
                capture["base64"] = result[key].take();
                capture
            }
            "console" | "page-errors" => {
                let console = action == "console";
                let items = &result[if console { "messages" } else { "errors" }];
                if p["clear"] == true && !method.starts_with("clear") {
                    let clear = if console {
                        "clearConsoleMessages"
                    } else {
                        "clearPageErrors"
                    };
                    self.call(page, clear, json!({}), limit).await?;
                }
                let min = crate::browser::network::level(p["level"].as_str().unwrap_or("info"));
                let owner = (p["_console"] == true).then(|| run_id(p)).transpose()?;
                let rows = items
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|row| {
                        !console
                            || crate::browser::network::level(
                                row["type"].as_str().unwrap_or_default(),
                            ) >= min
                    })
                    .map(|row| {
                        self.rpc.state(|s| {
                            let mut data =
                                s.notice(if console { "console" } else { "pageError" }, row);
                            let tab = s
                                .objects
                                .get(page)
                                .map(|o| o.id.clone())
                                .unwrap_or_default();
                            if let Ok(worker) = s.target(row, "worker", "Worker")
                                && worker.parent == page
                            {
                                data["workerId"] = json!(worker.id)
                            }
                            s.console_handles(&mut data, &tab, owner);
                            data
                        })
                    })
                    .collect();
                Value::Array(rows)
            }
            _ if method == "webStorageItems" => result["items"].take(),
            _ => result.get_mut("value").map(Value::take).unwrap_or_default(),
        })
    }
}
