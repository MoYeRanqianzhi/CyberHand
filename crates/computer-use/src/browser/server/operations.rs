//! Only allow explicitly mapped channel methods. Copy individual option
//! fields, never a peer's entire parameter object, into a native operation.
//! In particular a page cannot nominate another tab, a host path, a raw
//! protocol method or the run that owns a suspended callback.
use super::{
    channel::{Channel, Object},
    selector, serialized,
};
use crate::browser::{actions::text, route};
use anyhow::{Context, Result, bail, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

pub(super) fn headers(input: &Value) -> Result<Value> {
    let mut object = json!({});
    for pair in route::headers(input)? {
        object[text(&pair, "name")?] = pair["value"].clone();
    }
    Ok(object)
}

pub(super) fn copy(p: &Value, out: &mut Value, keys: &str) {
    for key in keys.split_ascii_whitespace() {
        if let Some(value) = p.get(key) {
            out[key] = value.clone()
        }
    }
}

pub(super) fn context_action(method: &str, p: &Value, out: &mut Value) -> Result<&'static str> {
    Ok(match method {
        "cookies" => {
            copy(p, out, "urls");
            "cookie-list"
        }
        "addCookies" => {
            copy(p, out, "cookies");
            "cookie-add"
        }
        "clearCookies" => {
            for field in ["name", "domain", "path"] {
                if let Some(pattern) = p.get(format!("{field}RegexSource")) {
                    out[field] = json!({"regex":pattern,"flags":p[format!("{field}RegexFlags")].as_str().unwrap_or_default()})
                } else {
                    copy(p, out, field)
                }
            }
            "cookie-clear"
        }
        "storageState" => {
            copy(p, out, "indexedDB opfs credentials");
            "state-save"
        }
        "setStorageState" => {
            out["state"] = p["storageState"].clone();
            "state-load"
        }
        "setOffline" => {
            out["state"] = json!(if p["offline"] == true {
                "offline"
            } else {
                "online"
            });
            "network-state-set"
        }
        "setGeolocation" if p["geolocation"].is_null() => "clear-geolocation",
        "setGeolocation" => {
            copy(&p["geolocation"], out, "latitude longitude accuracy");
            "set-geolocation"
        }
        "setHTTPCredentials" => {
            out["credentials"] = p["httpCredentials"].clone();
            "set-http-credentials"
        }
        "setUserAgent" => {
            copy(p, out, "userAgent");
            "set-user-agent"
        }
        "grantPermissions" => {
            copy(p, out, "permissions origin");
            "grant-permissions"
        }
        "clearPermissions" => "clear-permissions",
        "credentialsInstall" => "credentials-install",
        "credentialsCreate" => {
            copy(p, out, "rpId");
            out["options"] = json!({});
            copy(
                p,
                &mut out["options"],
                "id userHandle privateKey publicKey signCount",
            );
            "credentials-create"
        }
        "credentialsGet" => {
            copy(p, out, "id rpId");
            "credentials-get"
        }
        "credentialsDelete" => {
            copy(p, out, "id");
            "credentials-delete"
        }
        other if other.starts_with("clock") => {
            for key in ["time", "ticks"] {
                if let Some(v) = p
                    .get(format!("{key}String"))
                    .or_else(|| p.get(format!("{key}Number")))
                {
                    out[key] = v.clone()
                }
            }
            match other {
                "clockInstall" => "clock-install",
                "clockSetFixedTime" => "clock-set-fixed-time",
                "clockSetSystemTime" => "clock-set-system-time",
                "clockPauseAt" => "clock-pause-at",
                "clockRunFor" => "clock-run-for",
                "clockFastForward" => "clock-fast-forward",
                "clockResume" => "clock-resume",
                _ => bail!("unknown clock method"),
            }
        }
        _ => bail!("unsupported browser context method {method}"),
    })
}

