//! A bounded event stream per browser. Subscribers supply their own
//! cursors, so waiting for a response never consumes a sibling's popup.
//! A stale cursor fails explicitly instead of reporting a partial history.
use super::{
    Browser, Page, Tab,
    actions::{duration, text},
    events::State,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use tokio::time::timeout;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserEvent {
    pub cursor: u64,
    pub tab: String,
    pub event: String,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventBatch {
    pub cursor: u64,
    pub events: Vec<BrowserEvent>,
    pub more: bool,
}

struct Record {
    context: String,
    entry: BrowserEvent,
    bytes: usize,
}
#[derive(Default)]
pub(super) struct Journal {
    rows: VecDeque<Record>,
    next: u64,
    page_change: u64,
    // Registrations own the queues. A stopped run or disposed context
    // drops the last strong reference without a reader task or timer.
    recordings: Vec<(String, std::sync::Weak<super::record::Feed>)>,
    floor: u64,
    bytes: usize,
}

impl Journal {
    // A remote connection consumes one ordered stream across its own
    // contexts. Filter by the context recorded at event time, including
    // for tabs that closed before the subscriber woke up.
    pub(super) fn channel_events(
        &self,
        after: u64,
        contexts: &std::collections::BTreeMap<String, String>,
    ) -> Result<EventBatch> {
        ensure!(
            after >= self.floor && after <= self.next,
            "browser client fell behind the event stream"
        );
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut cursor = after;
        for row in self
            .rows
            .range(self.rows.partition_point(|r| r.entry.cursor <= after)..)
        {
            if contexts.values().any(|id| id == &row.context) {
                if events.len() >= 128 || bytes + row.bytes > 1 << 20 {
                    return Ok(EventBatch {
                        cursor,
                        events,
                        more: true,
                    });
                }
                bytes += row.bytes;
                events.push(row.entry.clone());
            }
            cursor = row.entry.cursor;
        }
        Ok(EventBatch {
            cursor: self.next,
            events,
            more: false,
        })
    }
    pub(super) fn advanced(&self, cursor: u64) -> bool {
        self.next > cursor
    }

    pub fn record_context(&mut self, context: &str, feed: &std::sync::Arc<super::record::Feed>) {
        self.recordings.retain(|(_, q)| q.strong_count() != 0);
        self.recordings
            .push((context.into(), std::sync::Arc::downgrade(feed)));
    }

    pub fn push(&mut self, tab: &Tab, event: &str, mut data: Value) {
        // Project only public replay fields while the originating page
        // still exists. Never queue response bodies or dialog contents.
        if !self.recordings.is_empty()
            && tab.kind == "page"
            && matches!(
                event,
                "framenavigated" | "close" | "popup" | "download" | "dialog"
            )
        {
            self.recordings.retain(|(context, queue)| {
                let Some(feed) = queue.upgrade() else {
                    return false;
                };
                if *context == tab.context {
                    feed.page_event(&tab.id, event, &data);
                }
                true
            });
        }
        // A context can observe a worker's last console or network
        // event after it has left the live list. Retain its origin so
        // event readers do not infer a page from the current selection.
        if tab.kind == "service_worker" && data["workerId"] == tab.id {
            data["workerUrl"] = json!(tab.url);
        }
        let mut bytes = data.to_string().len();
        if bytes > 256 << 10 {
            // Large response and console bodies remain available through
            // their own APIs. Keep the event identity even when truncated.
            data = json!({"index":data["index"],"truncated":true,"status":data["status"],"workerId":data["workerId"]});
            bytes = data.to_string().len();
        }
        self.next += 1;
        if matches!(event, "page" | "close")
            || event == "framenavigated" && data["parentId"].is_null()
        {
            self.page_change = self.next;
        }
        self.bytes += bytes;
        self.rows.push_back(Record {
            entry: BrowserEvent {
                cursor: self.next,
                tab: tab.id.clone(),
                event: event.into(),
                data,
            },
            context: tab.context.clone(),
            bytes,
        });
        while self.rows.len() > 2048 || self.bytes > 4 << 20 {
            let old = self.rows.pop_front().unwrap();
            self.floor = old.entry.cursor;
            self.bytes -= old.bytes;
        }
    }
    // The synchronous page list in a script must also follow windows
    // created by page code, even when there is no event subscription.
    // Read the cursor and the authorized tabs under one state lock. A
    // command with no page change pays only for the cursor, and a burst
    // of navigations needs just the final URL of each surviving page.
    pub(super) fn script_pages(
        &self,
        since: u64,
        response: &mut Value,
        contexts: &std::collections::BTreeMap<String, String>,
        tabs: impl FnOnce() -> Vec<Tab>,
    ) {
        response["eventCursor"] = json!(self.next);
        if self.page_change > since {
            response["pageList"] = json!({"tabs": tabs(), "contexts": contexts});
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.rows.retain(|r| {
            if r.entry.tab == id {
                self.bytes -= r.bytes;
                false
            } else {
                true
            }
        })
    }
}

impl State {
    fn announce_page(&mut self, session: &str) {
        let Some(t) = self.targets.iter_mut().find(|t| t.session == session) else {
            return;
        };
        if t.announced
            || t.storage_document
            || t.info.kind != "page"
            || matches!(t.info.url.as_str(), "" | ":")
        {
            return;
        }
        t.announced = true;
        let info = t.info.clone();
        self.journal.push(&info, "page", json!(info));
        if let Some(opener) = self
            .targets
            .iter()
            .find(|x| Some(&x.info.id) == info.opener.as_ref())
        {
            self.journal.push(&opener.info, "popup", json!(info));
        }
    }

    pub fn target_closed(&mut self, session: &str) {
        let Some(t) = self
            .targets
            .iter()
            .find(|t| t.session == session && !t.storage_document)
        else {
            return;
        };
        if t.info.kind == "page" {
            // Last event remains addressable for waitForEvent('close').
            // Once authority is revoked earlier page data cannot be read.
            self.journal.forget(&t.info.id);
            self.journal.push(&t.info, "close", Value::Null);
        } else if t.info.kind.contains("worker") {
            let page = self.page_owner(session);
            let owner = self
                .targets
                .iter()
                .find(|x| Some(&x.info.id) == page.as_ref())
                .unwrap_or(t);
            self.journal
                .push(&owner.info, "workerclosed", json!(t.info));
        }
    }

    pub fn observe(&mut self, session: &str, method: &str, p: &Value) {
        if method == "Target.attachedToTarget" {
            let Some(t) = self.targets.iter().find(|t| t.session == p["sessionId"]) else {
                return;
            };
            match t.info.kind.as_str() {
                "page" => {
                    if self.engine != super::Engine::Firefox {
                        self.announce_page(p["sessionId"].as_str().unwrap());
                    }
                }
                "worker" | "service_worker" | "shared_worker" => {
                    let page = self.page_owner(&t.session);
                    let owner = self
                        .targets
                        .iter()
                        .find(|x| Some(&x.info.id) == page.as_ref())
                        .unwrap_or(t);
                    self.journal.push(
                        &owner.info,
                        if t.info.kind == "service_worker" {
                            "serviceworker"
                        } else {
                            "worker"
                        },
                        json!(t.info),
                    );
                }
                _ => {}
            }
            return;
        }
        // First navigation commits before load. Waiting for load here
        // would prevent an opener from answering a dialog or a route.
        // Firefox has a separate signal that distinguishes the initial
        // empty document from an intentional blank-page navigation.
        if self.engine == super::Engine::Firefox {
            if method == "Page.ready" {
                self.announce_page(session)
            }
        } else if method == "Page.frameNavigated" && p["frame"]["parentId"].is_null() {
            self.announce_page(session);
        } else if method == "Target.targetInfoChanged"
            && let Some(sid) = self
                .targets
                .iter()
                .find(|t| !t.announced && t.native == p["targetInfo"]["targetId"])
                .map(|t| t.session.clone())
        {
            self.announce_page(&sid);
        }
        let Some(mut target) = self.targets.iter().find(|t| t.session == session) else {
            return;
        };
        if target.storage_document {
            return;
        }
        let worker = target
            .info
            .kind
            .contains("worker")
            .then(|| target.info.id.clone());
        while target.info.kind != "page" && !target.parent.is_empty() {
            let Some(parent) = self.targets.iter().find(|x| x.session == target.parent) else {
                return;
            };
            target = parent;
        }
        let owner = &target.info;
        for (name, mut value) in self.traffic.notices(session, self.sequence, method, p) {
            if let Some(id) = &worker {
                value["workerId"] = json!(id);
            }
            // A failed provisional document does not replace the live
            // frame. Forward its error separately, keeping the current
            // URL, name, handles and lifecycle intact. A protocol
            // redirect can deliberately cancel the old transfer.
            if name == "requestfailed"
                && value["resourceType"] == "Document"
                && let Some(id) = value["frameId"].as_str()
                && let Some(frame) = self
                    .frames_for(&target.session)
                    .into_iter()
                    .find(|f| f.id == id)
                && (value["loaderId"].is_null()
                    || frame.loader_id.as_deref() != value["loaderId"].as_str())
                && !(self.engine.inspector()
                    && self.history.iter().rev().any(|(_, e)| {
                        e["sessionId"] == target.session
                            && e["method"] == "Page.navigationRedirect"
                            && e["params"]["loaderId"] == value["loaderId"]
                    }))
            {
                self.journal.push(owner,"navigationfailed",json!({
                    "id":id,"main":frame.parent_id.is_none(),"url":frame.url,"name":frame.name,"error":value["failure"]
                }));
            }
            self.journal.push(owner, name, value);
        }
        let (name, data) = match method {
            "Page.javascriptDialogOpening" => ("dialog", target.dialog.clone().unwrap_or_default()),
            "Page.fileChooserOpened" => (
                "filechooser",
                json!({"multiple":p["mode"]=="selectMultiple","frameId":p["frameId"],"chooserId":self.sequence}),
            ),
            // Juggler also reports the initial top frame here. It is
            // already represented by the page's original main frame.
            "Page.frameAttached" if p["parentFrameId"].is_string() => ("frameattached", p.clone()),
            "Page.frameDetached" if p["reason"] != "swap" => ("framedetached", p.clone()),
            "Page.frameNavigated" => ("framenavigated", p["frame"].clone()),
            "Page.navigatedWithinDocument" => {
                // Same-document updates also occur in child frames.
                // Preserve their ancestry so navigation observers never
                // treat an iframe's history as a change to the page URL.
                let mut data =
                    json!({"id":p["frameId"],"url":p["url"],"name":"","sameDocument":true});
                if let Some(frame) = self
                    .frames_for(&target.session)
                    .into_iter()
                    .find(|frame| p["frameId"] == frame.id)
                {
                    data["name"] = json!(frame.name);
                    if let Some(parent) = frame.parent_id {
                        data["parentId"] = json!(parent);
                    }
                }
                ("framenavigated", data)
            }
            "Inspector.targetCrashed" => ("crash", Value::Null),
            "Page.domContentEventFired" if session == target.session => {
                ("domcontentloaded", Value::Null)
            }
            "Page.loadEventFired" if session == target.session => ("load", Value::Null),
            _ => return,
        };
        self.journal.push(owner, name, data)
    }

    fn batch(&self, browser: &Browser, tab: &str, query: &Query<'_>) -> Result<EventBatch> {
        let current = self.targets.iter().find(|t| {
            t.info.id == tab
                && !t.storage_document
                && browser.visible_context(self, &t.info.context)
        });
        self.journal
            .batch(tab, query, current.map(|t| &t.info), |context| {
                browser.visible_context(self, context)
            })
    }
}

impl Journal {
    // URL waits share the same bounded journal as script and SDK
    // subscribers. Inspect only events newer than this waiter's cursor.
    pub(super) fn check_navigation(&self, after: &mut u64, tab: &str, frame: &str) -> Result<()> {
        for row in self
            .rows
            .iter()
            .rev()
            .take_while(|r| r.entry.cursor > *after)
        {
            let e = &row.entry;
            if e.event == "navigationfailed" && e.tab == tab && e.data["id"] == frame {
                anyhow::bail!(
                    "navigation failed: {}",
                    e.data["error"].as_str().unwrap_or("request aborted")
                );
            }
        }
        *after = self.next;
        Ok(())
    }

    pub(super) fn cursor(&self) -> u64 {
        self.next
    }

    // Native targets may be visible to several controllers. A connected
    // Playwright peer already receives events from a single grant. Both
    // use identical cursor, byte and context filtering semantics.
    pub(super) fn batch(
        &self,
        tab: &str,
        query: &Query<'_>,
        current: Option<&Tab>,
        visible: impl Fn(&str) -> bool,
    ) -> Result<EventBatch> {
        let log = self;
        ensure!(
            query.after >= log.floor && query.after <= log.next,
            "expired event cursor. Read a new cursor before repeating the action"
        );
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut cursor = query.after;
        let mut more = false;
        let mut closed = false;
        let offset = log.rows.partition_point(|r| r.entry.cursor <= query.after);
        for row in log.rows.range(offset..) {
            let e = &row.entry;
            if !visible(&row.context) {
                cursor = e.cursor;
                continue;
            }
            if e.tab == tab && e.event == "close" {
                closed = true
            }
            // Context cursors cover multiple pages. A closing tab does
            // not close its context and an exception keeps its page.
            let name = match (query.context.is_some(), e.event.as_str()) {
                (true, "close") => "pageclose",
                (true, "load") => "pageload",
                (true, "pageerror") => "weberror",
                (_, name) => name,
            };
            if query.context.as_ref().map_or_else(
                || {
                    // A page sees console messages from service workers
                    // in its script directory. Only the original worker
                    // row is stored, so context listeners see it once.
                    e.tab == tab
                        || (name == "console"
                            && current.is_some_and(|page| {
                                page.context == row.context
                                    && e.data["workerUrl"]
                                        .as_str()
                                        .and_then(|script| {
                                            url::Url::parse(script).ok()?.join(".").ok()
                                        })
                                        .is_some_and(|scope| page.url.starts_with(scope.as_str()))
                            }))
                },
                |id| *id == row.context,
            ) && query.accepts(name)
            {
                if events.len() >= query.limit || bytes + row.bytes > 1 << 20 {
                    more = true;
                    break;
                }
                bytes += row.bytes;
                let mut event = e.clone();
                if name != event.event {
                    event.event = name.to_owned()
                }
                events.push(event);
            }
            cursor = e.cursor;
        }
        ensure!(
            query.context.is_some() || current.is_some() || closed && !events.is_empty(),
            "browser tab closed or authorization revoked"
        );
        Ok(EventBatch {
            cursor: if more { cursor } else { log.next },
            events,
            more,
        })
    }
}

pub(super) struct Query<'a> {
    pub after: u64,
    pub event: Option<&'a str>,
    // One script wait observes its match and termination on a single
    // cursor. An extra concurrent read could deliver a later close first.
    pub terminal: bool,
    pub limit: usize,
    pub context: Option<String>,
}

impl Query<'_> {
    fn accepts(&self, name: &str) -> bool {
        self.event.is_none_or(|filter| filter == name)
            || self.terminal && self.event == Some("framenavigated") && name == "navigationfailed"
            || self.terminal
                && matches!(
                    name,
                    "close"
                        | "crash"
                        | "framedetached"
                        | "workerclosed"
                        | "socketclosed"
                        | "socketerror"
                )
    }
}

impl Browser {
    /// Record the current position before triggering an operation.
    pub fn event_cursor(&self) -> u64 {
        self.wire.state(|s| s.journal.next)
    }

    async fn events_since(
        &self,
        tab: &str,
        query: Query<'_>,
        wait: Duration,
    ) -> Result<EventBatch> {
        if !wait.is_zero() {
            let ready = self.wire.wait(|s| {
                if s.journal.next == query.after && s.targets.iter().any(|t| t.info.id == tab) {
                    return None;
                }
                let batch = s.batch(self, tab, &query);
                if batch.as_ref().is_ok_and(|b| b.events.is_empty()) {
                    None
                } else {
                    Some(batch)
                }
            });
            if let Ok(answer) = timeout(wait, ready).await {
                return answer?;
            }
        }
        self.wire.state(|s| s.batch(self, tab, &query))
    }

    pub(super) async fn event_command(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let context = (p["contextWide"] == true)
            .then(|| self.setting_context(tab, p))
            .transpose()?;
        if action == "event-cursor" {
            if context.is_none() {
                let page = self.page(Some(tab))?;
                if p["_webmcp"] == true && !self.engine().inspector() {
                    Box::pin(page.enable_webmcp()).await?;
                }
            }
            return Ok(json!(self.event_cursor()));
        }
        let one = action == "wait-for-event";
        let after = p
            .get("after")
            .map(|v| v.as_u64().context("expected a numeric event cursor"))
            .transpose()?
            .unwrap_or_else(|| self.event_cursor());
        let event = if one {
            Some(text(p, "event")?)
        } else {
            p["event"].as_str()
        };
        let query = Query {
            after,
            event,
            terminal: !one && p["_terminal"] == true,
            context,
            limit: if one {
                1
            } else {
                p["limit"].as_u64().unwrap_or(100).clamp(1, 512) as usize
            },
        };
        let wait = if one {
            duration(p)
        } else {
            Duration::from_millis(p["waitMs"].as_u64().unwrap_or(0).min(300_000))
        };
        let mut batch = self.events_since(tab, query, wait).await?;
        if p["_console"] == true {
            let run = super::callbacks::run_id(p)?;
            self.wire.state(|s| {
                for row in batch.events.iter_mut().filter(|row| row.event == "console") {
                    if let Some(args) = s.console_handles(run, &row.data) {
                        row.data["handles"] = Value::Array(args)
                    }
                }
            });
        }
        if one {
            Ok(json!(
                batch.events.first().context("browser event timed out")?
            ))
        } else {
            Ok(json!(batch))
        }
    }
}

impl Page<'_> {
    /// Wait for the first matching event strictly after a recorded cursor.
    /// Registering before a click also captures immediate synchronous events.
    pub async fn wait_for_event(
        &self,
        after: u64,
        event: &str,
        wait: Duration,
    ) -> Result<BrowserEvent> {
        let batch = self
            .browser
            .events_since(
                &self.id,
                Query {
                    after,
                    event: Some(event),
                    terminal: false,
                    limit: 1,
                    context: None,
                },
                wait,
            )
            .await?;
        batch
            .events
            .into_iter()
            .next()
            .context("browser event timed out")
    }
}
