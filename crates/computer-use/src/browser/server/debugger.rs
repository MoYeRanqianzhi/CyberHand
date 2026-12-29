//! A debugger follows a single published context on one connection.
//! Suspending a call never holds the channel loop or the input sequence.
//! Control traffic and other calls can therefore resolve the suspension.
use super::channel::{Channel, Object};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use tokio::sync::{mpsc, oneshot};

#[derive(Default)]
struct Control {
    guid: String,
    details: bool,
    listening: bool,
    inspector: bool,
    external: bool,
    next: bool,
    location: Option<Value>,
    paused: Option<Value>,
}

enum Wait {
    Request(Value),
    Input(oneshot::Sender<bool>),
}

struct Call {
    context: String,
    tab: String,
    title: String,
    location: Option<Value>,
    point: Option<(f64, f64)>,
    auto: bool,
    stepped: bool,
    waiting: Option<Wait>,
}

pub(super) struct Store {
    contexts: HashMap<String, Control>,
    calls: HashMap<Value, Call>,
    sender: mpsc::Sender<Checkpoint>,
    pub points: mpsc::Receiver<Checkpoint>,
    // The receive loop consumes a resumed request before reading
    // another message. Its ID and location are already registered.
    pub resumed: VecDeque<Value>,
}

impl Default for Store {
    fn default() -> Self {
        let (sender, points) = mpsc::channel(64);
        Self {
            contexts: HashMap::new(),
            calls: HashMap::new(),
            sender,
            points,
            resumed: VecDeque::new(),
        }
    }
}

pub(super) struct Checkpoint {
    id: Value,
    point: Option<(f64, f64)>,
    resume: oneshot::Sender<bool>,
}

// A borrowed browser view gets only its own checkpoint, never a handle
// to the controller or to another operation's pending continuation.
pub(in crate::browser) struct Input {
    id: Value,
    sender: mpsc::Sender<Checkpoint>,
}

impl Input {
    pub(in crate::browser) async fn reached(&self, point: Option<(f64, f64)>) -> Result<bool> {
        let (resume, reply) = oneshot::channel();
        self.sender
            .send(Checkpoint {
                id: self.id.clone(),
                point,
                resume,
            })
            .await
            .context("debugger disconnected")?;
        reply.await.context("debugged page closed")
    }
}

fn location(value: &Value) -> Result<Value> {
    let file = text(value, "file")?;
    ensure!(file.len() <= 8192, "source file name too long");
    let mut out = json!({"file":file});
    for key in ["line", "column"] {
        if let Some(number) = value.get(key) {
            out[key] = json!(number.as_u64().context("invalid source position")?);
        }
    }
    Ok(out)
}

fn matches_location(actual: Option<&Value>, target: &Value) -> bool {
    actual.is_some_and(|loc| {
        loc["file"]
            .as_str()
            .unwrap()
            .contains(target["file"].as_str().unwrap())
            && ["line", "column"]
                .iter()
                .all(|key| target[*key].is_null() || target[*key] == loc[*key])
    })
}

// Queries made for bookkeeping (for example, getting the page title
// after a navigation) must not consume an armed step. Source breakpoints
// can still stop a call even when it is not normally single-stepped.
fn step(kind: &str, method: &str) -> bool {
    match kind {
        "Frame" | "ElementHandle" | "JSHandle" => matches!(
            method,
            "evalOnSelector"
                | "evalOnSelectorAll"
                | "addScriptTag"
                | "addStyleTag"
                | "blur"
                | "check"
                | "click"
                | "content"
                | "dragAndDrop"
                | "drop"
                | "dblclick"
                | "dispatchEvent"
                | "evaluateExpression"
                | "evaluateExpressionHandle"
                | "fill"
                | "focus"
                | "getAttribute"
                | "goto"
                | "hover"
                | "innerHTML"
                | "innerText"
                | "inputValue"
                | "isChecked"
                | "isDisabled"
                | "isEnabled"
                | "isHidden"
                | "isVisible"
                | "isEditable"
                | "press"
                | "queryCount"
                | "selectOption"
                | "setContent"
                | "setInputFiles"
                | "tap"
                | "textContent"
                | "type"
                | "uncheck"
                | "waitForFunction"
                | "expect"
                | "boundingBox"
                | "screenshot"
                | "scrollIntoViewIfNeeded"
                | "selectText"
                | "waitForElementState"
        ),
        "Page" => matches!(
            method,
            "close"
                | "runBeforeUnload"
                | "emulateMedia"
                | "goBack"
                | "goForward"
                | "reload"
                | "expectScreenshot"
                | "screenshot"
                | "setViewportSize"
                | "keyboardDown"
                | "keyboardUp"
                | "keyboardInsertText"
                | "keyboardType"
                | "keyboardPress"
                | "mouseMove"
                | "mouseDown"
                | "mouseUp"
                | "mouseClick"
                | "mouseWheel"
                | "touchscreenTap"
        ),
        "BrowserContext" => method == "close",
        _ => false,
    }
}

