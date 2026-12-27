//! Browser controllers are keyed independently of their display names.
//! CLI command lines can reconnect through a local authenticated channel.
//! Embedded agents keep their instances in process and never share a
//! default tab, persistent profile or debugger endpoint with a sibling.
use crate::{agent, config::FileAccess};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{Approval, Browser, Engine, Extension, Invitation, Launch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
pub(crate) mod command;
mod debug;
pub(crate) mod host;
pub(crate) mod ipc;
pub(crate) mod mcp;
mod profile;
mod request;
mod review;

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
}

impl Controller {
    pub fn new(kind: &str, id: &str) -> Self {
        let key = format!("{:x}", Sha256::digest(format!("{kind}\0{id}")));
        Self {
            label: format!("{kind} {}", &key[..8]),
            key,
        }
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
    control: Option<review::Control>,
    debugger: debug::Debugger,
    registration: Option<host::Registration>,
    scripts: cyberhand_computer_use::browser::ScriptCommands,
    browser: Browser,
    profile: profile::Profile,
    label: String,
    last: Instant,
    attached: bool,
    // Track context names until disposal. New pages in a live context
    // inherit its current login state, including deliberate logouts.
    initialized: BTreeSet<String>,
    contexts: BTreeMap<String, profile::Profile>,
    uploads: Vec<tempfile::TempDir>,
    // A destination is only a hint to the same host which authorized
    // the recording. The browser and extension never handle file paths.
    video_names: BTreeMap<String, (Access, String)>,
}

type Slot = Rc<Mutex<Option<Instance>>>;
type Entries = BTreeMap<(String, String), Slot>;

#[derive(Default, Clone)]
pub(crate) struct Pool(
    Rc<RefCell<Entries>>,
    Option<host::Directory>,
    Rc<RefCell<request::Store>>,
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
            "persistent":self.profile.launch.profile.is_some(),"configuration":self.profile.name,
            "tabs":self.browser.tabs().len(),"selected":self.browser.selected(),"debug":self.debugger.status()})
    }
    fn expires(&self) -> Option<Instant> {
        (self.profile.idle_timeout != 0)
            .then(|| self.last + Duration::from_millis(self.profile.idle_timeout))
    }
}

impl Pool {
    pub async fn release_all(&self, owner: &Controller) {
        self.2.borrow_mut().retain(|(id, _), _| id != &owner.key);
        let names: Vec<_> = self
            .0
            .borrow()
            .keys()
            .filter(|(id, _)| id == &owner.key)
            .map(|(_, name)| name.clone())
            .collect();
        for name in names {
            self.release(owner, &name).await;
        }
    }

    pub async fn shutdown(&self) {
        let entries = std::mem::take(&mut *self.0.borrow_mut());
        futures_util::future::join_all(entries.into_values().map(|slot| async move {
            if let Some(entry) = slot.lock().await.take() {
                let _ = entry.browser.close().await;
            }
        }))
        .await;
    }
    pub async fn release(&self, owner: &Controller, name: &str) {
        self.release_run(owner, name, None).await
    }