fn page_action(method: &str, p: &Value, out: &mut Value) -> Result<String> {
    copy(
        p,
        out,
        "waitUntil button clickCount key text delay steps x y",
    );
    Ok(match method{
        "keyboardDown"=>"keydown",
        "keyboardUp"=>"keyup",
        "keyboardPress"=>"press",
        "keyboardType"=>"type",
        "keyboardInsertText"=>"insert-text",
        "mouseMove"=>"mousemove",
        "mouseDown"=>"mousedown",
        "mouseUp"=>"mouseup",
        "mouseClick"=>"click",
        "mouseWheel"=>{out["dx"]=p["deltaX"].clone();out["dy"]=p["deltaY"].clone();"mousewheel"}
        "touchscreenTap"=>"tap",
        "setViewportSize"=>{copy(&p["viewportSize"],out,"width height");"resize"}
        "emulateMedia"=>{copy(p,out,"media colorScheme reducedMotion forcedColors contrast");"emulate-media"}
        "bringToFront"=>"bring-to-front",
        "runBeforeUnload"=>"run-before-unload",
        "startJSCoverage"|"stopJSCoverage"|"startCSSCoverage"|"stopCSSCoverage"=>{
            // Only the declared collector options cross the channel.
            // The run identity comes from this connection's grant.
            out["kind"]=json!(if method.ends_with("JSCoverage"){"js"}else{"css"});
            if method.starts_with("start"){
                copy(p,out,"resetOnNavigation");
                if method=="startJSCoverage"{copy(p,out,"reportAnonymousScripts")}
                "coverage-start"
            }else{"coverage-stop"}
        }
        "reload" | "goBack" | "goForward" => {
            out["response"]=json!(true);
            match method {"goBack"=>"go-back","goForward"=>"go-forward",_=>"reload"}
        }
        "requests" => {
            out["all"]=json!(true);
            out["static"]=json!(true);
            out["limit"]=json!(100);
            out["metadata"]=json!(true);
            "requests"
        }
        "requestGC"=>"request-gc",
        "hideHighlight"=>"hide-highlight",
        "screencastShowActions"=>{copy(p,out,"duration position cursor fontSize style");"video-show-actions"}
        "screencastHideActions"=>"video-hide-actions",
        "screencastShowOverlay"=>{copy(p,out,"html duration");"video-overlay"}
        "screencastRemoveOverlay"=>{out["identifier"]=json!(text(p,"id")?);"video-remove-overlay"}
        "screencastChapter"=>{copy(p,out,"title description duration");"video-chapter"}
        "screencastSetOverlayVisible"=>{copy(p,out,"visible");"video-overlays"}
        "consoleMessages"|"pageErrors"|"clearConsoleMessages"|"clearPageErrors"=>{
            out["all"]=json!(true);out["onlyMessages"]=json!(!method.ends_with("Errors"));out["level"]=json!("debug");out["clear"]=json!(method.starts_with("clear"));
            if method.ends_with("Errors"){"page-errors"}else{"console"}
        }
        "pdf"=>{
            copy(p,out,"scale displayHeaderFooter headerTemplate footerTemplate printBackground landscape pageRanges format width height preferCSSPageSize margin tagged outline omitBackground");
            "pdf"
        }
        "webStorageItems"|"webStorageGetItem"|"webStorageSetItem"|"webStorageRemoveItem"|"webStorageClear"=>{
            let kind=text(p,"kind")?;
            ensure!(matches!(kind,"session"|"local"),"invalid storage kind");
            if let Some(key)=p.get("name"){out["key"]=key.clone()}
            copy(p,out,"value");
            let action=match method{"webStorageItems"=>"list","webStorageGetItem"=>"get","webStorageSetItem"=>"set","webStorageRemoveItem"=>"delete",_=>"clear"};
            return Ok(format!("{kind}storage-{action}"))
        }
        _=>bail!("unsupported page method {method}"),
    }.into())
}

