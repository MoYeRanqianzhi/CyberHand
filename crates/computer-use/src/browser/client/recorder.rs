//! A Playwright recording subscription is context-wide. Keep the
//! exported histories tab-local and stop the subscription only after
//! its last consumer has ended. Never retain the remote code string.
use super::{PlaywrightBrowser, state::State, transport::Rpc};
use crate::browser::{callbacks::run_id, record::Recording};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

pub(super) struct Capture {
    context: String,
    history: Recording,
}

#[derive(Default)]
pub(super) struct Store {
    pages: HashMap<String, Capture>,
}

impl Store {
    fn in_context(&self, context: &str) -> bool {
        self.pages.values().any(|c| c.context == context)
    }

    pub(super) fn event(&mut self, context: &str, p: &Value) {
        if !matches!(p["event"].as_str(), Some("actionAdded" | "actionUpdated")) {
            return;
        }
        // Page lifecycle and committed main-frame navigation already
        // arrive as channel events, including on peers which also report
        // them as buffered actions. Never replay a second navigation.
        if matches!(
            p["data"]["name"].as_str(),
            Some("openPage" | "closePage" | "navigate")
        ) {
            return;
        }
        let Some(page) = p["page"]["guid"].as_str() else {
            return;
        };
        if let Some(capture) = self.pages.get_mut(page).filter(|c| c.context == context) {
            capture.history.remote(&p["data"]);
        }
    }

    pub(super) fn direct(&mut self, page: &str) {
        if let Some(capture) = self.pages.get_mut(page) {
            capture.history.navigation.direct();
        }
    }

    pub(super) fn navigate(&mut self, page: &str, url: &str) {
        if let Some(capture) = self.pages.get_mut(page) {
            capture.history.navigate(url)
        }
    }

    pub(super) fn close_context(&mut self, context: &str) {
        self.pages.retain(|_, c| c.context != context);
    }

    pub(super) fn release(
        &mut self,
        run: Option<Uuid>,
        commands: &mut Vec<(String, &'static str, Value)>,
    ) {
        let mut removed = std::collections::HashSet::new();
        self.pages.retain(|_, c| {
            let finished = c
                .history
                .run
                .is_some_and(|owner| run.is_none_or(|id| id == owner));
            if finished {
                removed.insert(c.context.clone());
            }
            !finished
        });
        for context in removed {
            if !self.in_context(&context) {
                commands.push((context, "stopRecording", json!({})));
            }
        }
    }
}

impl State {
    pub(super) fn close_recorder(&mut self, page: &str) {
        if let Some(active) = self.recorder.pages.remove(page)
            && !self.recorder.in_context(&active.context)
            && self.object(&active.context, "BrowserContext").is_ok()
        {
            self.effects
                .push((active.context, "stopRecording", json!({})));
        }
    }
}

// Stopping can be cancelled while the reader is still delivering the
// final event batch. Retire only the local history that requested it.
struct Stopping<'a> {
    rpc: &'a Rpc,
    page: &'a str,
    key: String,
}

impl Drop for Stopping<'_> {
    fn drop(&mut self) {
        self.rpc.state(|s| {
            if let Some(active) = s.recorder.pages.get(self.page)
                && active.history.key == self.key
            {
                s.recorder.pages.remove(self.page);
            }
        })
    }
}

impl PlaywrightBrowser {
    pub(super) async fn input_recording(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        let (page, context, id, url, first) = self.rpc.state(|s| -> Result<_> {
            let (page, frame) = s.destination(tab, p)?;
            ensure!(s.main(&page)? == frame, "record a top-level page");
            let context = s.objects[&page].parent.clone();
            let info = s.tab(&page)?;
            let first = !s.recorder.in_context(&context);
            Ok((page, context, info.context, info.url, first))
        })?;
        if action == "recording-start" {
            let history = Recording::new(&url, owner);
            if first {
                self.rpc
                    .call(
                        &context,
                        "startRecording",
                        json!({"language":"javascript"}),
                        limit,
                    )
                    .await?;
            }
            // A page may have closed during start. Do not transfer the
            // recording to another page, even if its GUID was recycled.
            let result = self.rpc.state(|s| -> Result<_> {
                ensure!(
                    s.guid(&id, "BrowserContext")? == context && s.guid(tab, "Page")? == page,
                    "recording target closed"
                );
                ensure!(
                    !s.recorder.pages.contains_key(&page),
                    "this tab already has an active recording"
                );
                s.recorder.pages.insert(
                    page,
                    Capture {
                        context: context.clone(),
                        history,
                    },
                );
                Ok(json!({"identifier":Uuid::new_v4().to_string()}))
            });
            if result.is_err()
                && first
                && self
                    .rpc
                    .state(|s| s.guid(&id, "BrowserContext").ok() == Some(&context))
            {
                let _ = self
                    .rpc
                    .call(&context, "stopRecording", json!({}), limit)
                    .await;
            }
            return result;
        }
        let status = |s: &mut State| -> Result<_> {
            let capture = s
                .recorder
                .pages
                .get(&page)
                .context("this tab is not recording")?;
            ensure!(
                capture.history.run == owner,
                "input recording belongs to another operation"
            );
            let last = !s
                .recorder
                .pages
                .iter()
                .any(|(other, c)| other != &page && c.context == context);
            Ok((last, capture.history.key.clone()))
        };
        let (mut last, key) = self.rpc.state(status)?;
        if !last && action == "recording-stop" {
            // Playwright buffers a left click for 500 ms to combine
            // double clicks. Only the last consumer can use stopRecording
            // to flush it. Order the timer on the peer's event loop so a
            // buffered click arrives before this tab's history is retired.
            let main = self.rpc.state(|s| s.main(&page).map(str::to_owned))?;
            self.rpc
                .call(&main, "waitForTimeout", json!({"waitTimeout":500}), limit)
                .await?;
            let (now_last, current) = self.rpc.state(status)?;
            ensure!(current == key, "recording target changed");
            last = now_last;
        }
        let mut cleanup = if last && action == "recording-stop" {
            let mut slot = self.rpc.reserve_release().await?;
            slot.arm(id, "BrowserContext", "stopRecording", json!({}));
            Some(slot)
        } else {
            None
        };
        let _stopping = (action == "recording-stop").then(|| Stopping {
            rpc: &self.rpc,
            page: &page,
            key,
        });
        if let Some(slot) = &mut cleanup {
            // Treat the stop as a drain barrier. The remote recorder can
            // deliver changes while flushing its last document.
            self.rpc
                .call(&context, "stopRecording", json!({}), limit)
                .await?;
            slot.disarm();
        }
        self.rpc.state(|s| {
            let capture = s
                .recorder
                .pages
                .get(&page)
                .context("recording page closed")?;
            Ok(capture.history.output())
        })
    }
}
