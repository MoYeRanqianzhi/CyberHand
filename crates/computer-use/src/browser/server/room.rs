//! Explicit extension servers reuse a browser process across checkouts.
//! A normal checkout sees only its own contexts. Inspection requires a
//! separate connect=first request to this same private endpoint.
use super::channel::Channel;
use crate::browser::{Browser, download::Directory};
use anyhow::Result;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, watch};

// All rooms on an extension endpoint share a single debugger. Waking the
// controller is independent of a worker reading from its own connection.
pub(super) struct Hub {
    pub controller: AtomicBool,
    pub stop: Notify,
    pub changed: Arc<Notify>,
    pub resume: watch::Sender<bool>,
    pub paused: AtomicUsize,
}
impl Default for Hub {
    fn default() -> Self {
        Self {
            controller: Default::default(),
            stop: Notify::new(),
            changed: Default::default(),
            resume: watch::channel(false).0,
            paused: AtomicUsize::new(0),
        }
    }
}

#[derive(Clone)]
struct Context {
    id: String,
    downloads: Option<Arc<Directory>>,
    // A context deliberately created in the shared session can outlive
    // that session. A normal client's context remains owned by its creator.
    shared: bool,
}

#[derive(Clone)]
pub(super) struct Room {
    contexts: watch::Sender<BTreeMap<String, Context>>,
    hub: Arc<Hub>,
    // A preview has no worker credentials, downloads or storage. Only
    // its initial blank-page intent crosses into a worker's checkout.
    pub preview: Arc<Mutex<Option<String>>>,
}

impl Room {
    pub fn new(hub: Arc<Hub>) -> Self {
        Self {
            contexts: watch::channel(BTreeMap::new()).0,
            hub,
            preview: Default::default(),
        }
    }

    pub fn sync(&self, browser: &mut Browser) {
        browser.contexts = self
            .contexts
            .borrow()
            .iter()
            .map(|(name, c)| (name.clone(), c.id.clone()))
            .collect();
    }

    pub fn member(&self, inspect: bool) -> Member {
        Member {
            room: self.clone(),
            inspect,
            paused: false,
        }
    }
}

pub(super) struct Member {
    room: Room,
    inspect: bool,
    paused: bool,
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

impl Drop for Member {
    fn drop(&mut self) {
        self.report_pause(false);
    }
}

impl Member {
    pub fn controller(&self) -> bool {
        self.room.hub.controller.load(Ordering::Acquire)
    }
    pub fn resumes(&self) -> watch::Receiver<bool> {
        self.room.hub.resume.subscribe()
    }
    pub fn report_pause(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            if paused {
                self.room.hub.paused.fetch_add(1, Ordering::Relaxed);
            } else {
                self.room.hub.paused.fetch_sub(1, Ordering::Relaxed);
            }
            self.room.hub.changed.notify_one();
        }
    }

    // Never import a preview's native context into the worker. Reset by
    // closing the preview, then create a page in the new partition.
    pub async fn take_preview(&self, browser: &Browser) -> Result<bool> {
        if self.inspect {
            return Ok(false);
        }
        let Some(name) = self.room.preview.lock().unwrap().take() else {
            return Ok(false);
        };
        let mut view = browser.guest_view(false);
        self.room.sync(&mut view);
        if !view.contexts.contains_key(&name) {
            return Ok(false);
        }
        let had_page = view
            .tabs()
            .iter()
            .any(|t| t.context == view.contexts[&name]);
        self.retire(&name);
        Box::pin(view.close_context(&name)).await?;
        Ok(had_page)
    }

    pub fn updates(&self) -> Option<Updates> {
        self.inspect
            .then(|| Updates(self.room.contexts.subscribe()))
    }

    pub fn can_close(&self, name: &str) -> bool {
        self.inspect
            && self
                .room
                .contexts
                .borrow()
                .get(name)
                .is_some_and(|c| c.shared)
    }

    pub fn publish(&self, browser: &Browser, name: &str, retain: bool) -> Result<()> {
        let id = &browser.contexts[name];
        let mut result = Ok(());
        self.room.contexts.send_if_modified(|contexts| {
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
        self.room.hub.changed.notify_one();
        result
    }

    pub fn retire(&self, name: &str) {
        self.room
            .contexts
            .send_if_modified(|contexts| contexts.remove(name).is_some());
        self.room.hub.changed.notify_one();
    }

    pub fn disconnect(&self, browser: &Browser, private: &mut HashSet<String>) {
        let open: HashSet<_> = browser.tabs().into_iter().map(|t| t.context).collect();
        self.room.contexts.send_if_modified(|contexts| {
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
        self.room.hub.changed.notify_one();
    }
}
