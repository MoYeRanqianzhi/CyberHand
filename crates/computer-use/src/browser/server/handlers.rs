//! A page can interrupt a pending input attempt before dispatch. Keep
//! the native future parked while the owning channel handles the
//! obstruction, including any nested operations on the same page.
use super::{
    channel::{Channel, Scope},
    selector,
};
use crate::browser::{
    Browser,
    actions::{duration, text},
    callbacks::LocatorChecks,
};
use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, oneshot},
    time::{sleep, timeout},
};

#[derive(Default)]
pub(super) struct Store {
    pub ready: Arc<Notify>,
    pages: HashMap<String, Arc<Handlers>>,
    next: u32,
}

pub(super) struct Handlers {
    ready: Arc<Notify>,
    entries: Mutex<BTreeMap<u32, Entry>>,
    // Nested operations must proceed without waiting on their parent.
    checking: tokio::sync::Mutex<()>,
}

struct Entry {
    query: Arc<Value>,
    bytes: usize,
    no_wait: bool,
    pending: Option<Trigger>,
}
struct Trigger {
    sent: bool,
    resume: oneshot::Sender<()>,
}

impl Channel {
    pub(super) fn locator_handler(
        &mut self,
        scope: &Scope,
        method: &str,
        p: &Value,
    ) -> Result<Value> {
        if method == "registerLocatorHandler" {
            let context = self.context(&scope.context)?;
            let mut query =
                json!({"action":"visible","tab":scope.tab,"_script":self.run.to_string()});
            selector::apply(&mut query, text(p, "selector")?, false)?;
            selector::attach(&self.objects[&context].data, &mut query)?;
            let uid = self
                .handlers
                .register(&scope.tab, query, p["noWaitAfter"] == true)?;
            return Ok(json!({"uid":uid}));
        }
        let uid = p["uid"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("invalid locator handler")?;
        self.handlers.resolve(
            &scope.tab,
            uid,
            method == "unregisterLocatorHandler" || p["remove"] == true,
        );
        Ok(Value::Null)
    }

    pub(super) fn locator_events(&mut self) {
        // Several actions may reach a checkpoint on different pages
        // before one notification is consumed. Drain all ready entries.
        let mut events = vec![];
        for (tab, group) in &self.handlers.pages {
            for (uid, e) in group.entries.lock().unwrap().iter_mut() {
                if let Some(t) = &mut e.pending
                    && !t.sent
                {
                    t.sent = true;
                    events.push((tab.clone(), *uid));
                }
            }
        }
        for (tab, uid) in events {
            if let Ok(page) = self.page(&tab) {
                self.emit(&page, "locatorHandlerTriggered", json!({"uid":uid}));
            }
        }
    }
}

impl Store {
    fn register(&mut self, tab: &str, query: Value, no_wait: bool) -> Result<u32> {
        let bytes = query.to_string().len();
        let mut size = bytes;
        let mut count = 0;
        for group in self.pages.values() {
            let entries = group.entries.lock().unwrap();
            size += entries.values().map(|e| e.bytes).sum::<usize>();
            count += entries.len();
        }
        ensure!(
            count < 512 && size <= 16 << 20,
            "too many locator handlers or retained selectors"
        );
        self.next = self
            .next
            .checked_add(1)
            .context("locator handler identifier exhausted")?;
        let group = self.pages.entry(tab.to_owned()).or_insert_with(|| {
            Arc::new(Handlers {
                ready: self.ready.clone(),
                entries: Default::default(),
                checking: Default::default(),
            })
        });
        group.entries.lock().unwrap().insert(
            self.next,
            Entry {
                query: Arc::new(query),
                bytes,
                no_wait,
                pending: None,
            },
        );
        Ok(self.next)
    }

