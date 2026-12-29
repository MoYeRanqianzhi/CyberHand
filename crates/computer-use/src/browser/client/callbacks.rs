//! Remote calls that can enter JavaScript are polled by the host. A
//! callback parks its original future and returns a one-use ticket. The
//! next command may answer the callback or perform nested page actions
//! without replaying the suspended navigation, input or evaluation.
use super::{
    PlaywrightBrowser, serialized,
    state::{Object, State},
};
use crate::browser::{actions::text, callbacks::run_id};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    time::Duration,
};
use uuid::Uuid;

pub(super) struct Pending {
    run: Uuid,
    input_tab: Option<String>,
    frame: Option<Uuid>,
    prompt: Option<(String, u64)>,
    cooperative: bool,
    // Only a callback handoff may have work awaiting a script reply.
    yielded: bool,
    future: Pin<Box<dyn Future<Output = Result<Value>> + Send>>,
    // Drop the active command before unregistering its checkpoint so
    // cancellation reaches the peer before it can resume the input.
    checkpoint: Option<Checkpoint>,
}

// The channel can ask for a pre-action check, but cannot execute a
// script closure. A temporary document-root handler forwards safe retry
// points to the original operation. The interpreter re-resolves its
// actual trigger locators there, including frame chains and custom
// engines, using the original action deadline and invocation limits.
struct Checkpoint {
    rpc: super::transport::Rpc,
    cleanup: super::transport::Release,
    tab: String,
    uid: u64,
    checking: bool,
}

impl Drop for Checkpoint {
    fn drop(&mut self) {
        self.rpc.state(|s| {
            s.callbacks
                .checkpoints
                .remove(&(self.tab.clone(), self.uid));
        });
    }
}

#[derive(Default)]
struct Signal {
    first_seen: bool,
    requested: bool,
}

impl State {
    pub(super) fn locator_trigger(&mut self, page: &str, p: &Value) -> Result<()> {
        let uid = p["uid"]
            .as_u64()
            .context("invalid locator handler identifier")?;
        let tab = self.object(page, "Page")?.id.clone();
        let Some(signal) = self.callbacks.checkpoints.get_mut(&(tab, uid)) else {
            // An in-flight trigger can outlive its operation. Do not
            // hand a late callback to a different command or script.
            self.effects.push((
                page.into(),
                "resolveLocatorHandlerNoReply",
                json!({"uid":uid,"remove":true}),
            ));
            return Ok(());
        };
        if !signal.first_seen {
            // The interpreter already checked the initial attempt.
            // A second callback here would double a noWaitAfter handler.
            signal.first_seen = true;
            self.effects.push((
                page.into(),
                "resolveLocatorHandlerNoReply",
                json!({"uid":uid}),
            ));
        } else {
            signal.requested = true;
        }
        Ok(())
    }
}

impl Checkpoint {
    async fn register(browser: &PlaywrightBrowser, p: &Value) -> Result<Option<Self>> {
        if p["_locatorChecks"] != true
            || p["force"] == true
            || p["_expect"] == true
            || p["action"] == "assertion-value"
        {
            return Ok(None);
        }
        let tab = p["tab"].as_str().unwrap_or(&browser.selected).to_owned();
        let rpc = browser.rpc.clone();
        let mut cleanup = rpc.reserve_release().await?;
        let page = rpc.state(|s| s.guid(&tab, "Page").map(String::from))?;
        let params = json!({"selector":"css=:root","noWaitAfter":true});
        let result = rpc
            .call(
                &page,
                "registerLocatorHandler",
                params,
                crate::browser::actions::duration(p),
            )
            .await?;
        let uid = result["uid"]
            .as_u64()
            .context("missing locator handler identifier")?;
        cleanup.arm(
            tab.clone(),
            "Page",
            "unregisterLocatorHandler",
            json!({"uid":uid}),
        );
        rpc.state(|s| -> Result<()> {
            ensure!(
                s.guid(&tab, "Page")? == page,
                "locator handler target closed"
            );
            let slot = s.callbacks.checkpoints.entry((tab.clone(), uid));
            ensure!(
                matches!(slot, std::collections::hash_map::Entry::Vacant(_)),
                "duplicate locator handler"
            );
            slot.or_default();
            Ok(())
        })?;
        Ok(Some(Self {
            rpc,
            cleanup,
            tab,
            uid,
            checking: false,
        }))
    }

