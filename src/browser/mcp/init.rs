//! Host-supplied JavaScript runs once for a tab. An ordinary initializer
//! is released immediately. A wrapper or listener can keep lexical state
//! by suspending at a private host call until the next page operation.
use super::{Controller, Event, Gateway, Script, agent};
use crate::{
    browser::{Session, command, session_name},
    script::{Reply, Source},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};
use uuid::Uuid;

pub(in crate::browser) struct Program {
    code: String,
    sources: Arc<[Source]>,
    live: Cell<usize>,
}

impl Program {
    pub fn load(paths: &[PathBuf]) -> Result<Option<Rc<Self>>> {
        if paths.is_empty() {
            return Ok(None);
        }
        let (code, sources) = crate::cli::page_modules(paths)?;
        Ok(Some(Rc::new(Self {
            code,
            sources,
            live: Cell::new(0),
        })))
    }
}

struct Live {
    script: Script,
    next: Option<Reply>,
    methods: Vec<String>,
    callbacks: bool,
    program: Rc<Program>,
}
impl Live {
    // Only actions capable of running site code need to visit callback
    // handlers. Reading a snapshot must not service a paused operation.
    fn handles(&self, action: &str) -> bool {
        self.methods.iter().any(|s| s == action)
            || self.callbacks
                && matches!(
                    action,
                    "goto"
                        | "reload"
                        | "go-back"
                        | "go-forward"
                        | "eval"
                        | "click"
                        | "fill"
                        | "press"
                        | "type"
                        | "set-content"
                        | "wait-for"
                        | "wait-for-timeout"
                        | "wait-for-url"
                        | "wait-for-load-state"
                        | "wait-for-network-idle"
                        | "check"
                        | "uncheck"
                        | "select"
                        | "hover"
                )
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        self.program.live.set(self.program.live.get() - 1);
    }
}

enum State {
    Done,
    // While an invocation is suspended its Target owns a second
    // reference. If the IPC client disconnects, the next reap can
    // release outstanding routes and input without replaying setup.
    Running(Rc<Cell<Option<Uuid>>>),
    Failed(String),
    Live(Box<Live>),
}

#[derive(Default)]
pub(in crate::browser) struct Pages(BTreeMap<String, State>);

impl Pages {
    // Most page commands use the ordinary browser path. Only a new
    // page or a registered callback needs the script interpreter.
    pub(in crate::browser) fn needs(&self, tab: &str, action: &str) -> Result<bool> {
        Ok(match self.0.get(tab) {
            Some(State::Done) => false,
            Some(State::Running(_)) => bail!("page hook is busy or interrupted"),
            Some(State::Failed(message)) => bail!("{message}"),
            Some(State::Live(live)) => live.handles(action),
            None => !tab.is_empty(),
        })
    }

    // Closing a popup or an entire context does not necessarily issue a
    // tab-close command. Consult the actual browser before retaining JS.
    pub(in crate::browser) fn retire(&mut self, browser: &Session) -> Vec<Uuid> {
        let mut retired = Vec::new();
        self.0.retain(|tab, state| {
            if let State::Running(run) = state {
                if Rc::strong_count(run) != 1 {
                    return true;
                }
                retired.extend(run.take());
                *state = State::Failed("page hook interrupted. Reopen the tab".into());
            }
            if browser.check_tab(tab).is_ok() {
                return true;
            }
            if let State::Live(live) = state {
                retired.push(live.script.browser_run)
            }
            false
        });
        retired
    }
}

struct Signal {
    reply: Reply,
    data: Value,
    row: Option<Value>,
    callbacks: bool,
}

struct Target<'a> {
    owner: &'a Controller,
    session: &'a str,
    instance: String,
    tab: String,
    running: Rc<Cell<Option<Uuid>>>,
}