fn title(method: &str, metadata: &Value) -> String {
    if let Some(title) = metadata["title"].as_str().filter(|s| !s.is_empty()) {
        return title.chars().take(1024).collect();
    }
    // Avoid reconstructing titles from typed text, credentials or
    // expression bodies. The client can provide an explicit step name.
    match method {
        "mouseClick" => "Click".into(),
        "dblclick" => "Double click".into(),
        "touchscreenTap" => "Tap".into(),
        "dragAndDrop" => "Drag and drop".into(),
        "goto" => "Navigate".into(),
        "content" => "Get content".into(),
        "evaluateExpression" | "evaluateExpressionHandle" => "Evaluate".into(),
        _ => {
            let mut out = String::new();
            for c in method.chars().take(128) {
                if out.is_empty() {
                    out.push(c.to_ascii_uppercase());
                } else {
                    if c.is_ascii_uppercase() {
                        out.push(' ');
                    }
                    out.push(c.to_ascii_lowercase());
                }
            }
            out
        }
    }
}

impl Call {
    fn update(&self, id: &Value, result: Option<&Result<Value>>, log: &str) -> Value {
        // Strings and numbers are both legal request IDs and can coexist.
        let status = match result {
            None => "running",
            Some(Ok(_)) => "success",
            Some(Err(_)) => "error",
        };
        let mut row = json!({
            "id": format!("call@{id}"), "title":self.title,
            "status":status,"newLogEntries":[log]
        });
        if let Some(loc) = &self.location {
            row["location"] = loc.clone();
        }
        if let Some((x, y)) = self.point {
            row["actionPoint"] = json!({"x":x,"y":y});
        }
        if let Some(Err(error)) = result {
            row["error"] = json!(format!("{error:#}").chars().take(4096).collect::<String>());
        }
        row
    }

    fn pause(&mut self, id: &Value, control: &mut Control, wait: Wait) -> Value {
        control.next = false;
        control.location = None;
        control.paused = Some(id.clone());
        self.stepped = true;
        self.waiting = Some(wait);
        let loc = self
            .location
            .clone()
            .unwrap_or_else(|| json!({"file":"<unknown>"}));
        json!({"pausedDetails":{"location":loc,"title":self.title}})
    }
}

impl Store {
    pub(super) fn publish(&mut self, name: &str, guid: &str) {
        self.contexts.insert(
            name.to_owned(),
            Control {
                guid: guid.to_owned(),
                ..Default::default()
            },
        );
    }

    pub(super) fn inspector_state(&self, name: &str) -> (Option<&str>, bool, &str) {
        let Some(control) = self.contexts.get(name) else {
            return (None, false, "");
        };
        let paused = control
            .paused
            .as_ref()
            .and_then(|id| self.calls.get(id))
            .map(|call| call.title.as_str());
        let call = self
            .calls
            .values()
            .find(|c| c.context == name)
            .map_or("", |c| &c.title);
        (paused, control.next || control.location.is_some(), call)
    }

    pub(super) fn stopped_request(&self, id: &Value) -> bool {
        self.calls
            .get(id)
            .is_some_and(|c| matches!(c.waiting, Some(Wait::Request(_))))
    }

    pub(super) fn paused(&self) -> bool {
        self.contexts.values().any(|c| c.paused.is_some())
    }
    pub(super) fn parked(&self) -> usize {
        self.calls
            .values()
            .filter(|c| matches!(c.waiting, Some(Wait::Request(_))))
            .count()
    }

