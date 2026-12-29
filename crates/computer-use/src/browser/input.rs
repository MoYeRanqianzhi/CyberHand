//! Trusted keyboard, pointer and touch input addressed to the selected
//! browser target. A gesture keeps a release guard from the first down
//! until the final up. Interrupted waits cannot leave the page dragging.
use super::{Locator, Page};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::sleep;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Input {
    // A published tab has one native input state. Its controller keeps
    // the sequence until the final up, including while waiting for an
    // acknowledgement. A second channel cannot complete that sequence.
    owner: Option<(String, Option<Uuid>)>,
    active: usize,
    x: f64,
    y: f64,
    buttons: u8,
    modifiers: u8,
    // Physical code, then the matching key-up message. Reverse
    // insertion order releases a chord before its modifiers.
    keys: Vec<(String, Value)>,
}

// Only a navigation requested during this input may delay its result.
// Keep a single pending top-level document per tab, independent of
// response logging, redirects, and the lifetime of child frames.
#[derive(Default)]
pub(super) struct InputNavigation {
    requested: u64,
    committed: u64,
    link: u64,
    loader: Option<String>,
    request: Option<String>,
}

impl InputNavigation {
    pub(super) fn observe(&mut self, main: &str, sequence: u64, method: &str, p: &Value) {
        match method {
            // Firefox dispatches the actual navigation in a later
            // task bracketed by two link notifications.
            "Page.linkClicked" => self.link = if p["phase"] == "before" { sequence } else { 0 },
            "Page.frameRequestedNavigation"
                if p["frameId"] == main && p["disposition"] == "currentTab" =>
            {
                if !p["url"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("javascript:"))
                {
                    self.requested = sequence;
                    self.loader = None;
                    self.request = None;
                }
            }
            "Page.frameStartedNavigating" if p["frameId"] == main => {
                self.requested = sequence;
                self.loader = p["loaderId"].as_str().map(String::from);
                self.request = None;
            }
            "Network.requestWillBeSent" if p["type"] == "Document" && p["frameId"] == main => {
                if self.requested == 0 {
                    self.requested = sequence;
                }
                self.loader = p["loaderId"].as_str().map(String::from);
                self.request = p["requestId"].as_str().map(String::from);
            }
            "Page.frameNavigated" if p["frame"]["parentId"].is_null() => {
                self.committed = sequence;
                self.commit();
            }
            _ if self.requested == 0 => {}
            "Page.navigatedWithinDocument" if p["frameId"] == main => self.commit(),
            // An outgoing document may finish loading while a new
            // request is already in flight. Follow that request's own
            // response, failure or commit once it has an identity.
            "Page.frameStoppedLoading" if p["frameId"] == main && self.request.is_none() => {
                self.commit()
            }
            "Page.navigationFailed"
                if p.get("frameId").is_none_or(|id| id == main)
                    && self
                        .loader
                        .as_deref()
                        .is_none_or(|id| p["loaderId"].is_null() || p["loaderId"] == id) =>
            {
                self.commit()
            }
            "Network.loadingFailed"
                if self
                    .request
                    .as_ref()
                    .is_some_and(|id| p["requestId"] == *id) =>
            {
                self.commit()
            }
            // A no-content response keeps the current document. No
            // frame commit or load event can be expected for it.
            "Network.responseReceived"
                if self
                    .request
                    .as_ref()
                    .is_some_and(|id| p["requestId"] == *id)
                    && matches!(p["response"]["status"].as_f64(), Some(204.0 | 205.0)) =>
            {
                self.commit()
            }
            _ => {}
        }
    }

    pub(super) fn commit(&mut self) {
        self.requested = 0;
        self.loader = None;
        self.request = None;
    }

    fn pending(&self, after: u64) -> bool {
        self.link > after || self.requested > after
    }
}

fn modifier(key: &str) -> u8 {
    match key {
        "Alt" | "AltLeft" | "AltRight" => 1,
        "ControlOrMeta" if cfg!(target_os = "macos") => 4,
        "Control" | "Ctrl" | "ControlLeft" | "ControlRight" | "ControlOrMeta" => 2,
        "Meta" | "MetaLeft" | "MetaRight" => 4,
        "Shift" | "ShiftLeft" | "ShiftRight" => 8,
        _ => 0,
    }
}

fn button_mask(button: &str) -> Result<u8> {
    match button {
        "left" => Ok(1),
        "right" => Ok(2),
        "middle" => Ok(4),
        "back" => Ok(8),
        "forward" => Ok(16),
        _ => bail!("expected left, right, middle, back or forward"),
    }
}

// One keyboard description drives both the renderer event and the
// connection's record of held physical keys. A named code and its
// printable aliases can begin and end the very same press.
struct Key {
    key: String,
    code: String,
    location: u8,
    vk: i32,
}

