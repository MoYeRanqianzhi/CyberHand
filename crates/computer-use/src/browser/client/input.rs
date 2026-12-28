//! A physical up event must go to the page which received the down
//! event. Release one run at a time so a finished script cannot cancel
//! a human drag, a sibling run's controls or a new tab with a reused GUID.
use super::{PlaywrightBrowser, PlaywrightPage, transport::Release};
use crate::browser::{actions::text, callbacks::run_id};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

// A cooperative channel call can yield before the down event has a
// reply. Reserve the tab during that interval as well as while holding
// an acknowledged key or button. Different tabs remain independent.
#[derive(Default)]
pub(super) struct Input {
    active: HashMap<String, (Option<Uuid>, usize)>,
    held: Vec<Held>,
}
pub(super) struct Sequence {
    input: Arc<Mutex<Input>>,
    tab: String,
}
impl Drop for Sequence {
    fn drop(&mut self) {
        let mut input = self.input.lock().unwrap();
        if let Some((_, count)) = input.active.get_mut(&self.tab) {
            *count -= 1;
            if *count == 0 {
                input.active.remove(&self.tab);
            }
        }
    }
}

struct Held {
    tab: String,
    owner: Option<Uuid>,
    key: String,
    keyboard: bool,
    release: Release,
}

impl PlaywrightBrowser {
    pub(super) fn reserve_input(&self, tab: &str, p: &Value) -> Result<Sequence> {
        let run = p.get("_script").map(|_| run_id(p)).transpose()?;
        let mut input = self.input.lock().unwrap();
        ensure!(
            input
                .held
                .iter()
                .all(|held| held.tab != tab || held.owner == run)
                && input.active.get(tab).is_none_or(|(owner, _)| *owner == run),
            "another controller has an active input sequence on this page"
        );
        input.active.entry(tab.to_owned()).or_insert((run, 0)).1 += 1;
        Ok(Sequence {
            input: Arc::clone(&self.input),
            tab: tab.to_owned(),
        })
    }

    /// Release every key and button held by this browser connection.
    pub fn release_input(&self) {
        self.input.lock().unwrap().held.clear()
    }

    pub(super) fn release_owned_input(&self, run: Option<Uuid>) {
        self.input
            .lock()
            .unwrap()
            .held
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
            let held = &mut self.input.lock().unwrap().held;
            self.rpc
                .state(|s| held.retain(|item| s.guid(&item.tab, "Page").is_ok()));
            let current = held.iter().find(|item| same(item));
            ensure!(
                !down || current.is_some() || held.len() < 32,
                "too many held inputs"
            );
            current.is_some()
        };
        let guard = if down && !repeat {
            let mut guard = self.rpc.reserve_release().await?;
            guard.arm(tab.clone(), "Page", release, args.clone());
            Some(guard)
        } else {
            None
        };
        self.call(page, if down { press } else { release }, args, limit)
            .await?;
        let held = &mut self.input.lock().unwrap().held;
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
            .held
            .retain(|item| item.tab != self.id)
    }
}
