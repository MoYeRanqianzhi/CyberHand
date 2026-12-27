//! A user CDP session has a separate browser attachment. Page domains
//! enabled there cannot disable the instrumentation used by ordinary
//! locators, tracing or coverage. Only the Rust host sees native sessions.
use super::{
    Browser, Page,
    actions::text,
    events::{Effect, State},
    wire::Wire,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};
use uuid::Uuid;
mod trace;
pub use trace::{ChromiumTrace, ChromiumTracingOptions};

const CLOSED: &str = "Target page, context or browser has been closed";

/// A single notification from an independent Chromium protocol client.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}

/// A trusted, in-process Chromium client. Commands are raw CDP and can
/// exercise the browser's full authority. Never accept methods or arguments
/// from an untrusted caller. Dropping this object detaches only its client.
pub struct CdpSession<'a> {
    wire: &'a Wire,
    id: Option<Uuid>,
}

struct Channel {
    root: String,
    session: String,
    target: Option<String>,
    // None is reserved for the native, borrowed Rust API. Script
    // sessions must match the current run even if their UUID is known.
    owner: Option<Uuid>,
    // The script cannot address this trusted channel with a raw send.
    // Its only operations are start and stop on the owning browser.
    trace: Option<trace::ScriptTrace>,
    closed: bool,
    events: VecDeque<(usize, CdpEvent)>,
    bytes: usize,
    lost: bool,
    visible: HashSet<String>,
}

impl Channel {
    fn cleanup(self) -> Effect {
        (
            String::new(),
            "Target.detachFromTarget",
            json!({"sessionId":self.root}),
        )
    }

    fn push(&mut self, data: &mut Value) {
        let bytes = data.to_string().len();
        // Overflow is explicit. Bound both event count and retained
        // payloads, including when the script has no event listeners.
        if bytes > 2 << 20 || self.closed {
            self.lost |= !self.closed;
            return;
        }
        while self.events.len() >= 512 || self.bytes + bytes > 2 << 20 {
            self.bytes -= self.events.pop_front().unwrap().0;
            self.lost = true;
        }
        self.bytes += bytes;
        self.events.push_back((
            bytes,
            CdpEvent {
                method: data["method"].as_str().unwrap_or_default().to_owned(),
                params: data["params"].take(),
            },
        ));
    }
}

#[derive(Default)]
pub(super) struct Sessions {
    channels: HashMap<Uuid, Channel>,
    outputs: HashMap<Uuid, trace::Output>,
}

impl Sessions {
    fn live(&self, id: Uuid, owner: Option<Uuid>) -> Result<&Channel> {
        self.channels
            .get(&id)
            .filter(|c| !c.closed && c.owner == owner)
            .context(CLOSED)
    }

    pub(super) fn release(&mut self, run: Option<Uuid>) -> Vec<Effect> {
        self.outputs
            .retain(|_, output| run.is_some_and(|owner| output.run != owner));
        self.channels
            .extract_if(|_, c| {
                let owner = c.owner.or_else(|| c.trace.as_ref().map(|t| t.run));
                owner.is_some() && (run.is_none() || owner == run)
            })
            .map(|(_, c)| c.cleanup())
            .collect()
    }
}

impl State {
    // Route a nested client before the main attachment machinery. Even
    // an early event received before the attach reply belongs exclusively
    // to the child connection and must not create a second page.
    pub(super) fn session_event(&mut self, data: &mut Value) -> bool {
        let sid = data["sessionId"].as_str().unwrap_or_default();
        let method = data["method"].as_str().unwrap_or_default();
        let params = &data["params"];
        let info = &params["targetInfo"];
        if sid.is_empty() {
            if method == "Target.attachedToTarget" && info["type"] == "browser" {
                return true;
            }
            if method == "Target.detachedFromTarget" {
                for c in self.sessions.channels.values_mut() {
                    if params["sessionId"] == c.root {
                        c.closed = true;
                        return true;
                    }
                }
            }
            return false;
        }
        let Some(c) = self
            .sessions
            .channels
            .values_mut()
            .find(|c| c.root == sid || c.session == sid)
        else {
            // Detach can race a child attachment or a last notification
            // from that child. A native parent must already be registered
            // before its events can contribute to the automation tree.
            return self.cdp_default.is_some() && self.find(sid).is_none();
        };
        if let Some(target) = c.target.as_deref()
            && sid == c.root
        {
            if method == "Target.attachedToTarget"
                && info["targetId"] == target
                && let Some(child) = params["sessionId"].as_str()
            {
                c.session = child.to_owned();
            } else if method == "Target.detachedFromTarget" && params["sessionId"] == c.session {
                c.closed = true;
            }
            return true;
        }
        // Protocol discovery has no native per-context filter. A script
        // sees notifications only for the default profile and contexts
        // allocated by this connection, including at initial discovery.
        if c.owner.is_some() && method.starts_with("Target.") {
            if let Some(native) = info["targetId"].as_str() {
                let context = info["browserContextId"].as_str().unwrap_or_default();
                if self.cdp_default.as_deref() != Some(context)
                    && !self.cdp_contexts.contains(context)
                {
                    return true;
                }
                if c.visible.len() >= 4096 && !c.visible.contains(native) {
                    c.lost = true;
                    return true;
                }
                c.visible.insert(native.to_owned());
            } else if let Some(native) = params["targetId"].as_str() {
                if !c.visible.contains(native) {
                    return true;
                }
                if method == "Target.targetDestroyed" {
                    c.visible.remove(native);
                }
            }
        }
        c.push(data);
        true
    }
}

