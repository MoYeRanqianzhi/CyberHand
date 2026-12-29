//! Explicit extension servers reuse a browser process across checkouts.
//! A normal checkout sees only its own contexts. Inspection requires a
//! separate connect=first request to this same private endpoint.
use super::channel::Channel;
use crate::browser::{Browser, download::Directory};
use anyhow::Result;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};
use tokio::sync::watch;

#[derive(Clone)]
struct Context {
    id: String,
    downloads: Option<Arc<Directory>>,
    // A context deliberately created in the shared session can outlive
    // that session. A normal client's context remains owned by its creator.
    shared: bool,
}

#[derive(Clone)]
pub(super) struct Room(watch::Sender<BTreeMap<String, Context>>);

impl Room {
    pub fn new() -> Self {
        Self(watch::Sender::new(BTreeMap::new()))
    }

    pub fn member(&self, inspect: bool) -> Member {
        Member {
            room: self.clone(),
            inspect,
        }
    }
}

pub(super) struct Member {
    room: Room,
    inspect: bool,
}

pub(super) struct Updates(watch::Receiver<BTreeMap<String, Context>>);

impl Updates {
    pub async fn changed(&mut self) {
        let _ = self.0.changed().await;
    }

    // Update the local capability table before consuming page events.
    // A newly visible target may already have sent its creation event.
    pub fn apply(&mut self, channel: &mut Channel) -> Result<()> {
        let contexts = self.0.borrow_and_update().clone();
        let visible = contexts.values().map(|c| c.id.clone()).collect();
        channel.private.retain(|name| contexts.contains_key(name));
        channel.revoke(&visible);
        let parent = channel.find("Browser", |_| true);
        let mut added = HashSet::new();
        for (name, context) in contexts {
            if channel.browser.contexts.contains_key(&name) {
                continue;
            }
            if let Some(dir) = context.downloads {
                channel
                    .browser
                    .download_dirs
                    .insert(context.id.clone(), dir);
            }
            added.insert(context.id.clone());
            channel.browser.contexts.insert(name.clone(), context.id);
            if let Some(browser) = &parent {
                channel.publish_context(browser, &name, json!({}));
                for worker in channel.browser.service_workers(Some(&name))? {
                    channel.publish_service_worker(&worker.id, &worker.context, &worker.url);
                }
            }
        }
        if parent.is_some() && !added.is_empty() {
            for tab in channel
                .browser
                .tabs()
                .into_iter()
                .filter(|t| added.contains(&t.context))
            {
                channel.publish_page(&tab)?;
            }
        }
        Ok(())
    }
}

impl Member {
    pub fn updates(&self) -> Option<Updates> {
        self.inspect.then(|| Updates(self.room.0.subscribe()))
    }

    pub fn can_close(&self, name: &str) -> bool {
        self.inspect && self.room.0.borrow().get(name).is_some_and(|c| c.shared)
    }

    pub fn publish(&self, browser: &Browser, name: &str, retain: bool) -> Result<()> {
        let id = &browser.contexts[name];
        let mut result = Ok(());
        self.room.0.send_if_modified(|contexts| {
            if contexts.contains_key(name) {
                return false;
            }
            if contexts.len() >= 64 {
                result = Err(anyhow::anyhow!("too many extension contexts"));
                return false;
            }
            contexts.insert(
                name.to_owned(),
                Context {
                    downloads: browser.download_dirs.get(id).cloned(),
                    id: id.clone(),
                    shared: self.inspect && retain,
                },
            );
            true
        });
        result
    }

    pub fn retire(&self, name: &str) {
        self.room
            .0
            .send_if_modified(|contexts| contexts.remove(name).is_some());
    }

    pub fn disconnect(&self, browser: &Browser, private: &mut HashSet<String>) {
        let open: HashSet<_> = browser.tabs().into_iter().map(|t| t.context).collect();
        self.room.0.send_if_modified(|contexts| {
            let count = contexts.len();
            private.retain(|name| {
                if contexts
                    .get(name)
                    .is_some_and(|c| c.shared && open.contains(&c.id))
                {
                    return false;
                }
                contexts.remove(name);
                true
            });
            contexts.len() != count
        });
    }
}