    pub(super) fn input(&self, id: &Value) -> Option<Input> {
        let call = self.calls.get(id)?;
        (call.auto && self.contexts.get(&call.context)?.details).then(|| Input {
            id: id.clone(),
            sender: self.sender.clone(),
        })
    }
}

impl Channel {
    // Closing a window releases only the stop that it requested.
    // A separate protocol debugger remains in charge of its own steps.
    pub(super) fn inspector_arm(&mut self, name: &str) {
        if let Some(control) = self.debug.contexts.get_mut(name)
            && control.paused.is_none()
            && !control.next
            && control.location.is_none()
        {
            control.inspector = true;
            control.next = true;
        }
    }

    pub(super) fn inspector_step(&mut self, name: &str, method: &str) -> Result<()> {
        if method == "requestPause" {
            self.inspector_arm(name);
        } else {
            self.debug_control(name, method, &Value::Null)?;
            self.debug.contexts.get_mut(name).unwrap().inspector = method == "next";
        }
        Ok(())
    }

    pub(super) fn inspector_closed(&mut self, name: &str) {
        if let Some(control) = self.debug.contexts.get_mut(name)
            && control.inspector
        {
            control.inspector = false;
            control.next = false;
            if control.paused.is_some() {
                let _ = self.debug_control(name, "resume", &Value::Null);
            }
        }
    }

    pub(super) fn debug_control(&mut self, name: &str, method: &str, p: &Value) -> Result<Value> {
        let control = self
            .debug
            .contexts
            .get_mut(name)
            .context("debugger closed")?;
        let guid = control.guid.clone();
        match method {
            "enable" => {
                if !control.details {
                    control.details = true;
                    let rows: Vec<_> = self
                        .debug
                        .calls
                        .iter()
                        .filter(|(_, call)| call.context == name)
                        .map(|(id, call)| call.update(id, None, "Call in progress"))
                        .collect();
                    if !rows.is_empty() {
                        self.emit(&guid, "apiCallsUpdated", json!({"apiCalls":rows}));
                    }
                }
            }
            "requestPause" => {
                ensure!(control.paused.is_none(), "Debugger is already paused");
                control.inspector = false;
                control.listening = true;
                control.next = true;
                control.location = None;
            }
            "resume" | "next" | "runTo" => {
                let target = (method == "runTo")
                    .then(|| location(&p["location"]))
                    .transpose()?;
                let id = control.paused.take().context("Debugger is not paused")?;
                control.inspector = false;
                control.external = false;
                control.next = method == "next";
                control.location = target;
                let call = self.debug.calls.get_mut(&id).unwrap();
                match call.waiting.take().unwrap() {
                    Wait::Request(request) => self.debug.resumed.push_back(request),
                    Wait::Input(resume) => {
                        let _ = resume.send(true);
                    }
                }
                self.emit(&guid, "pausedStateChanged", json!({}));
            }
            _ => bail!("unsupported debugger method"),
        }
        Ok(Value::Null)
    }

