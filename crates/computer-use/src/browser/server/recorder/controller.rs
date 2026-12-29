//! The extension debugger records without showing the local inspector.
//! A separate listener per context keeps element references and popup
//! aliases local to the page that produced them.
use super::Store;
use crate::browser::{Browser, BrowserEvent, server::relay::event};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Default)]
struct Source {
    actions: Vec<String>,
    bytes: usize,
}
impl Source {
    fn push(&mut self, code: &str, replace: bool) -> Result<()> {
        if code.is_empty() {
            return Ok(());
        }
        if replace && let Some(old) = self.actions.pop() {
            self.bytes -= old.len()
        }
        let row = code
            .lines()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.bytes += row.len();
        ensure!(
            self.actions.len() < 1024 && self.bytes <= 1 << 20,
            "debug recording too large"
        );
        self.actions.push(row);
        Ok(())
    }
    fn message(&self) -> Value {
        let header = "import { test, expect } from '@playwright/test';\n\ntest('test', async ({ page }) => {";
        let footer = "});";
        let text = format!("{header}\n{}\n{footer}", self.actions.join("\n"));
        event(
            "DebugController",
            "sourceChanged",
            json!({"header":header,"footer":footer,"actions":self.actions,"text":text}),
        )
    }
}

pub(in crate::browser::server) struct Capture {
    run: Uuid,
    store: Store,
    sources: HashMap<String, Source>,
}
impl Capture {
    pub fn new(ready: Arc<Notify>) -> Self {
        Self {
            run: Uuid::new_v4(),
            store: Store {
                ready,
                ..Default::default()
            },
            sources: Default::default(),
        }
    }

    // A disconnected controller has no transport on which to flush a final
    // batch. Remove the isolated bindings even if the socket was aborted.
    pub fn release(&mut self, browser: &Browser) {
        for (_, listener) in self.store.active.drain() {
            if let Some(id) = listener.registration {
                let effects = browser.wire.state(|s| s.remove_script(id));
                browser.wire.release_all(effects);
            }
        }
        self.sources.clear();
    }

    pub async fn stop(&mut self, browser: &Browser) -> Result<()> {
        for name in self.store.active.keys().cloned().collect::<Vec<_>>() {
            Box::pin(self.store.stop_source(browser, &name, &mut vec![])).await?;
        }
        self.sources.clear();
        Ok(())
    }

    // Install before the next action, also for a context created after
    // recording began. Starting in an existing page inserts at the cursor,
    // so only newly opened blank pages need a navigation prelude.
    pub async fn sync(
        &mut self,
        browser: &Browser,
        options: &Value,
        fresh: bool,
        events: &[BrowserEvent],
        out: &mut Vec<Value>,
    ) -> Result<()> {
        let attribute = options["testIdAttributeName"]
            .as_str()
            .unwrap_or("data-testid");
        self.store.active.retain(|name, listener| {
            if browser.contexts.contains_key(name) {
                return true;
            }
            if let Some(id) = listener.registration {
                let effects = browser.wire.state(|s| s.remove_script(id));
                browser.wire.release_all(effects);
            }
            self.sources.remove(name);
            false
        });
        let tabs = browser.tabs();
        for (name, id) in &browser.contexts {
            if !self.store.active.contains_key(name) {
                Box::pin(
                    self.store
                        .start(browser, self.run, name, attribute, false, options),
                )
                .await?;
                let source = self.sources.entry(name.clone()).or_default();
                if fresh && options["mode"] != "inspecting" {
                    source.push("await page.goto('about:blank');", false)?;
                }
            }
            let listener = self.store.active.get_mut(name).unwrap();
            let source = self.sources.get_mut(name).unwrap();
            let mut changed = false;
            let mut rows = Vec::new();
            listener.drain(|tab, row| rows.push((tab, row)));
            ensure!(
                !listener.overflow,
                "debug recording exceeded the event buffer"
            );
            for (tab, mut row) in rows {
                if row["event"] == "picked" {
                    let fields = row.as_object_mut().unwrap();
                    fields.remove("event");
                    fields.remove("code");
                    out.push(event("DebugController", "inspectRequested", row));
                } else if let Some(code) = row["code"].as_str() {
                    if let Some(declaration) = listener.declare_page(&tab) {
                        source.push(&declaration, false)?;
                    }
                    source.push(code, row["event"] == "actionUpdated")?;
                    changed = true;
                }
            }
            for item in events {
                if item.event == "close" {
                    listener.pages.remove(&item.tab);
                    continue;
                }
                let Some(tab) = tabs.iter().find(|t| t.id == item.tab && t.context == *id) else {
                    continue;
                };
                let signal = match item.event.as_str() {
                    "page" if tab.opener.is_some() => {
                        listener.signal(tab.opener.as_deref().unwrap(), "popup", Some(&tab.id))
                    }
                    "dialog" | "download" => listener.signal(&item.tab, &item.event, None),
                    "framenavigated" if item.data["parentId"].is_null() => {
                        let Some(url) = item.data["url"].as_str() else {
                            continue;
                        };
                        for line in listener.navigation(&item.tab, url) {
                            // The initial blank fixture is just a placeholder
                            // until the first real address has been observed.
                            let replace = source.actions.len() == 1
                                && source.actions[0] == "  await page.goto('about:blank');"
                                && line.starts_with("await page.goto(");
                            source.push(&line, replace)?;
                            changed = true;
                        }
                        continue;
                    }
                    _ => continue,
                };
                if let Some(code) = signal["code"].as_str().filter(|s| !s.is_empty()) {
                    source.push(code, true)?;
                    changed = true;
                }
            }
            if changed {
                out.push(source.message())
            }
        }
        Ok(())
    }
}
