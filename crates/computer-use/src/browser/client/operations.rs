//! Per-page protocol operations. Locator paths are resolved by the
//! browser at action time. Methods that exist only on an ElementHandle
//! borrow one for the shortest possible time and dispose it on return.
use super::{
    PlaywrightBrowser,
    commands::{fields, target},
    plain, selector, serialized,
    state::State,
};
use crate::browser::{actions::text, callbacks::run_id, route};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

fn argument(v: &Value) -> Value {
    match v {
        Value::Array(a) => json!({"a":a.iter().map(argument).collect::<Vec<_>>()}),
        Value::Object(o) => {
            json!({"o":o.iter().map(|(k,v)|json!({"k":k,"v":argument(v)})).collect::<Vec<_>>()})
        }
        Value::Null => json!({"v":"null"}),
        Value::String(_) => json!({"s":v}),
        Value::Number(_) => json!({"n":v}),
        Value::Bool(_) => json!({"b":v}),
    }
}

impl State {
    fn handle(&self, id: &str, owner: Uuid, page: &str) -> Result<String> {
        let key = self
            .guid(id, "ElementHandle")
            .or_else(|_| self.guid(id, "JSHandle"))?;
        let object = &self.objects[key];
        ensure!(
            object.owner == Some(owner),
            "expired handle or handle belongs to another script"
        );
        let parent = &object.parent;
        ensure!(
            parent == page || self.objects.get(parent).is_some_and(|o| o.parent == page),
            "handle belongs to another page"
        );
        Ok(key.into())
    }
    fn publish(&mut self, item: &Value, owner: Uuid) -> Result<Value> {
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
        let preview = object.init["preview"].as_str().unwrap_or_default();
        let kind = preview.strip_prefix("JSHandle@").unwrap_or("object");
        Ok(
            json!({"id":object.id,"element":object.kind=="ElementHandle","type":kind,"preview":preview.strip_prefix("JSHandle:")}),
        )
    }
}

async fn files(p: &Value) -> Result<Value> {
    let mut result = vec![];
    let mut remaining = 10usize << 20;
    for item in p["payloads"].as_array().into_iter().flatten() {
        let bytes = text(item, "base64")?;
        remaining = remaining
            .checked_sub(STANDARD.decode(bytes)?.len())
            .context("Playwright file payload too large")?;
        result.push(json!({"name":text(item,"name")?,"mimeType":item["mimeType"].as_str().unwrap_or("application/octet-stream"),"buffer":bytes}));
    }
    // File paths arrive only after host authorization. Never send the
    // path itself to a remote server, even for a loopback endpoint.
    for path in p["files"].as_array().into_iter().flatten() {
        use tokio::io::AsyncReadExt;
        let path = std::path::Path::new(path.as_str().context("invalid upload path")?);
        let input = tokio::fs::File::open(path).await?;
        ensure!(input.metadata().await?.is_file(), "upload requires a file");
        let mut bytes = Vec::new();
        input
            .take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        remaining = remaining
            .checked_sub(bytes.len())
            .context("Playwright file payload too large")?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid upload name")?;
        result.push(json!({"name":name,"mimeType":crate::browser::file_content_type(path),"buffer":STANDARD.encode(bytes)}))
    }
    Ok(Value::Array(result))
}

