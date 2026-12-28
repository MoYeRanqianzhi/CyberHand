//! One short-lived rendezvous for each debugged test. A CLI peer must
//! know the random name and belong to the launching CLI controller.
//! The underlying browser stays in the worker pool, so a step or resume
//! reaches the original interpreter's breakpoint even across processes.
use super::{Access, Controller, LocalListener, Panels, Pool, exchange};
use crate::browser::{debug::Debugger, session_name};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    pin::Pin,
};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Inspector,
    Cli,
}

pub(super) fn binding(p: &Value) -> Option<&str> {
    let name = p["session"].as_str()?;
    let id = name.strip_prefix("tw-")?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(name)
}

pub(super) fn channel(name: &str) -> String {
    format!("test-browser-v1-{name}")
}

pub(in crate::browser) fn check_action(action: &str, access: Access) -> Result<()> {
    // Administrative commands must never reach the private worker
    // pool. In particular an inspecting client cannot re-publish a test
    // through the normal resident server or manage sibling sessions.
    ensure!(
        !matches!(
            action,
            "open"
                | "launch-server"
                | "connect"
                | "attach"
                | "close"
                | "detach"
                | "list"
                | "bind"
                | "unbind"
                | "show"
                | "close-all"
                | "kill-all"
                | "debug-hold"
                | "pause"
        ) && !action.starts_with("server-")
            && !action.starts_with("api-"),
        "test debug sessions support page inspection and debugger commands only"
    );
    ensure!(
        access == Access::Direct
            || !matches!(
                action,
                "resume" | "step-over" | "pause-next" | "pause-at" | "clear-breakpoint"
            ),
        "test breakpoints require a direct CLI command"
    );
    Ok(())
}

pub(super) struct Target {
    pub controller: Controller,
    pub owner: Controller,
    pub title: String,
    session: String,
    instance: String,
    debugger: Debugger,
    script: Uuid,
}
impl Drop for Target {
    fn drop(&mut self) {
        // A later case in this same worker can reuse the browser and
        // interpreter. It never inherits a pending single step.
        self.debugger.release(Some(self.script));
    }
}
impl Target {
    pub fn pin(&self, p: &mut Value, access: Access) -> Result<()> {
        if p["action"] == "connect" && p["binding"] == self.title && access == Access::Direct {
            p["action"] = json!("info");
            p.as_object_mut().unwrap().remove("binding");
        }
        ensure!(
            session_name(p)? == self.title
                && p.get("browserId").is_none_or(|id| id == &self.instance),
            "wrong or expired test browser"
        );
        let action = p["action"].as_str().context("missing browser action")?;
        check_action(action, access)?;
        p["session"] = json!(self.session);
        p["browserId"] = json!(self.instance);
        Ok(())
    }

    async fn serve(self, mut listener: LocalListener, home: PathBuf, pool: Pool) -> Result<()> {
        let mut pending = FuturesUnordered::new();
        let panels = Panels::default();
        loop {
            tokio::select! {
                pipe = listener.accept(), if pending.len() < 16 => {
                    // Each pipe can be dropped independently. None of
                    // them is detached from the owning worker future.
                    pending.push(Box::pin(exchange(pipe?, &home, pool.clone(), panels.clone(), Some(&self))));
                }
                _ = pending.next(), if !pending.is_empty() => {}
            }
        }
    }
}

type Service = Pin<Box<dyn Future<Output = Result<()>>>>;
#[derive(Default)]
pub(crate) struct Session {
    instance: Option<String>,
    service: Option<Service>,
    panel: Option<(watch::Sender<bool>, Service)>,
}
impl Session {
    // False is the headless, non-debug page.pause() no-op. The actual
    // launch settings are host-owned and may differ from test options.
    pub async fn prepare(
        &mut self,
        mode: Option<&(Mode, Controller)>,
        home: &Path,
        pool: &Pool,
        owner: &Controller,
        p: &Value,
    ) -> Result<bool> {
        let explicit = p["action"] == "pause";
        if !explicit && (mode.is_none() || self.service.is_some() || !Debugger::page_action(p)) {
            return Ok(true);
        }
        let instance = p["browserId"]
            .as_str()
            .context("missing test browser identity")?;
        if self.instance.as_deref() == Some(instance) {
            return Ok(true);
        }
        self.close().await;
        let session = session_name(p)?.to_owned();
        let slot = pool
            .0
            .borrow()
            .get(&(owner.key.clone(), session.clone()))
            .cloned()
            .context("no test browser to debug")?;
        let debugger = {
            let state = slot.state.lock().await;
            let entry = state.as_ref().context("test browser was closed")?;
            ensure!(entry.browser.id() == instance, "test browser was replaced");
            if mode.is_none() && !entry.profile.launch.headed {
                return Ok(false);
            }
            entry.debugger.clone()
        };
        let (mode, controller) = match mode {
            Some((mode, controller)) => (*mode, controller.clone()),
            None => (Mode::Inspector, Controller::cli(None)?),
        };
        let script = Uuid::parse_str(p["_site"]["run"].as_str().context("missing test script")?)?;
        let title = format!("tw-{}", Uuid::new_v4().simple());
        let listener = LocalListener::bind(home, &channel(&title))?;
        if mode == Mode::Inspector {
            let params = json!({"browserId":instance,"session":session,"inspector":true});
            let (panel, _) = Box::pin(Panels::default().start(pool, owner, &params)).await?;
            let stop = panel.stop_handle();
            self.panel = Some((stop, Box::pin(async move { panel.run().await.map(|_| ()) })));
        }
        debugger.arm(script);
        let target = Target {
            controller: controller.clone(),
            owner: owner.clone(),
            title: title.clone(),
            session,
            instance: instance.to_owned(),
            debugger,
            script,
        };
        self.instance = Some(instance.to_owned());
        self.service = Some(Box::pin(target.serve(
            listener,
            home.to_owned(),
            pool.clone(),
        )));
        eprintln!(
            "Test debugger ({})  ch browser attach {title}",
            controller.label
        );
        if controller != Controller::cli(None)? {
            eprintln!("Use the same --controller value after 'ch browser' in the second terminal.");
        }
        eprintln!("ch browser -s {title} debug-status");
        eprintln!("ch browser -s {title} step-over");
        eprintln!("ch browser -s {title} resume");
        Ok(true)
    }

    // Poll the debugger alongside interpreter waits and browser calls,
    // including a suspended call. No resident service owns these pages.
    pub async fn during<T>(&mut self, work: impl Future<Output = T>) -> Result<T> {
        let Some(service) = self.service.as_mut() else {
            return Ok(work.await);
        };
        tokio::pin!(work);
        loop {
            tokio::select! {
                value = &mut work => return Ok(value),
                result = &mut *service => {
                    result?;
                    anyhow::bail!("test debugger disconnected")
                }
                result = async { (&mut self.panel.as_mut().unwrap().1).await }, if self.panel.is_some() => {
                    self.panel.take();
                    result?;
                    eprintln!("Inspector closed. The test debugger remains available via CLI.");
                }
            }
        }
    }

    pub async fn close(&mut self) {
        self.service.take();
        self.instance.take();
        if let Some((stop, panel)) = self.panel.take() {
            let _ = stop.send(true);
            let _ = panel.await;
        }
    }
}
