//! Network idleness is a property of a frame subtree. Keep only live
//! request identities and the last activity time per frame. Trimming
//! the request log, clearing it or receiving an oversized POST cannot
//! turn an unfinished transfer into a quiet network.
use super::{Page, State, Target};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use tokio::time::{Duration, Instant, sleep_until};

const QUIET: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Activity {
    sessions: HashMap<String, Session>,
}

#[derive(Default)]
struct Session {
    pending: HashMap<String, Transfer>,
    changed: HashMap<String, Instant>,
    overflow: bool,
}

struct Transfer {
    frame: String,
    loader: String,
    document: bool,
    // Retain the identity through redirects, even for a request that
    // should never hold up the document's network milestone.
    ignored: bool,
}

impl Activity {
    pub(super) fn remove(&mut self, sessions: &[String]) {
        self.sessions.retain(|sid, _| !sessions.contains(sid))
    }

    // A cross-process frame navigation may start and finish in two
    // different sessions. Move only the navigating document itself.
    pub(super) fn move_documents(&mut self, from: &str, to: &str, frame: &str) {
        let Some(old) = self.sessions.get_mut(from) else {
            return;
        };
        let moved = old
            .pending
            .extract_if(|_, t| t.document && t.frame == frame)
            .collect::<Vec<_>>();
        if !moved.is_empty() {
            self.sessions
                .entry(to.to_owned())
                .or_default()
                .pending
                .extend(moved);
        }
    }

    pub(super) fn record(&mut self, target: &Target, method: &str, p: &Value) {
        if !matches!(
            method,
            "Network.requestWillBeSent"
                | "Network.loadingFinished"
                | "Network.loadingFailed"
                | "Page.frameNavigated"
                | "Page.frameDetached"
        ) || !matches!(target.info.kind.as_str(), "page" | "iframe")
        {
            return;
        }
        let session = self.sessions.entry(target.session.clone()).or_default();
        let now = Instant::now();
        let request = p["requestId"].as_str().unwrap_or_default();
        match method {
            "Network.requestWillBeSent" => {
                if p["type"] == "WebSocket"
                    || p["request"]["url"]
                        .as_str()
                        .is_some_and(|url| url.starts_with("data:"))
                {
                    return;
                }
                // A redirect can reuse its native ID or link a distinct
                // request. Neither case creates an extra live transfer.
                let previous = p["redirectedFrom"].as_str().unwrap_or(request);
                let ignored = session.pending.remove(previous).is_some_and(|t| t.ignored)
                    || p["type"] == "EventSource"
                    || p["request"]["url"]
                        .as_str()
                        .is_some_and(|url| url.ends_with("/favicon.ico"));
                if session.pending.len() >= 8192 {
                    session.overflow = true;
                    return;
                }
                session.pending.insert(
                    request.into(),
                    Transfer {
                        frame: p["frameId"].as_str().unwrap_or(&target.native).into(),
                        loader: p["loaderId"].as_str().unwrap_or_default().into(),
                        document: p["type"] == "Document",
                        ignored,
                    },
                );
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                if let Some(transfer) = session.pending.remove(request)
                    && !transfer.ignored
                {
                    session.changed.insert(transfer.frame, now);
                }
            }
            _ => {
                let commit = method == "Page.frameNavigated";
                if !commit && p["reason"] == "swap" {
                    return;
                }
                let frame = if commit {
                    &p["frame"]["id"]
                } else {
                    &p["frameId"]
                };
                let Some(frame) = frame.as_str() else { return };
                let main = frame == target.native;
                let mut retired = HashSet::from([frame]);
                // The frame table still describes the outgoing document.
                // Each parent precedes any children it introduced.
                if !main {
                    for f in &target.frames {
                        if f.parent_id
                            .as_deref()
                            .is_some_and(|parent| retired.contains(parent))
                        {
                            retired.insert(&f.id);
                        }
                    }
                }
                session.pending.retain(|_, t| {
                    !main && !retired.contains(t.frame.as_str())
                        || commit && t.frame == frame && p["frame"]["loaderId"] == t.loader
                });
                session
                    .changed
                    .retain(|id, _| !main && !retired.contains(id.as_str()));
                if main {
                    session.overflow = false;
                }
                let owner = if commit {
                    frame
                } else {
                    target
                        .frames
                        .iter()
                        .find(|f| f.id == frame)
                        .and_then(|f| f.parent_id.as_deref())
                        .unwrap_or(&target.native)
                };
                session.changed.insert(owner.to_owned(), now);
            }
        }
        if session.changed.len() > 8192 {
            session.changed.clear();
            session.overflow = true;
        }
    }
}

