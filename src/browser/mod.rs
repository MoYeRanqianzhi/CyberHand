//! Browser controllers are keyed independently of their display names.
//! CLI command lines can reconnect through a local authenticated channel.
//! Embedded agents keep their instances in process and never share a
//! default tab, persistent profile or debugger endpoint with a sibling.
use crate::{agent, config::FileAccess};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{Browser, Engine, Extension, Launch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use session::Session;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
mod android;
pub(crate) use android::driver_grants;
pub(crate) mod command;
mod connection;
mod debug;
pub(crate) mod host;
mod ini;
pub(crate) mod install;
pub(crate) mod ipc;
pub(crate) mod mcp;
mod profile;
mod request;
mod review;
mod server;
pub(crate) use server::server_template;
mod session;
pub(crate) mod tools;
mod transport;

// The tool schemas and CLI accept the same installed application
// channels. Keep the Edge spelling as a CLI alias, not a second target.
pub(crate) const CHANNELS: [&str; 12] = [
    "chromium",
    "chrome",
    "msedge",
    "edge",
    "chrome-beta",
    "chrome-dev",
    "chrome-canary",
    "msedge-beta",
    "msedge-dev",
    "msedge-canary",
    "webkit",
    "firefox",
];

pub(crate) fn workspace(root: Option<std::path::PathBuf>) -> Result<Option<std::path::PathBuf>> {
    let root = root.map(std::fs::canonicalize).transpose()?;
    ensure!(
        root.as_ref().is_none_or(|dir| dir.is_dir()),
        "expected an existing browser workspace"
    );
    Ok(root)
}

// Storage exports and scripts need full virtual fixtures internally.
// Omit their private portion when delivering a structured result to a
// model. Explicitly written storage files keep the complete fixture.
pub(crate) fn redact_fixtures(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            if obj.contains_key("rpId") && obj.contains_key("userHandle") {
                obj.remove("privateKey");
            }
            obj.values_mut().for_each(redact_fixtures)
        }
        Value::Array(items) => items.iter_mut().for_each(redact_fixtures),
        _ => {}
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Controller {
    key: String,
    label: String,
    // The transport name is only a display hint when a host opts in
    // to discovery. It never selects a controller or an IPC path.
    #[serde(skip)]
    client_name: Option<String>,
}

impl Controller {
    /// Stable, non-path-bearing identity for controller-private artifacts.
    pub(crate) fn storage_key(&self) -> &str {
        &self.key
    }
    pub fn new(kind: &str, id: &str) -> Self {
        let key = format!("{:x}", Sha256::digest(format!("{kind}\0{id}")));
        Self {
            label: format!("{kind} {}", &key[..8]),
            client_name: None,
            key,
        }
    }
    pub(crate) fn mcp(client: &str, server: &str, conversation: &str) -> Self {
        let mut owner = Self::new("MCP", &format!("{server}\0{client}\0{conversation}"));
        owner.client_name = Some(client.into());
        owner
    }
    pub fn cli(explicit: Option<&str>) -> Result<Self> {
        if let Some(name) = explicit {
            ensure!(
                !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
                "invalid browser controller name"
            );
            let mut owner = Self::new("CLI", &format!("explicit:{name}"));
            owner.label = format!("CLI {name} {}", &owner.key[..8]);
            return Ok(owner);
        }
        let caller = crate::session::caller(|k| std::env::var(k).ok());
        let caller = std::env::var("CYBERHAND_BROWSER_CONTROLLER")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .map(|id| format!("explicit:{id}"))
            .unwrap_or_else(|| {
                if caller.is_empty() {
                    format!(
                        "directory:{}",
                        std::env::current_dir().unwrap_or_default().display()
                    )
                } else {
                    caller
                }
            });
        Ok(Self::new("CLI", &caller))
    }
}

/// Direct callers can name a browser executable, profile and debugger.
/// A script or model may only choose installed browser channels, open a
/// disposable session or request a fresh, visible extension approval.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Direct,
    Tool,
    // The embedding host resolved any files through its own policy.
    // Launch parameters still have the same restrictions as a script.
    HostTool,
}

struct Instance {
    // The privileged application or device inspector belongs to one run.
    // A direct CLI session instead has an explicit close lifecycle.
    script_owner: Option<uuid::Uuid>,
    binding: Option<Rc<server::Binding>>,
    control: Option<review::Control>,
    debugger: debug::Debugger,
    registration: host::Registration,
    scripts: cyberhand_computer_use::browser::ScriptCommands,
    browser: Session,
    profile: profile::Profile,
    label: String,
    last: Instant,
    attached: bool,
    // Track context names until disposal. New pages in a live context
    // inherit its current login state, including deliberate logouts.
    initialized: BTreeSet<String>,
    page_hooks: mcp::Pages,
    contexts: BTreeMap<String, profile::Profile>,
    uploads: Vec<tempfile::TempDir>,
    // Stable download IDs already copied to host-managed output. Their
    // lifetime cannot span a session replacement.
    exported: Option<std::sync::Arc<std::sync::Mutex<BTreeSet<String>>>>,
    // A destination is only a hint to the same host which authorized
    // the recording. The browser and extension never handle file paths.
    video_names: BTreeMap<String, (Access, String)>,
}

// Command execution can hold the state lock across a slow navigation.
// Name lookup must still see every publication, including busy ones, or
// an ambiguous title could silently select the wrong browser. A weak
// reference expires with the binding and cannot keep a server alive.
#[derive(Default)]
struct SessionSlot {
    state: Mutex<Option<Instance>>,
    publication: RefCell<std::rc::Weak<server::Binding>>,
    input: RefCell<std::rc::Weak<review::ActiveInput>>,
}
type Slot = Rc<SessionSlot>;
type Entries = BTreeMap<(String, String), Slot>;

#[derive(Default, Clone)]
pub(crate) struct Pool(
    Rc<RefCell<Entries>>,
    host::Directory,
    Rc<RefCell<request::Store>>,
    // These settings never travel in a command. Only the embedding
    // host can grant access to a launch path, profile or initial state.
    Option<Rc<profile::Defaults>>,
    Rc<RefCell<android::Store>>,
    Rc<RefCell<transport::Store>>,
);

fn session_name(p: &Value) -> Result<&str> {
    let name = p
        .get("session")
        .map(|v| v.as_str().context("session must be a name"))
        .transpose()?
        .unwrap_or("default");
    ensure!(
        !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
        "invalid browser session name"
    );
    Ok(name)
}