    fn resolve(&mut self, tab: &str, uid: u32, remove: bool) {
        let Some(group) = self.pages.get(tab) else {
            return;
        };
        let mut entries = group.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(&uid) else {
            return;
        };
        if let Some(t) = entry.pending.take() {
            let _ = t.resume.send(());
        }
        if remove {
            entries.remove(&uid);
        }
        if entries.is_empty() {
            drop(entries);
            self.pages.remove(tab);
        }
    }

    pub(super) fn forget(&mut self, tab: &str) {
        // Dropping a pending sender wakes the action immediately on
        // close, revocation or reuse of the enclosing context.
        if let Some(group) = self.pages.remove(tab) {
            group.entries.lock().unwrap().clear();
        }
    }

    pub(super) fn for_page(&self, tab: &str) -> Option<Arc<Handlers>> {
        self.pages.get(tab).cloned()
    }

    pub(super) fn monitor(
        &self,
        browser: &mut Browser,
        tab: &str,
        options: &Value,
    ) -> Option<Monitor> {
        let handlers = self.for_page(tab)?;
        if options["force"] == true
            || options.get("target").is_none()
            || !matches!(
                options["action"].as_str()?,
                "click"
                    | "dblclick"
                    | "hover"
                    | "tap"
                    | "drag"
                    | "check"
                    | "uncheck"
                    | "fill"
                    | "press"
                    | "type"
                    | "select"
                    | "select-text"
                    | "scroll"
                    | "drop"
                    | "upload"
                    | "wait-for"
                    | "screenshot"
            )
        {
            return None;
        }
        let retry = Arc::new(LocatorChecks::default());
        browser.locator_checks = Some(retry.clone());
        Some(Monitor {
            handlers,
            retry,
            probe: browser.view(),
            limit: duration(options),
        })
    }
}

impl Handlers {
    pub(super) async fn check(&self, browser: &Browser) -> Result<()> {
        let Ok(_checking) = self.checking.try_lock() else {
            return Ok(());
        };
        let current = {
            let entries = self.entries.lock().unwrap();
            // A timeout only cancels the waiting action. The client's
            // callback may still be running and must not re-enter itself.
            if entries.values().any(|e| e.pending.is_some()) {
                return Ok(());
            }
            entries
                .iter()
                .map(|(&uid, e)| (uid, e.query.clone(), e.no_wait))
                .collect::<Vec<_>>()
        };
        let mut probe = browser.view();
        for (uid, query, no_wait) in current {
            if !self.entries.lock().unwrap().contains_key(&uid) {
                continue;
            }
            if Box::pin(probe.execute((*query).clone())).await?["result"] != true {
                continue;
            }
            let (resume, wait) = oneshot::channel();
            {
                let mut entries = self.entries.lock().unwrap();
                let Some(entry) = entries.get_mut(&uid) else {
                    continue;
                };
                entry.pending = Some(Trigger {
                    sent: false,
                    resume,
                });
            }
            self.ready.notify_one();
            wait.await
                .context("page closed while running locator handler")?;
            // The callback may have removed itself or navigated. Reuse
            // the selector, never an element from the previous document.
            if !no_wait {
                while Box::pin(probe.execute((*query).clone())).await?["result"] == true {
                    sleep(Duration::from_millis(50)).await;
                }
            }
        }
        Ok(())
    }
}

pub(super) struct Monitor {
    handlers: Arc<Handlers>,
    retry: Arc<LocatorChecks>,
    probe: Browser,
    limit: Duration,
}

impl Monitor {
    pub(super) async fn run(self, mut work: BoxFuture<'static, Result<Value>>) -> Result<Value> {
        // Native checks only occur between safe attempts. In particular
        // the same mouse press cannot be replayed after a callback.
        timeout(self.limit, async {
            self.handlers.check(&self.probe).await?;
            loop {
                tokio::select! {
                    result=&mut work=>return result,
                    _=self.retry.requested.notified()=>{
                        self.handlers.check(&self.probe).await?;
                        self.retry.resume.notify_one();
                    }
                }
            }
        })
        .await
        .context("action timed out while checking locator handlers")?
    }
}
