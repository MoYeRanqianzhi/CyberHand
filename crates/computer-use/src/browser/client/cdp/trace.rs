//! A remote Chromium trace is process-wide. Keep a private discovery
//! subscription from before start until after stop. A short-lived foreign
//! target must invalidate the recording even if it closed before stop.
use super::{PlaywrightBrowser, Store};
use crate::browser::{
    client::{commands::fields, transport::Release},
    session::ChromiumTracingOptions,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

pub(super) struct Recorder {
    run: Uuid,
    monitor: String,
    _detach: Release,
    // Store identities only. Neither the target metadata nor the
    // contents of an unverified recording reach script-visible state.
    unverified: HashSet<String>,
    failed: bool,
}

impl Recorder {
    pub(super) fn event(&mut self, id: &str, params: &Value) {
        if self.monitor != id {
            return;
        }
        let info = &params["targetInfo"];
        if !info.is_object() {
            return;
        }
        if let Some(native) = info["browserContextId"].as_str().filter(|v| v.len() <= 128)
            && self.unverified.len() < 512
        {
            self.unverified.insert(native.to_owned());
        } else {
            self.failed = true;
        }
    }

    pub(super) fn verified(&mut self, id: &str) {
        self.unverified.remove(id);
    }
    pub(super) fn closed(&mut self, id: &str) {
        self.failed |= self.monitor == id;
    }
}

impl Store {
    fn verify_trace(&mut self, run: Uuid) -> Result<()> {
        let trace = self
            .trace
            .as_mut()
            .filter(|t| t.run == run)
            .context("Chromium tracing is not running for this script")?;
        for native in self.contexts.values() {
            trace.unverified.remove(native);
        }
        ensure!(
            !trace.failed && trace.unverified.is_empty(),
            "cannot trace a browser with another controller's private context"
        );
        Ok(())
    }
}

// Drop the monitor on any failure, including cancellation during a
// start. Once started, the script owns it until stop or teardown.
struct TraceGuard<'a> {
    browser: &'a PlaywrightBrowser,
    run: Uuid,
    armed: bool,
}
impl Drop for TraceGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.browser
                .rpc
                .state(|s| s.cdp.trace.take_if(|t| t.run == self.run));
        }
    }
}

impl PlaywrightBrowser {
    async fn start_remote_trace(
        &self,
        tab: &str,
        p: &Value,
        run: Uuid,
        limit: Duration,
    ) -> Result<()> {
        ensure!(
            self.rpc.state(|s| s.cdp.trace.is_none()),
            "Chromium tracing is already running"
        );
        let options: ChromiumTracingOptions = serde_json::from_value(p.clone())?;
        // Validate categories before sending any browser-level request.
        options.config()?;
        let mut args = fields(p, "screenshots categories");
        if p["browserWide"] != true {
            let page = self.rpc.state(|s| s.guid(tab, "Page").map(String::from))?;
            args["page"] = json!({"guid":page});
        }
        self.discover_contexts(limit).await?;
        let mut detach = self.rpc.reserve_release().await?;
        let result = self
            .rpc
            .call(&self.root, "newBrowserCDPSession", json!({}), limit)
            .await?;
        let monitor = self.rpc.state(|s| -> Result<String> {
            let session = s.target(&result, "session", "CDPSession")?;
            ensure!(
                session.parent == self.root && !s.cdp.clients.contains_key(&session.id),
                "foreign trace monitor"
            );
            let id = session.id.clone();
            let guid = s.guid(&id, "CDPSession")?.to_owned();
            detach.arm(id.clone(), "CDPSession", "detach", json!({}));
            s.cdp.trace = Some(Recorder {
                run,
                monitor: id,
                _detach: detach,
                unverified: HashSet::new(),
                failed: false,
            });
            Ok(guid)
        })?;
        let mut guard = TraceGuard {
            browser: self,
            run,
            armed: true,
        };
        self.rpc
            .call(
                &monitor,
                "send",
                json!({"method":"Target.setDiscoverTargets","params":{"discover":true}}),
                limit,
            )
            .await?;
        let all = self
            .rpc
            .call(
                &monitor,
                "send",
                json!({"method":"Target.getBrowserContexts","params":{}}),
                limit,
            )
            .await?;
        let contexts = all["result"]["browserContextIds"]
            .as_array()
            .context("missing browser context list")?;
        self.rpc.state(|s| -> Result<()> {
            ensure!(
                contexts
                    .iter()
                    .all(|id| s.cdp.contexts.values().any(|v| v == id)),
                "cannot trace a browser with another controller's private context"
            );
            s.cdp.verify_trace(run)
        })?;
        self.rpc
            .call(&self.root, "startTracing", args, limit)
            .await?;
        guard.armed = false;
        Ok(())
    }

    async fn stop_remote_trace(
        &self,
        run: Uuid,
        limit: Duration,
        discard: bool,
    ) -> Result<Vec<u8>> {
        ensure!(
            self.rpc
                .state(|s| s.cdp.trace.as_ref().is_some_and(|t| t.run == run)),
            "Chromium tracing is not running for this script"
        );
        let _monitor = TraceGuard {
            browser: self,
            run,
            armed: true,
        };
        let mut delete = self.rpc.reserve_release().await?;
        let response = self
            .rpc
            .call(&self.root, "stopTracing", json!({}), limit)
            .await?;
        let id = self.rpc.state(|s| -> Result<_> {
            let artifact = s.target(&response, "artifact", "Artifact")?;
            ensure!(artifact.parent == self.root, "foreign performance trace");
            Ok(artifact.id.clone())
        })?;
        delete.arm(id.clone(), "Artifact", "delete", json!({}));
        let mut bytes = Vec::new();
        if !discard {
            // A context may have obtained its first page while tracing.
            // Never start copying the artifact before validating every
            // identity observed by the monitor.
            self.discover_contexts(limit).await?;
            self.rpc.state(|s| s.cdp.verify_trace(run))?;
            self.copy_artifact(&id, &mut bytes, limit, 64 << 20).await?;
        }
        Ok(bytes)
    }

    pub(super) async fn remote_trace(
        &self,
        tab: &str,
        p: &Value,
        run: Uuid,
        action: &str,
        limit: Duration,
    ) -> Result<Value> {
        match action {
            "cdp-tracing-start" => {
                self.start_remote_trace(tab, p, run, limit).await?;
                Ok(Value::Null)
            }
            "cdp-tracing-stop" => {
                let bytes = self.stop_remote_trace(run, limit, false).await?;
                self.rpc.state(|s| s.cdp.outputs.store(p, run, bytes))
            }
            "cdp-tracing-read" => self.rpc.state(|s| s.cdp.outputs.read(p, run)),
            _ => anyhow::bail!("unknown Chromium tracing operation"),
        }
    }

    pub(super) async fn release_remote_trace(&self, run: Option<Uuid>) {
        let active = self.rpc.state(|s| {
            s.cdp.outputs.release(run);
            s.cdp
                .trace
                .as_ref()
                .map(|t| t.run)
                .filter(|r| run.is_none_or(|id| id == *r))
        });
        if let Some(owner) = active {
            let _ = self
                .stop_remote_trace(owner, Duration::from_secs(3), true)
                .await;
        }
    }
}