fn describe_key(input: &str, modifiers: u8) -> Result<Key> {
    let input = match input {
        "Ctrl" => "Control",
        "Esc" => "Escape",
        "Space" => " ",
        "Return" | "\r" | "\n" => "Enter",
        v => v,
    };
    let mut key = input.to_owned();
    let mut code = key.clone();
    let mut location = 0;
    let vk = match input {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        " " => {
            code = "Space".into();
            32
        }
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Insert" => 45,
        "Delete" => 46,
        "ContextMenu" => 93,
        "NumLock" => 144,
        "ScrollLock" => 145,
        "PrintScreen" => 44,
        "AudioVolumeMute" => 173,
        "AudioVolumeDown" => 174,
        "AudioVolumeUp" => 175,
        "MediaTrackNext" => 176,
        "MediaTrackPrevious" => 177,
        "MediaPlayPause" => 179,
        "AltGraph" => 225,
        value if modifier(value) != 0 => {
            location = if input.ends_with("Right") { 2 } else { 1 };
            let (base, vk) = match modifier(value) {
                1 => ("Alt", 18),
                2 => ("Control", 17),
                4 => ("Meta", if location == 2 { 92 } else { 91 }),
                _ => ("Shift", 16),
            };
            key = base.to_string();
            code = format!("{base}{}", if location == 2 { "Right" } else { "Left" });
            vk
        }
        f if f.starts_with('F') && f.len() > 1 => {
            let n = f[1..].parse::<i32>()?;
            ensure!((1..=24).contains(&n), "invalid function key");
            111 + n
        }
        // The numeric keypad starts in navigation mode. Shift selects
        // the numeric face, including the decimal point. The physical
        // code and keypad location stay the same in both modes.
        pad if pad.starts_with("Numpad") => {
            location = 3;
            let (face, value) = match &pad[6..] {
                "Enter" => ("Enter", 13),
                "Multiply" => ("*", 106),
                "Add" => ("+", 107),
                "Subtract" => ("-", 109),
                "Divide" => ("/", 111),
                "Decimal" if modifiers & 8 != 0 => (".", 110),
                "Decimal" => ("Delete", 46),
                n if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() => {
                    let i = n.as_bytes()[0] - b'0';
                    if modifiers & 8 != 0 {
                        (n, 96 + i32::from(i))
                    } else {
                        [
                            ("Insert", 45),
                            ("End", 35),
                            ("ArrowDown", 40),
                            ("PageDown", 34),
                            ("ArrowLeft", 37),
                            ("Clear", 12),
                            ("ArrowRight", 39),
                            ("Home", 36),
                            ("ArrowUp", 38),
                            ("PageUp", 33),
                        ][i as usize]
                    }
                }
                _ => bail!("Unknown key: {input:?}"),
            };
            key = face.to_owned();
            value
        }
        _ => {
            // A literal names the resulting character, even while Shift
            // is pressed. A physical code names the key before applying
            // modifiers. They still refer to the same held key.
            let shifted = modifiers & 8 != 0;
            let literal = input.len() == 1 && input.as_bytes()[0].is_ascii_graphic();
            let letter = input
                .strip_prefix("Key")
                .filter(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase());
            const SYMBOLS: &str = ")!@#$%^&*(";
            let digit = input
                .strip_prefix("Digit")
                .filter(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit());
            let punctuation = [
                ("-_", "Minus", 189),
                ("=+", "Equal", 187),
                ("[{", "BracketLeft", 219),
                ("]}", "BracketRight", 221),
                ("\\|", "Backslash", 220),
                (";:", "Semicolon", 186),
                ("'\"", "Quote", 222),
                (",<", "Comma", 188),
                (".>", "Period", 190),
                ("/?", "Slash", 191),
                ("\x60~", "Backquote", 192),
            ];
            if letter.is_some() || (literal && input.as_bytes()[0].is_ascii_alphabetic()) {
                let c = letter.unwrap_or(input).as_bytes()[0].to_ascii_uppercase();
                code = format!("Key{}", char::from(c));
                if !literal {
                    key = char::from(if shifted { c } else { c.to_ascii_lowercase() }).to_string();
                }
                i32::from(c)
            } else if digit.is_some()
                || (literal && (input.as_bytes()[0].is_ascii_digit() || SYMBOLS.contains(input)))
            {
                let n = if literal && let Some(position) = SYMBOLS.find(input) {
                    position as u8
                } else {
                    digit.unwrap_or(input).as_bytes()[0] - b'0'
                };
                code = format!("Digit{n}");
                if !literal {
                    key = char::from(if shifted {
                        SYMBOLS.as_bytes()[n as usize]
                    } else {
                        b'0' + n
                    })
                    .to_string();
                }
                48 + i32::from(n)
            } else if let Some((pair, name, vk)) = punctuation
                .into_iter()
                .find(|(pair, name, _)| input == *name || (literal && pair.contains(input)))
            {
                code = name.into();
                if !literal {
                    key = char::from(pair.as_bytes()[usize::from(shifted)]).to_string();
                }
                vk
            } else {
                bail!("Unknown key: {input:?}")
            }
        }
    };
    Ok(Key {
        key,
        code,
        location,
        vk,
    })
}

// A peer can support keys unknown to this layout. Send the original
// argument unchanged and use its name for tracking in that case.
pub(super) fn physical_key(input: &str) -> String {
    describe_key(input, 0).map_or_else(|_| input.to_owned(), |key| key.code)
}

fn key_data(input: &str, down: bool, modifiers: u8) -> Result<Value> {
    let Key {
        key,
        code,
        location,
        vk,
    } = describe_key(input, modifiers)?;
    let mut params = json!({"key":key,"code":code,"location":location,"modifiers":modifiers,
        "windowsVirtualKeyCode":vk,"isKeypad":location==3});
    let text = if key == "Enter" {
        "\r"
    } else if key.chars().count() == 1 {
        &key
    } else {
        ""
    };
    if down && !text.is_empty() && modifiers & 7 == 0 {
        params["type"] = json!("keyDown");
        params["text"] = json!(text);
        params["unmodifiedText"] = json!(text);
    } else {
        params["type"] = json!(if down { "rawKeyDown" } else { "keyUp" });
    }
    Ok(params)
}