impl Target<'_> {
    // Use the same workspace and model-facing policies as a browser run,
    // but fix the session and browser to the page being initialized.
    async fn drive(
        &self,
        gateway: &Gateway,
        script: &mut Script,
        action: Option<&str>,
    ) -> Result<Signal> {
        let mut worker = gateway.clone();
        worker.init = None;
        worker.run.set(Some(script.browser_run));
        let mut row = None;
        let mut callbacks = false;
        loop {
            let mut call = match script.next().await {
                Event::Done(result) => {
                    result?;
                    bail!("page initializer stopped before returning to its host")
                }
                Event::Call(call) => call,
            };
            if call.name == "pageHook" {
                return Ok(Signal {
                    reply: call.reply,
                    data: call.args,
                    row,
                    callbacks,
                });
            }
            let p = &mut call.args;
            let op = p["action"].as_str().context("expected a page operation")?;
            ensure!(
                call.name == "browser"
                    && !matches!(
                        op,
                        "open"
                            | "attach"
                            | "connect"
                            | "launch-server"
                            | "close-all"
                            | "bind"
                            | "close"
                            | "detach"
                    )
                    && p.get("session").is_none_or(|v| v == self.session)
                    && p.get("browserId").is_none_or(|v| v == &self.instance),
                "page initialization is limited to its own browser"
            );
            // A paused operation first yields an event for a callback.
            // Its final row arrives on the resume request that follows it.
            let primary = Some(op) == action || (op == "resume-operation" && action.is_some());
            callbacks |= p["handler"] == true || matches!(op, "expose-binding" | "route-websocket");
            let bytes = command::return_contents(p);
            p["session"] = json!(self.session);
            p["browserId"] = json!(self.instance);
            // The interpreter replaces _site on every outbound call.
            // A wrapper invoking the original method must reach the
            // browser directly, never dispatch back to its own hook.
            p["_site"]["pageHook"] = Value::Bool(true);
            let result = Box::pin(worker.command(self.owner, call.args))
                .await
                .and_then(|out| {
                    ensure!(
                        command::within_result_limit(&out, bytes),
                        "page hook response too large"
                    );
                    if primary {
                        row = Some(out.clone())
                    }
                    Ok(out)
                });
            let _ = call
                .reply
                .send(result.map_err(|e| json!({"error":e.to_string()})));
        }
    }

    async fn start(&self, gateway: &Gateway, program: &Rc<Program>) -> Result<State> {
        let mut script = Script::page_hook(
            program.code.clone(),
            json!({"tab":self.tab}),
            program.sources.clone(),
        )?;
        let run = script.browser_run;
        self.running.set(Some(run));
        gateway.hook_run.set(Some(run));
        let start = async {
            let signal = self.drive(gateway, &mut script, None).await?;
            ensure!(
                signal.data["ready"] == true,
                "expected page initializer completion"
            );
            let methods: Vec<String> = serde_json::from_value(signal.data["changed"].clone())?;
            let callbacks = signal.callbacks || signal.data["events"] == true;
            if !callbacks && methods.is_empty() {
                return Ok(State::Done);
            }
            ensure!(
                program.live.get() < 16,
                "close a tab with a live page hook before opening another"
            );
            program.live.set(program.live.get() + 1);
            Ok(State::Live(Box::new(Live {
                script,
                next: Some(signal.reply),
                methods,
                callbacks,
                program: program.clone(),
            })))
        }
        .await;
        if !matches!(start, Ok(State::Live(_))) {
            gateway
                .pool
                .release_run(self.owner, self.session, Some(run))
                .await;
        }
        gateway.hook_run.set(None);
        start
    }

    async fn invoke(
        &self,
        gateway: &Gateway,
        live: &mut Live,
        p: &Value,
        action: &str,
    ) -> Result<Value> {
        // Resolve artifact paths at the normal file boundary. Only the
        // bytes returned by the final wrapper can be saved to that path.
        let capture = matches!(action, "screenshot" | "pdf");
        let (mut options, out) = if capture && agent::browser::needs_files(p) {
            let root = gateway
                .root
                .as_deref()
                .context("browser file access requires --browser-root")?;
            let (options, _, out) = agent::browser::prepare(root, gateway.files, p.clone())?;
            (options, out)
        } else {
            (p.clone(), None)
        };
        let fields = options.as_object_mut().unwrap();
        fields.retain(|key, _| {
            !key.starts_with('_')
                && !matches!(key.as_str(), "action" | "browserId" | "session" | "tab")
        });
        if capture {
            fields.remove("filename");
            fields.remove("path");
        }
        let next = live.next.take().context("page hook unavailable")?;
        next.send(Ok(json!({"action":action,"options":options})))
            .map_err(|_| anyhow::anyhow!("page hook stopped"))?;
        let signal = self.drive(gateway, &mut live.script, Some(action)).await?;
        live.next = Some(signal.reply);
        live.callbacks |= signal.callbacks;
        // Exceptions in one invocation are returned to that call. The
        // suspended hook remains available for the next operation.
        if let Some(message) = signal.data["error"].as_str() {
            bail!("{message}");
        }
        let mut row = signal.row.unwrap_or_else(|| {
            json!({"session":self.session,"controller":self.owner.label,
            "tab":self.tab,"browserId":self.instance,"result":null})
        });
        if let Some(bytes) = signal.data.get("base64") {
            ensure!(
                capture && bytes.is_string(),
                "expected a binary page result"
            );
            if !row["result"].is_object() {
                row["result"] = json!({})
            }
            row["result"]["base64"] = bytes.clone();
            if !row["result"]["mime"].is_string() {
                row["result"]["mime"] = if action == "pdf" {
                    json!("application/pdf")
                } else {
                    json!(format!("image/{}", p["type"].as_str().unwrap_or("png")))
                };
            }
        } else if let Some(value) = signal.data.get("value") {
            row["result"] = value.clone();
        }
        if let Some(path) = out {
            command::publish(&mut row, &path, action, command::return_contents(p), None)?;
        }
        Ok(row)
    }
}