impl Instance {
    fn describe(&self, name: &str) -> Value {
        json!({"session":name,"browserId":self.browser.id(),"product":self.browser.product(),
            "controller":self.label,"attached":self.attached,"extension":self.browser.extension(),
            "transport":if matches!(self.browser,Session::Playwright(_)){"playwright"}else{"native"},
            "persistent":self.profile.launch.profile.is_some(),"configuration":self.profile.name,"bound":self.browser.is_bound(),
            "tabs":self.browser.tabs().len(),"selected":self.browser.selected(),"debug":self.debugger.status()})
    }
    fn script_info(&self, action: &str, result: &mut Value) {
        result["baseURL"] = json!(self.profile.base_url());
        if matches!(action, "info" | "tab-list") {
            result["serviceWorkers"] = self.browser.service_workers(&result["result"]["contexts"]);
        } else {
            let context = result["tab"]
                .as_str()
                .and_then(|tab| self.browser.context_name(tab));
            result["browserInfo"] = json!({
                "context":context,"selected":self.browser.selected(),
                "transport":if matches!(self.browser,Session::Playwright(_)){"playwright"}else{"native"},
                "product":self.browser.product(),"engine":self.browser.engine().family(),
                "userAgent":self.browser.user_agent()
            });
        }
    }

    fn expires(&self) -> Option<Instant> {
        (self.profile.idle_timeout != 0).then(|| {
            let last = self
                .browser
                .server_activity()
                .map_or(self.last, |(_, t)| self.last.max(t.into()));
            last + Duration::from_millis(self.profile.idle_timeout)
        })
    }
}

impl Pool {
    fn with_defaults(defaults: Option<Rc<profile::Defaults>>) -> Self {
        Self(
            Default::default(),
            Default::default(),
            Default::default(),
            defaults,
            Default::default(),
            Default::default(),
        )
    }
    pub async fn release_all(&self, owner: &Controller) {
        self.release_sessions(owner, None).await
    }

    // No final browser command is required. An interrupted script may
    // have registrations in several sessions or only an API request.
    async fn release_sessions(&self, owner: &Controller, run: Option<uuid::Uuid>) {
        self.5.borrow_mut().release(owner, run);
        self.4.borrow_mut().release(owner, run);
        self.2
            .borrow_mut()
            .retain(|(id, key), _| id != &owner.key || run.is_some_and(|run| run != *key));
        let names: Vec<_> = self
            .0
            .borrow()
            .keys()
            .filter(|(id, _)| id == &owner.key)
            .map(|(_, name)| name.clone())
            .collect();
        for name in names {
            self.release_run(owner, &name, run).await;
        }
    }

    pub async fn shutdown(&self) {
        self.2.borrow_mut().clear();
        *self.5.borrow_mut() = Default::default();
        *self.4.borrow_mut() = Default::default();
        let entries = std::mem::take(&mut *self.0.borrow_mut());
        futures_util::future::join_all(entries.into_values().map(|slot| async move {
            if let Some(entry) = slot.state.lock().await.take() {
                let _ = entry.browser.close().await;
            }
        }))
        .await;
    }

    pub async fn release_run(&self, owner: &Controller, name: &str, run: Option<uuid::Uuid>) {
        if let Some(id) = run {
            self.5.borrow_mut().release(owner, Some(id));
            self.4.borrow_mut().release(owner, Some(id));
            self.2.borrow_mut().remove(&(owner.key.clone(), id));
        }
        let slot = self
            .0
            .borrow()
            .get(&(owner.key.clone(), name.to_owned()))
            .cloned();
        if let Some(slot) = slot {
            let mut state = slot.state.lock().await;
            let Some(instance) = state.as_mut() else {
                return;
            };
            if instance.script_owner.is_some() && (run.is_none() || instance.script_owner == run) {
                let app = state.take().unwrap();
                let _ = Box::pin(app.browser.close()).await;
                return;
            }
            if let Some(binding) = instance.binding.as_ref().filter(|b| b.expires_with(run)) {
                if binding.dedicated {
                    let server = state.take().unwrap();
                    let _ = Box::pin(server.browser.close()).await;
                    return;
                }
                let _ = instance.stop_binding().await;
            }
            instance.debugger.release(run);
            let controlled = instance.human_control();
            match &instance.browser {
                Session::Native(browser) => instance.scripts.release(browser, run),
                Session::Playwright(browser) => browser.release(run).await,
            }
            // Only retiring the complete controller can release a
            // direct input. A script may finish while the dashboard
            // owns this page or a different run has a key held.
            if run.is_none() && !controlled {
                match &instance.browser {
                    Session::Native(browser) => browser.release_input(),
                    Session::Playwright(browser) => browser.release_input(),
                }
            }
        }
    }
    fn list(&self, controller: &Controller, all: bool) -> Value {
        let mut sessions = Vec::new();
        for ((owner, name), slot) in self.0.borrow().iter() {
            if owner != &controller.key && !all {
                continue;
            }
            if let Ok(locked) = slot.state.try_lock() {
                if let Some(instance) = locked.as_ref().filter(|i| i.browser.connected()) {
                    let mut row = instance.describe(name);
                    row["owned"] = json!(owner == &controller.key);
                    if owner == &controller.key
                        && let Some(title) =
                            instance.binding.as_ref().and_then(|b| b.title.as_deref())
                    {
                        row["binding"] = json!(title);
                    }
                    // Cross-controller discovery is for identification.
                    // Source locations and resume handles stay private.
                    if owner != &controller.key {
                        row["debug"] = json!({"paused":row["debug"]["paused"]});
                    }
                    sessions.push(row);
                }
            } else {
                sessions.push(json!({"session":name,"busy":true,"owned":owner==&controller.key,"controllerId":&owner[..8]}));
            }
        }
        json!({"sessions":sessions})
    }

    /// Compute one wake time for the entire local service. While no client
    /// is active, a persistent session with no timeout needs no polling.
    pub fn deadline(&self) -> Option<Instant> {
        self.0
            .borrow()
            .values()
            .filter(|slot| Rc::strong_count(slot) == 1)
            .filter_map(|slot| slot.state.try_lock().ok()?.as_ref()?.expires())
            .min()
    }
    pub fn empty(&self) -> bool {
        self.0.borrow().is_empty() && self.4.borrow().empty()
    }