struct Release<'p, 'b> {
    page: &'p Page<'b>,
    actions: Vec<(&'static str, Value)>,
}

pub(super) struct Sequence<'p, 'b>(&'p Page<'b>);

impl Drop for Sequence<'_, '_> {
    fn drop(&mut self) {
        let _ = self.0.input(|i| {
            i.active -= 1;
            i.retire();
        });
    }
}

impl Input {
    // Run cleanup can only retire its own held keys. A human handoff
    // can release the entire controller's input on the one chosen tab.
    pub(super) fn release(
        &mut self,
        session: &str,
        controller: &str,
        script_only: bool,
        run: Option<Uuid>,
        effects: &mut Vec<super::events::Effect>,
    ) {
        let Some((id, owner)) = &self.owner else {
            return;
        };
        if id != controller || (script_only && owner.is_none()) || (run.is_some() && *owner != run)
        {
            return;
        }
        for (bit, button) in [
            (1, "left"),
            (2, "right"),
            (4, "middle"),
            (8, "back"),
            (16, "forward"),
        ] {
            if self.buttons & bit != 0 {
                self.buttons &= !bit;
                effects.push((session.to_owned(),"Input.dispatchMouseEvent",json!({"type":"mouseReleased","button":button,"x":self.x,"y":self.y,"buttons":self.buttons,"modifiers":self.modifiers})));
            }
        }
        while let Some((_, mut event)) = self.keys.pop() {
            self.modifiers = self.held_modifiers();
            event["modifiers"] = json!(self.modifiers);
            effects.push((session.to_owned(), "Input.dispatchKeyEvent", event));
        }
        self.retire();
    }
    fn held_modifiers(&self) -> u8 {
        self.keys
            .iter()
            .fold(0, |mask, (code, _)| mask | modifier(code))
    }

    fn retire(&mut self) {
        if self.active == 0 && self.keys.is_empty() && self.buttons == 0 {
            self.owner = None;
        }
    }
}

impl Release<'_, '_> {
    // Pointer modifiers form an exact temporary set. Keep the explicit
    // down records intact so that a held right key (or both sides) can
    // be restored with its original physical code.
    async fn pointer_modifiers(&mut self, keys: &Value) -> Result<u8> {
        let mut active = self.page.input(|i| i.modifiers)?;
        if keys.is_null() {
            return Ok(active);
        }
        let mut wanted = 0;
        for key in keys.as_array().context("expected a modifier list")? {
            let bit = modifier(key.as_str().context("expected keyboard modifier")?);
            ensure!(bit != 0, "invalid keyboard modifier");
            wanted |= bit;
        }
        if active & !wanted != 0 {
            let mut suspended = self.page.input(|i| {
                i.keys
                    .iter()
                    .filter(|(code, _)| modifier(code) & !wanted != 0)
                    .map(|(code, _)| code.clone())
                    .collect::<Vec<_>>()
            })?;
            while let Some(code) = suspended.pop() {
                self.actions
                    .push(("Input.dispatchKeyEvent", key_data(&code, true, active)?));
                let bit = modifier(&code);
                if !suspended.iter().any(|other| modifier(other) == bit) {
                    active &= !bit;
                }
                self.page
                    .inject("Input.dispatchKeyEvent", key_data(&code, false, active)?)
                    .await?;
            }
        }
        for key in ["Alt", "Control", "Meta", "Shift"] {
            let bit = modifier(key);
            if wanted & !active & bit != 0 {
                self.actions
                    .push(("Input.dispatchKeyEvent", key_data(key, false, active)?));
                active |= bit;
                self.page
                    .inject("Input.dispatchKeyEvent", key_data(key, true, active)?)
                    .await?;
            }
        }
        Ok(active)
    }

    // A handoff or run cancellation may have retired an explicit down
    // while the pointer was held. Never press that key again afterwards.
    fn needed(&self, params: &Value) -> bool {
        params["type"] != "rawKeyDown"
            || self
                .page
                .input(|i| i.keys.iter().any(|(code, _)| params["code"] == *code))
                .unwrap_or(false)
    }

    async fn finish(&mut self) -> Result<()> {
        while let Some((method, params)) = self.actions.last() {
            if self.needed(params) {
                self.page.inject(method, params.clone()).await?;
            }
            self.actions.pop();
        }
        Ok(())
    }
}

impl Drop for Release<'_, '_> {
    fn drop(&mut self) {
        while let Some((method, params)) = self.actions.pop() {
            if !self.needed(&params) {
                continue;
            }
            self.page
                .browser
                .wire
                .release(&self.page.top, method, params);
        }
    }
}

impl Page<'_> {
    /// The sequence number identifies a particular intercepted chooser,
    /// even if the same input opens a second dialog before a reply arrives.
    pub(super) fn chooser_node(&self, request: &Value) -> Result<Value> {
        let node = self
            .attached(|t| t.chooser.clone())?
            .context("no pending file chooser")?;
        if let Some(id) = request.get("chooserId") {
            ensure!(node["chooserId"] == *id, "file chooser was superseded");
        }
        Ok(node)
    }

    /// Set the contents of a file input using already-authorized absolute
    /// paths. An empty list clears the input and preserves the tab binding.
    pub async fn set_input_files(
        &self,
        target: &Locator,
        paths: &[std::path::PathBuf],
    ) -> Result<()> {
        self.file_input(Some(target), false, &json!({"files":paths}))
            .await
    }