impl Gateway {
    // Session startup supplies the only program. Reuse the same page
    // adapter for local CLI verbs without passing the direct caller's
    // launch or filesystem access to any nested script operation.
    pub(in crate::browser) fn for_hooks(
        home: &std::path::Path,
        pool: &crate::browser::Pool,
        program: Rc<Program>,
    ) -> Result<Self> {
        Ok(Self {
            pool: pool.clone(),
            init: Some(program),
            ..Self::new(home.to_owned(), Default::default())?
        })
    }

    pub(in crate::browser) fn defer_navigation(p: &mut Value) -> Option<Value> {
        let url = p.as_object_mut()?.remove("url")?;
        let mut goto = json!({"action":"goto","url":url});
        for key in ["waitUntil", "timeout"] {
            if let Some(value) = p.get(key) {
                goto[key] = value.clone();
            }
        }
        Some(goto)
    }

    pub(in crate::browser) async fn created(
        &self,
        owner: &Controller,
        mut row: Value,
        navigation: Option<Value>,
    ) -> Result<Value> {
        if row["tab"].as_str().is_some_and(|id| !id.is_empty()) {
            self.initialize_page(owner, &row, "initialize").await?;
            if let Some(mut goto) = navigation {
                for key in ["session", "tab", "browserId"] {
                    goto[key] = row[key].clone()
                }
                let result = Box::pin(self.command(owner, goto)).await?;
                row["url"] = result["url"].clone();
            }
            // Page setup can navigate or create a child frame. The
            // original blank-page metadata is no longer authoritative.
            let identity = json!({
                "action": "info",
                "session": row["session"],
                "browserId": row["browserId"],
                "tab": row["tab"],
                "_realms": true
            });
            let current = self
                .pool
                .call(&self.home, owner, super::Access::Tool, identity)
                .await?;
            if row["result"]["tabs"].is_array() {
                row["result"]["tabs"] = current["result"]["tabs"].clone()
            }
            if row.get("realms").is_some() {
                row["realms"] = current["realms"].clone()
            }
            if current["url"].is_string() {
                row["url"] = current["url"].clone()
            }
        }

        Ok(row)
    }

