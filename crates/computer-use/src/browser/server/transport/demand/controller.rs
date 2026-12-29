//! The debugger is a distinct root on an extension endpoint. It borrows
//! only the contexts published to this endpoint and can never provide a
//! launch command, file path, script or browser protocol method.
use super::{Browser, Extension, Hub, PlaywrightServerOptions, Room, Start};
use crate::browser::{
    actions::text,
    server::{channel::response, recorder::Capture, relay::event},
    wire::Transport,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;
mod highlight;

const ROOT: &str = "DebugController";

struct View {
    browser: Browser,
    room: Room,
    capture: Capture,
    cursor: u64,
}
impl Drop for View {
    fn drop(&mut self) {
        self.capture.release(&self.browser)
    }
}

#[derive(Default)]
struct Controller {
    views: Vec<View>,
    reporting: bool,
    count: usize,
    paused: bool,
    language: Value,
    test_id: Option<String>,
    recording: Option<Value>,
    out: Vec<Value>,
}

impl Controller {
    // A new process, a context grant, a renderer event and a trusted
    // recorder input all wake this loop. No polling is needed at idle.
    async fn changed(&self, hub: &Hub) {
        let mut pending = FuturesUnordered::new();
        for v in &self.views {
            pending.push(
                v.browser
                    .wire
                    .wait(|s| s.journal.advanced(v.cursor).then_some(())),
            );
        }
        tokio::select! {
            _ = hub.changed.notified()=>{},
            _ = pending.next(), if !pending.is_empty()=>{},
        }
    }

    async fn update(&mut self, pool: &Extension, fresh: bool) -> Result<()> {
        self.views.retain(|v| v.browser.connected());
        {
            let entries = pool.entries.lock().await;
            for entry in entries.iter().filter(|e| e.browser.connected()) {
                if !self.views.iter().any(|v| v.browser.id == entry.browser.id) {
                    self.views.push(View {
                        browser: entry.browser.guest_view(false),
                        room: entry.room.clone(),
                        cursor: entry.browser.event_cursor(),
                        capture: Capture::new(pool.hub.changed.clone()),
                    });
                }
            }
        }
        let mut count = 0;
        for v in &mut self.views {
            v.room.sync(&mut v.browser);
            if let Some(options) = &self.recording {
                let batch = v
                    .browser
                    .wire
                    .state(|s| s.journal.channel_events(v.cursor, &v.browser.contexts))?;
                v.cursor = batch.cursor;
                Box::pin(
                    v.capture
                        .sync(&v.browser, options, fresh, &batch.events, &mut self.out),
                )
                .await?;
            } else {
                v.cursor = v.browser.event_cursor();
            }
            count += v.browser.tabs().len();
        }
        if self.reporting && count != self.count {
            self.out
                .push(event(ROOT, "stateChanged", json!({"pageCount":count})));
        }
        self.count = count;
        let paused = pool.hub.paused.load(Ordering::Relaxed) > 0;
        if self.paused != paused {
            self.paused = paused;
            self.out
                .push(event(ROOT, "paused", json!({"paused":paused})));
        }
        Ok(())
    }

    async fn preview(&mut self, pool: &Extension, options: &PlaywrightServerOptions) -> Result<()> {
        if self.views.is_empty() {
            let launch = options.browsers.first().unwrap().clone();
            Box::pin(pool.checkout(
                Start {
                    launch,
                    inspect: true,
                    network: None,
                    slow_mo: options.slow_mo,
                },
                options,
            ))
            .await?;
            Box::pin(self.update(pool, false)).await?;
        }
        let view = self.views.first_mut().context("preview browser closed")?;
        let name = Uuid::new_v4().to_string();
        let browser = &mut view.browser;
        Box::pin(browser.new_context_with_proxy(&name, None)).await?;
        let member = view.room.member(true);
        let result = async {
            Box::pin(browser.new_page(Some(&name))).await?;
            member.publish(browser, &name, true)
        }
        .await;
        if let Err(e) = result {
            let _ = Box::pin(browser.close_context(&name)).await;
            return Err(e);
        }
        *view.room.preview.lock().unwrap() = Some(name);
        Ok(())
    }

    async fn mode(
        &mut self,
        pool: &Extension,
        options: &PlaywrightServerOptions,
        p: &Value,
    ) -> Result<()> {
        let mode = text(p, "mode")?;
        ensure!(
            matches!(mode, "inspecting" | "recording" | "none"),
            "invalid recorder mode"
        );
        let attr = p["testIdAttributeName"]
            .as_str()
            .or(self.test_id.as_deref())
            .unwrap_or("data-testid");
        ensure!(
            !attr.is_empty()
                && attr.len() <= 256
                && attr
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_:.".contains(c)),
            "invalid test id attribute"
        );
        let attr = attr.to_owned();
        if mode != "none" {
            self.test_id = Some(attr.clone());
        }
        self.recording = None;
        for v in &mut self.views {
            Box::pin(v.capture.stop(&v.browser)).await?;
            Box::pin(highlight::clear(&v.browser, false)).await;
        }
        if mode != "none" {
            let fresh = self.count == 0;
            if fresh {
                Box::pin(self.preview(pool, options)).await?;
            }
            let language = if mode == "inspecting" {
                self.language.clone()
            } else {
                json!("javascript")
            };
            let mut settings = json!({"testIdAttributeName":attr,"language":language,"mode":mode});
            if mode == "recording" && p["generateAutoExpect"] == true {
                settings["mode"] = json!("recording-expect")
            }
            self.recording = Some(settings);
            if let Err(error) = Box::pin(self.update(pool, fresh)).await {
                self.recording = None;
                for view in &mut self.views {
                    view.capture.release(&view.browser)
                }
                return Err(error);
            }
        }
        self.out
            .push(event(ROOT, "setModeRequested", json!({"mode":mode})));
        Ok(())
    }

    async fn request(
        &mut self,
        pool: &Extension,
        options: &PlaywrightServerOptions,
        command: &Value,
    ) -> Result<Value> {
        ensure!(command["guid"] == ROOT, "unknown debugger target");
        let p = &command["params"];
        match text(command, "method")? {
            "initialize" => {
                let lang = text(p, "sdkLanguage")?;
                ensure!(
                    matches!(lang, "javascript" | "python" | "java" | "csharp"),
                    "unknown SDK language"
                );
                self.language = json!(lang);
            }
            "setReportStateChanged" => {
                let enabled = p["enabled"].as_bool().context("expected enabled")?;
                if enabled && !self.reporting && self.count > 0 {
                    self.out
                        .push(event(ROOT, "stateChanged", json!({"pageCount":self.count})));
                }
                self.reporting = enabled;
            }
            "setRecorderMode" => Box::pin(self.mode(pool, options, p)).await?,
            "highlight" | "hideHighlight" => {
                let spec = if command["method"] == "highlight" {
                    Some(highlight::Spec::parse(
                        p,
                        &self.language,
                        self.test_id.as_deref(),
                    )?)
                } else {
                    None
                };
                for v in &self.views {
                    Box::pin(highlight::clear(&v.browser, false)).await;
                    if let Some(spec) = &spec {
                        Box::pin(spec.show(&v.browser)).await?
                    }
                }
            }
            "resume" => {
                pool.hub.resume.send_replace(true);
            }
            "kill" => {}
            _ => bail!("unsupported debug controller method"),
        }
        Ok(Value::Null)
    }

    async fn flush(&mut self, stream: &mut impl Transport) -> Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        timeout(Duration::from_secs(10), async {
            for message in self.out.drain(..) {
                stream.send(message).await?
            }
            stream.flush().await
        })
        .await?
    }

    async fn interact(
        &mut self,
        stream: &mut impl Transport,
        pool: &Extension,
        options: &PlaywrightServerOptions,
    ) -> Result<()> {
        loop {
            Box::pin(self.update(pool, true)).await?;
            self.flush(stream).await?;
            let request = tokio::select! {
                _=self.changed(&pool.hub)=>continue,
                command=stream.receive()=>command?,
            };
            let Some(command) = request else {
                return Ok(());
            };
            ensure!(
                command["id"].as_u64().is_some_and(|i| i > 0) || command["id"].is_string(),
                "invalid debugger request id"
            );
            let result = Box::pin(self.request(pool, options, &command)).await;
            let close = result.is_ok() && command["method"] == "kill";
            self.out.push(response(command["id"].clone(), result));
            self.flush(stream).await?;
            if close {
                // Only this service's owner loop can retire its browsers.
                pool.hub.stop.notify_one();
                return Ok(());
            }
        }
    }
}

pub(super) async fn serve(
    mut stream: impl Transport,
    pool: &Extension,
    options: &PlaywrightServerOptions,
) -> Result<()> {
    ensure!(
        !pool.hub.controller.swap(true, Ordering::AcqRel),
        "debug controller already connected"
    );
    let mut controller = Controller::default();
    let result = Box::pin(controller.interact(&mut stream, pool, options)).await;
    // Disconnect releases only pauses owned by this debugger. Private
    // client breakpoints and the local inspector remain in control.
    pool.hub.controller.store(false, Ordering::Release);
    pool.hub.resume.send_replace(false);
    for view in &controller.views {
        Box::pin(highlight::clear(&view.browser, true)).await;
    }
    result
}