impl PlaywrightBrowser {
    // Disposing handles also drops the server's references to remote
    // objects. A run can finish after navigation has already reaped them.
    pub async fn release(&self, run: Option<Uuid>) {
        use futures_util::{StreamExt, stream};
        let ids = self.rpc.state(|s| {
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

    pub(super) async fn operation(
        &self,
        page: &str,
        frame: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let mut receiver = frame.to_owned();
        let mut path = target(p)?;
        let handle = p["handle"].as_str().or_else(|| {
            (p["target"][0]["by"] == "handle")
                .then(|| p["target"][0]["value"].as_str())
                .flatten()
        });
        if let Some(id) = handle {
            let owner = run_id(p)?;
            receiver = self.rpc.state(|s| s.handle(id, owner, page))?;
            if let Some(steps) = p["target"].as_array().filter(|steps| steps.len() > 1) {
                path = Some(selector::path(&json!(&steps[1..]), 0)?)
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
                args = fields(p, "url waitUntil referer");
                "goto"
            }
            "go-back" | "go-forward" | "reload" => {
                page_op = true;
                match action {
                    "go-back" => "goBack",
                    "go-forward" => "goForward",
                    _ => "reload",
                }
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
            "click" | "dblclick" | "tap" | "press" | "type" | "keydown" | "keyup"
            | "insert-text" | "mousemove" | "mousedown" | "mouseup" | "mousewheel"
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
                    "keydown" => "keyboardDown",
                    "keyup" => "keyboardUp",
                    "insert-text" => "keyboardInsertText",
                    "mousemove" => "mouseMove",
                    "mousedown" => "mouseDown",
                    "mouseup" => "mouseUp",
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
                args["source"] = args["selector"].take();
                args["target"] = json!(target(&dest)?.context("missing drag destination")?);
                for k in ["sourcePosition", "targetPosition"] {
                    if let Some(v) = p.get(k) {
                        args[k] = v.clone()
                    }
                }
                "dragAndDrop"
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
                                fields(v, "value label index")
                            }
                        })
                        .collect(),
                );
                "selectOption"
            }
            "drop" | "upload" => {
                args["payloads"] = files(p).await?;
                if action == "drop" {
                    if let Some(data) = p.get("data") {
                        args["data"] = data.clone()
                    };
                    "drop"
                } else {
                    "setInputFiles"
                }
            }
            "dispatch" => {
                args["type"] = p["type"].clone();
                args["eventInit"] = json!({"value":argument(&p["init"]),"handles":[]});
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
                    let owner = run_id(p)?;
                    let mut handles = vec![];
                    for id in p["handles"].as_array().into_iter().flatten() {
                        let id = id.as_str().context("expected handle identifier")?;
                        handles.push(json!({"guid":self.rpc.state(|s|s.handle(id,owner,page))?}))
                    }
                    (
                        text(p, "code")?,
                        p["expression"] != true,
                        json!({"value":serialized::encode(&p["arg"])?,"handles":handles}),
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
                for k in ["mode", "depth", "boxes"] {
                    if let Some(v) = p.get(k) {
                        args[k] = v.clone()
                    }
                }
                if matches!(action, "snapshot" | "find") {
                    args["mode"] = json!("ai")
                }
                if action == "aria-snapshot" {
                    "ariaSnapshot"
                } else {
                    "ariaSnapshotJSON"
                }
            }
            "screenshot" => {
                page_op = !has_target;
                element = has_target;
                args = fields(
                    p,
                    "type quality fullPage clip omitBackground animations caret scale style maskColor",
                );
                if args.get("type").is_none() {
                    args["type"] = json!(p["format"].as_str().unwrap_or("png"))
                }
                let mut masks = vec![];
                for mask in p["mask"].as_array().into_iter().flatten() {
                    let id = self
                        .rpc
                        .state(|s| s.destination(&s.object(page, "Page")?.id, mask))?
                        .1;
                    masks.push(json!({"frame":{"guid":id},"selector":target(mask)?.context("missing mask locator")?}))
                }
                args["mask"] = Value::Array(masks);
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
                match (action, p["clear"] == true) {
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
        let result = self.call(&receiver, method, args, limit).await;
        drop(temporary);
        let mut result = result?;
        Ok(match action {
            "goto" | "reload" | "go-back" | "go-forward" => {
                self.rpc.state(|s| s.navigation(page, &result))?
            }
            "handle-eval" if p["remote"] != true => serialized::decode(&result["value"], 0)?,
            "eval" | "texts" => plain(&serialized::decode(&result["value"], 0)?)?,
            "handle-eval" | "handle-wait" | "handle-node" | "handle-frame-owner" => {
                self.rpc.state(|s| {
                    s.publish(
                        if matches!(action, "handle-node" | "handle-frame-owner") {
                            &result["element"]
                        } else {
                            &result["handle"]
                        },
                        run_id(p)?,
                    )
                })?
            }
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
            "content-frame" => self.rpc.state(|s| {
                s.target(&result, "frame", "Frame")
                    .ok()
                    .map(|o| json!(o.id))
                    .unwrap_or_default()
            }),
            "select" => result["values"].take(),
            "aria-snapshot" | "aria-snapshot-json" | "snapshot" | "find" => {
                result["snapshot"].take()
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
                Value::Array(
                    items
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|row| {
                            super::network::notice(
                                if console { "console" } else { "pageError" },
                                row,
                            )
                        })
                        .collect(),
                )
            }
            _ if method == "webStorageItems" => result["items"].take(),
            _ => result.get_mut("value").map(Value::take).unwrap_or_default(),
        })
    }
}