    async fn requested(current: Option<&Self>) -> Result<()> {
        let Some(check) = current else {
            return std::future::pending().await;
        };
        let key = (check.tab.clone(), check.uid);
        check
            .rpc
            .wait(|s| {
                Ok(s.callbacks
                    .checkpoints
                    .get_mut(&key)
                    .and_then(|signal| std::mem::take(&mut signal.requested).then_some(())))
            })
            .await
    }

    async fn resume(&mut self, remove: bool) -> Result<()> {
        let page = self
            .rpc
            .state(|s| s.guid(&self.tab, "Page").map(String::from))?;
        self.rpc
            .call(
                &page,
                "resolveLocatorHandlerNoReply",
                json!({"uid":self.uid,"remove":remove}),
                super::DEFAULT,
            )
            .await?;
        if remove {
            self.cleanup.disarm()
        }
        self.checking = false;
        Ok(())
    }
}

struct Registration {
    run: Option<Uuid>,
    target: String,
    name: Option<String>,
    document: bool,
}

struct Invocation {
    run: Uuid,
    handler: String,
    call: String,
    ticket: String,
    delivered: bool,
}

struct Prompt {
    guid: String,
    data: Value,
    owner: Option<Uuid>,
}

#[derive(Default)]
pub(super) struct Callbacks {
    registrations: HashMap<String, Registration>,
    calls: VecDeque<Invocation>,
    prompts: HashMap<String, Prompt>,
    listeners: HashMap<String, HashSet<Uuid>>,
    checkpoints: HashMap<(String, u64), Signal>,
}

impl Callbacks {
    fn retire(&mut self, expired: impl Fn(&Registration) -> bool) -> Vec<String> {
        let mut ids = Vec::new();
        self.registrations.retain(|id, r| {
            let remove = expired(r);
            if remove {
                ids.push(id.clone());
            }
            !remove
        });
        ids
    }

    pub fn disposed(&mut self, guid: &str, o: &Object) {
        match o.kind.as_str() {
            "Disposable" => {
                self.registrations.remove(&o.id);
            }
            "BindingCall" => self.calls.retain(|c| c.ticket != o.id),
            "Dialog" => self.prompts.retain(|_, p| p.guid != guid),
            "Page" => {
                self.listeners.remove(guid);
                self.prompts.remove(guid);
            }
            _ => {}
        }
    }
}

// Missing registrations and overload are local failures of a single call.
// Reject the page promise instead of wedging the document or disconnecting
// unrelated contexts sharing this connection.
fn rejection(message: &str) -> Value {
    json!({"error":{"error":{"name":"Error","message":message,"stack":""}}})
}

impl State {
    pub(super) fn retire_document(&mut self, page: &str) {
        let expired = self.callbacks.retire(|r| r.document && r.target == page);
        for id in expired {
            if let Ok(guid) = self.guid(&id, "Disposable") {
                self.effects.push((guid.to_owned(), "dispose", json!({})));
            }
        }
    }

