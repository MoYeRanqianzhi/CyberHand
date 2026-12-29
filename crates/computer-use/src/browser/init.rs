//! Each renderer assigns its own identifier to an initialization script.
//! Keep one public capability for the whole registration, including
//! future popups and out-of-process frames. Removal affects future
//! documents only. It cannot undo arbitrary effects in a loaded page.
use super::{
    Browser,
    actions::text,
    binding::Binding,
    events::{Effect, State, Target},
    record::Recording,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub(super) const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";
const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";

pub(super) struct Registration {
    pub id: Uuid,
    // Channel scripts and scripts referencing interpreter closures
    // cannot outlive their owner. Pure local source may be persistent.
    owner: Option<Uuid>,
    pub binding: Option<Binding>,
    pub clock: Option<super::clock::Model>,
    pub(super) recording: Option<Recording>,
    pub context: String,
    pub tab: Option<String>,
    source: String,
    // The opt-in console helper also applies to already loaded frames.
    // Ordinary startup scripts first execute on the next navigation.
    console: bool,
    // The instrumented page can only push data to this trace chunk.
    coverage: Option<String>,
    installed: HashMap<String, String>,
}

impl Registration {
    pub(super) fn for_coverage(context: String, owner: Option<Uuid>, id: Uuid) -> Self {
        let key = super::trace::coverage::key(id);
        Self {
            id,
            context,
            owner,
            tab: None,
            source: format!("({})({})", include_str!("trace/coverage.js"), json!(key)),
            coverage: Some(key),
            console: false,
            clock: None,
            recording: None,
            binding: None,
            installed: HashMap::new(),
        }
    }

    pub(super) fn for_recorder(context: String, run: Uuid, recorder: Recording) -> Self {
        Self {
            id: Uuid::new_v4(),
            owner: Some(run),
            context,
            tab: None,
            source: recorder.source(),
            console: false,
            recording: Some(recorder),
            coverage: None,
            binding: None,
            clock: None,
            installed: HashMap::new(),
        }
    }
    pub fn clock(context: String, tab: Option<String>, model: super::clock::Model) -> Self {
        Self {
            id: Uuid::new_v4(),
            owner: None,
            context,
            tab,
            source: model.source(),
            console: false,
            clock: Some(model),
            coverage: None,
            binding: None,
            recording: None,
            installed: HashMap::new(),
        }
    }

    pub fn recorder(&mut self, tab: &str) -> Option<&mut Recording> {
        self.recording
            .as_mut()
            .filter(|_| self.tab.as_deref() == Some(tab))
    }
    fn document(&self) -> bool {
        self.binding.as_ref().is_some_and(|b| b.document)
    }
    fn binding_params(&self, engine: super::Engine) -> Option<Value> {
        let mut params = self
            .binding
            .as_ref()
            .map(Binding::params)
            .or_else(|| self.recording.as_ref().map(Recording::params))
            .or_else(|| self.coverage.as_ref().map(|key| json!({"name":key})))?;
        if self.document() && engine.inspector() {
            params["document"] = json!(true);
        }
        Some(params)
    }
    pub fn applies(&self, t: &Target, owner: &str) -> bool {
        !t.storage_document
            && matches!(t.info.kind.as_str(), "page" | "iframe")
            && self.context == t.info.context
            && self.tab.as_deref().is_none_or(|tab| tab == owner)
    }
    fn params(&self, engine: super::Engine) -> Value {
        if self.clock.is_some() || self.console || self.coverage.is_some() {
            // A new page can already have a live about:blank document
            // when its session is first announced.
            json!({"source":self.source,"runImmediately":true})
        } else if let Some(rec) = &self.recording {
            let mut options = json!({"source":self.source,"runImmediately":true,"worldName":super::record::WORLD});
            // A WebKit user world can have several observing peers. Pass
            // the binding identity along with its script to the adapter.
            if engine == super::Engine::WebKit {
                options["recordingKey"] = json!(rec.key);
            }
            options
        } else if self.binding.is_some() {
            json!({"source":self.source,"runImmediately":true})
        } else {
            json!({"source":self.source})
        }
    }
}

impl State {
    // Firefox can execute the first popup document before attaching the
    // page session. Install its context scripts before window.open. Only
    // top-level windows with an opener use this early path, so private
    // storage documents never run application code.
    fn firefox_popups(&self, context: &str) -> Effect {
        let scripts = self
            .scripts
            .iter()
            .filter(|r| {
                r.context == context
                    && r.tab.is_none()
                    && r.binding.is_none()
                    && r.recording.is_none()
                    && r.coverage.is_none()
            })
            .map(|r| {
                let source = format!(
                    "if (globalThis.top===globalThis && globalThis.opener) {{\n{}\n}}",
                    r.source
                );
                json!({"script":source})
            })
            .collect::<Vec<_>>();
        (
            String::new(),
            "Browser.setInitScripts",
            json!({"browserContextId":context,"scripts":scripts}),
        )
    }

    // The order in this list is also the order of installation in a
    // fresh renderer. Carry the public token separately from CDP data.
    pub fn inherited_scripts(&self, session: &str) -> Vec<(Effect, Option<Uuid>)> {
        let Some(t) = self.find(session) else {
            return vec![];
        };
        let Some(owner) = self.page_owner(session) else {
            return vec![];
        };
        let mut commands = Vec::new();
        for r in self.scripts.iter().filter(|r| r.applies(t, &owner)) {
            if let Some(params) = r.binding_params(self.engine) {
                commands.push(((session.to_owned(), "Runtime.addBinding", params), None));
            }
            if !r.document() {
                commands.push(((session.to_owned(), ADD, r.params(self.engine)), Some(r.id)));
            }
        }
        commands
    }

    pub fn script_ready(&mut self, session: &str, id: Uuid, native: &str) -> Option<Effect> {
        // A hidden target can be identified after attachment but before
        // its bootstrap acknowledgement. It has a private script list.
        if self.find(session)?.storage_document {
            return None;
        }
        if let Some(script) = self.scripts.iter_mut().find(|r| r.id == id) {
            // Reinstalling keeps the public handle. Remove the old
            // native registration only after its replacement succeeded.
            script
                .installed
                .insert(session.to_owned(), native.to_owned())
                .filter(|old| old != native)
                .map(|old| (session.to_owned(), REMOVE, json!({"identifier":old})))
        } else {
            // The script may have been disposed between the attachment
            // event and this acknowledgement from the renderer.
            Some((session.to_owned(), REMOVE, json!({"identifier":native})))
        }
    }

    pub fn retire_scripts(&mut self, retired: &[String]) {
        self.scripts.retain_mut(|r| {
            r.installed.retain(|sid, _| !retired.contains(sid));
            r.tab
                .as_ref()
                .is_none_or(|id| self.targets.iter().any(|t| t.info.id == *id))
        });
    }

    // A temporary inspector page inherits scripts when it attaches.
    // Its blank bootstrap is replaced before the storage navigation and
    // close is asynchronous. Never issue a second removal to a renderer
    // whose destructor has already requested that it be closed.
    pub fn isolate_storage_scripts(&mut self, session: &str) {
        for registration in &mut self.scripts {
            registration.installed.remove(session);
        }
    }
    pub fn forget_scripts(&mut self, context: &str) {
        self.scripts.retain(|r| r.context != context);
    }
    pub fn remove_script(&mut self, id: Uuid) -> Vec<Effect> {
        let Some(index) = self.scripts.iter().position(|r| r.id == id) else {
            return vec![];
        };
        let script = self.scripts.remove(index);
        self.calls.remove(id);
        let mut effects = Vec::new();
        if self.engine == super::Engine::Firefox
            && script.tab.is_none()
            && script.binding.is_none()
            && script.recording.is_none()
            && script.coverage.is_none()
        {
            effects.push(self.firefox_popups(&script.context));
        }
        for (sid, native) in &script.installed {
            effects.push((sid.clone(), REMOVE, json!({"identifier":native})));
        }
        if let Some(binding) = &script.binding {
            for target in &self.targets {
                if self
                    .page_owner(&target.session)
                    .is_some_and(|owner| script.applies(target, &owner))
                {
                    binding.cleanup(self, &target.session, &mut effects);
                }
            }
        }
        if let Some(key) = &script.coverage {
            for target in self.targets.iter().filter(|t| script.applies(t, "")) {
                effects.push((
                    target.session.clone(),
                    "Runtime.removeBinding",
                    json!({"name":key}),
                ));
                for world in target.worlds.values() {
                    effects.push((
                        target.session.clone(),
                        "Runtime.evaluate",
                        json!({
                            "expression":format!("globalThis[{}]?.dispose?.()", json!(key)),
                            "contextId":world,"returnByValue":true
                        }),
                    ));
                }
            }
        }
        if let Some(recorder) = &script.recording {
            for target in &self.targets {
                if self
                    .page_owner(&target.session)
                    .is_some_and(|owner| script.applies(target, &owner))
                {
                    recorder.cleanup(target, &mut effects);
                }
            }
        }
        effects
    }
    // A new document can run its startup scripts before the host sees
    // the commit event. Mount evaluate callbacks only in an explicit
    // evaluation of their own frame, never in the page bootstrap list.
    pub fn evaluation_source(&self, session: &str, run: Uuid, names: &Value) -> Result<String> {
        let Some(names) = names.as_array() else {
            return Ok(String::new());
        };
        let owner = self.page_owner(session);
        let mut source = String::new();
        let mut seen = std::collections::HashSet::new();
        for name in names {
            let Some(reg) = self.scripts.iter().find(|s| {
                s.tab.is_some()
                    && s.tab == owner
                    && s.binding
                        .as_ref()
                        .is_some_and(|b| b.document && b.run == run && b.name == *name)
            }) else {
                anyhow::bail!("Evaluation callback expired");
            };
            if seen.insert(reg.id) {
                source.push_str(&reg.source);
                source.push_str(";\n");
            }
        }
        Ok(source)
    }
    pub fn release_evaluations(&mut self, tab: &str) -> Vec<Effect> {
        let ids = self
            .scripts
            .iter()
            .filter(|s| {
                s.tab.as_deref() == Some(tab) && s.binding.as_ref().is_some_and(|b| b.document)
            })
            .map(|s| s.id)
            .collect::<Vec<_>>();
        ids.into_iter()
            .flat_map(|id| self.remove_script(id))
            .collect()
    }
    pub fn release_bindings(&mut self, run: Option<Uuid>) -> Vec<Effect> {
        let ids = self
            .scripts
            .iter()
            .filter(|r| {
                r.owner.is_some_and(|id| run == Some(id))
                    || r.binding
                        .as_ref()
                        .is_some_and(|b| run.is_none_or(|id| id == b.run))
                    || r.recording
                        .as_ref()
                        .and_then(|r| r.run)
                        .is_some_and(|owner| run.is_none_or(|id| id == owner))
            })
            .map(|r| r.id)
            .collect::<Vec<_>>();
        let mut cleanup: Vec<_> = ids
            .into_iter()
            .flat_map(|id| self.remove_script(id))
            .collect();
        if self.engine.inspector() {
            // Both inspectors replace a whole script list at a time.
            // Remove every callback from the next document in one write
            // per session before tearing down live document wrappers.
            let mut scripts: HashMap<String, Vec<Value>> = HashMap::new();
            cleanup.retain(|(session, method, params)| {
                if matches!(*method, REMOVE | "Runtime.removeBinding") {
                    scripts
                        .entry(session.clone())
                        .or_default()
                        .push(params.clone());
                    return false;
                }
                true
            });
            cleanup.splice(
                ..0,
                scripts.into_iter().map(|(session, items)| {
                    (session, "Inspector.retireScripts", Value::Array(items))
                }),
            );
        }
        cleanup
    }
}

// Cancellation during installation must also retire the registration,
// otherwise a later popup could receive a script that failed to install.
struct Installing<'a> {
    browser: &'a Browser,
    id: Option<Uuid>,
}