fn locator_action(method: &str, p: &Value, out: &mut Value, first: bool) -> Result<&'static str> {
    copy(
        p,
        out,
        "position modifiers force trial delay button clickCount noWaitAfter waitUntil steps",
    );
    Ok(match method {
        "goto" => {
            copy(p, out, "url referer");
            out["response"] = json!(true);
            "goto"
        }
        "setContent" => {
            copy(p, out, "html");
            "set-content"
        }
        "title" => "title",
        "content" => "content",
        "ariaSnapshot" | "ariaSnapshotJSON" => {
            copy(p, out, "mode depth boxes");
            if method == "ariaSnapshot" {
                "aria-snapshot"
            } else {
                "aria-snapshot-json"
            }
        }
        "click" => "click",
        "dblclick" => "dblclick",
        "hover" => "hover",
        "check" => "check",
        "uncheck" => "uncheck",
        "tap" => "tap",
        "press" => {
            copy(p, out, "key");
            "press"
        }
        "type" => {
            copy(p, out, "text");
            "type"
        }
        "focus" => "focus",
        "blur" => "blur",
        "fill" => {
            out["text"] = p["value"].clone();
            "fill"
        }
        "selectText" => "select-text",
        "scrollIntoViewIfNeeded" => "scroll",
        "selectOption" => {
            ensure!(
                p.get("options").is_none_or(Value::is_array),
                "expected option descriptors"
            );
            out["values"] = p.get("options").cloned().unwrap_or_else(|| json!([]));
            "select"
        }
        "dragAndDrop" => {
            selector::apply(out, text(p, "source")?, first)?;
            let mut target = json!({});
            selector::apply(&mut target, text(p, "target")?, first)?;
            // Each selector starts at the receiving frame. An empty
            // destination path can mean dragging out of a child.
            if target["frames"] != out["frames"] {
                out["toFrames"] = target
                    .get_mut("frames")
                    .map(Value::take)
                    .unwrap_or_else(|| json!([]));
            }
            out["to"] = target["target"].take();
            copy(p, out, "sourcePosition targetPosition");
            "drag"
        }
        "inputValue" => "input-value",
        "innerHTML" => "inner-html",
        "innerText" => "inner-text",
        "textContent" => "text-content",
        "getAttribute" => {
            copy(p, out, "name");
            "attribute"
        }
        "querySelector" => {
            out["optional"] = json!(true);
            "handle-node"
        }
        "querySelectorAll" => "handle-nodes",
        "queryCount" => "count",
        "isVisible" => "visible",
        "isHidden" => "hidden",
        "isEnabled" => "enabled",
        "isDisabled" => "disabled",
        "isChecked" => "checked",
        "isEditable" => "editable",
        "boundingBox" => "bounding-box",
        "contentFrame" => "content-frame",
        "highlight" => "highlight",
        "hideHighlight" => "hide-highlight",
        "waitForSelector" | "waitForElementState" => {
            copy(p, out, "state");
            "wait-for"
        }
        "waitForTimeout" => {
            out["ms"] = p["waitTimeout"].clone();
            "wait-for-timeout"
        }
        _ => bail!("unsupported locator method {method}"),
    })
}

pub(super) fn argument(peer: &Channel, source: &Object, p: &Value, out: &mut Value) -> Result<()> {
    let mut handles = Vec::new();
    for reference in p["handles"]
        .as_array()
        .context("expected evaluation handles")?
    {
        let object = peer
            .objects
            .get(text(reference, "guid")?)
            .context("unknown evaluation handle")?;
        ensure!(
            matches!(object.kind, "JSHandle" | "ElementHandle")
                && object.scope.tab == source.scope.tab
                && (object.scope.frame == source.scope.frame || object.kind == "ElementHandle")
                && object.scope.worker == source.scope.worker,
            "handle belongs to another execution context"
        );
        handles.push(text(&object.data, "id")?)
    }
    out["arg"] = serialized::decode(&p["value"], handles.len())?;
    out["handles"] = json!(handles);
    Ok(())
}