impl<'a> CdpSession<'a> {
    async fn open(
        browser: &'a Browser,
        target: Option<String>,
        owner: Option<Uuid>,
    ) -> Result<Self> {
        ensure!(
            !browser.inspector() && browser.extension.is_none(),
            "CDP sessions require a native Chromium connection"
        );
        let wire = &browser.wire;
        ensure!(
            wire.state(|s| s.sessions.channels.len() < 32),
            "too many live CDP sessions"
        );
        // Using a private parent separates explicit attachments from
        // Target.setAutoAttach, whose notifications can race the reply.
        let reply = wire
            .call("", "Target.attachToBrowserTarget", json!({}))
            .await?;
        let root = text(&reply, "sessionId")?.to_owned();
        let id = Uuid::new_v4();
        let channel = Channel {
            root: root.clone(),
            session: root.clone(),
            target: target.clone(),
            owner,
            trace: None,
            closed: false,
            events: VecDeque::new(),
            bytes: 0,
            lost: false,
            visible: HashSet::new(),
        };
        let registered = wire.state(|s| {
            if s.sessions.channels.len() >= 32 {
                return false;
            }
            s.sessions.channels.insert(id, channel);
            true
        });
        if !registered {
            wire.release("", "Target.detachFromTarget", json!({"sessionId":root}));
            bail!("too many live CDP sessions")
        }
        let result = Self { wire, id: Some(id) };
        if let Some(target) = target {
            let reply = wire
                .call(
                    &root,
                    "Target.attachToTarget",
                    json!({"targetId":target,"flatten":true}),
                )
                .await?;
            let session = text(&reply, "sessionId")?.to_owned();
            wire.state(|s| -> Result<()> {
                let c = s.sessions.channels.get_mut(&id).context(CLOSED)?;
                ensure!(!c.closed, CLOSED);
                c.session = session;
                Ok(())
            })?;
        }
        Ok(result)
    }

    /// Send a method with its JSON argument object. Method errors and
    /// closed targets reject pending commands without replaying them.
    pub async fn send(&self, method: &str, params: Value) -> Result<Value> {
        call(self.wire, self.id.context(CLOSED)?, None, method, params).await
    }

    /// Await the next notification. Returns None when the target closes.
    pub async fn next_event(&mut self) -> Result<Option<CdpEvent>> {
        let id = self.id.context(CLOSED)?;
        self.wire
            .wait(|s| {
                s.sessions
                    .channels
                    .get(&id)
                    .is_none_or(|c| c.closed || c.lost || !c.events.is_empty())
                    .then_some(())
            })
            .await?;
        self.wire.state(|s| {
            let c = s.sessions.channels.get_mut(&id).context(CLOSED)?;
            ensure!(!std::mem::take(&mut c.lost), "CDP event queue overflow");
            Ok(c.events.pop_front().map(|(bytes, event)| {
                c.bytes -= bytes;
                event
            }))
        })
    }

    /// Detach the independent client and await Chromium's acknowledgment.
    pub async fn detach(mut self) -> Result<()> {
        detach(self.wire, self.id.take().context(CLOSED)?, None).await
    }
}

impl Drop for CdpSession<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take()
            && let Some(c) = self.wire.state(|s| s.sessions.channels.remove(&id))
        {
            self.wire.release_all(vec![c.cleanup()]);
        }
    }
}

async fn detach(wire: &Wire, id: Uuid, owner: Option<Uuid>) -> Result<()> {
    let (root, closed) = wire
        .state(|s| {
            s.sessions
                .channels
                .get(&id)
                .filter(|c| c.owner == owner)
                .map(|c| (c.root.clone(), c.closed))
        })
        .context(CLOSED)?;
    let mut guard = CdpSession { wire, id: Some(id) };
    ensure!(!closed, CLOSED);
    wire.call("", "Target.detachFromTarget", json!({"sessionId":root}))
        .await?;
    wire.state(|s| s.sessions.channels.remove(&id));
    guard.id.take();
    Ok(())
}