    pub(super) fn prompt(&mut self, context: &str, method: &str, p: &Value) -> Result<()> {
        let dialog = self.target(p, "dialog", "Dialog")?;
        let guid = self.guid(&dialog.id, "Dialog")?.to_owned();
        let Some(page) = dialog.init["page"]["guid"].as_str() else {
            return Ok(());
        };
        let Ok(tab) = self.tab(page) else {
            return Ok(());
        };
        ensure!(
            self.objects[page].parent == context,
            "dialog belongs to another context"
        );
        let page = page.to_owned();
        if method == "dialog" {
            let data = json!({"type":dialog.init["type"],"message":dialog.init["message"],
                "defaultPrompt":dialog.init["defaultValue"],"identifier":dialog.order});
            self.journal.push(&tab, "dialog", data.clone());
            self.callbacks.prompts.insert(
                page,
                Prompt {
                    guid,
                    data,
                    owner: None,
                },
            );
        } else if self
            .callbacks
            .prompts
            .get(&page)
            .is_some_and(|d| d.guid == guid)
        {
            let prompt = self.callbacks.prompts.remove(&page).unwrap();
            self.journal.push(&tab, "dialogclosed", prompt.data);
        }
        Ok(())
    }

    pub(super) fn binding(&mut self, source: &str, p: &Value) -> Result<()> {
        let object = self.target(p, "binding", "BindingCall")?;
        let frame = self.target(&object.init, "frame", "Frame")?;
        let page = self.object(&frame.parent, "Page")?;
        ensure!(
            source == frame.parent || source == page.parent,
            "foreign binding source"
        );
        let name = text(&object.init, "name")?;
        let handler = self
            .callbacks
            .registrations
            .iter()
            .find(|(_, r)| r.target == frame.parent && r.name.as_deref() == Some(name))
            .or_else(|| {
                self.callbacks
                    .registrations
                    .iter()
                    .find(|(_, r)| r.target == page.parent && r.name.as_deref() == Some(name))
            });
        // A page can invoke a function while the corresponding registration
        // is being removed. Such a call has no authority in another run.
        let call = self.guid(&object.id, "BindingCall")?.to_owned();
        let Some((handler, reg)) = handler.filter(|_| self.callbacks.calls.len() < 256) else {
            self.effects
                .push((call, "reject", rejection("browser callback unavailable")));
            return Ok(());
        };
        self.callbacks.calls.push_back(Invocation {
            run: reg.run.context("binding has no owner")?,
            handler: handler.clone(),
            call,
            ticket: object.id.clone(),
            delivered: false,
        });
        Ok(())
    }

    fn next_callback(
        &mut self,
        run: Uuid,
        prompt: Option<&(String, u64)>,
    ) -> Result<Option<Value>> {
        if let Some((tab, after)) = prompt
            && let Ok(page) = self.guid(tab, "Page").map(String::from)
            && let Some(d) = self.callbacks.prompts.get_mut(&page)
            && d.data["identifier"].as_u64().is_some_and(|id| id > *after)
            && d.owner.is_none()
        {
            d.owner = Some(run);
            return Ok(Some(json!({"kind":"dialog","tab":tab,"dialog":d.data})));
        }
        if let Some(task) = self.next_route(run) {
            return Ok(Some(task));
        }
        if let Some(task) = self.sockets.next(run) {
            return Ok(Some(task));
        }
        let Some(index) = self
            .callbacks
            .calls
            .iter()
            .position(|c| c.run == run && !c.delivered)
        else {
            return Ok(None);
        };
        let invocation = &self.callbacks.calls[index];
        let binding = self.object(&invocation.call, "BindingCall")?;
        let frame = self.target(&binding.init, "frame", "Frame")?;
        let tab = self.tab(&frame.parent)?;
        let args = serialized::arguments(&binding.init["args"])?;
        let data = json!({"handler":invocation.handler,"ticket":invocation.ticket,"tab":tab.id,
            "context":tab.context,"frame":frame.id,"args":args,"realms":self.realms(&tab.id)?});
        self.callbacks.calls[index].delivered = true;
        Ok(Some(data))
    }
}