// Disposing removes the registration from State before contacting the
// renderers. If the caller disappears partway through, the remaining
// teardown still belongs to those sessions, including the pending call.
struct Disposing<'a> {
    browser: &'a Browser,
    pending: Vec<Effect>,
}

impl Drop for Disposing<'_> {
    fn drop(&mut self) {
        self.pending.reverse();
        self.browser
            .wire
            .release_all(std::mem::take(&mut self.pending));
    }
}
impl Drop for Installing<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.browser
                .wire
                .release_all(self.browser.wire.state(|s| s.remove_script(id)));
        }
    }
}
impl Browser {
    // A registration attempt resolves without creating a worker, even
    // in a nested frame. Leave existing profile data intact. A context
    // policy lives with its partition, not with an individual script run.
    pub(super) async fn block_service_workers(&self, name: Option<&str>) -> Result<()> {
        let wide = self.owned() || name.is_some();
        let tab = (!wide).then(|| self.selected().to_owned());
        let context = match tab.as_deref() {
            Some(id) => self.page(Some(id))?.context_id()?,
            None => self.context_id(name)?,
        };
        if !self.engine().inspector() {
            // A persistent profile can already have a controller. Bypass
            // its fetch handler only on the selected pages. The inspector
            // adapters reserve this protocol method for storage targets.
            let opts = json!({"contextWide":wide,"context":name.unwrap_or_default()});
            self.configure(self.selected(), "bypass-worker", &opts)
                .await?;
        }
        self.install_script(Registration {
            id: Uuid::new_v4(),
            owner: None,
            context,
            tab,
            source: r#"(() => {
                const proto = globalThis.ServiceWorkerContainer?.prototype
                if (!proto || typeof proto.register !== "function") return
                const report = console.warn.bind(console)
                Object.defineProperty(proto, "register", {
                    configurable: true, enumerable: true, writable: true,
                    async value(url) { report("Service Worker registration blocked by CyberHand") }
                })
            })()"#
                .into(),
            console: false,
            coverage: None,
            binding: None,
            clock: None,
            recording: None,
            installed: HashMap::new(),
        })
        .await
    }

    pub(super) async fn init_script(&self, tab: &str, p: &Value) -> Result<Value> {
        let wide = p["contextWide"] == true;
        ensure!(
            !wide || self.extension.is_none(),
            "context changes require a browser-wide connection"
        );
        let context = if wide {
            self.setting_context(tab, p)?
        } else {
            self.page(Some(tab))?.context_id()?
        };
        let target = (!wide).then(|| tab.to_owned());
        let recording = p["action"]
            .as_str()
            .is_some_and(|v| v.starts_with("recording-"));
        // A context export and an inspector both listen across pages.
        // Only the export belongs to this command family.
        // A CLI recording can span separate commands. In-script
        // recordings belong to that interpreter, even in a shared tab.
        let recorder_run = if recording && p.get("_script").is_some() {
            Some(super::callbacks::run_id(p)?)
        } else {
            None
        };
        let owned = |r: &Registration| {
            r.context == context
                && r.tab == target
                && r.recording
                    .as_ref()
                    .is_some_and(|rec| rec.program.is_some() == wide && rec.run == recorder_run)
        };
        let missing = if wide {
            "this context is not recording"
        } else {
            "this tab is not recording"
        };
        if p["action"] == "recording-read"
            || p["action"] == "recording-stop"
            || p["action"] == "remove-init-script"
        {
            if recording && self.engine() == super::Engine::WebKit {
                let key = self
                    .wire
                    .state(|s| {
                        s.scripts
                            .iter()
                            .find(|r| owned(r))
                            .map(|r| r.recording.as_ref().unwrap().key.clone())
                    })
                    .context(missing)?;
                for t in self.tabs().into_iter().filter(|t| {
                    t.context == context && target.as_ref().is_none_or(|id| *id == t.id)
                }) {
                    if let Ok(page) = self.page(Some(&t.id)) {
                        let result = self
                            .wire
                            .call(
                                &page.session,
                                "Inspector.flushRecording",
                                json!({"key":key}),
                            )
                            .await;
                        if self.page(Some(&t.id)).is_ok() {
                            result?;
                        }
                    }
                }
            }
            // Take the final snapshot and detach atomically. No late input
            // can enter the batch between the last read and disposal.
            let (output, effects) = self.wire.state(|s| -> Result<_> {
                let (id, output) = if recording {
                    let script = s.scripts.iter_mut().find(|r| owned(r)).context(missing)?;
                    (script.id, script.recording.as_mut().unwrap().snapshot(p))
                } else {
                    (Uuid::parse_str(text(p, "identifier")?)?, Value::Null)
                };
                if p["action"] == "recording-read" {
                    return Ok((output, Vec::new()));
                }
                ensure!(
                    s.scripts.iter().any(|r| r.id == id
                        && r.context == context
                        && r.tab == target
                        && r.recording.is_some() == recording
                        && r.clock.is_none()
                        && r.coverage.is_none()
                        && r.owner
                            .is_none_or(|owner| super::callbacks::run_id(p).ok() == Some(owner))
                        && r.binding
                            .as_ref()
                            .is_none_or(|b| super::callbacks::run_id(p).ok() == Some(b.run))),
                    "unknown initialization script in this scope"
                );
                Ok((output, s.remove_script(id)))
            })?;
            self.dispose_scripts(effects).await?;
            return Ok(output);
        }
        let console = p["action"] == "expose-console-api";
        if console {
            ensure!(wide, "the console API requires a browser context");
            let owner = self
                .guest
                .then(|| super::callbacks::run_id(p))
                .transpose()?;
            if self.wire.state(|s| {
                s.scripts.iter().any(|script| {
                    script.console && script.context == context && script.owner == owner
                })
            }) {
                return Ok(Value::Null);
            }
        }
        let id = Uuid::new_v4();
        let binding = (p["action"] == "expose-binding" || p["action"] == "route-websocket")
            .then(|| Binding::new(p, id))
            .transpose()?;
        let recording = if recording && wide {
            Some(Recording::context(self.engine(), id, recorder_run, p)?)
        } else if recording {
            Some(Recording::new(
                &self.page(Some(tab))?.attached(|t| t.info.url.clone())?,
                recorder_run,
            ))
        } else {
            None
        };
        let mut result = json!({"identifier":id.to_string()});
        let mut source = if console {
            // No Rust binding or callback is installed in the document.
            // The only configuration value is encoded as a JS string.
            let attribute = p["attribute"].as_str().unwrap_or("data-testid");
            ensure!(attribute.len() <= 256, "test id attribute too long");
            format!(
                "(()=>{{\n{}\n{}\nreturn ({}\n)({}, ({}\n), collectAria)}})()",
                include_str!("aria.js"),
                include_str!("aria_template.js"),
                include_str!("console.js"),
                json!(attribute),
                include_str!("selectors.js")
            )
        } else if let Some(rec) = &recording {
            rec.source()
        } else if let Some(b) = &binding {
            if p["noGlobal"] == true {
                result["callbackName"] = json!(b.name);
            }
            b.source(self.guest)
        } else if let Some(arg) = p.get("initArgument") {
            // JSON supplies only array literals and scalar data. Decode
            // property names and cycles inside each new document, using
            // exactly the same value graph as a normal evaluation.
            format!(
                "({}\n)(({})({},[]))",
                text(p, "code")?,
                include_str!("argument.js"),
                arg
            )
        } else {
            text(p, "code")?.to_owned()
        };
        if binding.is_none()
            && recording.is_none()
            && wide
            && self.engine() == super::Engine::Firefox
        {
            // Once attached, Firefox runs both context and page lists
            // on subsequent navigations. Each document owns its marker.
            let marker = json!(format!("__ch_init_{}", id.simple()));
            source = format!(
                "if (!Object.hasOwn(globalThis,{marker})) {{Object.defineProperty(globalThis,{marker},{{value:true}});\n{source}\n}}"
            );
        }
        let script = Registration {
            id,
            owner: (self.guest || p["runScoped"] == true)
                .then(|| super::callbacks::run_id(p))
                .transpose()?,
            context,
            tab: target,
            source,
            console,
            coverage: None,
            binding,
            clock: None,
            recording,
            installed: HashMap::new(),
        };
        self.install_script(script).await?;
        Ok(result)
    }

    // Disarm the native registration before releasing its isolated
    // worlds, including any session still reporting a final input.
    pub(super) async fn dispose_scripts(&self, effects: Vec<Effect>) -> Result<()> {
        let mut cleanup = Disposing {
            browser: self,
            pending: effects,
        };
        cleanup.pending.reverse();
        let mut first = None;
        while let Some((session, method, params)) = cleanup.pending.last() {
            if let Err(e) = self.wire.call(session, method, params.clone()).await
                && self.wire.state(|s| s.find(session).is_some())
                && first.is_none()
            {
                first = Some(e);
            }
            cleanup.pending.pop();
        }
        if let Some(e) = first {
            return Err(e);
        }
        Ok(())
    }

    pub(super) async fn install_script(&self, script: Registration) -> Result<()> {
        let id = script.id;
        let wide = script.tab.is_none();
        let clock = script.clock.is_some();
        let params = script.params(self.engine());
        let binding_params = script.binding_params(self.engine());
        let document = script.document();
        let (sessions, early) = self.wire.state(|s| -> Result<_> {
            if script.recording.is_some() && script.tab.is_some() {
                ensure!(
                    !s.scripts
                        .iter()
                        .any(|r| r.tab == script.tab && r.recording.is_some()),
                    "this tab already has an active recording"
                )
            }
            if let Some(rec) = script.recording.as_ref().filter(|r| r.program.is_some()) {
                ensure!(
                    !s.scripts.iter().any(|r| r.context == script.context
                        && r.recording.as_ref().is_some_and(|r| r.program.is_some())),
                    "this context already has an active recording"
                );
                s.journal
                    .record_context(&script.context, rec.feed.as_ref().unwrap());
            }
            if let Some(binding) = &script.binding {
                ensure!(
                    !s.scripts.iter().any(|other| other.context == script.context
                        && (script.tab.is_none()
                            || other.tab.is_none()
                            || script.tab == other.tab)
                        && other
                            .binding
                            .as_ref()
                            .is_some_and(|b| b.name == binding.name)),
                    "binding name already registered"
                );
            }
            ensure!(
                s.scripts.len() < 128
                    && s.scripts.iter().map(|r| r.source.len()).sum::<usize>()
                        + script.source.len()
                        <= 4 << 20,
                "too many browser initialization scripts"
            );
            let sessions = s
                .targets
                .iter()
                .filter(|t| {
                    s.page_owner(&t.session)
                        .is_some_and(|owner| script.applies(t, &owner))
                })
                .map(|t| t.session.clone())
                .collect::<Vec<_>>();
            ensure!(wide || !sessions.is_empty(), "page closed");
            let early = (s.engine == super::Engine::Firefox
                && wide
                && script.binding.is_none()
                && script.recording.is_none()
                && script.coverage.is_none())
            .then(|| script.context.clone());
            if script.clock.is_some() {
                s.scripts.insert(0, script);
            } else {
                s.scripts.push(script);
            }
            Ok((sessions, early.map(|context| s.firefox_popups(&context))))
        })?;
        let mut installing = Installing {
            browser: self,
            id: Some(id),
        };
        if let Some((sid, method, params)) = early {
            self.wire.call(&sid, method, params).await?;
        }
        for session in sessions {
            if let Some(params) = &binding_params {
                self.wire
                    .call(&session, "Runtime.addBinding", params.clone())
                    .await?;
            }
            if document {
                continue;
            }
            let result = self.wire.install(&session, id, params.clone()).await;
            if !self.wire.state(|s| s.find(&session).is_some()) {
                continue;
            }
            result?;
            if clock {
                // Native registrations execute in insertion order. A new
                // timeline must precede even an existing init script that
                // reads Date immediately or schedules a zero-delay timer.
                // Never re-run those scripts in the current document.
                let reorder = self.wire.state(|s| {
                    s.scripts
                        .iter()
                        .filter(|r| r.clock.is_none() && r.installed.contains_key(&session))
                        .map(|r| (r.id, r.params(s.engine)))
                        .collect::<Vec<_>>()
                });
                for (key, mut params) in reorder {
                    params["runImmediately"] = json!(false);
                    if let Err(e) = self.wire.install(&session, key, params).await
                        && self.wire.state(|s| s.find(&session).is_some())
                    {
                        return Err(e);
                    }
                }
            }
        }
        installing.id = None;
        Ok(())
    }
}

#[test]
fn storage_documents_are_not_live_script_destinations() {
    let mut state = State::default();
    let id = Uuid::new_v4();
    state.scripts.push(Registration {
        id,
        owner: None,
        context: String::new(),
        tab: None,
        source: String::new(),
        console: false,
        coverage: None,
        binding: None,
        clock: None,
        recording: None,
        installed: HashMap::new(),
    });
    for sid in ["regular", "early", "late"] {
        state.event(json!({"method":"Target.attachedToTarget","params":{
            "sessionId":sid,"targetInfo":{"type":"page","targetId":sid}
        }}));
        if sid != "late" {
            assert!(state.script_ready(sid, id, "native").is_none());
        }
        if sid != "regular" {
            state.targets.last_mut().unwrap().storage_document = true;
            state.isolate_storage_scripts(sid);
        }
    }
    assert!(state.script_ready("late", id, "native").is_none());
    assert_eq!(
        state.remove_script(id),
        vec![("regular".to_owned(), REMOVE, json!({"identifier":"native"}))]
    );
}