    pub async fn reap(&self) {
        let mut retired = Vec::new();
        let mut hooks = Vec::new();
        self.0.borrow_mut().retain(|(key, session), slot| {
            // A shared MCP slot stays mounted after individual pages
            // close. Retire its hooks even while another peer owns it.
            let mounted = Rc::strong_count(slot) > 1;
            let Ok(mut state) = slot.state.try_lock() else {
                return true;
            };
            if let Some(entry) = state.as_mut()
                && (mounted
                    || (entry.browser.connected()
                        && entry.expires().is_none_or(|t| t > Instant::now())))
            {
                // A tab can disappear without a close command. Retire
                // its interpreter for CLI and MCP sessions alike.
                for run in entry.page_hooks.retire(&entry.browser) {
                    let owner = Controller {
                        key: key.clone(),
                        label: entry.label.clone(),
                        client_name: None,
                    };
                    hooks.push((owner, session.clone(), run));
                }
                return true;
            }
            if mounted {
                return true;
            }
            if let Some(entry) = state.take() {
                retired.push(entry.browser);
            }
            false
        });
        for (owner, session, run) in hooks {
            self.release_run(&owner, &session, Some(run)).await;
        }
        for browser in retired {
            let _ = browser.close().await;
        }
    }

    /// Force-stop only processes this controller launched. An old request
    /// cannot terminate a replacement that reuses the same session name.
    async fn kill_owned(&self, owner: &Controller, p: &Value) -> Result<Value> {
        let dry = p["dryRun"] == true;
        let targets = self.1.owned_sessions(owner, p["session"].as_str(), !dry);
        let mut sessions = Vec::new();
        let mut killed = 0;
        let mut errors = Vec::new();
        for (name, id) in targets {
            let mut row = json!({"session":name, "browserId":id});
            if !dry {
                let Some(slot) = self
                    .0
                    .borrow()
                    .get(&(owner.key.clone(), name.clone()))
                    .cloned()
                else {
                    continue;
                };
                let mut state = slot.state.lock().await;
                let Some(entry) = state.as_mut().filter(|e| e.browser.id() == id) else {
                    continue;
                };
                // A viewer may have taken control while the lock was busy.
                if entry.human_control() || !entry.browser.native().is_ok_and(Browser::owned) {
                    self.1.release_stop(&id);
                    continue;
                }
                let Session::Native(browser) = state.take().unwrap().browser else {
                    unreachable!("owned browser is native")
                };
                row["pid"] = json!(browser.process_id());
                if let Err(error) = Box::pin(browser.kill_owned()).await {
                    errors.push(format!("{name}: {error:#}"));
                } else {
                    killed += 1;
                }
            }
            sessions.push(row);
        }
        ensure!(errors.is_empty(), "{}", errors.join(", "));
        Ok(json!({"result":{"dryRun":dry,"sessions":sessions,"killed":killed}}))
    }

    pub async fn close(&self, controller: &Controller) -> Result<()> {
        self.close_sessions(controller, false).await
    }