impl State {
    // No timer runs for an unobserved document. Before a new request
    // can erase a completed quiet period, remember that milestone for
    // the affected frame and its ancestors. Sibling traffic must never
    // delay a wait on an already settled subtree.
    pub(in super::super) fn retain_idle(&mut self, session: &str, frame: Option<&str>) {
        let Some(t) = self.find(session) else { return };
        if t.storage_document || !matches!(t.info.kind.as_str(), "page" | "iframe") {
            return;
        }
        let mut top = t;
        while !top.parent.is_empty() {
            let Some(parent) = self.find(&top.parent) else {
                return;
            };
            top = parent;
        }
        if top.dialog.is_some() || top.load.opened.elapsed() < QUIET {
            return;
        }
        let id = frame.unwrap_or(&t.native);
        if id == top.native && top.load.idle {
            return;
        }
        let mut ids = vec![top.native.as_str()];
        let tree;
        if id != top.native {
            tree = self.frames_for(&top.session);
            let mut child = id;
            for f in tree.iter().rev() {
                if f.id == child && child != top.native {
                    ids.push(&f.id);
                    let Some(owner) = &f.parent_id else { break };
                    child = owner;
                }
            }
        }
        let mut reached = vec![];
        for id in ids {
            let child = (id != top.native).then_some(id);
            let Some((_, load)) = self.frame_load(&top.session, child) else {
                continue;
            };
            if !load.idle
                && load.opened.elapsed() >= QUIET
                && matches!(self.idle_deadline(&top.session,child,None), Ok(Some(at)) if at<=Instant::now())
            {
                reached.push((id.to_owned(), load.generation));
            }
        }
        for (id, generation) in reached {
            if let Some(load) = self
                .targets
                .iter_mut()
                .filter_map(|t| t.load_mut(&id))
                .find(|load| load.generation == generation)
            {
                load.idle = true;
                self.lifecycle_sequence = self.sequence;
            }
        }
    }

    // None means an active request. A timer only exists while somebody
    // is waiting, and every wake checks the document and all transfers
    // again before declaring the frame quiet.
    pub(in super::super) fn idle_deadline(
        &self,
        session: &str,
        frame: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Option<Instant>> {
        self.quiet_deadline(session, frame, loader, None)
    }

    fn quiet_deadline(
        &self,
        session: &str,
        frame: Option<&str>,
        loader: Option<&str>,
        fresh: Option<(Instant, Duration)>,
    ) -> Result<Option<Instant>> {
        let top = self
            .find(session)
            .context("tab closed during network wait")?;
        if top.dialog.is_some() {
            return Ok(Some(Instant::now()));
        }
        let (active, load) = self
            .frame_load(session, frame)
            .context("frame detached during network wait")?;
        ensure!(
            loader.is_none() || active == loader,
            "navigation was replaced"
        );
        if fresh.is_none() && load.idle {
            return Ok(Some(load.opened));
        }
        let mut frames = HashSet::new();
        if let Some(id) = frame {
            let tree = self.frames_for(session);
            frames.insert(id.to_owned());
            for child in tree {
                if child
                    .parent_id
                    .as_ref()
                    .is_some_and(|parent| frames.contains(parent))
                {
                    frames.insert(child.id);
                }
            }
        }
        let includes = |id: &str| frames.is_empty() || frames.contains(id);
        let mut last = None;
        for target in self.targets.iter().filter(|t| self.under(t, session)) {
            let Some(session) = self.traffic.activity.sessions.get(&target.session) else {
                continue;
            };
            ensure!(
                !session.overflow,
                "network activity exceeded the tracking limit"
            );
            if session
                .pending
                .values()
                .any(|t| !t.ignored && includes(&t.frame))
            {
                return Ok(None);
            }
            last = last.max(
                session
                    .changed
                    .iter()
                    .filter(|(id, _)| includes(id))
                    .map(|(_, &time)| time)
                    .max(),
            );
        }
        // document.write may reuse a loader and produce no network
        // requests. Its first quiet period starts at document creation.
        let (start, quiet) = fresh.unwrap_or((load.opened, QUIET));
        Ok(Some(
            last.unwrap_or(load.opened).max(load.opened).max(start) + quiet,
        ))
    }
}

impl Page<'_> {
    pub(in super::super) async fn wait_network_idle(&self, loader: Option<&str>) -> Result<()> {
        self.wait_quiet(loader, None).await
    }