    pub async fn release_run(&self, owner: &Controller, name: &str, run: Option<uuid::Uuid>) {
        if let Some(id) = run {
            self.2.borrow_mut().remove(&(owner.key.clone(), id));
        }
        let slot = self
            .0
            .borrow()
            .get(&(owner.key.clone(), name.to_owned()))
            .cloned();
        if let Some(slot) = slot
            && let Some(instance) = slot.lock().await.as_mut()
        {
            instance.scripts.release(&instance.browser, run);
            instance.debugger.release(run);
            if !instance.human_control() {
                instance.browser.release_input();
            }
        }
    }
    fn list(&self, controller: &Controller, all: bool) -> Value {
        let mut sessions = Vec::new();
        for ((owner, name), slot) in self.0.borrow().iter() {
            if owner != &controller.key && !all {
                continue;
            }
            if let Ok(locked) = slot.try_lock() {
                if let Some(instance) = locked.as_ref().filter(|i| i.browser.connected()) {
                    let mut row = instance.describe(name);
                    row["owned"] = json!(owner == &controller.key);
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
            .filter_map(|slot| slot.try_lock().ok()?.as_ref()?.expires())
            .min()
    }
    pub fn empty(&self) -> bool {
        self.0.borrow().is_empty()
    }

    pub async fn reap(&self) {
        let mut retired = Vec::new();
        self.0.borrow_mut().retain(|_, slot| {
            if Rc::strong_count(slot) > 1 {
                return true;
            }
            let Ok(mut state) = slot.try_lock() else {
                return true;
            };
            if state.as_ref().is_some_and(|i| {
                i.browser.connected() && i.expires().is_none_or(|t| t > Instant::now())
            }) {
                return true;
            }
            if let Some(entry) = state.take() {
                retired.push(entry.browser);
            }
            false
        });
        for browser in retired {
            let _ = browser.close().await;
        }
    }

    pub async fn close(&self, controller: &Controller) -> Result<()> {
        let owned: Vec<_> = self
            .0
            .borrow()
            .iter()
            .filter(|((owner, _), _)| owner == &controller.key)
            .map(|(_, slot)| slot.clone())
            .collect();
        let mut issue = None;
        for slot in owned {
            let mut guard = slot.lock().await;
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
    async fn workspace_call(
        &self,
        home: &Path,
        owner: &Controller,
        root: Option<&Path>,
        p: Value,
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
            return agent::browser::snapshot(root, FileAccess::Workspace, p).await;
        }
        let scripted = command::return_contents(&p);
        let (p, transfer, out) = if agent::browser::needs_files(&p) {
            let dir = root
                .context("browser file access requires --browser-root")?
                .to_owned();
            tokio::task::spawn_blocking(move || {
                agent::browser::prepare(&dir, FileAccess::Workspace, p)
            })
            .await??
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
        if let Some(root) = root
            && let Some(path) =
                agent::browser::video_output(root, FileAccess::Workspace, out, &action, &answer)?
        {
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
        mut p: Value,
        upload: Option<tempfile::TempDir>,
    ) -> Result<Value> {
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
        if (action.starts_with("api-") && action != "api-fetch")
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
        if action == "close-all" {
            self.close(owner).await?;
            return Ok(json!({"closed":true}));
        }
        let opening = matches!(action.as_str(), "open" | "attach");
        ensure!(
            !opening || p.get("browserId").is_none(),
            "open and attach create a new browser ID"
        );
        let key = (owner.key.clone(), name.clone());
        let slot = {
            let mut entries = self.0.borrow_mut();
            entries.retain(|_, v| {
                Rc::strong_count(v) > 1 || v.try_lock().map_or(true, |s| s.is_some())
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
        let mut state = slot.lock().await;
        if state.as_ref().is_some_and(|i| !i.browser.connected()) {
            *state = None;
        }
        if opening {
            ensure!(
                state.is_none(),
                "session {name} already open. Choose another name or close it first"
            );
            let profile = profile::Profile::parse(home, owner, &name, &p, access)?;
            // The browser's native profile lock is authoritative, including
            // when another controller runs in a different OS process.
            if let Some(path) = profile.launch.profile.as_ref() {
                for ((_, other), entry) in self.0.borrow().iter() {
                    if let Ok(other_state) = entry.try_lock()
                        && let Some(active) = other_state.as_ref()
                        && active.profile.launch.profile.as_ref() == Some(path)
                    {
                        bail!("profile is in use by {} / {other}", active.label);
                    }
                }
            }
            let label = format!("{} · {name}", owner.label);
            let mut browser = if action == "attach" {
                Box::pin(attach(&profile, &label, &p, access)).await?
            } else {
                Box::pin(Browser::launch(profile.launch.clone())).await?
            };
            let initial=async {
                profile.configure(&mut browser,None,true).await?;
                profile.seed(&mut browser).await?;
                if p.get("url").is_some() {
                    profile.resolve_url(&mut p)?;
                    Box::pin(browser.execute(json!({"action":"goto","url":p["url"],"waitUntil":p["waitUntil"],"timeout":p["timeout"]}))).await?;
                }
                Ok::<_,anyhow::Error>(())
            }.await;
            if let Err(error) = initial {
                let _ = browser.close().await;
                return Err(error);
            }
            let debugger = debug::Debugger::default();
            *state = Some(Instance {
                control: None,
                scripts: Default::default(),
                registration: self.1.as_ref().map(|directory| {
                    directory.register(
                        owner,
                        &name,
                        &browser,
                        action == "attach",
                        &profile,
                        debugger.clone(),
                    )
                }),
                debugger,
                browser,
                profile,
                label,
                last: Instant::now(),
                attached: action == "attach",
                initialized: BTreeSet::from([String::new()]),
                contexts: BTreeMap::new(),
                uploads: Vec::new(),
                video_names: BTreeMap::new(),
            });
            let entry = state.as_ref().unwrap();
            let mut row = entry.describe(&name);
            if entry
                .browser
                .recorded_video(entry.browser.selected())
                .is_some()
            {
                row["recordVideo"] = json!(true);
            }
            row["tab"] = json!(entry.browser.selected());
            row["result"] = json!({"tabs":entry.browser.tabs()});
            if p["_realms"] == true {
                row["baseURL"] = json!(entry.profile.base_url());
                row["result"]["userAgent"] = json!(entry.browser.user_agent());
                row["result"]["engine"] = json!(entry.browser.engine().family());
                row["realms"] = Box::pin(
                    state
                        .as_mut()
                        .unwrap()
                        .browser
                        .execute(json!({"action":"realms"})),
                )
                .await?["result"]
                    .take()
            }
            return Ok(row);
        }
        let entry = state
            .as_mut()
            .context("browser disconnected. Explicitly reopen the session")?;
        if let Some(expected) = p.get("browserId") {
            ensure!(
                expected == entry.browser.id(),
                "wrong or expired browser instance. List sessions again"
            );
        }
        ensure!(
            matches!(
                action.as_str(),
                "info" | "tab-list" | "debug-status" | "close" | "detach"
            ) || !entry.human_control(),
            "browser is under human control. Release it in the dashboard before continuing"
        );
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
            && entry.browser.owned()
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
        if let Some(wait) = entry.debugger.before(&action, &p, &tab)? {
            let id = entry.browser.id().to_owned();
            drop(state);
            wait.resume().await?;
            state = slot.lock().await;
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
            let instance = state.take().unwrap();
            let mut row = instance.describe(&name);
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
        if let Some(files) = upload {
            ensure!(
                entry.uploads.len() < 64,
                "file transfer limit for this browser reached"
            );
            entry.uploads.push(files);
        }
        let mut stop = entry.registration.as_ref().map(|reg| reg.stopped.clone());
        let response = tokio::select! {
            biased;
            _=async{
                if let Some(rx)=&mut stop {let _=rx.wait_for(|v|*v).await;}
                else{std::future::pending::<()>().await;}
            }=>Err(anyhow::anyhow!("browser stopped by user")),
            value=async{
                if action=="api-fetch" || p["apiTracing"]==true {Box::pin(self.browser_api(owner,entry,&mut p)).await}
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
            result["baseURL"] = json!(entry.profile.base_url());
            if !matches!(action.as_str(), "info" | "tab-list") {
                let context = result["tab"]
                    .as_str()
                    .and_then(|tab| entry.browser.context_name(tab));
                result["browserInfo"] = json!({
                    "context":context,"selected":entry.browser.selected(),
                    "product":entry.browser.product(),"engine":entry.browser.engine().family(),
                    "userAgent":entry.browser.user_agent()
                });
            }
        }
        result["session"] = json!(name);
        result["controller"] = json!(entry.label);
        Ok(result)
    }
}

impl Instance {
    async fn perform(&mut self, action: &str, mut p: Value) -> Result<Value> {
        match action {
            "get-config" => {
                return Ok(json!({"browserId":self.browser.id(),"result":self.profile.describe()}));
            }
            "context-new" => {
                let name = p["name"]
                    .as_str()
                    .context("expected a new context name")?
                    .to_owned();
                let profile = self.profile.context(&p["options"])?;
                let result = Box::pin(self.browser.execute(p)).await?;
                if let Err(e) = profile
                    .configure(&mut self.browser, Some(&name), true)
                    .await
                {
                    let _ = self.browser.close_context(&name).await;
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
                let url = p.as_object_mut().unwrap().remove("url");
                let old = self.browser.selected().to_owned();
                let mut result = Box::pin(self.browser.execute(p.clone())).await?;
                let id = self.browser.selected().to_owned();
                let configured=async {
                    let first=!self.initialized.contains(&name);
                    if !self.contexts.contains_key(&name) && (first || self.attached) {
                        profile.configure(&mut self.browser,(!name.is_empty()).then_some(name.as_str()),first).await?;
                    }
                    if first {profile.seed(&mut self.browser).await?;}
                    self.initialized.insert(name);
                    if let Some(url)=url{
                        Box::pin(self.browser.execute(json!({"action":"goto","url":url,"tab":id,"waitUntil":p["waitUntil"],"timeout":p["timeout"]}))).await?;
                    }
                    Ok::<_,anyhow::Error>(())
                }.await;
                if let Err(e) = configured {
                    let _ = self.browser.close_page(&id).await;
                    if !old.is_empty() {
                        let _ = self.browser.select(&old).await;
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
            "route-from-har" | "har-start" => {
                let tab = p["tab"].as_str().unwrap_or(self.browser.selected());
                let name = p["context"]
                    .as_str()
                    .or_else(|| self.browser.context_name(tab));
                let profile = name
                    .and_then(|key| self.contexts.get(key))
                    .unwrap_or(&self.profile);
                if let Some(base) = profile.base_url() {
                    for key in ["urlFilter", "pattern", "url"] {
                        if let Some(path) = p[key]
                            .as_str()
                            .filter(|s| !s.starts_with('*') && !s.contains("://"))
                        {
                            p[key] = json!(reqwest::Url::parse(base)?.join(path)?.as_str());
                        }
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
        if p.get("_script").is_some() {
            self.scripts.execute(&mut self.browser, p).await
        } else {
            Box::pin(self.browser.execute(p)).await
        }
    }
}

async fn attach(
    profile: &profile::Profile,
    label: &str,
    p: &Value,
    access: Access,
) -> Result<Browser> {
    let engine = profile.launch.browser;
    if let Some(url) = p["cdp"].as_str().or_else(|| p["endpoint"].as_str()) {
        ensure!(
            access == Access::Direct,
            "a debugger URL must be supplied by the host"
        );
        if url.starts_with("ws://") || url.starts_with("wss://") {
            return Browser::connect(url).await;
        }
        let mut endpoint = reqwest::Url::parse(url)?;
        ensure!(
            matches!(endpoint.scheme(), "http" | "https"),
            "use a CDP HTTP or WebSocket URL"
        );
        endpoint.set_path(&format!(
            "{}/json/version",
            endpoint.path().trim_end_matches('/')
        ));
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()?;
        let mut response = client.get(endpoint).send().await?.error_for_status()?;
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                data.len() + chunk.len() <= 65536,
                "CDP version response too large"
            );
            data.extend_from_slice(&chunk);
        }
        let info: Value = serde_json::from_slice(&data)?;
        return Browser::connect(
            info["webSocketDebuggerUrl"]
                .as_str()
                .context("no browser WebSocket")?,
        )
        .await;
    }
    let extension: Extension =
        serde_json::from_value(p.get("extension").cloned().unwrap_or(json!("cyberhand")))?;
    let options = Approval {
        name: label.into(),
        color: p["sessionColor"].as_str().map(String::from),
        no_tab_group: p["noTabGroup"] == true,
        background: p["background"] == true,
        close_tabs_on_disconnect: access == Access::Direct && p["closeTabsOnDisconnect"] == true,
        resume_group: access == Access::Direct && p["resumeSession"] == true,
    };
    let invitation = Invitation::new(extension, options).await?;
    invitation.open(
        if engine == Engine::Chromium {
            Engine::Chrome
        } else {
            engine
        },
        profile.launch.executable.as_deref(),
        p["profileDirName"].as_str().unwrap_or("Default"),
        profile.launch.profile.as_deref(),
    )?;
    invitation
        .accept(Duration::from_millis(
            p["timeout"].as_u64().unwrap_or(120_000).min(300_000),
        ))
        .await
}