    // A script can close its other sessions, but must leave any live
    // handoff intact. Explicit operator and host shutdown still retire
    // the complete controller, including its review windows.
    async fn close_sessions(&self, controller: &Controller, protect_handoff: bool) -> Result<()> {
        let owned: Vec<_> = self
            .0
            .borrow()
            .iter()
            .filter(|((owner, _), _)| owner == &controller.key)
            .map(|(_, slot)| slot.clone())
            .collect();
        let mut issue = None;
        for slot in owned {
            let mut guard = slot.state.lock().await;
            if protect_handoff && guard.as_mut().is_some_and(Instance::human_control) {
                issue = Some(anyhow::anyhow!("skipped browser under human control"));
                continue;
            }
            if let Some(instance) = guard.take()
                && let Err(e) = instance.browser.close().await
            {
                issue = Some(e);
            }
        }
        self.reap().await;
        match issue {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    // The host pins the workspace for the connection. Session names,
    // interpreter arguments and page events cannot change its directory.
    pub(crate) async fn workspace_call(
        &self,
        home: &Path,
        owner: &Controller,
        root: Option<&Path>,
        p: Value,
    ) -> Result<Value> {
        Box::pin(self.workspace_response(home, owner, root, FileAccess::Workspace, p, None)).await
    }

    // A transport may filter text destined for an observation file.
    // Never rewrite the operation, its targets, or the renderer state.
    async fn workspace_response(
        &self,
        home: &Path,
        owner: &Controller,
        root: Option<&Path>,
        files: FileAccess,
        p: Value,
        filter: Option<&dyn Fn(&mut Value)>,
    ) -> Result<Value> {
        let action = p["action"]
            .as_str()
            .context("expected browser action")?
            .to_owned();
        ensure!(
            p.get("params").is_none() || action == "webmcp-call",
            "unexpected nested arguments"
        );
        if action == "compare-snapshot" {
            return agent::browser::snapshot(root, files, p).await;
        }
        let scripted = command::return_contents(&p);
        let (p, transfer, out) = if agent::browser::needs_files(&p) {
            let dir = root
                .context("browser file access requires --browser-root")?
                .to_owned();
            tokio::task::spawn_blocking(move || agent::browser::prepare(&dir, files, p)).await??
        } else {
            (p, None, None)
        };
        let access = if root.is_some() {
            Access::HostTool
        } else {
            Access::Tool
        };
        let resources = p["resourcesDir"].as_str().map(std::path::PathBuf::from);
        let mut answer = Box::pin(self.transfer(home, owner, access, p, transfer)).await?;
        if answer.get("_cdpTurn").is_some() {
            return Ok(answer);
        }
        if let Some(root) = root
            && let Some(path) = agent::browser::video_output(root, files, out, &action, &answer)?
        {
            if let Some(filter) = filter {
                filter(&mut answer["result"]);
            }
            command::publish(&mut answer, &path, &action, scripted, resources.as_deref())?;
        }
        Ok(answer)
    }

    pub async fn call(
        &self,
        home: &Path,
        owner: &Controller,
        access: Access,
        p: Value,
    ) -> Result<Value> {
        // A transfer can include browser startup, context creation and
        // a page operation. Keep that state off the caller's async stack.
        Box::pin(self.transfer(home, owner, access, p, None)).await
    }

    async fn transfer(
        &self,
        home: &Path,
        owner: &Controller,
        access: Access,
        p: Value,
        upload: Option<tempfile::TempDir>,
    ) -> Result<Value> {
        // The script may be the sole producer of replies required by a
        // suspended command. Never wait on its own locked session here.
        if p.get("_cdpTurn").is_some() {
            return Box::pin(self.custom_transport(home, owner, access, p, upload)).await;
        }
        let target = if p["action"] == "close-all" {
            None
        } else {
            Some(session_name(&p)?)
        };
        ensure!(
            !self.5.borrow().pending(owner, target),
            "script transport awaiting a response"
        );
        Box::pin(self.dispatch(home, owner, access, p, upload, None)).await
    }

    async fn dispatch(
        &self,
        home: &Path,
        owner: &Controller,
        access: Access,
        mut p: Value,
        upload: Option<tempfile::TempDir>,
        stream: Option<transport::Stream>,
    ) -> Result<Value> {
        let mobile = p.get("androidDevice").is_some() && p["action"] == "open";
        if mobile {
            ensure!(
                p.get("preset").is_none() && p.get("electron").is_none(),
                "Android pages use the device's preset"
            );
        }
        let defaults = self
            .3
            .as_deref()
            .filter(|_| !mobile && matches!(p["action"].as_str(), Some("open" | "launch-server")));
        let direct = if access == Access::Direct
            && matches!(p["action"].as_str(), Some("open" | "attach" | "connect"))
            && !mobile
            && (p.get("configuration").is_some() || p.get("preset").is_some())
        {
            Some(profile::Defaults::direct_open(home, &mut p, defaults)?)
        } else {
            None
        };
        let defaults = direct.as_deref().or(defaults);
        let registry = defaults
            .and_then(|settings| settings.registry.as_ref())
            .filter(|registry| p["action"] == "open" && registry.includes(&p));
        let destination = defaults
            .and_then(|settings| settings.remote.as_ref())
            .filter(|_| direct.is_some() || (p["action"] == "open" && p.get("preset").is_none()));
        let remote = destination.filter(|_| p["action"] == "open");
        // Opening with an initial URL must navigate only after the
        // correct remote page and its initialization scripts are ready.
        let mut navigation = None;
        if let Some(target) = remote {
            navigation = mcp::Gateway::defer_navigation(&mut p);
            target.prepare(&mut p)?;
        } else if let Some(target) = destination {
            target.attach_options(&mut p)?;
        }
        let action = p["action"]
            .as_str()
            .context("expected browser action")?
            .to_owned();
        let name = session_name(&p)?.to_owned();
        if access == Access::Tool {
            ensure!(
                p["options"]["recordVideo"].get("dir").is_none(),
                "recordVideo.dir requires host file access"
            );
            ensure!(
                p.get("files").is_none(),
                "file transfer requires explicit host authorization"
            );
        }
        if action.starts_with("android-") {
            return Box::pin(self.android(home, owner, &p, &action)).await;
        }
        let scoped_api = action == "api-new" && p["scoped"] == true;
        if (action.starts_with("api-") && action != "api-fetch" && !scoped_api)
            || ((action == "api-fetch" || p["apiTracing"] == true)
                && p.get("requestContext").is_some())
        {
            return Box::pin(self.api(owner, &p, &action)).await;
        }
        if action == "route-answer"
            && p["decision"] == "fulfill"
            && p["options"].get("responseId").is_some()
        {
            self.response_for_route(owner, &mut p)?;
        }
        if action == "devices" {
            return profile::device_info(&p);
        }
        // Registration can precede browser startup. File authorization
        // and UTF-8 validation happen at the host workspace boundary.
        if action == "selector-source" {
            ensure!(
                access == Access::HostTool && p.get("_site").is_some(),
                "selector files require script file access"
            );
            return Ok(json!({"result":p["code"]}));
        }
        if action == "list" {
            return Ok(self.list(owner, access == Access::Direct && p["all"] == true));
        }
        if action == "kill-all" {
            ensure!(
                access == Access::Direct,
                "kill-all requires direct CLI access"
            );
            return Box::pin(self.kill_owned(owner, &p)).await;
        }
        if action == "close-all" {
            self.close_sessions(owner, access != Access::Direct).await?;
            return Ok(json!({"closed":true}));
        }
        if let Some(binding) = p.get("binding")
            && action == "connect"
        {
            ensure!(
                access == Access::Direct && p.get("wsEndpoint").is_none(),
                "named Playwright bindings require direct CLI access"
            );
            let binding = binding
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("expected binding name")?;
            // Resolve only a direct publication of the same controller.
            // A title never grants access to a different run or Harness.
            let entries = self.0.borrow();
            let mut matches = entries.iter().filter_map(|((key, _), slot)| {
                if key != &owner.key {
                    return None;
                }
                slot.publication.borrow().upgrade()?.named(binding)
            });
            let (address, engine) = matches
                .next()
                .context("no available browser binding with this title for this controller")?;
            ensure!(
                matches.next().is_none(),
                "ambiguous binding title. Use --endpoint"
            );
            if p.get("browser").is_none() {
                p["browser"] = json!(engine)
            }
            p["wsEndpoint"] = json!(address);
        }
        let dedicated = action == "launch-server";
        let opening = dedicated || matches!(action.as_str(), "open" | "attach" | "connect");
        ensure!(
            !opening || p.get("browserId").is_none(),
            "opening a browser creates a new browser ID"
        );
        let key = (owner.key.clone(), name.clone());
        let slot = {
            let mut entries = self.0.borrow_mut();
            entries.retain(|_, v| {
                Rc::strong_count(v) > 1 || v.state.try_lock().map_or(true, |s| s.is_some())
            });
            if !entries.contains_key(&key) {
                ensure!(
                    opening,
                    "no session named {name} for this controller. Open one first"
                );
                ensure!(entries.len() < 64, "close an unused browser session first");
            }
            entries.entry(key).or_default().clone()
        };
        let mut state = slot.state.lock().await;
        if state.as_ref().is_some_and(|i| {
            !i.browser.connected()
                && !(i.profile.electron.is_some()
                    && matches!(action.as_str(), "electron-events" | "close"))
        }) {
            *state = None;
        }
        if opening {
            ensure!(
                state.is_none(),
                "session {name} already open. Choose another name or close it first"
            );
            // An externally owned browser can already be transferring
            // data and may not grant interception at all. Do not start
            // an unfiltered client under a host's origin restriction.
            ensure!(
                !matches!(action.as_str(), "attach" | "connect")
                    || self.3.as_ref().is_none_or(|d| d.origin_policy.is_none()),
                "HTTP origin filtering requires a locally launched browser"
            );
            let profile = profile::Profile::configured(home, owner, &name, &p, access, defaults)?;
            if p.get("url").is_some() {
                profile.commands.command("goto", &mut p);
            }
            if let Some(goto) = &mut navigation {
                profile.commands.command("goto", goto);
            }
            // A page initializer can intercept the very first request.
            // Publish the blank tab first so its own script can address
            // the correct browser without retaining this state lock.
            let first_navigation = if profile.page_program.is_none() {
                None
            } else if action == "open" {
                mcp::Gateway::defer_navigation(&mut p)
            } else {
                navigation.take()
            };
            let script_owner = if let Some(stream) = &stream {
                Some(stream.run())
            } else if mobile {
                ensure!(
                    profile.electron.is_none()
                        && profile.launch.profile.is_none()
                        && profile.launch.browser == Engine::Chromium
                        && self.3.as_ref().is_none_or(|d| d.origin_policy.is_none()),
                    "expected an authorized Android browser session"
                );
                Some(android::run_id(&p)?)
            } else if profile.electron.is_some() && access != Access::Direct {
                ensure!(
                    p.get("preset").is_some(),
                    "a script requires a named Electron preset"
                );
                Some(uuid::Uuid::parse_str(
                    p["_site"]["run"]
                        .as_str()
                        .context("launch Electron from a script")?,
                )?)
            } else {
                None
            };
            // The browser's native profile lock is authoritative, including
            // when another controller runs in a different OS process.
            if !matches!(action.as_str(), "attach" | "connect")
                && let Some(path) = profile.launch.profile.as_ref()
            {
                for ((_, other), entry) in self.0.borrow().iter() {
                    if let Ok(other_state) = entry.state.try_lock()
                        && let Some(active) = other_state.as_ref()
                        && active.profile.launch.profile.as_ref() == Some(path)
                    {
                        bail!("profile is in use by {} / {other}", active.label);
                    }
                }
            }
            let label = format!("{} · {name}", owner.label);
            let attached = mobile || matches!(action.as_str(), "attach" | "connect");
            let (mut browser, binding) = if mobile {
                let mut session = Box::pin(self.android_browser(owner, &p, &profile)).await?;
                if let Session::Native(browser) = &mut session {
                    browser.set_slow_mo(profile.slow_mo);
                    profile.configure(browser, None, true).await?;
                }
                (session, None)
            } else if action == "connect" {
                ensure!(
                    profile.launch.profile.is_none(),
                    "a Playwright connection cannot select a local user data directory"
                );
                let client = Box::pin(self.connect_playwright(owner, &profile, &p, access)).await?;
                // Check shared contexts before installing any page code.
                // An explicit connect does not call Remote::initialize.
                if (p["isolated"] == true || destination.is_some_and(|d| d.isolated()))
                    && !client.contexts().is_empty()
                {
                    let _ = client.close().await;
                    bail!("isolated connections require a server without shared contexts");
                }
                let mut session = Session::Playwright(Box::new(client));
                // A direct connection may publish no contexts at all.
                // Leave it empty until the caller asks for a page.
                if remote.is_none()
                    && !profile.scripts.is_empty()
                    && session.context_id(None).is_ok()
                    && let Err(error) =
                        Box::pin(profile.install_scripts(&mut session, Some(""))).await
                {
                    let _ = session.close().await;
                    return Err(error);
                }
                (session, None)
            } else {
                let mut browser = if let Some(stream) = stream {
                    Box::pin(stream.attach(&profile, &p)).await?
                } else if let Some(options) = &profile.electron {
                    Box::pin(Browser::launch_electron((**options).clone())).await?
                } else if action == "attach" {
                    Box::pin(connection::attach(
                        &profile,
                        &label,
                        destination,
                        &p,
                        access,
                    ))
                    .await?
                } else if let Some(grid) = &profile.grid {
                    Box::pin(Browser::launch_grid(grid.clone(), profile.launch.clone())).await?
                } else {
                    #[cfg(windows)]
                    let _reservation = profile.reserve_launch()?;
                    if dedicated {
                        Box::pin(Browser::launch_for_server(profile.launch.clone())).await?
                    } else {
                        Box::pin(Browser::launch(profile.launch.clone())).await?
                    }
                };
                browser.set_slow_mo(profile.slow_mo);
                // Publishing and configuring the first page include
                // their own protocol state. Avoid reserving both on
                // the command dispatch stack throughout a launch.
                let initial = Box::pin(async {
                    if dedicated {
                        ensure!(
                            p.get("url").is_none(),
                            "navigate after connecting to the isolated server"
                        );
                        return Box::pin(server::Binding::publish(
                            &mut browser,
                            &profile,
                            access,
                            &p,
                            true,
                        ))
                        .await
                        .map(Some);
                    }
                    if remote.is_none()
                        && (profile.electron.is_some() || !browser.selected().is_empty())
                    {
                        Box::pin(profile.configure(&mut browser, None, true)).await?;
                    }
                    if p.get("url").is_some() {
                        profile.resolve_url(&mut p)?;
                        Box::pin(browser.execute(json!({
                            "action":"goto", "url":p["url"],
                            "waitUntil":p["waitUntil"], "timeout":p["timeout"]
                        })))
                        .await?;
                    }
                    Ok(None)
                })
                .await;
                let binding = match initial {
                    Ok(binding) => binding,
                    Err(error) => {
                        let _ = Box::pin(browser.close()).await;
                        return Err(error);
                    }
                };
                (Session::Native(Box::new(browser)), binding)
            };
            if let Some(target) = remote
                && let Err(error) =
                    Box::pin(target.initialize(&mut browser, &profile, navigation)).await
            {
                let _ = browser.close().await;
                return Err(error);
            }
            let binding = if let Some(registry) = registry {
                // Publish only after a successful connection and context
                // setup. A failed invitation cannot leave an untracked
                // browser running, or fall back to a different target.
                match Box::pin(registry.publish(
                    browser.native_mut()?,
                    &profile,
                    owner.client_name.as_deref(),
                ))
                .await
                {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        let _ = browser.close().await;
                        return Err(error);
                    }
                }
            } else {
                binding
            };
            let debugger = debug::Debugger::default();
            let browser_has_page = !browser.selected().is_empty();
            *state = Some(Instance {
                script_owner,
                binding: binding.map(Rc::new),
                control: None,
                scripts: Default::default(),
                registration: self.1.register(
                    owner,
                    &name,
                    &browser,
                    attached,
                    &profile,
                    debugger.clone(),
                ),
                debugger,
                browser,
                profile,
                label,
                last: Instant::now(),
                attached,
                page_hooks: Default::default(),
                initialized: if browser_has_page {
                    BTreeSet::from([String::new()])
                } else {
                    BTreeSet::new()
                },
                contexts: BTreeMap::new(),
                uploads: Vec::new(),
                exported: None,
                video_names: BTreeMap::new(),
            });
            let entry = state.as_ref().unwrap();
            let mut row = entry.describe(&name);
            if let Some(binding) = &entry.binding {
                if binding.dedicated {
                    row["result"] = binding.receipt(entry.browser.native()?);
                    return Ok(row);
                }
                // A registered endpoint is delivered to the trusted
                // host's registry, never to a model or an activity log.
                if access == Access::Direct {
                    slot.publication.replace(Rc::downgrade(binding));
                }
                row["binding"] = json!(binding.title);
            }
            if let Session::Native(browser) = &entry.browser
                && browser.recorded_video(browser.selected()).is_some()
            {
                row["recordVideo"] = json!(true);
            }
            row["tab"] = json!(entry.browser.selected());
            row["result"] = json!({"tabs":entry.browser.tabs()});
            if entry.profile.electron.is_some() {
                row["result"]["pid"] = json!(entry.browser.native()?.process_id());
            }
            if let Session::Playwright(client) = &entry.browser {
                row["result"]["contexts"] = json!(client.contexts());
            }
            if p["_realms"] == true {
                row["serviceWorkers"] = entry.browser.service_workers(&row["result"]["contexts"]);
                row["baseURL"] = json!(entry.profile.base_url());
                row["result"]["userAgent"] = json!(entry.browser.user_agent());
                row["result"]["engine"] = json!(entry.browser.engine().family());
                if !entry.browser.selected().is_empty() {
                    row["realms"] = Box::pin(
                        state
                            .as_mut()
                            .unwrap()
                            .browser
                            .execute(json!({"action":"realms"})),
                    )
                    .await?["result"]
                        .take();
                }
            }
            if let Some(program) = state
                .as_ref()
                .and_then(|entry| entry.profile.page_program.clone())
            {
                drop(state);
                let hooks = mcp::Gateway::for_hooks(home, self, program)?;
                return Box::pin(hooks.created(owner, row, first_navigation)).await;
            }
            return Ok(row);
        }
        let entry = state
            .as_mut()
            .context("browser disconnected. Explicitly reopen the session")?;
        entry.profile.commands.command(&action, &mut p);
        if (entry.script_owner.is_some() || entry.profile.electron.is_some())
            && access != Access::Direct
        {
            let run = p["_site"]["run"]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok());
            ensure!(
                run.is_some() && run == entry.script_owner,
                "application or device belongs to another run"
            );
        }
        if let Some(expected) = p.get("browserId") {
            ensure!(
                expected == entry.browser.id(),
                "wrong or expired browser instance. List sessions again"
            );
        }
        ensure!(
            matches!(
                action.as_str(),
                "info" | "tab-list" | "debug-status" | "server-status" | "unbind"
            ) || (access == Access::Direct && matches!(action.as_str(), "close" | "detach"))
                || !entry.human_control(),
            "browser is under human control. Release it in the dashboard before continuing"
        );
        if matches!(
            action.as_str(),
            "bind" | "unbind" | "server-status" | "server-close" | "server-kill"
        ) {
            entry.last = Instant::now();
            let id = entry.browser.id().to_owned();
            let label = entry.label.clone();
            let result = match action.as_str() {
                "bind" => {
                    ensure!(entry.binding.is_none(), "browser already has a server");
                    let binding = Box::pin(server::Binding::publish(
                        entry.browser.native_mut()?,
                        &entry.profile,
                        access,
                        &p,
                        false,
                    ))
                    .await?;
                    let receipt = binding.receipt(entry.browser.native()?);
                    let binding = Rc::new(binding);
                    slot.publication.replace(Rc::downgrade(&binding));
                    entry.binding = Some(binding);
                    receipt
                }
                "server-status" => {
                    json!({"bound":entry.browser.is_bound(),"dedicated":entry.binding.as_ref().is_some_and(|b|b.dedicated),
                        "clients":entry.browser.server_activity().map_or(0,|(n,_)|n)})
                }
                "unbind" => {
                    if let Some(binding) = &entry.binding {
                        binding.check(access, &p)?;
                        ensure!(!binding.dedicated, "use server-close for a launched server");
                    }
                    entry.stop_binding().await?;
                    json!({"bound":false})
                }
                _ => {
                    let binding = entry.binding.as_ref().context("no active browser server")?;
                    binding.check(access, &p)?;
                    ensure!(binding.dedicated, "use unbind to disconnect shared clients");
                    let server = state.take().unwrap();
                    if action == "server-kill" {
                        let Session::Native(browser) = server.browser else {
                            unreachable!("only a native session owns a server")
                        };
                        Box::pin(browser.kill_owned()).await?;
                    } else {
                        Box::pin(server.browser.close()).await?;
                    }
                    json!({"closed":true})
                }
            };
            return Ok(json!({"browserId":id,"controller":label,"session":name,"result":result}));
        }
        if matches!(
            action.as_str(),
            "debug-status"
                | "resume"
                | "step-over"
                | "pause-at"
                | "pause-next"
                | "clear-breakpoint"
        ) {
            let result = entry.debugger.control(&action, &p)?;
            entry.last = Instant::now();
            return Ok(
                json!({"browserId":entry.browser.id(),"controller":entry.label,"session":name,"result":result}),
            );
        }
        // A debugger pause pins the tab during resume. Determine the
        // requested network scope before adding that internal target.
        if action == "network-state-set"
            && entry.browser.native().is_ok_and(Browser::owned)
            && p.get("tab").is_none()
            && p.get("contextWide").is_none()
        {
            p["contextWide"] = json!(true);
        }
        // Park the call before any operation has taken place. The browser
        // can be inspected while paused, but changing the selected tab or
        // reopening the same session may not redirect the suspended call.
        let tab = p["tab"]
            .as_str()
            .unwrap_or(entry.browser.selected())
            .to_owned();
        if action == "debug-hold" {
            entry.browser.check_tab(&tab)?;
        }
        if let Some(pause) = entry.debugger.before(&action, &p, &tab)? {
            let wait = match pause {
                debug::Suspension::Script(info) => {
                    return Ok(json!({"browserId":entry.browser.id(),
                    "controller":entry.label,"session":name,"tab":tab,"result":info}));
                }
                debug::Suspension::External(wait) => wait,
            };
            let id = entry.browser.id().to_owned();
            let closed = entry.browser.wait_closed(&tab)?;
            drop(state);
            tokio::select! {
                biased;
                _ = closed => bail!("paused browser page was closed"),
                result = wait.resume() => result?,
            }
            state = slot.state.lock().await;
            let live = state.as_mut().context("paused browser was closed")?;
            ensure!(live.browser.id() == id, "paused browser was replaced");
            ensure!(!live.human_control(), "browser is under human control");
            if action == "pause" {
                return Ok(
                    json!({"browserId":id,"controller":live.label,"session":name,"tab":tab,"result":null}),
                );
            }
            if !tab.is_empty() && p.get("tab").is_none() && p.get("index").is_none() {
                p["tab"] = json!(tab)
            }
        }
        let entry = state.as_mut().context("browser closed")?;
        if matches!(action.as_str(), "close" | "detach") {
            ensure!(
                action == "close" || entry.attached,
                "detach is only available on attached browsers"
            );
            let mut row = entry.describe(&name);
            if p["closeTabs"] == true {
                ensure!(
                    access == Access::Direct && action == "detach" && !entry.human_control(),
                    "closing extension tabs requires direct CLI control"
                );
                let browser = entry.browser.native_mut()?;
                row["closedTabs"] = json!(Box::pin(browser.close_extension_tabs()).await?);
            }
            let instance = state.take().unwrap();
            instance.browser.close().await?;
            row["closed"] = json!(true);
            return Ok(row);
        }
        entry.last = Instant::now();
        // A plain run can start with a page operation in an existing
        // session. Supply the binding on that same receipt so synchronous
        // metadata does not need a second command or a selection race.
        let script_info = p["_realms"] == true
            && (matches!(action.as_str(), "info" | "tab-list") || p.get("browserId").is_none());
        // Page setup can issue its own browser commands. Release the
        // lock only for a configured direct session and pin the original
        // instance and tab before letting any of those commands run.
        let mut created = None;
        let new_tab = matches!(action.as_str(), "tab-new" | "tab-select");
        if let Some(program) = &entry.profile.page_program
            && (access == Access::Direct
                || p.get("_site").is_some_and(|site| site["pageHook"] != true))
            && (new_tab
                || (mcp::Gateway::page_action(&action) && entry.page_hooks.needs(&tab, &action)?))
        {
            let hooks = mcp::Gateway::for_hooks(home, self, program.clone())?;
            if new_tab {
                let navigation = mcp::Gateway::defer_navigation(&mut p);
                created = Some((hooks, navigation));
            } else {
                let id = entry.browser.id().to_owned();
                p["browserId"] = json!(id);
                p["tab"] = json!(tab);
                // Only the CLI client writes the returned bytes. Its
                // local output filename grants no access to a page hook.
                if matches!(action.as_str(), "screenshot" | "pdf") {
                    p.as_object_mut().unwrap().remove("filename");
                }
                drop(state);
                let wrapped = Box::pin(hooks.initialize_page(owner, &p, &action)).await?;
                state = slot.state.lock().await;
                let live = state.as_mut().context("browser closed during page setup")?;
                ensure!(
                    live.browser.id() == id,
                    "browser replaced during page setup"
                );
                ensure!(!live.human_control(), "browser is under human control");
                if let Some(mut row) = wrapped {
                    if script_info {
                        live.script_info(&action, &mut row);
                    }
                    live.last = Instant::now();
                    return Ok(row);
                }
            }
        }
        let entry = state.as_mut().context("browser closed")?;
        let video_name = if action == "video-start" {
            let hint = p
                .get("filename")
                .or_else(|| p.get("path"))
                .map(|v| v.as_str().context("invalid output path").map(str::to_owned))
                .transpose()?;
            if let Some(path) = &hint {
                ensure!(
                    access != Access::Tool,
                    "video paths require the host's file access"
                );
                let ext = Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .context("video needs .webm or .mp4")?
                    .to_ascii_lowercase();
                ensure!(
                    p.get("format").is_none_or(|v| v == &ext),
                    "format does not match filename"
                );
                p["format"] = json!(ext)
            }
            hint
        } else {
            None
        };
        // A native File can be read lazily by the page. Remote
        // uploads instead read the entire snapshot into the peer's
        // private storage during the command and need no local lease.
        let mut upload = upload;
        if matches!(entry.browser, Session::Native(_))
            && let Some(files) = upload.take()
        {
            ensure!(
                entry.uploads.len() < 64,
                "file transfer limit for this browser reached"
            );
            #[cfg(windows)]
            if entry
                .browser
                .native()
                .is_ok_and(|b| b.engine() == Engine::WebKit)
            {
                stabilize_webkit_upload(&files)?;
            }
            entry.uploads.push(files);
        }
        // Cancel work bound to the original native context before
        // the engine can release or recycle the name. A whole browser
        // going away closes its registration's stop channel instead.
        if action == "context-close" {
            let context = p["name"].as_str().context("expected context name")?;
            self.forget_context(
                entry.browser.id(),
                &entry.browser.context_id(Some(context))?,
            );
        }
        if p["_realms"] == true && (p.get("target").is_some() || p.get("mask").is_some()) {
            let profile = entry
                .browser
                .context_name(&tab)
                .and_then(|name| entry.contexts.get(name))
                .unwrap_or(&entry.profile);
            profile.selectors(&mut p)?;
        }
        let input = if cyberhand_computer_use::browser::uses_input(&action) {
            Some(review::ActiveInput::begin(&slot, &entry.browser, &tab)?)
        } else {
            None
        };
        let mut stop = entry.registration.stopped.clone();
        let response = tokio::select! {
            biased;
            _=stop.wait_for(|v|*v)=>Err(anyhow::anyhow!("browser stopped by user")),
            _=review::ActiveInput::interrupted(input.as_deref())=>Err(anyhow::anyhow!("input interrupted by human control. Check the page before retrying")),
            value=async{
                if scoped_api {Box::pin(self.scoped_api(owner,entry,&p)).await}
                else if action=="api-fetch" || p["apiTracing"]==true {Box::pin(self.browser_api(owner,entry,&mut p)).await}
                else{Box::pin(entry.perform(&action,p)).await}
            }=>value,
        };
        entry.last = Instant::now();
        let mut result = response?;
        if matches!(action.as_str(), "video-start" | "video-stop")
            && let Some(tab) = result["tab"].as_str().map(str::to_owned)
        {
            let prior = entry.video_names.remove(&tab);
            if let Some(path) = video_name {
                let tabs = entry.browser.tabs();
                entry
                    .video_names
                    .retain(|id, _| tabs.iter().any(|t| &t.id == id));
                entry.video_names.insert(tab, (access, path));
            } else if action == "video-stop"
                && let Some((source, path)) = prior
                && source == access
            {
                result["videoFilename"] = json!(path);
            }
        }
        if script_info {
            entry.script_info(&action, &mut result);
        }
        result["session"] = json!(name);
        result["controller"] = json!(entry.label);
        if let Some((hooks, navigation)) = created {
            drop(state);
            return Box::pin(hooks.created(owner, result, navigation)).await;
        }
        Ok(result)
    }
}