// A locator may start inside a child frame, but its frame still has
// to belong to the page on which the client requested the capture.
// Resolve the selector in Rust so nested frame selectors and masks
// share exactly the same targeting rules.
pub(super) fn screenshot_target(
    peer: &Channel,
    object: &Object,
    item: &Value,
    out: &mut Value,
) -> Result<()> {
    let frame = peer
        .objects
        .get(text(&item["frame"], "guid")?)
        .context("unknown screenshot frame")?;
    ensure!(
        frame.kind == "Frame" && frame.scope.tab == object.scope.tab,
        "screenshot locator belongs to another page"
    );
    out["frameId"] = json!(frame.scope.frame);
    selector::apply(out, text(item, "selector")?, false)
}

pub(super) fn screenshot(
    peer: &Channel,
    object: &Object,
    p: &Value,
    out: &mut Value,
) -> Result<()> {
    copy(
        p,
        out,
        "type quality fullPage clip omitBackground animations caret scale style maskColor",
    );
    let mut masks = vec![];
    for item in p["mask"].as_array().into_iter().flatten() {
        let mut mask = json!({});
        screenshot_target(peer, object, item, &mut mask)?;
        masks.push(mask);
    }
    out["mask"] = Value::Array(masks);
    Ok(())
}

pub(super) fn prepare(
    peer: &Channel,
    object: &Object,
    method: &str,
    p: &Value,
    debug: Option<super::debugger::Input>,
) -> Result<BoxFuture<'static, Result<Value>>> {
    let scope = &object.scope;
    let mut out = json!({"_script":peer.run.to_string(),"context":scope.context});
    copy(p, &mut out, "timeout");
    if scope.tab.is_empty() {
        out["contextWide"] = json!(true)
    } else {
        peer.browser.page(Some(&scope.tab))?;
        out["tab"] = json!(scope.tab);
    }
    if let Some(id) = &scope.frame {
        out["frameId"] = json!(id)
    }
    if let Some(id) = &scope.worker {
        out["worker"] = json!(id)
    }
    let is_handle = matches!(object.kind, "JSHandle" | "ElementHandle");
    let evaluation = matches!(
        method,
        "evaluateExpression"
            | "evaluateExpressionHandle"
            | "evalOnSelector"
            | "evalOnSelectorAll"
            | "waitForFunction"
            | "getProperty"
            | "jsonValue"
            | "getPropertyList"
            | "dispose"
    );
    if is_handle {
        if evaluation && !matches!(method, "evalOnSelector" | "evalOnSelectorAll") {
            out["handle"] = object.data["id"].clone()
        } else {
            ensure!(object.kind == "ElementHandle", "expected an element handle");
            out["target"] = json!([{"by":"handle","value":object.data["id"]}]);
        }
    }
    // Locators carry strict=true on the wire. Legacy selector APIs
    // inherit the context default unless the call explicitly overrides it.
    let first = if matches!(object.kind, "Frame" | "ElementHandle")
        && (p.get("selector").is_some() || method == "dragAndDrop")
    {
        let context = peer.context(&scope.context)?;
        !p["strict"]
            .as_bool()
            .unwrap_or(peer.objects[&context].data["strictSelectors"] == true)
    } else {
        false
    };
    if matches!(object.kind, "Frame" | "ElementHandle")
        && let Some(s) = p.get("selector")
    {
        let many = matches!(
            method,
            "queryCount"
                | "querySelectorAll"
                | "evalOnSelectorAll"
                | "ariaSnapshot"
                | "ariaSnapshotJSON"
                | "highlight"
                | "hideHighlight"
        );
        selector::apply(
            &mut out,
            s.as_str().context("invalid selector")?,
            !many && first,
        )?;
    }
    let action = match (object.kind, method) {
        ("BrowserContext" | "Page", "exposeBinding") => {
            copy(p, &mut out, "name noGlobal");
            "expose-binding"
        }
        ("BrowserContext", "exposeConsoleApi") => {
            out["attribute"] = object.data["testIdAttributeName"].clone();
            "expose-console-api"
        }
        ("BrowserContext" | "Page", "addInitScript") => {
            out["code"] = p["source"].clone();
            "add-init-script"
        }
        ("Disposable", "dispose") => {
            out["identifier"] = object.data["identifier"].clone();
            "remove-init-script"
        }
        ("BrowserContext" | "Page", "setExtraHTTPHeaders") => {
            out["headers"] = headers(&p["headers"])?;
            "set-headers"
        }
        ("BrowserContext" | "APIRequestContext", _) => context_action(method, p, &mut out)?,
        ("Frame", "resolveSelector") | ("Page", "pickLocator") => {
            let ctx = peer.context(&scope.context)?;
            if let Some(attr) = peer.objects[&ctx].data["testIdAttributeName"].as_str() {
                out["attribute"] = json!(attr);
            }
            if method == "pickLocator" {
                "pick-locator"
            } else {
                "normalize-locator"
            }
        }
        ("Page", "cancelPickLocator") => "cancel-pick-locator",
        ("Page" | "ElementHandle", "screenshot") => {
            screenshot(peer, object, p, &mut out)?;
            "screenshot"
        }
        ("Page", _) => {
            out["action"] = json!(page_action(method, p, &mut out)?);
            ""
        }
        ("Dialog", "accept" | "dismiss") => {
            out["identifier"] = object.data["identifier"].clone();
            if let Some(prompt) = p.get("promptText") {
                out["text"] = prompt.clone()
            }
            if method == "accept" {
                "dialog-accept"
            } else {
                "dialog-dismiss"
            }
        }
        ("Frame", "webmcpTools" | "webmcpCallTool") => {
            out["frameOnly"] = json!(true);
            if method == "webmcpTools" {
                "webmcp-list"
            } else {
                out["name"] = json!(text(p, "name")?);
                let input = &p["input"];
                ensure!(
                    input["handles"].as_array().is_some_and(Vec::is_empty),
                    "WebMCP expects JSON input"
                );
                out["params"] = serialized::plain(&serialized::decode(&input["value"], 0)?)?;
                "webmcp-call"
            }
        }
        ("Frame", "frameElement") => {
            // The iframe node is in its parent document. Resolve the
            // parent from this tab's own live tree, including for nested
            // cross-origin frames. The main frame has no element.
            let child = scope
                .frame
                .as_deref()
                .context("main frame has no owner element")?;
            let frames = peer.browser.page(Some(&scope.tab))?.frames();
            let parent = frames
                .iter()
                .find(|f| f.id == child)
                .and_then(|f| f.parent_id.as_ref())
                .context("frame is detached")?;
            out["child"] = json!(child);
            out["frameId"] = json!(parent);
            "handle-frame-owner"
        }
        ("ElementHandle" | "JSHandle", "dispose") => "handle-dispose",
        ("ElementHandle" | "JSHandle", "getPropertyList") => "handle-properties",
        ("ElementHandle" | "JSHandle", "getProperty") => {
            out["name"] = json!(text(p, "name")?);
            "handle-property"
        }
        ("ElementHandle" | "JSHandle", "jsonValue") => "handle-json",
        (
            "Frame" | "ElementHandle" | "JSHandle" | "Worker",
            "evaluateExpression"
            | "evaluateExpressionHandle"
            | "evalOnSelector"
            | "evalOnSelectorAll"
            | "waitForFunction",
        ) => {
            argument(peer, object, &p["arg"], &mut out)?;
            out["code"] = p["expression"].clone();
            out["expression"] = json!(p["isFunction"] == false);
            out["remote"] = json!(method == "evaluateExpressionHandle");
            out["all"] = json!(method == "evalOnSelectorAll");
            if method == "waitForFunction" {
                if let Some(interval) = p.get("pollingInterval") {
                    out["polling"] = interval.clone()
                }
                "handle-wait"
            } else {
                "handle-eval"
            }
        }
        ("Frame" | "ElementHandle", "dispatchEvent") => {
            argument(peer, object, &p["eventInit"], &mut out)?;
            let event = json!(text(p, "type")?);
            out["code"] = json!(format!(
                "(el,init)=>{{const t={event};const C=/^(click|dblclick|mouse|contextmenu)/.test(t)?MouseEvent:/^key/.test(t)?KeyboardEvent:/^pointer/.test(t)?PointerEvent:Event;el.dispatchEvent(new C(t,{{bubbles:true,cancelable:true,composed:true,...init}}))}}"
            ));
            "handle-eval"
        }
        ("Frame", "addScriptTag" | "addStyleTag") => {
            let mut spec = json!({"script":method=="addScriptTag"});
            copy(p, &mut spec, "type content url");
            out["code"] = json!(
                "async p=>{const el=document.createElement(p.script?'script':p.url?'link':'style');if(p.type)el.type=p.type;if(p.url){if(p.script)el.src=p.url;else{el.href=p.url;el.rel='stylesheet'}}else el.textContent=p.content;const ready=p.url?new Promise((ok,no)=>{el.onload=ok;el.onerror=()=>no(Error('resource failed'))}):null;document.head.append(el);await ready;return el}"
            );
            out["arg"] = json!(["value", spec]);
            out["remote"] = json!(true);
            "handle-eval"
        }
        ("Frame" | "ElementHandle", "selectOption") if p.get("elements").is_some() => {
            // The peer can only use live elements from this tab. The
            // final frame is known after resolving the select locator.
            ensure!(
                p.get("options").is_none(),
                "cannot mix option handles and descriptors"
            );
            let mut handles = Vec::new();
            for item in p["elements"]
                .as_array()
                .context("expected option elements")?
            {
                let element = peer
                    .objects
                    .get(text(item, "guid")?)
                    .context("unknown option handle")?;
                ensure!(
                    element.kind == "ElementHandle" && element.scope.tab == scope.tab,
                    "option belongs to another page"
                );
                handles.push(text(&element.data, "id")?);
            }
            if handles.is_empty() {
                out["values"] = json!([]);
            } else {
                out["optionHandles"] = json!(handles);
            }
            copy(p, &mut out, "force");
            "select"
        }
        ("Frame" | "ElementHandle", "setInputFiles" | "drop") => {
            peer.upload_args(object, method, p, &mut out)?;
            copy(p, &mut out, "position");
            if method == "drop" { "drop" } else { "upload" }
        }
        ("Frame" | "ElementHandle", _) => locator_action(method, p, &mut out, first)?,
        _ => bail!("unsupported {} method {method}", object.kind),
    };
    if out.get("target").is_some() || out.get("mask").is_some() {
        let context = peer.context(&scope.context)?;
        selector::attach(&peer.objects[&context].data, &mut out)?;
    }
    if !action.is_empty() {
        out["action"] = json!(action)
    }
    let waiting = method == "waitForSelector";
    let get_element = method == "waitForSelector"
        && p["omitReturnValue"] != true
        && !matches!(p["state"].as_str(), Some("hidden" | "detached"));
    let mut browser = peer.browser.view();
    browser.debug_input = debug;
    let monitor = peer.handlers.monitor(&mut browser, &scope.tab, &out);
    let work: BoxFuture<'static, Result<Value>> = Box::pin(async move {
        if get_element {
            Box::pin(browser.execute(out.clone())).await?;
            out["action"] = json!("handle-node")
        }
        let result = Box::pin(browser.execute(out)).await?;
        Ok(if waiting && !get_element {
            Value::Null
        } else {
            result["result"].clone()
        })
    });
    Ok(match monitor {
        Some(checks) => Box::pin(checks.run(work)),
        None => work,
    })
}
