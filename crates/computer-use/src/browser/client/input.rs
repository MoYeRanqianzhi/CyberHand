//! A physical up event must go to the page which received the down
//! event. Release one run at a time so a finished script cannot cancel
//! a human drag, a sibling run's controls or a new tab with a reused GUID.
use super::{PlaywrightBrowser, PlaywrightPage, transport::Release};
use crate::browser::{actions::text, callbacks::run_id};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

pub(super) struct Held {
    tab: String,
    owner: Option<Uuid>,
    key: String,
    keyboard: bool,
    release: Release,
}

impl PlaywrightBrowser {
    /// Release every key and button held by this browser connection.
    pub fn release_input(&self) {
        self.input.lock().unwrap().clear()
    }

    pub(super) fn release_owned_input(&self, run: Option<Uuid>) {
        self.input
            .lock()
            .unwrap()
            .retain(|held| held.owner.is_none() || run.is_some_and(|id| held.owner != Some(id)))
    }

    pub(super) async fn input_event(
        &self,
        page: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let keyboard = action.starts_with("key");
        let down = action.ends_with("down");
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        let tab = self
            .rpc
            .state(|s| s.object(page, "Page").map(|o| o.id.clone()))?;
        let key = if keyboard {
            text(p, "key")?
        } else {
            p["button"].as_str().unwrap_or("left")
        };
        ensure!(!key.is_empty() && key.len() <= 128, "invalid input name");
        let (press, release, args) = if keyboard {
            ("keyboardDown", "keyboardUp", json!({"key":key}))
        } else {
            (
                "mouseDown",
                "mouseUp",
                json!({"button":key,"clickCount":p["clickCount"].as_u64().unwrap_or(1)}),
            )
        };
        let same = |item: &Held| item.tab == tab && item.keyboard == keyboard && item.key == key;
        let repeat = {
            let mut held = self.input.lock().unwrap();
            self.rpc
                .state(|s| held.retain(|item| s.guid(&item.tab, "Page").is_ok()));
            let current = held.iter().find(|item| same(item));
            ensure!(
                current.is_none_or(|item| item.owner == owner),
                "input is held by another controller"
            );
            ensure!(
                !down || current.is_some() || held.len() < 32,
                "too many held inputs"
            );
            current.is_some()
        };
        let guard = if down && !repeat {
            Some(
                self.rpc
                    .release_input(tab.clone(), release, args.clone())
                    .await?,
            )
        } else {
            None
        };
        self.call(page, if down { press } else { release }, args, limit)
            .await?;
        let mut held = self.input.lock().unwrap();
        if let Some(release) = guard {
            held.push(Held {
                tab,
                owner,
                key: key.into(),
                keyboard,
                release,
            });
        } else if !down && let Some(i) = held.iter().position(same) {
            held.swap_remove(i).release.disarm()
        }
        Ok(Value::Null)
    }
}
impl PlaywrightPage<'_> {
    /// Give this page back without changing input on any other page.
    pub fn release_input(&self) {
        self.browser
            .input
            .lock()
            .unwrap()
            .retain(|item| item.tab != self.id)
    }
}