async fn call(
    wire: &Wire,
    id: Uuid,
    owner: Option<Uuid>,
    method: &str,
    params: Value,
) -> Result<Value> {
    ensure!(params.is_object(), "expected CDP parameters");
    let session = wire.state(|s| s.sessions.live(id, owner).map(|c| c.session.clone()))?;
    tokio::select! {
        biased;
        _=wire.wait(|s|s.sessions.live(id,owner).is_err().then_some(()))=>bail!(CLOSED),
        reply=wire.protocol_call(&session,method,params)=>reply
    }
}

impl Page<'_> {
    fn cdp_target(&self, frame: Option<&str>) -> Result<String> {
        self.browser.wire.state(|s|{
            let page=s.find(&self.session).context(CLOSED)?;
            match frame{
                None=>Ok(page.native.clone()),
                Some(id) if id==page.native=>Ok(id.to_owned()),
                Some(id)=>s.targets.iter().find(|t|t.info.kind=="iframe" && t.native==id && s.under(t,&self.top))
                    .map(|t|t.native.clone()).context("This frame does not have a separate CDP session, it is a part of the parent frame's session")
            }
        })
    }

    /// Open an independent session on this page or out-of-process frame.
    pub async fn new_cdp_session(&self) -> Result<CdpSession<'_>> {
        CdpSession::open(
            self.browser,
            Some(self.cdp_target(self.frame.as_deref())?),
            None,
        )
        .await
    }
}

impl Browser {
    /// Open a browser-wide protocol client independently of page domains.
    pub async fn new_browser_cdp_session(&self) -> Result<CdpSession<'_>> {
        CdpSession::open(self, None, None).await
    }
}

// Rust keeps browser-global state changes and host file operations out
// of script traffic. Domain subscriptions are private to this session.
// Target discovery is filtered again on both responses and notifications.
fn script_method(method: &str, page: bool) -> bool {
    if matches!(method, "Browser.getVersion" | "Schema.getDomains") {
        return true;
    }
    if !page {
        return matches!(
            method,
            "Target.getTargets"
                | "Target.getBrowserContexts"
                | "Target.setDiscoverTargets"
                | "SystemInfo.getInfo"
        );
    }
    let Some((domain, command)) = method.split_once('.') else {
        return false;
    };
    match domain {
        "Runtime"
        | "Debugger"
        | "Profiler"
        | "HeapProfiler"
        | "Performance"
        | "PerformanceTimeline"
        | "Log"
        | "Console"
        | "Accessibility"
        | "CSS"
        | "DOMSnapshot"
        | "DOMDebugger"
        | "Animation"
        | "LayerTree"
        | "Media"
        | "Overlay"
        | "Audits"
        | "WebAudio"
        | "Inspector"
        | "DOMStorage"
        | "Database"
        | "Preload"
        | "EventBreakpoints" => true,
        "Page" => matches!(
            command,
            "enable"
                | "disable"
                | "reload"
                | "navigate"
                | "stopLoading"
                | "getFrameTree"
                | "getNavigationHistory"
                | "navigateToHistoryEntry"
                | "getLayoutMetrics"
                | "getResourceTree"
                | "getResourceContent"
                | "searchInResource"
                | "getAppManifest"
                | "getInstallabilityErrors"
                | "setLifecycleEventsEnabled"
                | "bringToFront"
                | "setDocumentContent"
                | "setBypassCSP"
                | "captureScreenshot"
                | "printToPDF"
                | "captureSnapshot"
                | "handleJavaScriptDialog"
                | "addScriptToEvaluateOnNewDocument"
                | "removeScriptToEvaluateOnNewDocument"
                | "createIsolatedWorld"
                | "setWebLifecycleState"
                | "setAdBlockingEnabled"
                | "setFontFamilies"
                | "setFontSizes"
        ),
        "DOM" => !matches!(
            command,
            "setFileInputFiles" | "getFileInfo" | "getFileSystemHandle"
        ),
        "Emulation" => true,
        "Network" => matches!(
            command,
            "enable"
                | "disable"
                | "getResponseBody"
                | "getRequestPostData"
                | "searchInResponseBody"
                | "getCertificate"
                | "setCacheDisabled"
                | "setBypassServiceWorker"
                | "setExtraHTTPHeaders"
                | "setUserAgentOverride"
                | "emulateNetworkConditions"
                | "emulateNetworkConditionsByRule"
                | "overrideNetworkState"
                | "setBlockedURLs"
                | "getCookies"
                | "getAllCookies"
                | "setCookie"
                | "setCookies"
                | "deleteCookies"
                | "setAcceptedEncodings"
                | "clearAcceptedEncodingsOverride"
        ),
        "Input" => !matches!(command, "dispatchDragEvent" | "setInterceptDrags"),
        "Fetch" => matches!(
            command,
            "enable"
                | "disable"
                | "continueRequest"
                | "continueResponse"
                | "failRequest"
                | "fulfillRequest"
                | "getResponseBody"
                | "continueWithAuth"
        ),
        _ => false,
    }
}

