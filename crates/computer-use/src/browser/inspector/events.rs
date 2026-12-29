//! Translate browser events at the pipe boundary. All consumers, including
//! the recorder and the trace journal, see the same attachment identities.
use super::{Client, Page, Pending, State, World, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub(super) fn event(sid: &str, method: &str, params: Value) -> Value {
    json!({"sessionId":sid,"method":method,"params":params})
}

impl Client {
    pub(super) fn receive(&self, mut message: Value) -> Result<Option<Value>> {
        let firefox = self.firefox;
        let sid = message[if firefox { "sessionId" } else { "pageProxyId" }]
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut renderer = String::new();
        if message["method"] == "Target.dispatchMessageFromTarget" {
            renderer = text(&message["params"], "targetId")?.into();
            message = serde_json::from_str(text(&message["params"], "message")?)?;
            if self.webview
                && let Some(method) = message["method"].as_str()
                && !matches!(
                    method.split('.').next(),
                    Some(
                        "Page" | "DOM" | "Runtime" | "Console" | "Worker" | "Network" | "Inspector"
                    )
                )
            {
                return Ok(None);
            }
        }
        self.state(|s| {
            if let Some(id) = message["id"].as_u64() {
                let Some(pending) = s.pending.get(&id) else { return Ok(None) };
                let owner = s.pages.get(&pending.session).and_then(|page| page.worker.as_ref());
                // Both the page proxy and the renderer may acknowledge
                // the same command. Only the worker can return its value.
                if owner.is_some() && message.get("error").is_none() {
                    return Ok(None);
                }
                let delivery = owner.map_or(&pending.session, |owner| &owner.parent);
                if self.webview && (*delivery!=sid || (pending.renderer.is_empty() && !renderer.is_empty())) {
                    return Ok(None);
                }
                if !firefox && !pending.renderer.is_empty() {
                    if renderer.is_empty() && message.get("error").is_none() {
                        return Ok(None);
                    }
                    if !renderer.is_empty() && (pending.renderer != renderer || *delivery != sid) {
                        return Ok(None);
                    }
                }
                s.complete(id, message);
                return Ok(None);
            }
            let method = text(&message, "method")?.to_owned();
            let p = message["params"].take();
            match method.as_str() {
                "Page.screencastFrame" | "Screencast.screencastFrame" => {
                    s.cast_frame(&sid,p,firefox)?;
                }
                "Browser.attachedToTarget" => {
                    let sid = text(&p, "sessionId")?;
                    let info = &p["targetInfo"];
                    s.pages.insert(
                        sid.into(),
                        Page {
                            native: text(info, "targetId")?.into(),
                            context: info["browserContextId"].as_str().unwrap_or_default().into(),
                            ..Page::default()
                        },
                    );
                    s.events.push_back(event("", "Target.attachedToTarget", p))
                }
                "Browser.detachedFromTarget" => s.detach(text(&p, "sessionId")?),
                "Playwright.pageProxyCreated" => {
                    let sid = text(&p, "pageProxyId")?;
                    let context = text(&p, "browserContextId")?;
                    s.pages.insert(
                        sid.into(),
                        Page {
                            native: sid.into(),
                            context: if s.contexts.contains(context) { context.into() } else { String::new() },
                            opener: p["openerId"].as_str().map(String::from),
                            ..Page::default()
                        },
                    );
                }
                "Playwright.pageProxyDestroyed" => s.detach(text(&p, "pageProxyId")?),
                "Target.targetCreated" => {
                    let info = &p["targetInfo"];
                    if info["type"] != "page" {
                        if self.webview && info["isPaused"]==true {
                            return Ok(Some(event(&sid,"Inspector.resumeTarget",info.clone())));
                        }
                        return Ok(None);
                    }
                    let target = text(info, "targetId")?;
                    let page = s.pages.get_mut(&sid).context("missing page proxy")?;
                    if info["isProvisional"] == true {
                        page.provisional.insert(target.to_owned(), vec![]);
                        return Ok(Some(event(&sid, "Inspector.provisional", info.clone())));
                    }
                    page.target = target.into();
                    page.paused = info["isPaused"] == true;
                    s.events.push_back(event(
                        "",
                        "Target.attachedToTarget",
                        json!({
                            "sessionId":sid,"waitingForDebugger":page.paused,"targetInfo":{
                                "type":"page","targetId":sid,"openerId":page.opener,
                                "browserContextId":page.context,"url":""
                            }
                        }),
                    ))
                }
                "Target.didCommitProvisionalTarget" => {
                    let old = text(&p, "oldTargetId")?;
                    let new = text(&p, "newTargetId")?;
                    s.retire(&sid, old);
                    let Some(page) = s.pages.get_mut(&sid) else { return Ok(None) };
                    page.target = new.into();
                    page.clear();
                    page.frames.clear();
                    page.root.clear();
                    s.events.push_back(event(&sid, "Runtime.executionContextsCleared", json!({})));
                    for data in page.provisional.remove(new).unwrap_or_default() {
                        s.document(&sid, text(&data, "method")?, data["params"].clone(), false)?;
                    }
                }
                "Target.targetDestroyed" => {
                    let id = text(&p, "targetId")?;
                    s.retire(&sid, id);
                    if let Some(page) = s.pages.get_mut(&sid) {
                        page.provisional.remove(id);
                        if page.target == id {
                            // The proxy may outlive its renderer. Retire
                            // isolated readers and stale object references
                            // before a cancelled command can report an
                            // input gap in this already destroyed world.
                            page.clear();
                            s.events.push_back(event(&sid, "Runtime.executionContextsCleared", json!({})));
                            if p["crashed"] == true {
                                s.detach(&sid)
                            }
                        }
                    }
                }
                "Playwright.downloadCreated" => {
                    let key = text(&p, "uuid")?;
                    if s.downloads.len() >= 256 {
                        return Ok(Some(event("", "Browser.cancelDownload", json!({"guid":key}))));
                    }
                    s.downloads.insert(key.to_owned(), json!({"guid":key,"url":p["url"],"frameId":p["pageProxyId"]}));
                }
                "Playwright.downloadFilenameSuggested" => {
                    if let Some(mut item) = s.downloads.remove(text(&p, "uuid")?) {
                        item["suggestedFilename"] = p["suggestedFilename"].clone();
                        s.events.push_back(event("", "Browser.downloadWillBegin", item))
                    }
                }
                "Browser.downloadCreated" => {
                    if let Some(page) = s.pages.values().find(|page| p["pageTargetId"] == page.native) {
                        s.events.push_back(event(
                            "",
                            "Browser.downloadWillBegin",
                            json!({
                                "guid":p["uuid"],"url":p["url"],"suggestedFilename":p["suggestedFileName"],"frameId":page.native
                            }),
                        ))
                    }
                }
                "Browser.downloadFinished" | "Playwright.downloadFinished" => {
                    if let Some(item) = s.downloads.remove(text(&p, "uuid")?) {
                        s.events.push_back(event("", "Browser.downloadWillBegin", item))
                    }
                    let failed = p["canceled"] == true || p["error"].as_str().is_some_and(|v| !v.is_empty());
                    s.events.push_back(event(
                        "",
                        "Browser.downloadProgress",
                        json!({
                            "guid":p["uuid"],"state":if failed{"canceled"}else{"completed"}
                        }),
                    ))
                }
                "Playwright.provisionalLoadFailed" => s
                    .events
                    .push_back(event(text(&p, "pageProxyId")?, "Page.navigationFailed", json!({"loaderId":p["loaderId"],"errorText":p["error"]}))),
                _ => {
                    let Some(page) = s.pages.get_mut(&sid) else { return Ok(None) };
                    if !renderer.is_empty() && renderer != page.target {
                        // A provisional renderer may disappear without
                        // committing. Its events cannot invalidate the
                        // current document until the proxy switches over.
                        if let Some(queue) = page.provisional.get_mut(&renderer) {
                            ensure!(queue.len() < 2048, "too many provisional renderer events");
                            queue.push(json!({"method":method,"params":p}))
                        }
                        return Ok(None);
                    }
                    if method == "Page.fileChooserOpened" {
                        // Resolving a DOM object takes several protocol
                        // calls. Only the newest chooser can receive files.
                        page.chooser += 1;
                        let mut p = p;
                        p["sequence"] = json!(page.chooser);
                        return Ok(Some(event(&sid, "Inspector.chooser", p)));
                    }
                    s.document(&sid, &method, p, firefox)?;
                }
            }
            Ok(None)
        })
    }
}

impl State {
    pub(super) fn complete(&mut self, id: u64, mut message: Value) {
        let Pending { reply, .. } = self.pending.remove(&id).unwrap();
        let result = if let Some(error) = message.get("error") {
            Err(anyhow::anyhow!(
                "{}",
                error["message"]
                    .as_str()
                    .or_else(|| error.as_str())
                    .unwrap_or("inspector command failed")
            ))
        } else {
            Ok(message["result"].take())
        };
        let _ = reply.send(result);
    }

    fn retire(&mut self, sid: &str, renderer: &str) {
        if self
            .pages
            .get(sid)
            .is_some_and(|page| page.target == renderer && !page.workers.is_empty())
        {
            self.retire_workers(sid, None);
        }
        self.pending.retain(|_, call| {
            call.session != sid || (!renderer.is_empty() && call.renderer != renderer)
        })
    }
    pub(super) fn detach(&mut self, sid: &str) {
        if let Some(page) = self.pages.remove(sid) {
            for child in page.workers.values() {
                self.detach(child);
            }
            if let Some(owner) = &page.worker {
                self.remove_owner(owner, sid);
            }
            self.retire(sid, "");
            self.events.push_back(event(
                "",
                "Target.detachedFromTarget",
                json!({"sessionId":sid}),
            ))
        }
    }

    pub(super) fn tree(&mut self, sid: &str, tree: &Value) -> Result<()> {
        let mut todo = vec![tree];
        while let Some(branch) = todo.pop() {
            let frame = &branch["frame"];
            let Some(page) = self.pages.get(sid) else {
                bail!("browser tab closed")
            };
            if !page.frames.contains_key(text(frame, "id")?) {
                self.document(sid, "Page.frameNavigated", json!({"frame":frame}), false)?;
                // WebKit has already dispatched the original document's
                // load before the inspector subscribes. Seed the snapshot
                // only. Normal and provisional commits carry live events.
                self.document(
                    sid,
                    "Page.loadEventFired",
                    json!({"frameId":frame["id"]}),
                    false,
                )?;
            }
            todo.extend(branch["childFrames"].as_array().into_iter().flatten());
        }
        Ok(())
    }
    pub(super) fn document(
        &mut self,
        sid: &str,
        method: &str,
        mut p: Value,
        firefox: bool,
    ) -> Result<()> {
        match method {
            "Page.workerCreated"
            | "Worker.workerCreated"
            | "Page.workerDestroyed"
            | "Worker.workerTerminated"
            | "Page.dispatchMessageFromWorker"
            | "Worker.dispatchMessageFromWorker" => {
                return self.worker_event(sid, method, p, firefox);
            }
            "Page.frameNavigated" if p["frame"]["parentId"].is_null() => {
                self.retire_workers(sid, None)
            }
            "Page.navigationCommitted" | "Page.frameDetached" if firefox => {
                let frame = text(&p, "frameId")?;
                let root = self.pages.get(sid).is_some_and(|page| page.root == frame);
                self.retire_workers(sid, (!root).then_some(frame));
            }
            _ => {}
        }
        let page = self.pages.get_mut(sid).context("browser tab closed")?;
        let emit = |method: &str, p: Value| event(sid, method, p);
        let raw = p["frameId"].as_str().unwrap_or_default().to_owned();
        let normalized = match method {
            "DOM.setChildNodes" | "DOM.childNodeInserted" | "DOM.documentUpdated" => {
                if let Some(dom) = &mut page.view_dom {
                    match method {
                        "DOM.documentUpdated" => dom.reset(),
                        "DOM.childNodeInserted" => dom.collect(&p["node"])?,
                        _ => dom.collect(&p)?,
                    }
                }
                return Ok(());
            }
            // Firefox reports the initial about:blank as a committed
            // frame even for popups that already have a pending URL.
            "Page.ready" if firefox => emit(method, p),
            "Page.frameAttached" => {
                if p["parentFrameId"].is_null() {
                    page.root = raw.clone()
                }
                let parent = p["parentFrameId"].as_str().map(|id| page.frame(id));
                let id = page.frame(&raw);
                page.frames
                    .insert(raw, json!({"id":id,"parentId":parent,"url":"about:blank"}));
                emit(
                    "Page.frameAttached",
                    json!({"frameId":id,"parentFrameId":parent}),
                )
            }
            "Page.frameDetached" => {
                let frame = page.frame(&raw);
                page.frames.remove(&raw);
                if !firefox {
                    page.retire_worlds(sid, &frame, None, &mut self.events);
                }
                emit(method, json!({"frameId":frame}))
            }
            "Page.navigationCommitted" | "Page.frameNavigated" => {
                let (id, mut frame) = if firefox {
                    let parent = page
                        .frames
                        .get(&raw)
                        .map(|f| f["parentId"].clone())
                        .unwrap_or_default();
                    (
                        raw,
                        json!({"name":p["name"],"url":p["url"],"parentId":parent,"loaderId":p["navigationId"]}),
                    )
                } else {
                    let frame = p["frame"].take();
                    (text(&frame, "id")?.to_owned(), frame)
                };
                let replaced = !firefox
                    && page.frames.get(&id).is_some_and(|f| {
                        f["loaderId"].is_string() && f["loaderId"] != frame["loaderId"]
                    });
                if let Some(parent) = frame["parentId"].as_str() {
                    frame["parentId"] = json!(page.frame(parent))
                } else {
                    page.root = id.clone();
                    page.frames.clear()
                }
                let frame_id = page.frame(&id);
                // On a WebKit document change the old injected scripts
                // stop working before the replacement worlds are sent.
                // Ignore the initial tree replay during attachment.
                if replaced {
                    page.retire_worlds(sid, &frame_id, None, &mut self.events);
                }
                frame["id"] = json!(frame_id);
                if id == page.root
                    && let Some(tx) = page.navigation.take()
                {
                    let _ = tx.send(json!({"frameId":page.native,"loaderId":frame["loaderId"]}));
                }
                page.frames.insert(id, frame.clone());
                emit("Page.frameNavigated", json!({"frame":frame}))
            }
            "Page.linkClicked" if firefox => emit(method, p),
            "Page.navigationStarted" if firefox => emit(
                "Page.frameStartedNavigating",
                json!({"frameId":page.frame(&raw),"loaderId":p["navigationId"]}),
            ),
            // A policy check in the outgoing WebKit renderer may
            // transfer to a provisional target before it reports
            // cancellation. In that case the replacement owns commit.
            "Page.willCheckNavigationPolicy" if page.provisional.is_empty() => emit(
                "Page.frameRequestedNavigation",
                json!({"frameId":page.frame(&raw),"disposition":"currentTab","url":p["url"]}),
            ),
            "Page.didCheckNavigationPolicy"
                if p["cancel"] == true && page.provisional.is_empty() =>
            {
                emit(
                    "Page.navigationFailed",
                    json!({"frameId":page.frame(&raw),"errorText":"Navigation cancelled by policy"}),
                )
            }
            "Page.navigationAborted" => emit(
                "Page.navigationFailed",
                json!({"frameId":page.frame(&raw),"loaderId":p["navigationId"],"errorText":p["errorText"]}),
            ),
            "Page.sameDocumentNavigation" | "Page.navigatedWithinDocument" => {
                if let Some(frame) = page.frames.get_mut(&raw) {
                    frame["url"] = p["url"].clone()
                }
                p["frameId"] = json!(page.frame(&raw));
                if raw == page.root
                    && let Some(tx) = page.navigation.take()
                {
                    let _ = tx.send(json!({"frameId":page.native}));
                }
                emit("Page.navigatedWithinDocument", p)
            }
            "Page.eventFired" | "Page.domContentEventFired" | "Page.loadEventFired" => {
                // Stock WebKit sends only a timestamp for top-level
                // load events. Frame-specific events retain their ID.
                let key = if page.view_dom.is_some() && raw.is_empty() {
                    &page.root
                } else {
                    &raw
                };
                let Some(frame) = page.frames.get(key) else {
                    return Ok(());
                };
                let name = match method {
                    "Page.domContentEventFired" => "DOMContentLoaded",
                    "Page.loadEventFired" => "load",
                    _ => text(&p, "name")?,
                };
                emit(
                    "Page.lifecycleEvent",
                    json!({"frameId":frame["id"],"loaderId":frame["loaderId"],"name":name}),
                )
            }
            "Runtime.executionContextsCleared" => {
                page.clear();
                emit(method, p)
            }
            "Runtime.executionContextCreated" => {
                let (raw, info) = if firefox {
                    (&p["executionContextId"], &p["auxData"])
                } else {
                    (&p["context"]["id"], &p["context"])
                };
                let name = if info["type"] == "normal" {
                    ""
                } else {
                    info["name"].as_str().unwrap_or_default()
                };
                let frame = page.frame(info["frameId"].as_str().unwrap_or_default());
                if !firefox {
                    // WebKit replaces the injected script for a world
                    // without sending executionContextDestroyed. Retire
                    // old receivers before publishing the new context.
                    page.retire_worlds(sid, &frame, Some(name), &mut self.events);
                }
                self.world_id += 1;
                let id = self.world_id;
                page.worlds.insert(
                    id,
                    World {
                        raw: raw.clone(),
                        frame: frame.clone(),
                        name: name.into(),
                    },
                );
                if page.view_dom.is_some()
                    && name.is_empty()
                    && let Some(key) = page.scripts.main_channel()
                {
                    self.events
                        .push_back(emit("Inspector.readBinding", json!({"world":id,"key":key})));
                }
                if !firefox && name == super::super::record::WORLD {
                    for (key, _) in page.scripts.recorders() {
                        self.events.push_back(emit(
                            "Inspector.startRecorder",
                            json!({"world":id,"key":key}),
                        ));
                    }
                }
                emit(
                    method,
                    json!({"context":{"id":id,"name":name,"auxData":{"frameId":frame,"isDefault":name.is_empty()}}}),
                )
            }
            "Runtime.executionContextDestroyed" => {
                let Some((&id, _)) = page
                    .worlds
                    .iter()
                    .find(|(_, w)| w.raw == p["executionContextId"])
                else {
                    return Ok(());
                };
                page.remove_world(id);
                emit(method, json!({"executionContextId":id}))
            }
            "Page.dialogOpened" | "Dialog.javascriptDialogOpening" => {
                page.dialog = p["dialogId"].as_str().map(String::from);
                if firefox {
                    p["defaultPrompt"] = p["defaultValue"].take()
                }
                emit("Page.javascriptDialogOpening", p)
            }
            "Page.dialogClosed" | "Dialog.javascriptDialogClosed" => {
                page.dialog = None;
                emit("Page.javascriptDialogClosed", p)
            }
            "Page.bindingCalled" | "Runtime.bindingCalled" => {
                // External inspectors deliver only through a Promise
                // tied to a host-selected frame, never a claimed world.
                if page.view_dom.is_some() {
                    return Ok(());
                }
                let raw = &p[if firefox {
                    "executionContextId"
                } else {
                    "contextId"
                }];
                let Some((id, world)) = page.worlds.iter().find(|(_, w)| w.raw == *raw) else {
                    return Ok(());
                };
                let data = p[if firefox { "payload" } else { "argument" }]
                    .as_str()
                    .unwrap_or_default();
                let Some((name, payload)) = page.scripts.delivery(
                    &world.name,
                    p["name"].as_str().unwrap_or_default(),
                    data,
                ) else {
                    return Ok(());
                };
                emit(
                    "Runtime.bindingCalled",
                    json!({"name":name,"executionContextId":id,"payload":payload}),
                )
            }
            "Runtime.console" => {
                let local = page
                    .worlds
                    .iter()
                    .find(|(_, world)| world.raw == p["executionContextId"])
                    .map(|(id, _)| *id);
                p["executionContextId"] = json!(local.unwrap_or(-1));
                for argument in p["args"].as_array_mut().into_iter().flatten() {
                    super::runtime::primitive(argument);
                }
                p["stackTrace"] = json!({"callFrames":[p["location"]]});
                emit("Runtime.consoleAPICalled", p)
            }
            "Page.uncaughtError" => emit(
                "Runtime.exceptionThrown",
                json!({"exceptionDetails":{
                    "text":p["message"],"url":p["location"]["url"],"lineNumber":p["location"]["lineNumber"],"columnNumber":p["location"]["columnNumber"]
                }}),
            ),
            "Console.messageAdded" => {
                let m = &p["message"];
                if m["source"] == "javascript" && m["level"] == "error" {
                    emit(
                        "Runtime.exceptionThrown",
                        json!({"exceptionDetails":{"text":m["text"],"url":m["url"],"lineNumber":m["line"]}}),
                    )
                } else {
                    let args = if m["parameters"].is_array() {
                        m["parameters"].clone()
                    } else {
                        json!([{"value":m["text"]}])
                    };
                    // A WebKit page encodes the source world in its
                    // object references. Workers have one implicit world.
                    let source = args.as_array().and_then(|values| {
                        values.iter().find_map(|value| value["objectId"].as_str())
                    });
                    let world = if let Some(object) = source
                        && page.worker.is_none()
                    {
                        let raw = serde_json::from_str::<Value>(object)
                            .ok()
                            .and_then(|v| v["injectedScriptId"].as_i64());
                        page.worlds
                            .iter()
                            .find(|(_, w)| raw.is_some() && w.raw.as_i64() == raw)
                            .map(|(id, _)| *id)
                    } else {
                        page.world(&page.native, "").ok()
                    };
                    emit(
                        "Runtime.consoleAPICalled",
                        json!({"type":m["level"],"args":args,"stackTrace":m["stackTrace"],
                            "executionContextId":world.unwrap_or(-1)}),
                    )
                }
            }
            _ if method.starts_with("Network.") || method.starts_with("Page.webSocket") => {
                let owner = if method.starts_with("Network.webSocket")
                    || method.starts_with("Page.webSocket")
                {
                    page.socket_owner(method, &p)
                } else {
                    None
                };
                self.events.extend(page.network_event(
                    owner.as_deref().unwrap_or(sid),
                    method,
                    p,
                    firefox,
                ));
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.events.push_back(normalized);
        Ok(())
    }
}

impl Page {
    fn retire_worlds(
        &mut self,
        sid: &str,
        frame: &str,
        name: Option<&str>,
        events: &mut std::collections::VecDeque<Value>,
    ) {
        let ids = self
            .worlds
            .iter()
            .filter(|(_, world)| {
                world.frame == frame && name.is_none_or(|scope| scope == world.name)
            })
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for id in ids {
            self.remove_world(id);
            events.push_back(event(
                sid,
                "Runtime.executionContextDestroyed",
                json!({"executionContextId":id}),
            ));
        }
    }
}
