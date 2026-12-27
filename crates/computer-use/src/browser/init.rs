//! Each renderer assigns its own identifier to an initialization script.
//! Keep one public capability for the whole registration, including
//! future popups and out-of-process frames. Removal affects future
//! documents only. It cannot undo arbitrary effects in a loaded page.
use super::{
    Browser,
    actions::text,
    events::{Effect, State, Target},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub(super) const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";
const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";

pub(super) struct Registration {
    id: Uuid,
    context: String,
    tab: Option<String>,
    source: String,
    installed: HashMap<String, String>,
}

impl Registration {
    fn applies(&self, t: &Target, owner: &str) -> bool {
        !t.storage_document
            && matches!(t.info.kind.as_str(), "page" | "iframe")
            && self.context == t.info.context
            && self.tab.as_deref().is_none_or(|tab| tab == owner)
    }
    fn params(&self) -> Value {
        json!({"source":self.source})
    }
}

impl State {
    // The order in this list is also the order of installation in a
    // fresh renderer. Carry the public token separately from CDP data.
    pub fn inherited_scripts(&self, session: &str) -> Vec<(Uuid, Value)> {
        let Some(t) = self.find(session) else {
            return vec![];
        };
        let Some(owner) = self.page_owner(session) else {
            return vec![];
        };
        self.scripts
            .iter()
            .filter(|r| r.applies(t, &owner))
            .map(|r| (r.id, r.params()))
            .collect()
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
        self.scripts
            .remove(index)
            .installed
            .into_iter()
            .map(|(session, native)| (session, REMOVE, json!({"identifier":native})))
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
            for (session, method, params) in self.browser.wire.state(|s| s.remove_script(id)) {
                self.browser.wire.release(&session, method, params);
            }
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
                    s.scripts
                        .iter()
                        .any(|r| r.id == id && r.context == context && r.tab == target),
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
        let script = Registration {
            id,
            context,
            tab: target,
            source: text(p, "code")?.to_owned(),
            installed: HashMap::new(),
        };
        let params = script.params();
        let sessions = self.wire.state(|s| -> Result<_> {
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