    pub(in crate::browser) fn page_action(action: &str) -> bool {
        !matches!(
            action,
            "list"
                | "info"
                | "tab-list"
                | "close"
                | "close-all"
                | "detach"
                | "tab-close"
                | "context-close"
                | "context-new"
                | "debug-status"
                | "resume"
                | "devices"
                | "get-config"
                | "config-print"
                | "launch-server"
                | "bind"
                | "unbind"
                | "server-close"
                | "server-status"
                | "resume-operation"
                | "abandon-operation"
        ) && !action.starts_with("api-")
    }

    pub(super) async fn initialized(
        &self,
        owner: &Controller,
        action: &str,
        mut p: Value,
    ) -> Result<Value> {
        if matches!(
            action,
            "open" | "attach" | "connect" | "tab-new" | "tab-select"
        ) {
            // Create the blank tab first. Setup may grant permissions,
            // intercept traffic or replace goto before the first request.
            let navigation = if matches!(action, "open" | "tab-new") {
                Self::defer_navigation(&mut p)
            } else {
                None
            };
            let row = self.submit(owner, action, p).await?;
            return self.created(owner, row, navigation).await;
        }
        if Self::page_action(action)
            && let Some(row) = self.initialize_page(owner, &p, action).await?
        {
            return Ok(row);
        }
        self.submit(owner, action, p).await
    }

    pub(in crate::browser) async fn initialize_page(
        &self,
        owner: &Controller,
        p: &Value,
        action: &str,
    ) -> Result<Option<Value>> {
        let program = self.init.as_ref().unwrap();
        let session = session_name(p)?;
        let Some(slot) = self
            .pool
            .0
            .borrow()
            .get(&(owner.key.clone(), session.to_owned()))
            .cloned()
        else {
            return Ok(None);
        };
        let (target, state) = {
            let mut guard = slot.state.lock().await;
            let Some(entry) = guard.as_mut() else {
                return Ok(None);
            };
            let controlled = entry.human_control();
            let tab = p["tab"]
                .as_str()
                .unwrap_or_else(|| entry.browser.selected());
            if tab.is_empty()
                || entry.browser.check_tab(tab).is_err()
                || p.get("browserId").is_some_and(|v| v != entry.browser.id())
                || !entry.page_hooks.needs(tab, action)?
            {
                return Ok(None);
            }
            let target = Target {
                owner,
                session,
                instance: entry.browser.id().into(),
                tab: tab.into(),
                running: Rc::default(),
            };
            let hooks = &mut entry.page_hooks.0;
            // A wrapper can supply its own response without issuing a
            // browser action. Observe takeover even on that path.
            ensure!(!controlled, "browser is under human control");
            let state = hooks.insert(tab.into(), State::Running(target.running.clone()));
            (target, state)
        };
        let mut state = match state {
            Some(state) => Ok(state),
            None => target
                .start(self, program)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to initialize page: {e}")),
        };
        let mut result = Ok(None);
        if let Ok(State::Live(live)) = &mut state
            && live.handles(action)
        {
            let run = live.script.browser_run;
            target.running.set(Some(run));
            self.hook_run.set(Some(run));
            match target.invoke(self, live, p, action).await {
                Ok(response) => result = Ok(Some(response)),
                // If the interpreter is still waiting, only this call
                // failed. File validation and JS exceptions are recoverable.
                Err(error) if live.next.is_some() => result = Err(error),
                Err(error) => {
                    self.pool.release_run(owner, session, Some(run)).await;
                    state = Err(error)
                }
            }
            self.hook_run.set(None);
        }
        let mut guard = slot.state.lock().await;
        let entry = guard
            .as_mut()
            .filter(|e| e.browser.id() == target.instance)
            .context("browser closed during page initialization")?;
        let state = match state {
            Ok(state) => state,
            Err(error) => {
                result = Err(anyhow::anyhow!("{error}"));
                State::Failed(error.to_string())
            }
        };
        entry.page_hooks.0.insert(target.tab, state);
        result
    }
}