impl PlaywrightBrowser {
    /// Execute a structured browser action. Explicit IDs always win over
    /// selection. Interpreters supply the run ID when enabling callbacks
    /// and release this run's resources through [Self::release].
    pub async fn execute(&mut self, mut p: Value) -> Result<Value> {
        crate::browser::actions::prepare_command(&mut p)?;
        let action = text(&p, "action")?;
        ensure!(
            p.get("browserId").is_none_or(|id| id == &self.id),
            "wrong or expired browser instance"
        );
        let continuing = matches!(action, "resume-operation" | "abandon-operation");
        let cooperative = p["_cooperative"] == true || p["_cdp"] == true || action == "cdp-send";
        if !continuing
            && ((p["_callbacks"] != true && !cooperative)
                || p.get("_script").is_none()
                || matches!(
                    action,
                    "context-new"
                        | "context-close"
                        | "tab-new"
                        | "tab-close"
                        | "tab-select"
                        | "bring-to-front"
                        | "expose-binding"
                        | "binding-answer"
                        | "dialog-accept"
                        | "dialog-dismiss"
                        | "add-init-script"
                        | "remove-init-script"
                        | "route"
                        | "unroute"
                        | "route-answer"
                        | "route-websocket"
                        | "unroute-websocket"
                        | "socket-action"
                        | "socket-answer"
                        | "debugger-events"
                        | "debugger-command"
                        | "cdp-events"
                        | "cdp-new"
                        | "cdp-detach"
                        | "cdp-tracing-start"
                        | "cdp-tracing-stop"
                        | "cdp-tracing-read"
                        | "recording-start"
                        | "recording-read"
                        | "recording-stop"
                        | "coverage-start"
                        | "coverage-stop"
                        | "video-start"
                        | "video-stop"
                        | "video-drain"
                        | "page-video-save"
                        | "page-video-delete"
                        | "page-video-path"
                        | "info"
                        | "tab-list"
                ))
        {
            return Box::pin(self.dispatch(p)).await;
        }
        let run = run_id(&p)?;
        let mut work = if continuing {
            let id = Uuid::parse_str(text(&p, "continuation")?)?;
            let mut work = {
                let mut pending = self.pending.lock().unwrap();
                ensure!(
                    pending.get(&id).is_some_and(|c| c.run == run),
                    "expired Playwright continuation"
                );
                pending.remove(&id).unwrap()
            };
            if action == "abandon-operation" {
                let yielded = work.yielded;
                drop(work);
                if !yielded {
                    self.release(Some(run)).await;
                }
                return Ok(json!({"browserId":self.id,"result":null}));
            }
            if let Some(id) = work.frame.take() {
                self.resume_frame(id).await?;
            }
            if let Some(check) = &mut work.checkpoint
                && check.checking
            {
                let remove = p["_locatorChecks"] != true;
                check.resume(remove).await?;
                if remove {
                    work.checkpoint = None
                }
            }
            work
        } else {
            ensure!(
                self.pending.lock().unwrap().len() < 32,
                "too many suspended browser commands"
            );
            let prompt = if p["_dialogs"] == true {
                let tab = p["tab"].as_str().unwrap_or(&self.selected);
                let page = self.rpc.state(|s| s.guid(tab, "Page").map(String::from))?;
                self.listen_dialogs(&page, run).await?;
                Some((tab.to_owned(), self.rpc.state(|s| s.sequence)))
            } else {
                None
            };
            // Page operations borrow only the wire, input and target IDs.
            // Session selection and context creation stay on the host.
            let mut rpc = self.rpc.clone();
            if p["_debugger"] == true && p["_site"]["file"].is_string() {
                rpc.site = Some(if p["_debugInternal"] == true {
                    Value::Null
                } else {
                    super::commands::fields(&p["_site"], "file line column")
                });
            }
            let mut view = Self {
                rpc,
                input: self.input.clone(),
                pending: Default::default(),
                id: self.id.clone(),
                root: self.root.clone(),
                playwright: self.playwright.clone(),
                engine: self.engine,
                version: self.version.clone(),
                user_agent: self.user_agent.clone(),
                contexts: self.contexts.clone(),
                private: Default::default(),
                reuse: Default::default(),
                selected: self.selected.clone(),
                slow_mo: self.slow_mo,
                allow_client_certificates: self.allow_client_certificates,
            };
            Pending {
                run,
                input_tab: crate::browser::actions::uses_input(action)
                    .then(|| p["tab"].as_str().unwrap_or(&self.selected).to_owned()),
                frame: None,
                prompt,
                cooperative,
                yielded: false,
                checkpoint: Box::pin(Checkpoint::register(self, &p)).await?,
                future: Box::pin(async move { view.dispatch(p).await }),
            }
        };
        let task = tokio::select! {
            biased;
            ready=self.rpc.wait(|s|s.next_callback(run,work.prompt.as_ref()))=>Some(ready?),
            result=&mut work.future=>return result,
            ready=Checkpoint::requested(work.checkpoint.as_ref())=>{
                ready?;
                work.checkpoint.as_mut().unwrap().checking=true;
                None
            }
            _=tokio::time::sleep(Duration::from_millis(25)),if work.cooperative=>None,
            // Poll the actual command first. Slow handlers on a page
            // that repaints continuously must still let it complete.
            ready=self.rpc.wait(|s|Ok(s.casts.take(run,None)))=>{
                let (id,task)=ready?;
                work.frame=Some(id);
                Some(task)
            }
        };
        let key = Uuid::new_v4();
        let mut out = json!({"browserId":self.id,"continuation":key.to_string()});
        work.yielded = task.is_none();
        if work.checkpoint.as_ref().is_some_and(|check| check.checking) {
            out["locatorCheck"] = json!(true);
        }
        if let Some(task) = task {
            if task["kind"] == "dialog" {
                work.cooperative = true;
            }
            out["tab"] = task["tab"].clone();
            out["callback"] = task;
        }
        self.pending.lock().unwrap().insert(key, work);
        Ok(out)
    }