impl Browser {
    pub(super) async fn cdp_command(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let run = super::callbacks::run_id(p)?;
        let owner = Some(run);
        let wire = &self.wire;
        if matches!(action, "cdp-tracing-start" | "cdp-tracing-stop") {
            return self
                .chromium_trace_command(tab, action == "cdp-tracing-start", p, run)
                .await;
        }
        if action == "cdp-tracing-read" {
            return self.chromium_trace_read(p, run);
        }
        if action == "cdp-new" {
            let target = if p["browserWide"] == true {
                None
            } else {
                let page = self.page(Some(tab))?;
                let context = self.setting_context(tab, p)?;
                ensure!(
                    page.context_id()? == context,
                    "page belongs to another browser context"
                );
                Some(page.cdp_target(p["frameId"].as_str())?)
            };
            let mut handle = CdpSession::open(self, target, owner).await?;
            return Ok(json!(handle.id.take().unwrap().to_string()));
        }
        if action == "cdp-events" {
            let wait = p["waitMs"].as_u64().unwrap_or_default().min(200);
            if wait != 0 {
                let ready = wire.wait(|s| {
                    s.sessions
                        .channels
                        .values()
                        .any(|c| c.owner == owner && (c.closed || c.lost || !c.events.is_empty()))
                        .then_some(())
                });
                if let Ok(result) = tokio::time::timeout(Duration::from_millis(wait), ready).await {
                    result?
                }
            }
            let mut rows = Vec::new();
            let mut bytes = 0;
            let mut more = false;
            let cleanup=wire.state(|s|{
                let mut retired=Vec::new();
                for (id,c) in &mut s.sessions.channels{
                    if c.owner!=owner{continue;}
                    let mut batch=Vec::new();
                    while bytes<512<<10 && let Some((len,event))=c.events.pop_front(){
                        bytes+=len;
                        c.bytes-=len;
                        batch.push(event);
                    }
                    let closed=c.closed && c.events.is_empty();
                    if closed{retired.push(*id)}
                    if !batch.is_empty()||closed||c.lost{
                        rows.push(json!({"id":id.to_string(),"events":batch,"closed":closed,"lost":std::mem::take(&mut c.lost)}));
                    }
                    more|=!c.events.is_empty();
                }
                retired.into_iter().filter_map(|id|s.sessions.channels.remove(&id).map(Channel::cleanup)).collect()
            });
            wire.release_all(cleanup);
            return Ok(json!({"rows":rows,"more":more}));
        }
        let id = Uuid::parse_str(text(p, "identifier")?)?;
        if action == "cdp-detach" {
            detach(wire, id, owner).await?;
            return Ok(Value::Null);
        }
        ensure!(action == "cdp-send", "unknown CDP operation");
        let page = wire.state(|s| s.sessions.live(id, owner).map(|c| c.target.is_some()))?;
        let method = text(p, "method")?;
        ensure!(
            script_method(method, page),
            "Unsupported CDP method for this script session: {method}"
        );
        let params = p.get("arguments").cloned().unwrap_or(json!({}));
        let pending = call(wire, id, owner, method, params);
        let ms = p["timeout"].as_u64().unwrap_or_default();
        let mut data = if ms == 0 {
            pending.await?
        } else {
            tokio::time::timeout(Duration::from_millis(ms), pending)
                .await
                .with_context(|| format!("Timeout {ms}ms exceeded sending {method}"))??
        };
        if method == "Target.getBrowserContexts" {
            wire.state(|s| data["browserContextIds"] = json!(s.cdp_contexts));
        } else if method == "Target.getTargets"
            && let Some(rows) = data["targetInfos"].as_array_mut()
        {
            wire.state(|s| {
                rows.retain(|info| {
                    let context = info["browserContextId"].as_str().unwrap_or_default();
                    s.cdp_default.as_deref() == Some(context) || s.cdp_contexts.contains(context)
                })
            });
        }
        Ok(data)
    }
}