    /// Wait for all current requests in this frame subtree to finish and
    /// for a new quiet interval of the given length, starting no earlier
    /// than this call. Unlike a lifecycle wait this also observes requests
    /// started after the initial page load.
    pub async fn wait_for_network_idle(&self, idle_time: Duration) -> Result<()> {
        ensure!(
            idle_time.as_millis() <= 9_007_199_254_740_991,
            "invalid network idle interval"
        );
        self.wait_quiet(None, Some((Instant::now(), idle_time)))
            .await
    }

    async fn wait_quiet(
        &self,
        loader: Option<&str>,
        fresh: Option<(Instant, Duration)>,
    ) -> Result<()> {
        loop {
            let deadline = self
                .browser
                .wire
                .wait(|s| {
                    s.quiet_deadline(&self.top, self.frame.as_deref(), loader, fresh)
                        .transpose()
                })
                .await??;
            if deadline <= Instant::now() {
                return Ok(());
            }
            tokio::select! {
                _=sleep_until(deadline)=>{},
                closed=self.browser.wire.wait(|s|s.frame_load(&self.top,self.frame.as_deref()).is_none().then_some(()))=>{
                    closed?;
                    anyhow::bail!("page or frame closed during network wait");
                }
            }
        }
    }
}

#[test]
fn request_lifetime_is_independent_of_history_and_followed_across_frame_swaps() {
    use serde_json::json;
    let mut s = State::default();
    s.event(
        json!({"method":"Target.attachedToTarget","params":{"sessionId":"a",
        "targetInfo":{"type":"page","targetId":"root"}}}),
    );
    for (method, params) in [
        (
            "Page.frameAttached",
            json!({"frameId":"child","parentFrameId":"root"}),
        ),
        (
            "Network.requestWillBeSent",
            json!({"requestId":"1","frameId":"root","type":"Fetch","loaderId":"old"}),
        ),
        (
            "Network.requestWillBeSent",
            json!({"requestId":"2","frameId":"child","type":"Document","loaderId":"child-loader"}),
        ),
    ] {
        s.event(json!({"method":method,"sessionId":"a","params":params}));
    }
    s.traffic.requests.clear();
    s.event(
        json!({"method":"Target.attachedToTarget","sessionId":"a","params":{"sessionId":"b",
        "targetInfo":{"type":"iframe","targetId":"child"}}}),
    );
    assert!(s.traffic.activity.sessions["a"].pending.contains_key("1"));
    assert!(!s.traffic.activity.sessions["a"].pending.contains_key("2"));
    assert!(s.traffic.activity.sessions["b"].pending.contains_key("2"));
    s.event(json!({"method":"Network.loadingFailed","sessionId":"b","params":{"requestId":"2"}}));
    assert!(s.traffic.activity.sessions["b"].pending.is_empty());
    s.event(
        json!({"method":"Network.requestWillBeSent","sessionId":"a","params":{
        "requestId":"3","frameId":"root","loaderId":"current","type":"Document"}}),
    );
    s.event(
        json!({"method":"Page.frameNavigated","sessionId":"a","params":{
        "frame":{"id":"root","loaderId":"current"}}}),
    );
    let root = &s.traffic.activity.sessions["a"];
    assert_eq!(root.pending.len(), 1);
    assert!(root.pending.contains_key("3"));
}