    async fn listen_dialogs(&self, page: &str, run: Uuid) -> Result<()> {
        let needed = self.rpc.state(|s| {
            let runs = s.callbacks.listeners.entry(page.into()).or_default();
            let first = runs.is_empty();
            runs.insert(run);
            first
        });
        if needed {
            for event in ["dialogClosed", "dialog"] {
                self.rpc
                    .call(
                        page,
                        "updateSubscription",
                        json!({"event":event,"enabled":true}),
                        super::DEFAULT,
                    )
                    .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn callback_command(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        if action == "binding-answer" {
            let ticket = text(p, "ticket")?;
            let run = run_id(p)?;
            let (method, params) = if let Some(error) = p["error"].as_str() {
                ("reject", rejection(error))
            } else {
                (
                    "resolve",
                    json!({"result":{"value":serialized::encode(&p["arg"])?,"handles":[]}}),
                )
            };
            let guid = self.rpc.state(|s| -> Result<_> {
                let index = s
                    .callbacks
                    .calls
                    .iter()
                    .position(|c| c.ticket == ticket && c.delivered && c.run == run)
                    .context("binding ticket is expired or belongs to another script")?;
                let task = s.callbacks.calls.remove(index).unwrap();
                ensure!(
                    s.guid(ticket, "BindingCall")? == task.call,
                    "binding was replaced"
                );
                Ok(task.call)
            })?;
            self.rpc.call(&guid, method, params, limit).await?;
            return Ok(Value::Null);
        }
        let target = if p["contextWide"] == true {
            let id = self.scope(tab, p)?;
            self.rpc
                .state(|s| s.guid(id, "BrowserContext").map(String::from))?
        } else {
            self.rpc.state(|s| s.guid(tab, "Page").map(String::from))?
        };
        if action == "dialog" {
            return Ok(self.rpc.state(|s| {
                s.callbacks
                    .prompts
                    .get(&target)
                    .map(|d| d.data.clone())
                    .unwrap_or_default()
            }));
        }
        if matches!(action, "dialog-accept" | "dialog-dismiss") {
            let guid = self.rpc.state(|s| -> Result<_> {
                let d = s
                    .callbacks
                    .prompts
                    .get(&target)
                    .context("dialog already closed")?;
                ensure!(
                    p.get("identifier")
                        .is_none_or(|id| *id == d.data["identifier"])
                        && d.owner.is_none_or(|id| owner == Some(id)),
                    "dialog has changed or belongs to another script"
                );
                Ok(d.guid.clone())
            })?;
            let mut args = json!({});
            if let Some(text) = p["text"].as_str() {
                args["promptText"] = json!(text)
            }
            self.rpc
                .call(
                    &guid,
                    if action == "dialog-accept" {
                        "accept"
                    } else {
                        "dismiss"
                    },
                    args,
                    limit,
                )
                .await?;
            return Ok(Value::Null);
        }
        if action == "remove-init-script" {
            let id = text(p, "identifier")?;
            let guid = self.rpc.state(|s| -> Result<_> {
                let reg = s
                    .callbacks
                    .registrations
                    .get(id)
                    .context("registration expired")?;
                ensure!(
                    reg.target == target && reg.run.is_none_or(|id| owner == Some(id)),
                    "registration belongs to another target or run"
                );
                Ok(s.guid(id, "Disposable")?.to_owned())
            })?;
            self.rpc.call(&guid, "dispose", json!({}), limit).await?;
            self.rpc.state(|s| s.callbacks.registrations.remove(id));
            return Ok(Value::Null);
        }
        let hidden = p["noGlobal"] == true;
        let (method, args, name) = if action == "expose-binding" {
            // The server reserializes callbacks for the renderer. Only
            // functions with the protocol's reserved prefix survive it.
            let name = if hidden {
                format!("__pw_fn_{}", Uuid::new_v4().simple())
            } else {
                text(p, "name")?.to_owned()
            };
            ensure!(
                !name.is_empty() && name.len() <= 1024,
                "invalid binding name"
            );
            (
                "exposeBinding",
                json!({"name":name,"noGlobal":hidden}),
                Some(name),
            )
        } else {
            let code = text(p, "code")?;
            let source = if let Some(arg) = p.get("initArgument") {
                format!("({code}\n)(({})({arg},[]))", include_str!("../argument.js"))
            } else {
                code.to_owned()
            };
            ("addInitScript", json!({"source":source}), None)
        };
        let run = if name.is_some() || p["runScoped"] == true {
            Some(run_id(p)?)
        } else {
            None
        };
        self.rpc.state(|s| ensure_capacity(&s.callbacks))?;
        let mut result = json!({});
        if hidden {
            result["callbackName"] = json!(name)
        }
        let response = self.rpc.call(&target, method, args, limit).await?;
        let local = self.rpc.state(|s| -> Result<_> {
            let obj = s.target(&response, "disposable", "Disposable")?;
            let id = obj.id.clone();
            ensure!(
                !s.callbacks.registrations.contains_key(&id),
                "duplicate registration"
            );
            s.callbacks.registrations.insert(
                id.clone(),
                Registration {
                    run,
                    target,
                    name,
                    document: hidden && p["document"] == true && p["contextWide"] != true,
                },
            );
            Ok(id)
        })?;
        result["identifier"] = json!(local);
        Ok(result)
    }

    /// Cancel each suspended input on one tab before human takeover.
    /// Dropping the command requests cancellation from the peer. A
    /// pending video frame must still be acknowledged to resume capture.
    pub async fn interrupt_input(&self, tab: &str) -> Result<()> {
        self.cancel_where(|p| p.input_tab.as_deref() == Some(tab))
            .await
    }

    /// Cancel a suspended run while leaving completed browser objects
    /// available for teardown. An outstanding callback must also release
    /// the corresponding remote registrations to unblock the page.
    pub async fn interrupt_run(&self, run: Uuid) -> Result<()> {
        let unanswered = self
            .pending
            .lock()
            .unwrap()
            .values()
            .any(|p| p.run == run && !p.yielded);
        if unanswered {
            self.release(Some(run)).await;
            return Ok(());
        }
        self.release_owned_input(Some(run));
        self.cancel_where(|p| p.run == run).await
    }

    async fn cancel_where(&self, cancel: impl Fn(&Pending) -> bool) -> Result<()> {
        let mut frames = Vec::new();
        self.pending.lock().unwrap().retain(|_, p| {
            if !cancel(p) {
                return true;
            }
            frames.extend(p.frame);
            false
        });
        for frame in frames {
            self.resume_frame(frame).await?;
        }
        Ok(())
    }

    pub(super) async fn release_callbacks(&self, run: Option<Uuid>) {
        self.pending
            .lock()
            .unwrap()
            .retain(|_, p| run.is_some_and(|id| p.run != id));
        let ending = |id: Uuid| run.is_none_or(|only| only == id);
        let actions = self.rpc.state(|s| {
            let mut out = s.release_routes(run);
            out.extend(s.release_casts(run));
            s.recorder.release(run, &mut out);
            s.collectors.retain(|(page, stop), owner| {
                if owner.is_some_and(ending) {
                    out.push((page.clone(), *stop, json!({})));
                    return false;
                }
                true
            });
            for group in s.engines.values_mut() {
                group.release(run, &mut out);
            }
            out.extend(s.release_sockets(run, None));
            s.choosers.retain(|page, listener| {
                if ending(listener.run) {
                    out.push((
                        page.clone(),
                        "updateSubscription",
                        json!({"event":"fileChooser","enabled":false}),
                    ));
                    return false;
                }
                true
            });
            s.tool_listeners.retain(|page, owners| {
                owners.retain(|id| !ending(*id));
                if owners.is_empty() {
                    out.push((
                        page.clone(),
                        "updateSubscription",
                        json!({"event":"webmcpToolsUpdated","enabled":false}),
                    ));
                }
                !owners.is_empty()
            });
            s.callbacks.listeners.retain(|page, owners| {
                owners.retain(|id| !ending(*id));
                if owners.is_empty() {
                    for event in ["dialog", "dialogClosed"] {
                        let params = json!({"event":event,"enabled":false});
                        out.push((page.clone(), "updateSubscription", params));
                    }
                }
                !owners.is_empty()
            });
            for (page, d) in &s.callbacks.prompts {
                if d.owner.is_some_and(ending) || !s.callbacks.listeners.contains_key(page) {
                    let method = if d.data["type"] == "beforeunload" {
                        "accept"
                    } else {
                        "dismiss"
                    };
                    out.push((d.guid.clone(), method, json!({})));
                }
            }
            s.callbacks.calls.retain(|c| {
                if ending(c.run) {
                    out.push((c.call.clone(), "reject", rejection("script stopped")));
                    false
                } else {
                    true
                }
            });
            for id in s.callbacks.retire(|r| r.run.is_some_and(ending)) {
                if let Ok(guid) = s.guid(&id, "Disposable") {
                    out.push((guid.to_owned(), "dispose", json!({})));
                }
            }
            out
        });
        use futures_util::{StreamExt, stream};
        let release =
            stream::iter(actions).for_each_concurrent(16, |(target, method, args)| async move {
                let _ = self
                    .rpc
                    .call(&target, method, args, Duration::from_secs(1))
                    .await;
            });
        let _ = tokio::time::timeout(Duration::from_secs(3), release).await;
    }
}

fn ensure_capacity(callbacks: &Callbacks) -> Result<()> {
    ensure!(
        callbacks.registrations.len() < 512,
        "too many browser script registrations"
    );
    Ok(())
}
