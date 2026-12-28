//! Only an explicit host decision can make two MCP peers refer to the
//! same browser. Mount that one session slot into each peer's ordinary
//! pool. Named sessions, API clients, logs and input owners stay private.
use super::{Controller, Pool};
use crate::browser::Slot;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use tokio::time::Instant;
use uuid::Uuid;

#[derive(Default)]
struct Hub {
    slot: Slot,
    peers: Cell<usize>,
}

struct Cursor {
    owner: Controller,
    input: Uuid,
    browser: String,
    tab: String,
}

#[derive(Default)]
pub(super) struct Member {
    hub: Rc<Hub>,
    cursors: RefCell<BTreeMap<String, Cursor>>,
}

impl Member {
    pub fn peer(&self) -> Rc<Self> {
        Rc::new(Self {
            hub: self.hub.clone(),
            ..Default::default()
        })
    }

    // A peer may carry several conversations. Each gets a stable input
    // identity, even when two issue mouse-down against the same page.
    pub fn mount(&self, pool: &Pool, owner: &Controller, name: &str) -> Result<Uuid> {
        let mut cursors = self.cursors.borrow_mut();
        if let Some(cursor) = cursors.get(&owner.key) {
            return Ok(cursor.input);
        }
        let mut entries = pool.0.borrow_mut();
        ensure!(entries.len() < 64, "too many active browser sessions");
        let key = (owner.key.clone(), name.to_owned());
        ensure!(
            !entries.contains_key(&key),
            "browser session already reserved"
        );
        entries.insert(key, self.hub.slot.clone());
        if cursors.is_empty() {
            self.hub.peers.set(self.hub.peers.get() + 1);
        }
        let input = Uuid::new_v4();
        cursors.insert(
            owner.key.clone(),
            Cursor {
                owner: owner.clone(),
                input,
                browser: String::new(),
                tab: String::new(),
            },
        );
        Ok(input)
    }

    // Pin the user's chosen tab without bringing it to the foreground
    // for every read. A stale selection must fail, never send the next
    // click to whichever tab another connection happened to select.
    pub async fn pin(&self, owner: &Controller, action: &str, p: &mut Value) {
        if matches!(
            action,
            "list" | "open" | "devices" | "resume" | "debug-status" | "server-status"
        ) {
            return;
        }
        let guard = self.hub.slot.state.lock().await;
        let Some(entry) = guard.as_ref() else { return };
        let mut cursors = self.cursors.borrow_mut();
        let cursor = cursors.get_mut(&owner.key).unwrap();
        if cursor.browser != entry.browser.id() {
            cursor.browser = entry.browser.id().to_owned();
            cursor.tab = entry.browser.selected().to_owned();
        }
        if p.get("tab").is_none()
            && p.get("index").is_none()
            && !matches!(
                action,
                "tab-new" | "tab-select" | "context-new" | "context-close"
            )
            && !cursor.tab.is_empty()
            && (!matches!(action, "info" | "tab-list")
                || entry.browser.check_tab(&cursor.tab).is_ok())
        {
            p["tab"] = json!(cursor.tab);
        }
    }

    pub fn observed(&self, owner: &Controller, name: &str, action: &str, row: &mut Value) {
        let mut cursors = self.cursors.borrow_mut();
        let cursor = cursors.get_mut(&owner.key).unwrap();
        if action == "list" {
            if let Some(entries) = row["sessions"].as_array_mut() {
                for entry in entries.iter_mut().filter(|v| v["session"] == name) {
                    entry["shared"] = json!(true);
                    entry["controller"] = json!(owner.label);
                    if entry["browserId"] == cursor.browser {
                        entry["selected"] = json!(cursor.tab);
                    }
                }
            }
            return;
        }
        let Some(instance) = row["browserId"].as_str() else {
            return;
        };
        if instance != cursor.browser
            || matches!(action, "open" | "tab-select" | "tab-new" | "bring-to-front")
            || (action == "tab-close" && row["result"]["id"] == cursor.tab)
        {
            cursor.browser = instance.to_owned();
            cursor.tab = row["tab"].as_str().unwrap_or_default().to_owned();
        }
        if matches!(action, "info" | "tab-list") && row["result"]["tabs"].is_array() {
            let found = row["result"]["tabs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["id"] == cursor.tab);
            row["result"]["selected"] = if found { json!(cursor.tab) } else { json!("") };
            if !found {
                // The tab may have been closed from another connection.
                // Leave the list usable, but don't advertise its globally
                // active tab as this conversation's current page.
                row["tab"] = json!("");
                if let Some(object) = row.as_object_mut() {
                    object.remove("url");
                    object.remove("realms");
                }
            }
        }
        if row["browserInfo"].is_object() {
            row["browserInfo"]["selected"] = json!(cursor.tab);
        }
        row["shared"] = json!(true);
        row["controller"] = json!(owner.label);
    }

    // Normal pool expiry ignores borrowed slots. The shared one has its
    // own deadline, measured from the most recent activity by any peer.
    pub fn deadline(&self) -> Option<Instant> {
        if self.cursors.borrow().is_empty() {
            return None;
        }
        self.hub.slot.state.try_lock().ok()?.as_ref()?.expires()
    }

    pub async fn reap(&self) {
        let Ok(mut guard) = self.hub.slot.state.try_lock() else {
            return;
        };
        if guard.as_ref().is_some_and(|entry| {
            !entry.browser.connected()
                || entry
                    .expires()
                    .is_some_and(|deadline| deadline <= Instant::now())
        }) && let Some(entry) = guard.take()
        {
            let _ = Box::pin(entry.browser.close()).await;
        }
    }

    pub async fn leave(&self, pool: &Pool, name: &str) {
        let members = self.cursors.take();
        if members.is_empty() {
            return;
        }
        for cursor in members.into_values() {
            pool.release_run(&cursor.owner, name, Some(cursor.input))
                .await;
            pool.0
                .borrow_mut()
                .remove(&(cursor.owner.key, name.to_owned()));
        }
        let peers = self.hub.peers.get() - 1;
        self.hub.peers.set(peers);
        // Keep the slot locked while the last browser flushes a
        // persistent profile. A concurrent newcomer must wait for it.
        if peers == 0 {
            let mut guard = self.hub.slot.state.lock().await;
            if self.hub.peers.get() == 0
                && let Some(entry) = guard.take()
            {
                let _ = Box::pin(entry.browser.close()).await;
            }
        }
    }
}