    pub(super) async fn file_input(
        &self,
        target: Option<&Locator>,
        drop: bool,
        p: &Value,
    ) -> Result<()> {
        let paths = p["files"].as_array().map(Vec::as_slice).unwrap_or_default();
        let payloads = p["payloads"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        ensure!(
            p.get("files").is_none() || p["files"].is_array(),
            "expected file paths"
        );
        ensure!(
            p.get("payloads").is_none() || p["payloads"].is_array(),
            "expected file payloads"
        );
        ensure!(paths.len() + payloads.len() <= 256, "at most 256 files");
        ensure!(
            paths.is_empty() || payloads.is_empty(),
            "choose files by path or by content"
        );
        ensure!(
            paths.iter().all(|v| v
                .as_str()
                .is_some_and(|s| std::path::Path::new(s).is_absolute())),
            "provide absolute file paths"
        );
        // In-memory payloads never become host filenames. The browser
        // constructs the File objects in the element's execution context.
        let mut remaining = 16usize << 20;
        for file in payloads {
            let name = super::actions::text(file, "name")?;
            ensure!(
                !name.is_empty() && !name.contains(['/', '\\', '\0']),
                "expected a file name without directories"
            );
            super::actions::text(file, "mimeType")?;
            let data = super::actions::text(file, "base64")?;
            remaining = remaining
                .checked_sub(data.len())
                .context("file payloads exceed 16 MiB of Base64")?;
        }
        let count = paths.len() + payloads.len();
        let directory = paths
            .iter()
            .any(|p| std::path::Path::new(p.as_str().unwrap()).is_dir());
        ensure!(
            !directory || (!drop && paths.len() == 1),
            "pass one directory or individual files"
        );
        let (node, point) = if drop {
            ensure!(
                p.get("data").is_none()
                    || p["data"]
                        .as_object()
                        .is_some_and(|m| m.values().all(Value::is_string)),
                "expected MIME types and string values"
            );
            ensure!(
                count > 0 || p["data"].as_object().is_some_and(|m| !m.is_empty()),
                r#"At least one of "files" or "data" is required"#
            );
            let target = target.context("drop requires a target")?;
            let point = self
                .query(
                    target,
                    "drop",
                    json!({"position":p["position"], "timeout":p["timeout"], "scroll":p["scroll"]}),
                )
                .await?;
            let node = self
                .query(target, "node", json!({"timeout":p["timeout"]}))
                .await?;
            (node, point)
        } else if let Some(target) = target {
            let input = self
                .query(
                    target,
                    "file-input",
                    json!({"count":count,"directory":directory,"timeout":p["timeout"]}),
                )
                .await?;
            (input, Value::Null)
        } else {
            let chooser = self.chooser_node(p)?;
            ensure!(
                count <= 1 || chooser["mode"] == "selectMultiple",
                "file input does not allow multiple files"
            );
            (chooser, Value::Null)
        };
        let backend = &node["backendNodeId"];
        ensure!(backend.is_number(), "file input not available");
        let pending = if target.is_none() {
            Some(node.clone())
        } else {
            self.attached(|t| t.chooser.clone())?
        };
        // Clearing must also remove File objects created in the renderer.
        // A native empty path list can leave those objects untouched.
        let local = self.browser.is_local();
        if directory && local {
            Box::pin(self.upload_directory(backend, paths)).await?;
        } else if !drop && !paths.is_empty() && local {
            self.call(
                "DOM.setFileInputFiles",
                json!({"backendNodeId":backend,"files":paths}),
            )
            .await?;
        } else {
            let group = super::locator::Group {
                page: self,
                name: uuid::Uuid::new_v4().to_string(),
            };
            let world = self.world(false).await?;
            let obj=self.call("DOM.resolveNode",json!({"backendNodeId":backend,"executionContextId":world,"objectGroup":group.name})).await?;
            let mut args = vec![
                json!({"value":point}),
                json!({"value":p["data"]}),
                json!({"value":payloads}),
            ];
            if !paths.is_empty() && !local {
                args.push(Box::pin(self.remote_files(world, &group, paths)).await?);
            } else if !paths.is_empty() {
                // Let the browser obtain MIME, modification time and bytes.
                // A detached file input avoids injecting a path into the
                // document or sending the payload over the protocol twice.
                let input=self.call("Runtime.callFunctionOn",json!({
                    "executionContextId":world,"objectGroup":group.name,
                    "functionDeclaration":"()=>Object.assign(document.createElement('input'),{type:'file',multiple:true})"
                })).await?;
                let id = super::actions::text(&input["result"], "objectId")?;
                self.call(
                    "DOM.setFileInputFiles",
                    json!({"objectId":id,"files":paths}),
                )
                .await?;
                args.push(json!({"objectId":id}));
            }
            let result = self
                .call(
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId":obj["object"]["objectId"], "arguments":args,
                        "functionDeclaration":include_str!("files.js"),"returnByValue":true
                    }),
                )
                .await?;
            super::value(result)?;
        }
        if !drop {
            self.browser.wire.state(|s| {
                if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session)
                    && t.chooser == pending
                    && pending
                        .as_ref()
                        .is_some_and(|v| v["backendNodeId"] == *backend)
                {
                    t.chooser = None
                }
            });
        }
        Ok(())
    }

    fn input<T>(&self, edit: impl FnOnce(&mut Input) -> T) -> Result<T> {
        self.browser
            .wire
            .state(|s| {
                s.targets
                    .iter_mut()
                    .find(|t| t.session == self.top)
                    .map(|t| {
                        ensure!(
                            t.input
                                .owner
                                .as_ref()
                                .is_none_or(|(id,run)| id == self.browser.id() && *run==self.run),
                            "another controller has an active input sequence on this page"
                        );
                        Ok(edit(&mut t.input))
                    })
            })
            .context("input target closed")?
    }

    // Nested actions such as drag and move share the same owner. The
    // release guards drop before this guard on error or cancellation.
    pub(super) fn sequence(&self) -> Result<Sequence<'_, '_>> {
        self.input(|i| {
            i.owner
                .get_or_insert_with(|| (self.browser.id().to_owned(), self.run));
            i.active += 1;
        })?;
        Ok(Sequence(self))
    }

    async fn inject(&self, method: &str, params: Value) -> Result<()> {
        self.attached(|_| ())?;
        let wire = &self.browser.wire;
        tokio::select! {
            result = wire.call(&self.top,method,params) => {result?;}
            // Modal dialogs can suspend the input command itself. Leave
            // the dialog intact so a separate call can answer it.
            state = wire.wait(|s| match s.find(&self.session) {
                None=>Some(false),
                Some(t) if t.dialog.is_some()=>Some(true),
                _=>None,
            }) => ensure!(state?,"page closed during input"),
        }
        Ok(())
    }

    // A click can cause a form submission, an in-page URL update,
    // or a full renderer swap. Only wait for the navigation decision.
    // Resources can continue loading, and a modal prompt must remain
    // answerable by the controller.
    pub(super) fn navigation_start(&self, options: &Value) -> Option<u64> {
        (options["noWaitAfter"] != true).then(|| self.browser.wire.state(|s| s.sequence))
    }

    pub(super) async fn after_input(&self, after: Option<u64>, options: &Value) -> Result<()> {
        let Some(after) = after else { return Ok(()) };
        let wire = &self.browser.wire;
        let wait = async {
            // Default form submission can be queued behind mouseup.
            // Give the renderer a task boundary in its isolated world,
            // independent of a page's simulated clock. A navigation or
            // prompt can retire or suspend that world before it replies.
            if self.browser.engine() != super::Engine::Firefox {
                let turn = async {
                    let world = self.world(false).await?;
                    self.call(
                        "Runtime.evaluate",
                        json!({
                            "contextId":world,"awaitPromise":true,"returnByValue":true,
                            "expression":r#"new Promise(done=>{
                                const {port1,port2}=new MessageChannel()
                                port1.onmessage=()=>{port1.close();port2.close();done()}
                                port2.postMessage(0)
                            })"#
                        }),
                    )
                    .await
                };
                tokio::select! {
                    biased;
                    state = wire.wait(|s| match s.find(&self.top) {
                        Some(t) if t.dialog.is_none() && !t.input_navigation.pending(after)
                            && t.input_navigation.committed <= after => None,
                        _ => Some(()),
                    }) => state?,
                    _ = turn => {}
                }
            }
            // A frame can commit before the new global object is
            // published. Do not expose the previous document's handles
            // to the command immediately following this gesture.
            wire.wait(|s| match s.find(&self.top) {
                Some(t)
                    if t.dialog.is_none()
                        && (t.input_navigation.pending(after)
                            || t.input_navigation.committed > after
                                && !t.worlds.contains_key(&t.native)) =>
                {
                    None
                }
                _ => Some(()),
            })
            .await
        };
        super::actions::timed(super::actions::duration(options), wait)
            .await
            .context("timed out waiting for navigation after input")?
    }

    pub async fn insert_text(&self, text: &str) -> Result<()> {
        let _input = self.sequence()?;
        self.inject("Input.insertText", json!({"text":text})).await
    }

    pub async fn fill(&self, target: &Locator, text: &str) -> Result<()> {
        self.fill_with(target, text, &json!({})).await
    }

    pub(super) async fn fill_with(
        &self,
        target: &Locator,
        text: &str,
        options: &Value,
    ) -> Result<()> {
        let mut params = options.clone();
        params["text"] = json!(text);
        let status = self.query(target, "fill", params).await?;
        if status["insert"] == true {
            if text.is_empty() {
                self.press("Delete").await?;
            } else {
                self.insert_text(text).await?;
            }
        }
        if options["submit"] == true {
            self.press("Enter").await?;
        }
        Ok(())
    }

    pub async fn key(&self, key: &str, down: bool) -> Result<()> {
        let _input = self.sequence()?;
        let old = self.input(|i| i.modifiers)?;
        let up = key_data(key, false, old)?;
        // Aliases such as Shift and ShiftLeft refer to one physical key.
        // Releasing just the left Shift leaves a held right Shift active.
        let code = up["code"].as_str().unwrap().to_owned();
        let (repeating, remaining, total) = self.input(|i| {
            let held = i.keys.iter().any(|(k, _)| k == &code);
            let rest = i
                .keys
                .iter()
                .filter(|(k, _)| k != &code)
                .fold(0, |m, (k, _)| m | modifier(k));
            (held, rest, i.keys.len())
        })?;
        ensure!(!down || repeating || total < 32, "too many held inputs");
        let new = if down {
            old | modifier(&code)
        } else {
            remaining
        };
        let mut event = key_data(key, down, new)?;
        event["autoRepeat"] = json!(down && repeating);
        let mut guard = Release {
            page: self,
            actions: vec![],
        };
        if down && !repeating {
            guard.actions.push(("Input.dispatchKeyEvent", up.clone()));
        }
        self.inject("Input.dispatchKeyEvent", event).await?;
        self.input(|i| {
            i.modifiers = new;
            if down && !repeating {
                i.keys.push((code, up));
            } else if !down {
                i.keys.retain(|(k, _)| k != &code);
            }
        })?;
        guard.actions.clear();
        Ok(())
    }

    pub async fn press(&self, chord: &str) -> Result<()> {
        self.press_delayed(chord, 0).await
    }

    pub(super) async fn press_delayed(&self, chord: &str, delay: u64) -> Result<()> {
        let _input = self.sequence()?;
        ensure!(delay <= 60_000, "key delay exceeds 60000 ms");
        let mut held = Release {
            page: self,
            actions: vec![],
        };
        let mut modifiers = self.input(|i| i.modifiers)?;
        let mut rest = chord;
        while rest != "+"
            && let Some((key, tail)) = rest.split_once('+')
        {
            let mask = modifier(key);
            ensure!(mask != 0, "expected a modifier before +");
            if modifiers & mask == 0 {
                held.actions
                    .push(("Input.dispatchKeyEvent", key_data(key, false, modifiers)?));
                modifiers |= mask;
                self.inject("Input.dispatchKeyEvent", key_data(key, true, modifiers)?)
                    .await?;
            }
            rest = tail;
        }
        held.actions
            .push(("Input.dispatchKeyEvent", key_data(rest, false, modifiers)?));
        self.inject(
            "Input.dispatchKeyEvent",
            key_data(rest, true, modifiers | modifier(rest))?,
        )
        .await?;
        if delay > 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        held.finish().await
    }

    pub async fn type_text(&self, text: &str, delay: u64) -> Result<()> {
        let _input = self.sequence()?;
        ensure!(delay <= 60_000, "typing delay exceeds 60000 ms");
        for c in text.chars() {
            match c {
                '\n' | '\r' => self.press("Enter").await?,
                '\t' => self.press("Tab").await?,
                c if c.is_ascii_graphic() || c == ' ' => self.press(&c.to_string()).await?,
                c => self.insert_text(&c.to_string()).await?,
            }
            if delay != 0 {
                sleep(Duration::from_millis(delay)).await;
            }
        }
        Ok(())
    }

    pub async fn move_to(&self, x: f64, y: f64, steps: usize) -> Result<()> {
        let _input = self.sequence()?;
        self.move_with(x, y, steps, self.input(|i| i.modifiers)?)
            .await
    }

    async fn move_with(&self, x: f64, y: f64, steps: usize, modifiers: u8) -> Result<()> {
        ensure!(
            (1..=2048).contains(&steps) && x.is_finite() && y.is_finite(),
            "invalid mouse path"
        );
        let (sx, sy, buttons) = self.input(|i| (i.x, i.y, i.buttons))?;
        for k in 1..=steps {
            let t = k as f64 / steps as f64;
            let (x, y) = (sx + (x - sx) * t, sy + (y - sy) * t);
            let button = match buttons {
                1 => "left",
                2 => "right",
                4 => "middle",
                _ => "none",
            };
            self.inject(
                "Input.dispatchMouseEvent",
                json!({"type":"mouseMoved","x":x,"y":y,
                "button":button,"buttons":buttons,"modifiers":modifiers}),
            )
            .await?;
            self.input(|i| {
                i.x = x;
                i.y = y;
            })?;
        }
        Ok(())
    }

    pub async fn mouse_button(&self, button: &str, down: bool, count: u32) -> Result<()> {
        let _input = self.sequence()?;
        let mask = button_mask(button)?;
        let (x, y, old, modifiers) = self.input(|i| (i.x, i.y, i.buttons, i.modifiers))?;
        let buttons = if down { old | mask } else { old & !mask };
        let mut event = json!({"x":x,"y":y,"button":button,"buttons":buttons,"clickCount":count,"modifiers":modifiers});
        event["type"] = json!(if down {
            "mousePressed"
        } else {
            "mouseReleased"
        });
        let mut guard = Release {
            page: self,
            actions: vec![],
        };
        if down && old & mask == 0 {
            guard.actions.push(("Input.dispatchMouseEvent",json!({"type":"mouseReleased","x":x,"y":y,"button":button,"buttons":old,"clickCount":count,"modifiers":modifiers})));
        }
        self.inject("Input.dispatchMouseEvent", event).await?;
        self.input(|i| i.buttons = buttons)?;
        guard.actions.clear();
        Ok(())
    }

    pub async fn wheel(&self, dx: f64, dy: f64) -> Result<()> {
        let _input = self.sequence()?;
        let (x, y, buttons, modifiers) = self.input(|i| (i.x, i.y, i.buttons, i.modifiers))?;
        self.inject("Input.dispatchMouseEvent",json!({"type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy,"buttons":buttons,"modifiers":modifiers})).await
    }

    pub async fn tap(&self, x: f64, y: f64) -> Result<()> {
        let _input = self.sequence()?;
        self.tap_with(x, y, self.input(|i| i.modifiers)?).await
    }

    async fn tap_with(&self, x: f64, y: f64, modifiers: u8) -> Result<()> {
        // Inspector taps are atomic. Chromium models the active contacts
        // explicitly, so cancellation must clear an outstanding contact.
        if self.browser.inspector() {
            return self
                .inject(
                    "Input.dispatchTapEvent",
                    json!({"x":x,"y":y,"modifiers":modifiers}),
                )
                .await;
        }
        let mut held = Release {
            page: self,
            actions: vec![(
                "Input.dispatchTouchEvent",
                json!({"type":"touchCancel","touchPoints":[]}),
            )],
        };
        self.inject(
            "Input.dispatchTouchEvent",
            json!({"type":"touchStart","touchPoints":[{"x":x,"y":y}],"modifiers":modifiers}),
        )
        .await?;
        self.inject(
            "Input.dispatchTouchEvent",
            json!({"type":"touchEnd","touchPoints":[],"modifiers":modifiers}),
        )
        .await?;
        held.actions.clear();
        Ok(())
    }

    pub async fn click(&self, target: &Locator) -> Result<()> {
        self.gesture(Some(target), "click", &json!({}), None).await
    }

    /// Drag within the current frame. Each endpoint is resolved at the
    /// moment it is needed so a drop zone can appear after mouse down.
    pub async fn drag_to(&self, source: &Locator, target: &Locator) -> Result<()> {
        self.gesture(Some(source), "drag", &json!({"to":target}), None)
            .await
    }

    fn point(&self, point: &Value) -> Result<(f64, f64)> {
        if let Some(mapped) = point.get("framePoint") {
            return Ok(serde_json::from_value(mapped.clone())?);
        }
        self.transform.point(
            point["x"].as_f64().context("missing x")?,
            point["y"].as_f64().context("missing y")?,
        )
    }

    // A drop target can appear in a sibling renderer after the press.
    // Re-enter from the common root, preserving the original tab and
    // interpreter. Suppress locator handlers throughout the held gesture.
    async fn drag_point(&self, options: &Value) -> Result<(f64, f64)> {
        let Some(to) = options.get("to") else {
            return self.point(&json!({"x":options["toX"],"y":options["toY"]}));
        };
        let dest = Locator::from_value(to)?;
        let mut page = self.clone();
        let lookup = json!({"position":options["targetPosition"],"timeout":options["timeout"],
            "force":options["force"] == true,"scroll":options["scroll"],"_dragging":true});
        if let Some(path) = options.get("toFrames") {
            let path = path.as_array().context("expected a drop frame path")?;
            ensure!(path.len() <= 32, "too many nested drop frames");
            let frames = self.frames();
            let base = options["frameId"]
                .as_str()
                .unwrap_or(&frames.first().context("no main frame")?.id);
            page = self.frame_by_id(base).await?;
            for owner in options.get("frame").into_iter().chain(path) {
                let node = page
                    .query(&Locator::from_value(owner)?, "node", lookup.clone())
                    .await?;
                page = page.frame_from_node(&node).await?;
            }
        }
        if let Some(reference) = dest
            .leading_reference()
            .and_then(|name| page.aria_reference(name))
        {
            page = page.frame_by_id(&reference.frame).await?;
        }
        let end = page.query(&dest, "drag", lookup).await?;
        page.point(&end)
    }

    pub(super) async fn gesture(
        &self,
        target: Option<&Locator>,
        action: &str,
        options: &Value,
        trace: Option<&super::trace::Action>,
    ) -> Result<()> {
        // Reject invalid paths before sending even the first mouse
        // event. A single move is useful to sliders that count updates.
        let steps = if action == "drag" {
            let steps = options
                .get("steps")
                .map(|n| n.as_u64().context("expected integer drag steps"))
                .transpose()?
                .unwrap_or(12);
            ensure!((1..=2048).contains(&steps), "drag steps must be 1..2048");
            if let Some(to) = options.get("to") {
                Locator::from_value(to)?;
            }
            for key in ["position", "targetPosition"] {
                if let Some(p) = options.get(key) {
                    ensure!(
                        p["x"].is_number() && p["y"].is_number(),
                        "invalid drag position"
                    );
                }
            }
            steps
        } else {
            0
        };
        // Resolve a debugger checkpoint before claiming the input
        // sequence. In particular, sending Shift down before a pause
        // could change another peer's click even if this call is aborted.
        // The normal path pays no extra lookup. Detailed debugging
        // resolves the action again under the lease because the page
        // (or its layout under the requested modifiers) may have changed.
        if let Some(debug) = &self.browser.debug_input
            && options["trial"] != true
        {
            let start = match target {
                Some(locator) => self.query(locator, action, options.clone()).await?,
                None => options.clone(),
            };
            if matches!(action, "check" | "uncheck") && start["checked"] == (action == "check") {
                return Ok(());
            }
            let point = self.point(&start)?;
            if debug.reached(Some(point)).await?
                && let Some(locator) = target
            {
                let current = self.query(locator, action, options.clone()).await?;
                let updated = self.point(&current)?;
                if updated != point {
                    debug.reached(Some(updated)).await?;
                }
            }
        }
        let _input = self.sequence()?;
        let mut held = Release {
            page: self,
            actions: vec![],
        };
        let modifiers = held.pointer_modifiers(&options["modifiers"]).await?;
        // A pointer action can itself wait on frame paths and drag
        // targets. Allocate that state only after acquiring the sequence.
        let result =
            Box::pin(self.pointer_action(target, action, options, trace, steps, modifiers)).await;
        // Restore the keyboard before waiting for navigation, including
        // when a trial, an early return or a failed lookup sent no clicks.
        let restored = held.finish().await;
        let after = result?;
        restored?;
        self.after_input(after, options).await
    }

    async fn pointer_action(
        &self,
        target: Option<&Locator>,
        action: &str,
        options: &Value,
        trace: Option<&super::trace::Action>,
        steps: u64,
        modifiers: u8,
    ) -> Result<Option<u64>> {
        let start = match target {
            Some(l) => self.query(l, action, options.clone()).await?,
            None => options.clone(),
        };
        let check = match action {
            "check" => Some(true),
            "uncheck" => Some(false),
            _ => None,
        };
        if check.is_some_and(|v| start["checked"] == v) {
            return Ok(None);
        }
        if options["trial"] == true {
            if action == "drag" {
                self.drag_point(options).await?;
            }
            return Ok(None);
        }
        let (mut x, mut y) = self.point(&start)?;
        let decorated = Box::pin(self.decorate(action, Some((x, y)), &start["box"])).await?;
        let mut sampled = false;
        if let Some(trace) = trace {
            sampled = Box::pin(trace.input(self.browser, Some((x, y)), &start["box"])).await;
        }
        if (decorated || sampled)
            && let Some(locator) = target
        {
            // A trace snapshot or a moving cursor adds time for a reflow
            // or overlay. Revalidate before any trusted pointer input.
            let current = self.query(locator, action, options.clone()).await?;
            if check.is_some_and(|v| current["checked"] == v) {
                return Ok(None);
            }
            let (cx, cy) = self.point(&current)?;
            ensure!(
                (x - cx).abs() < 0.5 && (y - cy).abs() < 0.5,
                "target moved during input preparation"
            );
        }
        let buttons = self.input(|i| i.buttons)?;
        if action == "tap" {
            self.tap_with(x, y, modifiers).await?;
            return Ok(None);
        }
        let button = options["button"].as_str().unwrap_or("left");
        let count = if action == "dblclick" {
            2
        } else {
            options["clickCount"].as_u64().unwrap_or(1)
        };
        ensure!((1..=64).contains(&count), "invalid click count");
        let delay = options["delay"].as_u64().unwrap_or(0);
        ensure!(delay <= 60_000, "pointer delay exceeds 60000 ms");
        let mask = button_mask(button)?;
        let limit = super::actions::duration(options);
        let deadline = (!limit.is_zero()).then(|| tokio::time::Instant::now() + limit);
        loop {
            self.move_with(x, y, 1, modifiers).await?;
            let Some(l) = target.filter(|_| options["force"] != true) else {
                break;
            };
            // Moving the pointer can synchronously show an overlay or
            // replace the original node. Repeat the actual hit tests in
            // the child and every owner before the first down, without
            // scrolling again. CSS :hover can remain false in a frame
            // which has already received the trusted mousemove.
            let mut probe = options.clone();
            probe["scroll"] = json!("none");
            let now = self.resolve(l, action, &probe).await?;
            if check.is_some_and(|v| now["checked"] == v) {
                return Ok(None);
            }
            if now.get("retry").is_none() && self.point(&now)? == (x, y) {
                break;
            }
            ensure!(
                deadline.is_none_or(|end| tokio::time::Instant::now() < end),
                "target moved, is obscured or unable to receive input"
            );
            sleep(Duration::from_millis(16)).await;
            self.browser.check_locators().await;
            let current = self.query(l, action, options.clone()).await?;
            if check.is_some_and(|v| current["checked"] == v) {
                return Ok(None);
            }
            (x, y) = self.point(&current)?;
        }
        if action == "hover" {
            return Ok(None);
        }
        let after = if action == "click" && target.is_some() {
            self.navigation_start(options)
        } else {
            None
        };
        for i in 1..=count {
            let mut held = Release {
                page: self,
                actions: vec![(
                    "Input.dispatchMouseEvent",
                    json!({"type":"mouseReleased","button":button,"buttons":buttons,"x":x,"y":y,"modifiers":modifiers,"clickCount":i}),
                )],
            };
            self.inject("Input.dispatchMouseEvent",json!({"type":"mousePressed","x":x,"y":y,"clickCount":i,"button":button,"buttons":buttons|mask,"modifiers":modifiers})).await?;
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            if action == "drag" {
                let (tx, ty) = self.drag_point(options).await?;
                for k in 1..=steps {
                    let t = k as f64 / steps as f64;
                    let (mx, my) = (x + (tx - x) * t, y + (ty - y) * t);
                    self.inject("Input.dispatchMouseEvent",json!({"type":"mouseMoved","x":mx,"y":my,"button":button,"buttons":buttons|mask,"modifiers":modifiers})).await?;
                    self.input(|s| {
                        s.x = mx;
                        s.y = my;
                    })?;
                    held.actions[0].1["x"] = json!(mx);
                    held.actions[0].1["y"] = json!(my);
                }
            }
            self.inject("Input.dispatchMouseEvent", held.actions[0].1.clone())
                .await?;
            held.actions.clear();
        }
        if let (Some(expected), Some(target)) = (check, target) {
            ensure!(
                self.query(target, "checked", json!({})).await? == expected,
                "control did not reach the requested checked state"
            );
        }
        Ok(after)
    }

    /// Clear any individually held buttons and keys left by a sequence of
    /// explicit down calls, e.g. when a program is cancelled between calls.
    pub fn release_input(&self) {
        let mut effects = Vec::new();
        self.browser.wire.state(|s| {
            if let Some(target) = s.targets.iter_mut().find(|t| t.session == self.top) {
                target
                    .input
                    .release(&self.top, self.browser.id(), false, None, &mut effects);
            }
        });
        self.browser.wire.release_all(effects);
    }
}
