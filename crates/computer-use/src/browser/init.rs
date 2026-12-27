//! Each renderer assigns its own identifier to an initialization script.
//! Keep one public capability for the whole registration, including
//! future popups and out-of-process frames. Removal affects future
//! documents only. It cannot undo arbitrary effects in a loaded page.
use super::{
    Browser,
    actions::text,
    binding::Binding,
    events::{Effect, State, Target},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub(super) const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";
const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";

pub(super) struct Registration {
    pub id: Uuid,
    pub binding: Option<Binding>,
    context: String,
    tab: Option<String>,
    source: String,
    installed: HashMap<String, String>,
}

impl Registration {
    pub fn applies(&self, t: &Target, owner: &str) -> bool {
        !t.storage_document
            && matches!(t.info.kind.as_str(), "page" | "iframe")
            && self.context == t.info.context
            && self.tab.as_deref().is_none_or(|tab| tab == owner)
    }
    fn params(&self) -> Value {
        if self.binding.is_some() {
            json!({"source":self.source,"runImmediately":true})
        } else {
            json!({"source":self.source})
        }
    }
}

impl State {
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
            if let Some(binding) = &r.binding {
                commands.push((
                    (session.to_owned(), "Runtime.addBinding", binding.params()),
                    None,
                ));
            }
            commands.push(((session.to_owned(), ADD, r.params()), Some(r.id)));
        }
        commands
    }

    pub fn script_ready(&mut self, session: &str, id: Uuid, native: &str) -> Option<Effect> {
        self.find(session)?;
        if let Some(script) = self.scripts.iter_mut().find(|r| r.id == id) {
            script
                .installed
                .insert(session.to_owned(), native.to_owned());
            None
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
    pub fn forget_scripts(&mut self, context: &str) {
        self.scripts.retain(|r| r.context != context);
    }
    fn remove_script(&mut self, id: Uuid) -> Vec<Effect> {
        let Some(index) = self.scripts.iter().position(|r| r.id == id) else {
            return vec![];
        };
        let script = self.scripts.remove(index);
        self.calls.remove(id);
        let mut effects = Vec::new();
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
        effects
    }
    pub fn release_bindings(&mut self, run: Option<Uuid>) -> Vec<Effect> {
        let ids = self
            .scripts
            .iter()
            .filter(|r| {
                r.binding
                    .as_ref()
                    .is_some_and(|b| run.is_none_or(|id| id == b.run))
            })
            .map(|r| r.id)
            .collect::<Vec<_>>();
        ids.into_iter()
            .flat_map(|id| self.remove_script(id))
            .collect()
    }
}

// Cancellation during installation must also retire the registration,
// otherwise a later popup could receive a script that failed to install.
struct Installing<'a> {
    browser: &'a Browser,
    id: Option<Uuid>,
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
        if p["action"] == "remove-init-script" {
            let id = Uuid::parse_str(text(p, "identifier")?)?;
            let effects = self.wire.state(|s| -> Result<_> {
                ensure!(
                    s.scripts.iter().any(|r| r.id == id
                        && r.context == context
                        && r.tab == target
                        && r.binding
                            .as_ref()
                            .is_none_or(|b| super::callbacks::run_id(p).ok() == Some(b.run))),
                    "unknown initialization script in this scope"
                );
                Ok(s.remove_script(id))
            })?;
            let mut first = None;
            for (session, method, params) in effects {
                if let Err(e) = self.wire.call(&session, method, params).await
                    && self.wire.state(|s| s.find(&session).is_some())
                    && first.is_none()
                {
                    first = Some(e);
                }
            }
            if let Some(e) = first {
                return Err(e);
            }
            return Ok(Value::Null);
        }
        let id = Uuid::new_v4();
        let binding = (p["action"] == "expose-binding" || p["action"] == "route-websocket")
            .then(|| Binding::new(p))
            .transpose()?;
        let binding_params = binding.as_ref().map(Binding::params);
        let source = if let Some(b) = &binding {
            b.source()
        } else {
            text(p, "code")?.to_owned()
        };
        let script = Registration {
            id,
            context,
            tab: target,
            source,
            binding,
            installed: HashMap::new(),
        };
        let params = script.params();
        let sessions = self.wire.state(|s| -> Result<_> {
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
            s.scripts.push(script);
            Ok(sessions)
        })?;
        let mut installing = Installing {
            browser: self,
            id: Some(id),
        };
        for session in sessions {
            if let Some(params) = &binding_params {
                self.wire
                    .call(&session, "Runtime.addBinding", params.clone())
                    .await?;
            }
            let result = self.wire.install(&session, id, params.clone()).await;
            if !self.wire.state(|s| s.find(&session).is_some()) {
                continue;
            }
            result?;
        }
        installing.id = None;
        Ok(json!({"identifier":id.to_string()}))
    }
}