    // One controller request releases every stopped context. Preserve
    // each waiting command until the receive loop has dispatched it.
    pub(super) fn resume_all(&mut self, all: bool) {
        let names = self
            .debug
            .contexts
            .iter()
            .filter(|(_, c)| c.paused.is_some() && (all || c.external))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for name in names {
            let _ = self.debug_control(&name, "resume", &Value::Null);
        }
    }
    pub(super) fn debug_start(&mut self, request: &mut Value) -> Result<bool> {
        let meta = &request["metadata"];
        if meta["internal"] == true {
            return Ok(false);
        }
        let Some(object) = self.objects.get(text(request, "guid")?) else {
            return Ok(false);
        };
        if !matches!(
            object.kind,
            "Frame"
                | "Page"
                | "BrowserContext"
                | "JSHandle"
                | "ElementHandle"
                | "Worker"
                | "APIRequestContext"
        ) {
            return Ok(false);
        }
        let Some(control) = self.debug.contexts.get_mut(&object.scope.context) else {
            return Ok(false);
        };
        let method = text(request, "method")?;
        if matches!(
            method,
            "updateSubscription"
                | "screencastFrameAck"
                | "resolveLocatorHandlerNoReply"
                | "dispose"
        ) {
            return Ok(false);
        }
        let id = request["id"].clone();
        let guid = control.guid.clone();
        let mut call = Call {
            context: object.scope.context.clone(),
            tab: object.scope.tab.clone(),
            title: title(method, meta),
            location: meta
                .get("location")
                .filter(|v| !v.is_null())
                .map(location)
                .transpose()?,
            point: None,
            stepped: false,
            waiting: None,
            auto: matches!(object.kind, "Frame" | "ElementHandle")
                && matches!(
                    method,
                    "click"
                        | "dblclick"
                        | "hover"
                        | "check"
                        | "uncheck"
                        | "tap"
                        | "dragAndDrop"
                        | "press"
                        | "type"
                        | "fill"
                        | "selectOption"
                        | "setInputFiles"
                        | "drop"
                ),
        };
        let pause = method == "pause" && object.kind == "BrowserContext";
        if pause && !control.listening && control.paused.is_none() {
            if self.recorder.has_panel(&object.scope.context) {
                control.inspector = true;
            } else if self.member.as_ref().is_some_and(|m| m.controller()) {
                control.external = true;
            }
        }
        let stop = control.paused.is_none()
            && (((control.listening || control.inspector || control.external) && pause)
                || (control.next && step(object.kind, method) && !(control.details && call.auto))
                || control
                    .location
                    .as_ref()
                    .is_some_and(|to| matches_location(call.location.as_ref(), to)));
        let update = control
            .details
            .then(|| call.update(&id, None, "Call started"));
        let pause = stop.then(|| call.pause(&id, control, Wait::Request(request.take())));
        self.debug.calls.insert(id, call);
        if let Some(row) = update {
            self.emit(&guid, "apiCallsUpdated", json!({"apiCalls":[row]}));
        }
        if let Some(details) = pause {
            self.emit(&guid, "pausedStateChanged", details);
        }
        Ok(stop)
    }

    pub(super) fn debug_point(&mut self, check: Checkpoint) {
        let Checkpoint { id, point, resume } = check;
        if resume.is_closed() {
            return;
        }
        let Some(call) = self.debug.calls.get_mut(&id) else {
            return;
        };
        let Some(control) = self.debug.contexts.get_mut(&call.context) else {
            return;
        };
        let guid = control.guid.clone();
        call.point = point;
        let row = call.update(&id, None, "Input target resolved");
        let stopped = if control.next && !call.stepped && control.paused.is_none() {
            Some(call.pause(&id, control, Wait::Input(resume)))
        } else {
            let _ = resume.send(false);
            None
        };
        self.emit(&guid, "apiCallsUpdated", json!({"apiCalls":[row]}));
        if let Some(details) = stopped {
            self.emit(&guid, "pausedStateChanged", details);
        }
    }

    pub(super) fn debug_end(&mut self, id: &Value, result: &Result<Value>) {
        let Some(call) = self.debug.calls.remove(id) else {
            return;
        };
        let Some(control) = self.debug.contexts.get_mut(&call.context) else {
            return;
        };
        let guid = control.guid.clone();
        let details = control.details;
        if control.paused.as_ref() == Some(id) {
            // An abort consumes the pause without passing through resume.
            control.inspector = false;
            control.external = false;
            control.paused = None;
            self.emit(&guid, "pausedStateChanged", json!({}));
        }
        if details {
            let log = if result.is_err() {
                "Call failed"
            } else {
                "Call completed"
            };
            let row = call.update(id, Some(result), log);
            self.emit(&guid, "apiCallsUpdated", json!({"apiCalls":[row]}));
        }
    }

    pub(super) fn forget_debugger(&mut self, object: &Object) {
        let scope = &object.scope;
        let context = object.kind == "BrowserContext";
        if context {
            self.debug.contexts.remove(&scope.context);
        }
        // A paused request has no future to wake. Answer it here. A
        // native checkpoint owns a future and dropping its sender makes
        // that future fail without touching the target after revocation.
        let ids: Vec<_> = self
            .debug
            .calls
            .iter()
            .filter(|(_, c)| c.context == scope.context && (context || c.tab == scope.tab))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if self.debug.stopped_request(&id) {
                self.reply(id, Err(anyhow::anyhow!("debugged page closed")));
            } else if context {
                self.debug.calls.remove(&id);
            } else if self.debug.calls[&id].waiting.is_some() {
                self.debug_end(&id, &Err(anyhow::anyhow!("debugged page closed")));
            }
        }
    }
}
