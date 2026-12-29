//! Translate event records only after establishing the destination's
//! object identity. Receipts and spontaneous events can race, so opening
//! and closing a page is idempotent on the connection's object table.
use super::channel::{Channel, Scope, reference};
use crate::browser::BrowserEvent;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tokio::time::Instant;

impl Channel {
    pub(super) async fn events(&mut self) -> Result<()> {
        self.cdp_events()?;
        self.record_actions();
        let batch = self.browser.wire.state(|s| {
            s.journal
                .channel_events(self.cursor, &self.browser.contexts)
        })?;
        self.cursor = batch.cursor;
        if !self.objects.is_empty() {
            for event in batch.events {
                ensure!(
                    self.objects.len() <= 8192,
                    "browser client exceeded the object limit"
                );
                if event.event == "filechooser" {
                    // Publish the element before acknowledging a click.
                    // Only the current chooser can still be resolved.
                    // A discarded document must not block its siblings.
                    if let Ok(page) = self.page(&event.tab) {
                        let scope = self.objects[&page].scope.clone();
                        if self.subscribed(&scope, "fileChooser") {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(2),
                                Box::pin(self.file_chooser(&page, scope, &event.data)),
                            )
                            .await;
                        }
                    }
                } else {
                    self.event(event)?;
                }
            }
        }
        self.publish_load_states();
        Ok(())
    }

    // Load milestones and the network quiet interval apply to each
    // frame separately, including child renderers. Observe only frames
    // this connection already owns. One timer covers all pending quiet
    // intervals and is disarmed once those documents have gone idle.
    fn publish_load_states(&mut self) {
        let now = Instant::now();
        let mut updates = vec![];
        self.browser.wire.state(|s| {
            if self.lifecycle_sequence == Some(s.lifecycle_sequence)
                && self.idle_deadline.is_none_or(|d| d > now)
            {
                return;
            }
            self.lifecycle_sequence = Some(s.lifecycle_sequence);
            self.idle_deadline = None;
            for (guid, object) in &self.objects {
                if object.kind != "Frame" {
                    continue;
                }
                let scope = &object.scope;
                let Some(t) = s.targets.iter().find(|t| t.info.id == scope.tab) else {
                    continue;
                };
                let frame = scope.frame.as_deref();
                let Some((_, load)) = s.frame_load(&t.session, frame) else {
                    continue;
                };
                let changed = object.data["generation"]
                    .as_u64()
                    .is_some_and(|g| g != load.generation);
                let idle = !changed
                    && object.data["states"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == "networkidle"));
                let mut quiet = false;
                if !idle
                    && t.dialog.is_none()
                    && load.generation != 0
                    && let Ok(Some(deadline)) = s.idle_deadline(&t.session, frame, None)
                {
                    if deadline <= now {
                        quiet = true;
                    } else {
                        self.idle_deadline =
                            Some(self.idle_deadline.map_or(deadline, |old| old.min(deadline)));
                    }
                }
                updates.push((guid.clone(), load, changed, quiet));
            }
        });
        for (frame, load, changed, quiet) in updates {
            if changed {
                self.clear_lifecycle(&frame);
                self.lifecycle(&frame, "commit");
            }
            self.objects.get_mut(&frame).unwrap().data["generation"] = json!(load.generation);
            if load.ready {
                self.lifecycle(&frame, "domcontentloaded")
            }
            if load.loaded {
                self.lifecycle(&frame, "load")
            }
            if quiet {
                self.lifecycle(&frame, "networkidle")
            }
        }
    }

    fn clear_lifecycle(&mut self, frame: &str) {
        let object = self.objects.get_mut(frame).unwrap();
        let old = object.data["states"].take();
        object.data["states"] = json!([]);
        object.data["generation"] = Value::Null;
        for state in old.as_array().into_iter().flatten() {
            self.emit(frame, "loadstate", json!({"remove":state}))
        }
    }

    pub(super) fn publish_frame(
        &mut self,
        page: &str,
        scope: &Scope,
        id: &str,
        parent: Option<&str>,
        url: &str,
        name: &str,
    ) -> Result<String> {
        let child = Scope {
            frame: Some(id.to_owned()),
            ..scope.clone()
        };
        if let Ok(guid) = self.frame(&child) {
            return Ok(guid);
        }
        let parent = parent
            .and_then(|id| {
                self.frame(&Scope {
                    frame: Some(id.into()),
                    ..scope.clone()
                })
                .ok()
            })
            .unwrap_or(self.frame(scope)?);
        let init =
            json!({"url":url,"name":name,"parentFrame":reference(&parent),"loadStates":["commit"]});
        let guid = self.create(
            page,
            "Frame",
            &child,
            init,
            json!({"url":url,"states":["commit"]}),
        );
        self.emit(page, "frameAttached", json!({"frame":reference(&guid)}));
        Ok(guid)
    }
    fn lifecycle(&mut self, frame: &str, state: &str) {
        if let Some(states) = self
            .objects
            .get_mut(frame)
            .and_then(|o| o.data["states"].as_array_mut())
            && !states.iter().any(|v| v == state)
        {
            states.push(json!(state));
            self.emit(frame, "loadstate", json!({"add":state}));
        }
    }
    fn navigation(&mut self, page: &str, scope: &Scope, data: &Value) -> Result<()> {
        let id = data["id"].as_str().unwrap_or_default();
        let url = data["url"].as_str().unwrap_or_default();
        let name = data["name"].as_str().unwrap_or_default();
        let parent = data["parentId"].as_str();
        let frame = if parent.is_some() {
            self.publish_frame(page, scope, id, parent, url, name)?
        } else {
            self.frame(&Scope {
                frame: Some(id.into()),
                ..scope.clone()
            })
            .or_else(|_| self.frame(scope))?
        };
        if parent.is_none() {
            self.recorder_navigation(&scope.context, &scope.tab, url);
        }
        let mut nav = json!({"url":url,"name":name});
        if data.get("loaderId").is_some() || (parent.is_some() && data["sameDocument"] != true) {
            nav["newDocument"] = self.document_request(scope, data);
            self.clear_lifecycle(&frame);
            self.lifecycle_sequence = None;
        }
        self.objects.get_mut(&frame).unwrap().data["url"] = json!(url);
        self.emit(&frame, "navigated", nav);
        self.lifecycle(&frame, "commit");
        Ok(())
    }
    // A service worker belongs to the BrowserContext and survives
    // page closure. The native partition ID is resolved against only
    // the objects published to this connection, including on attach.
    pub(super) fn publish_service_worker(
        &mut self,
        id: &str,
        partition: &str,
        url: &str,
    ) -> Option<String> {
        let (name, _) = self
            .browser
            .contexts
            .iter()
            .find(|(_, native)| native.as_str() == partition)?;
        let context = self.context(name).ok()?;
        if let Some(guid) = self.find("Worker", |o| {
            o.parent == context && o.scope.worker.as_deref() == Some(id)
        }) {
            return Some(guid);
        }
        let scope = Scope {
            context: name.clone(),
            worker: Some(id.into()),
            ..Default::default()
        };
        let worker = self.create(&context, "Worker", &scope, json!({"url":url}), Value::Null);
        self.emit(
            &context,
            "serviceWorker",
            json!({"worker":reference(&worker)}),
        );
        Some(worker)
    }

    // Each peer receives its own capabilities. Never attach native
    // renderer IDs or a handle from a different connection to a message.
    pub(super) fn console_message(&mut self, page: &str, scope: &Scope, data: &Value) -> Value {
        let mut message = console(page, data);
        let mut scope = scope.clone();
        if let Some(worker) = data["workerId"].as_str() {
            scope.worker = Some(worker.to_owned());
        }
        if let Some(rows) = self
            .browser
            .wire
            .state(|s| s.console_handles(self.run, data))
        {
            // A frame or worker can retire before delivery. The text is
            // still useful and a late log should never close the channel.
            message["args"] = Value::Array(
                rows.iter()
                    .filter_map(|row| self.handle(&scope, row).ok())
                    .collect(),
            );
        }
        message
    }

    fn event(&mut self, event: BrowserEvent) -> Result<()> {
        let tab = &event.tab;
        if event.event == "page" {
            // A late attachment can refer to a context between two
            // checkouts. Never publish it into the next object table.
            if let Some(info) = self.browser.tabs().iter().find(|t| t.id == *tab)
                && self
                    .browser
                    .context_name(tab)
                    .is_some_and(|name| self.context(name).is_ok())
            {
                self.publish_page(info)?;
            }
            return Ok(());
        }
        if event.event == "serviceworker" {
            if let (Some(ctx), Some(url)) =
                (event.data["context"].as_str(), event.data["url"].as_str())
            {
                self.publish_service_worker(tab, ctx, url);
            }
            return Ok(());
        }
        let Ok(page) = self.page(tab) else {
            let Some(worker) = self.find("Worker", |o| {
                o.scope.tab.is_empty() && o.scope.worker.as_ref() == Some(tab)
            }) else {
                return Ok(());
            };
            let scope = self.objects[&worker].scope.clone();
            let context = self.objects[&worker].parent.clone();
            let d = &event.data;
            match event.event.as_str() {
                "workerclosed" => {
                    self.emit(&worker, "close", json!({}));
                    self.dispose(&worker);
                }
                "console"
                    if self.subscribed(&scope, "console")
                        || self.worker_subscription(&scope, d, "console").is_some() =>
                {
                    let mut msg = self.console_message("", &scope, d);
                    msg["worker"] = reference(&worker);
                    self.emit(&context, "console", msg);
                }
                "request" | "response" | "requestfinished" | "requestfailed" => {
                    self.traffic_event("", &context, &scope, &event.event, d)?
                }
                "websocket" | "framesent" | "framereceived" | "socketerror" | "socketclosed" => {
                    self.socket_event("", &scope, &event.event, d)
                }
                _ => {}
            }
            return Ok(());
        };
        let scope = self.objects[&page].scope.clone();
        let context = self.context(&scope.context)?;
        let d = &event.data;
        if matches!(event.event.as_str(), "dialog" | "download") {
            self.record_signal(&scope.context, tab, &event.event, None);
        }
        if matches!(
            event.event.as_str(),
            "framenavigated" | "framedetached" | "close"
        ) && !self.socket_rules.is_empty()
        {
            let replaced = match event.event.as_str() {
                "framenavigated" if d.get("loaderId").is_some() => d["id"].as_str(),
                "framedetached" => d["frameId"].as_str(),
                _ => None,
            };
            self.retire_sockets(tab, event.event == "close", replaced);
        }
        match event.event.as_str() {
            "download" => self.publish_download(&page, &context, &scope, d)?,
            "request" | "response" | "requestfinished" | "requestfailed" => {
                self.traffic_event(&page, &context, &scope, &event.event, d)?;
            }
            "websocket" | "framesent" | "framereceived" | "socketerror" | "socketclosed" => {
                self.socket_event(&page, &scope, &event.event, d);
            }
            "close" => {
                self.emit(&page, "close", json!({}));
                self.dispose(&page);
            }
            "crash" => self.emit(&page, "crash", json!({})),
            "webmcptoolsupdated" if self.subscribed(&scope, "webmcpToolsUpdated") => {
                // The wire uses the page's scope for its main frame.
                // Ignore updates from a document detached in this batch.
                if let Some(id) = d["frameId"].as_str() {
                    let frames = self.browser.page(Some(tab))?.frames();
                    if let Some(owner) = frames.iter().find(|f| f.id == id)
                        && let Ok(frame) = self.frame(&Scope {
                            frame: owner.parent_id.as_ref().map(|_| id.into()),
                            ..scope.clone()
                        })
                    {
                        self.emit(
                            &page,
                            "webmcpToolsUpdated",
                            json!({"frame":reference(&frame)}),
                        );
                    }
                }
            }
            "navigationfailed" => {
                // An error is a terminal notification, never a commit.
                // A detached child may no longer have a channel object.
                let mut destination = scope.clone();
                if d["main"] != true {
                    destination.frame = d["id"].as_str().map(str::to_owned);
                }
                if let Ok(frame) = self.frame(&destination) {
                    self.emit(
                        &frame,
                        "navigated",
                        json!({"url":d["url"],"name":d["name"],"error":d["error"]}),
                    );
                }
            }
            "framenavigated" => self.navigation(&page, &scope, d)?,
            "frameattached" => {
                if let Some(id) = d["frameId"].as_str() {
                    self.publish_frame(&page, &scope, id, d["parentFrameId"].as_str(), "", "")?;
                }
            }
            "framedetached" => {
                if let Some(id) = d["frameId"].as_str()
                    && let Ok(frame) = self.frame(&Scope {
                        frame: Some(id.into()),
                        ..scope.clone()
                    })
                {
                    self.emit(&page, "frameDetached", json!({"frame":reference(&frame)}));
                    self.dispose(&frame);
                }
            }
            "dialog" => {
                if self.subscribed(&scope, "dialog") {
                    let init = json!({"type":d["type"],"message":d["message"],"defaultValue":d["defaultPrompt"].as_str().unwrap_or_default(),"page":reference(&page)});
                    let dialog = self.create(&page, "Dialog", &scope, init, d.clone());
                    self.emit(&context, "dialog", json!({"dialog":reference(&dialog)}))
                } else if self.private.contains(&scope.context)
                    && let Ok(p) = self.browser.page(Some(tab))
                    && p.attached(|t| t.dialog.as_ref() == Some(d))
                        .unwrap_or(false)
                {
                    self.browser.wire.release(
                        &p.session,
                        "Page.handleJavaScriptDialog",
                        json!({"accept":d["type"]=="beforeunload"}),
                    );
                }
            }
            "dialogclosed" => {
                if let Some(dialog) = self.find("Dialog", |o| {
                    o.scope.tab == *tab && o.data["identifier"] == d["identifier"]
                }) {
                    self.emit(
                        &context,
                        "dialogClosed",
                        json!({"dialog":reference(&dialog)}),
                    );
                    self.dispose(&dialog);
                }
            }
            "console" if d["workerId"].is_string() => {
                if let Some(worker) = self.find("Worker", |o| {
                    o.scope.tab == *tab && o.scope.worker.as_deref() == d["workerId"].as_str()
                }) && (self.subscribed(&scope, "console")
                    || self.worker_subscription(&scope, d, "console").is_some())
                {
                    let mut args = self.console_message(&page, &scope, d);
                    args["worker"] = reference(&worker);
                    self.emit(&context, "console", args)
                }
            }
            "console" if self.subscribed(&scope, "console") => {
                let message = self.console_message(&page, &scope, d);
                self.emit(&context, "console", message)
            }
            "pageerror" => self.emit(&context, "pageError", error(&page, d)),
            "worker" => {
                let worker = Scope {
                    worker: d["id"].as_str().map(String::from),
                    ..scope
                };
                let guid = self.create(
                    &page,
                    "Worker",
                    &worker,
                    json!({"url":d["url"]}),
                    Value::Null,
                );
                self.emit(&page, "worker", json!({"worker":reference(&guid)}))
            }
            "workerclosed" => {
                if let Some(guid) =
                    self.find("Worker", |o| o.scope.worker.as_deref() == d["id"].as_str())
                {
                    self.emit(&guid, "close", json!({}));
                    self.dispose(&guid)
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn console(page: &str, d: &Value) -> Value {
    let mut message = json!({"args":[],"type":d["type"].as_str().unwrap_or("log"),
        "text":d["text"].as_str().unwrap_or_default(),"timestamp":d["timestamp"].as_f64().unwrap_or_default(),
        "location":{"url":d["url"].as_str().unwrap_or_default(),"lineNumber":d["lineNumber"].as_u64().unwrap_or_default(),"columnNumber":d["columnNumber"].as_u64().unwrap_or_default()}});
    if !page.is_empty() {
        message["page"] = reference(page)
    }
    message
}
pub(super) fn error(page: &str, d: &Value) -> Value {
    let message = d["text"].as_str().unwrap_or("Error");
    json!({"page":reference(page),"error":{"error":{"name":"Error","message":message,"stack":message}},
        "location":{"url":d["url"].as_str().unwrap_or_default(),"line":d["lineNumber"].as_u64().unwrap_or_default(),"column":d["columnNumber"].as_u64().unwrap_or_default()}})
}