// WinCairo can disagree with itself by a full second when validating
// the modification time of a sliced Blob. Shift exact boundaries by
// one millisecond on private snapshots only. Never touch user files.
#[cfg(windows)]
fn stabilize_webkit_upload(folder: &tempfile::TempDir) -> Result<()> {
    let mut dirs = vec![folder.path().to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(entry.path());
                continue;
            }
            ensure!(kind.is_file(), "invalid upload entry");
            let time = entry.metadata()?.modified()?;
            if time
                .duration_since(std::time::UNIX_EPOCH)
                .is_ok_and(|t| t.subsec_nanos() == 0)
            {
                let file = std::fs::OpenOptions::new().write(true).open(entry.path())?;
                file.set_modified(time + Duration::from_millis(1))?;
            }
        }
    }
    Ok(())
}

impl Instance {
    async fn perform(&mut self, action: &str, mut p: Value) -> Result<Value> {
        match action {
            action if action.starts_with("electron-") => {
                return Box::pin(self.browser.native_mut()?.execute(p)).await;
            }
            "config-print" => {
                return Ok(
                    json!({"browserId":self.browser.id(),"result":self.profile.config(self.attached)}),
                );
            }
            "get-config" => {
                return Ok(json!({"browserId":self.browser.id(),"result":self.profile.describe()}));
            }
            "context-new" => {
                let name = p["name"]
                    .as_str()
                    .context("expected a new context name")?
                    .to_owned();
                let profile = self.profile.context(&p["options"])?;
                if matches!(self.browser, Session::Playwright(_)) || p["reuse"] == true {
                    p["options"] = profile.context_options();
                    let result = Box::pin(self.browser.execute(p)).await?;
                    if let Err(error) =
                        Box::pin(profile.install_scripts(&mut self.browser, Some(&name))).await
                    {
                        let _ = Box::pin(
                            self.browser
                                .execute(json!({"action":"context-close","name":name})),
                        )
                        .await;
                        return Err(error);
                    }
                    self.contexts.insert(name, profile);
                    return Ok(result);
                }
                let result = Box::pin(self.browser.execute(p)).await?;
                if let Err(e) = profile
                    .configure(self.browser.native_mut()?, Some(&name), true)
                    .await
                {
                    let _ = self.browser.native_mut()?.close_context(&name).await;
                    return Err(e);
                }
                self.contexts.insert(name, profile);
                return Ok(result);
            }
            "context-close" => {
                let name = p["name"]
                    .as_str()
                    .context("expected context name")?
                    .to_owned();
                let result = Box::pin(self.browser.execute(p)).await?;
                self.initialized.remove(&name);
                self.contexts.remove(&name);
                return Ok(result);
            }
            "tab-new" => {
                let name = p
                    .get("context")
                    .map(|v| v.as_str().context("expected context name"))
                    .transpose()?
                    .unwrap_or_default()
                    .to_owned();
                let profile = self.contexts.get(&name).unwrap_or(&self.profile);
                profile.resolve_url(&mut p)?;
                if let Session::Playwright(client) = &mut self.browser {
                    // When scripts are present, make an implicit context
                    // explicit so its first page sees the same setup as
                    // all later tabs. Never replace a shared context.
                    p["options"] = profile.context_options();
                    if !profile.scripts.is_empty() && client.context_id(Some(&name)).is_err() {
                        if name.is_empty() {
                            Box::pin(client.new_default_context(&p["options"])).await?;
                        } else {
                            Box::pin(client.execute(
                                json!({"action":"context-new","name":name,"options":p["options"]}),
                            ))
                            .await?;
                        }
                        if let Err(error) =
                            Box::pin(profile.install_scripts(&mut self.browser, Some(&name))).await
                        {
                            if let Session::Playwright(client) = &mut self.browser {
                                let _ = Box::pin(client.close_context(&name)).await;
                            }
                            return Err(error);
                        }
                    }
                    return Box::pin(self.browser.execute(p)).await;
                }
                let url = p.as_object_mut().unwrap().remove("url");
                let old = self.browser.selected().to_owned();
                let mut result = Box::pin(self.browser.execute(p.clone())).await?;
                // A background page deliberately leaves the selection
                // untouched. Configure and navigate only the returned ID.
                let id = result["tab"]
                    .as_str()
                    .context("missing created tab")?
                    .to_owned();
                let configured=async {
                    let first=!self.initialized.contains(&name);
                    if !self.contexts.contains_key(&name) && (first || self.attached) {
                        profile.configure(self.browser.native_mut()?,(!name.is_empty()).then_some(name.as_str()),first).await?;
                    }
                    self.initialized.insert(name);
                    if let Some(url)=url{
                        Box::pin(self.browser.execute(json!({"action":"goto","url":url,"tab":id,"waitUntil":p["waitUntil"],"timeout":p["timeout"]}))).await?;
                    }
                    Ok::<_,anyhow::Error>(())
                }.await;
                if let Err(e) = configured {
                    let _ = self.browser.native_mut()?.close_page(&id).await;
                    if !old.is_empty() && p["background"] != true {
                        let _ = self.browser.native_mut()?.select(&old).await;
                    }
                    return Err(e);
                }
                if p["_realms"] == true {
                    let row =
                        Box::pin(self.browser.execute(json!({"action":"realms","tab":id}))).await?;
                    result["realms"] = row["result"].clone();
                    result["url"] = row["url"].clone();
                    if row["recordVideo"] == true {
                        result["recordVideo"] = json!(true)
                    }
                }
                return Ok(result);
            }
            "route-from-har" | "har-start" | "route" | "unroute" | "wait-for-url" => {
                let tab = p["tab"].as_str().unwrap_or(self.browser.selected());
                let name = p["context"]
                    .as_str()
                    .or_else(|| self.browser.context_name(tab));
                let profile = name
                    .and_then(|key| self.contexts.get(key))
                    .unwrap_or(&self.profile);
                // Resolve registration and removal against the same
                // context, including when another tab is selected.
                let keys: &[&str] = match action {
                    "har-start" => &["urlFilter"],
                    "route-from-har" => &["pattern", "url"],
                    "wait-for-url" => &["url"],
                    _ => &["pattern"],
                };
                for &key in keys {
                    if let Some(glob) = p[key].as_str() {
                        p[key] = json!(cyberhand_computer_use::browser::resolve_url_glob(
                            glob,
                            profile.base_url(),
                            false
                        )?);
                    }
                }
            }
            "goto" => {
                let tab = p["tab"].as_str().unwrap_or(self.browser.selected());
                let profile = self
                    .browser
                    .context_name(tab)
                    .and_then(|name| self.contexts.get(name))
                    .unwrap_or(&self.profile);
                profile.resolve_url(&mut p)?;
            }
            _ => {}
        }
        if p.get("_script").is_some()
            && let Session::Native(browser) = &mut self.browser
        {
            self.scripts.execute(browser, p).await
        } else {
            Box::pin(self.browser.execute(p)).await
        }
    }
}
