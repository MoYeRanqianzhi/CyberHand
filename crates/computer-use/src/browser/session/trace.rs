//! Chromium's performance timeline is process-wide even when recorded
//! through a page. Give it a private attachment so cancelling the owner
//! retires its recorder and any IO stream along with the session.
use super::{Browser, CLOSED, CdpSession, Page, Sessions};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

/// Chromium DevTools performance trace settings. None selects the
/// timeline, frame, loading and script categories. Prefix a category
/// with '-' to exclude it. Screenshots are opt-in.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct ChromiumTracingOptions {
    #[serde(default)]
    pub screenshots: bool,
    pub categories: Option<Vec<String>>,
}

/// An active, browser-wide Chromium recording. Dropping the guard
/// discards the recording. Call [Self::stop] to collect its JSON bytes.
pub struct ChromiumTrace<'a> {
    client: CdpSession<'a>,
}

// Scripts assemble the returned Uint8Array a piece at a time. Keep
// unconsumed bytes in the host until the final read or run teardown.
struct Output {
    run: Uuid,
    data: Vec<u8>,
}

#[derive(Default)]
pub(in crate::browser) struct Outputs(std::collections::HashMap<Uuid, Output>);

impl Outputs {
    pub fn release(&mut self, run: Option<Uuid>) {
        self.0.retain(|_, o| run.is_some_and(|r| r != o.run));
    }

    pub fn store(&mut self, p: &Value, run: Uuid, bytes: Vec<u8>) -> Result<Value> {
        let size = bytes.len();
        ensure!(size > 0, "empty Chromium trace");
        ensure!(
            self.0.len() < 32
                && self.0.values().map(|o| o.data.len()).sum::<usize>() + size <= 64 << 20,
            "too many unconsumed Chromium trace bytes"
        );
        let id = Uuid::new_v4();
        let mut receipt =
            json!({"mime":"application/json","identifier":id.to_string(),"size":size});
        if p.get("path").is_some() || p.get("filename").is_some() {
            receipt["base64"] = Value::String(STANDARD.encode(&bytes));
        }
        self.0.insert(id, Output { run, data: bytes });
        Ok(receipt)
    }

    pub fn read(&mut self, p: &Value, run: Uuid) -> Result<Value> {
        let id = Uuid::parse_str(super::text(p, "identifier")?)?;
        let start = usize::try_from(p["offset"].as_u64().context("expected a trace offset")?)?;
        let output = self
            .0
            .get(&id)
            .filter(|o| o.run == run)
            .context("expired Chromium trace")?;
        ensure!(start < output.data.len(), "invalid trace offset");
        let end = (start + (512 << 10)).min(output.data.len());
        let encoded = STANDARD.encode(&output.data[start..end]);
        if end == output.data.len() {
            self.0.remove(&id);
        }
        Ok(json!({"base64":encoded}))
    }
}

pub(super) struct ScriptTrace {
    pub(super) run: Uuid,
    shared: bool,
    ready: bool,
}

impl Sessions {
    // Even a short-lived foreign target can be present in a screenshot
    // or profile event. Once seen, never publish that recording.
    pub(in crate::browser) fn trace_target(
        &mut self,
        context: &str,
        default: &str,
        owned: &std::collections::HashSet<String>,
    ) {
        for trace in self.channels.values_mut().filter_map(|c| c.trace.as_mut()) {
            if !super::visible(self.peers.get(&trace.run), Some(default), owned, context) {
                trace.shared = true;
            }
        }
    }

    pub(super) fn another_controller(&mut self) {
        for trace in self.channels.values_mut().filter_map(|c| c.trace.as_mut()) {
            trace.shared = true;
        }
    }
}

impl ChromiumTracingOptions {
    pub(in crate::browser) fn config(self) -> Result<Value> {
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        if let Some(categories) = self.categories {
            for item in categories {
                let name = item.strip_prefix('-').unwrap_or(&item);
                ensure!(
                    !name.is_empty() && !name.contains([',', '\0']),
                    "invalid tracing category"
                );
                if name == item {
                    include.push(item);
                } else {
                    exclude.push(name.to_owned());
                }
            }
        } else {
            exclude.push("*".to_owned());
            include.extend(
                [
                    "devtools.timeline",
                    "disabled-by-default-devtools.timeline",
                    "disabled-by-default-devtools.timeline.frame",
                    "disabled-by-default-devtools.timeline.stack",
                    "v8.execute",
                    "disabled-by-default-v8.cpu_profiler",
                    "blink.user_timing",
                    "loading",
                    "latencyInfo",
                    "toplevel",
                    "blink.console",
                ]
                .map(str::to_owned),
            );
        }
        if self.screenshots {
            include.push("disabled-by-default-devtools.screenshot".into());
        }
        Ok(json!({
            "transferMode":"ReturnAsStream","streamFormat":"json",
            "traceConfig":{"includedCategories":include,"excludedCategories":exclude,
                "recordMode":"recordUntilFull","traceBufferSizeInKb":32768}
        }))
    }
}

impl Browser {
    /// Start a Chromium performance trace on this connection, optionally
    /// using a specific page's attachment. Only one can run at a time.
    /// Native hosts must have permission to inspect the entire process.
    pub async fn start_tracing(
        &self,
        page: Option<&Page<'_>>,
        options: ChromiumTracingOptions,
    ) -> Result<ChromiumTrace<'_>> {
        self.begin_chromium_trace(page, options, None).await
    }

    async fn begin_chromium_trace(
        &self,
        page: Option<&Page<'_>>,
        options: ChromiumTracingOptions,
        run: Option<Uuid>,
    ) -> Result<ChromiumTrace<'_>> {
        let config = options.config()?;
        if let Some(page) = page {
            ensure!(
                std::ptr::eq(page.browser, self) && page.frame.is_none(),
                "expected a page from this browser"
            );
        }
        let target = page.map(|p| p.cdp_target(None)).transpose()?;
        let client = CdpSession::open(self, target, None).await?;
        if let Some(run) = run {
            self.wire.state(|s| -> Result<()> {
                ensure!(
                    s.owned,
                    "Chromium tracing requires a browser launched by this controller"
                );
                ensure!(
                    !s.sessions.channels.values().any(|c| c.trace.is_some()),
                    "Chromium tracing is already running"
                );
                ensure!(
                    !self.guest
                        || (s.sessions.dedicated
                            && !self.contexts.contains_key("")
                            && s.sessions.peers.contains_key(&run)),
                    "remote Chromium tracing requires a dedicated temporary browser"
                );
                ensure!(
                    s.sessions.peers.keys().all(|owner| *owner == run),
                    "cannot trace a browser shared with another controller"
                );
                s.sessions
                    .channels
                    .get_mut(&client.id.unwrap())
                    .context(CLOSED)?
                    .trace = Some(ScriptTrace {
                    run,
                    shared: false,
                    ready: false,
                });
                Ok(())
            })?;
            // Discovery reports new targets, but it cannot tell us about
            // an already populated context of another CDP connection.
            let contexts = self
                .wire
                .call("", "Target.getBrowserContexts", json!({}))
                .await?;
            let ids = contexts["browserContextIds"]
                .as_array()
                .context("missing browser context list")?;
            ensure!(
                self.wire.state(|s| {
                    let visible = |id: &str| {
                        super::visible(
                            s.sessions.peers.get(&run),
                            s.cdp_default.as_deref(),
                            &s.cdp_contexts,
                            id,
                        )
                    };
                    ids.iter().all(|id| id.as_str().is_some_and(visible))
                        && s.targets.iter().all(|t| visible(&t.info.context))
                }),
                "cannot trace a browser with another controller's private context"
            );
        }
        timeout(
            Duration::from_secs(15),
            client.send("Tracing.start", config),
        )
        .await
        .context("Chromium did not start tracing")??;
        Ok(ChromiumTrace { client })
    }

    pub(super) async fn chromium_trace_command(
        &self,
        tab: &str,
        start: bool,
        p: &Value,
        run: Uuid,
    ) -> Result<Value> {
        if start {
            let page = (p["browserWide"] != true)
                .then(|| self.page(Some(tab)))
                .transpose()?;
            self.start_script_trace(page.as_ref(), serde_json::from_value(p.clone())?, run)
                .await?;
            return Ok(Value::Null);
        }
        let bytes = self.stop_script_trace(run).await?;
        self.wire.state(|s| s.sessions.outputs.store(p, run, bytes))
    }

    pub(in crate::browser) async fn start_script_trace(
        &self,
        page: Option<&Page<'_>>,
        options: ChromiumTracingOptions,
        run: Uuid,
    ) -> Result<()> {
        let mut trace = self.begin_chromium_trace(page, options, Some(run)).await?;
        // Only a fully started recorder may be stopped. A peer can
        // pipeline two stops or stop while the native start is pending.
        self.wire.state(|s| -> Result<()> {
            let registration = s
                .sessions
                .channels
                .get_mut(&trace.client.id.unwrap())
                .and_then(|c| c.trace.as_mut())
                .context(CLOSED)?;
            registration.ready = true;
            Ok(())
        })?;
        trace.client.id.take();
        Ok(())
    }

    pub(in crate::browser) async fn stop_script_trace(&self, run: Uuid) -> Result<Vec<u8>> {
        let id = self
            .wire
            .state(|s| {
                s.sessions.channels.iter_mut().find_map(|(id, c)| {
                    let trace = c.trace.as_mut()?;
                    (trace.run == run && std::mem::take(&mut trace.ready)).then_some(*id)
                })
            })
            .context("Chromium tracing is not running for this script")?;
        let trace = ChromiumTrace {
            client: CdpSession {
                wire: &self.wire,
                id: Some(id),
            },
        };
        trace.stop().await
    }

    pub(super) fn chromium_trace_read(&self, p: &Value, run: Uuid) -> Result<Value> {
        self.wire.state(|s| s.sessions.outputs.read(p, run))
    }
}

impl ChromiumTrace<'_> {
    /// End the recording and return the original JSON stream, suitable
    /// for the Performance panel. A partial or oversized trace is an error.
    pub async fn stop(mut self) -> Result<Vec<u8>> {
        let bytes = timeout(Duration::from_secs(60), self.collect())
            .await
            .context("Chromium did not finish tracing")??;
        let id = self.client.id.context(CLOSED)?;
        self.client.wire.state(|s| -> Result<()> {
            let channel = s.sessions.live(id, None)?;
            ensure!(
                !channel.trace.as_ref().is_some_and(|t| t.shared),
                "Chromium trace discarded because another controller used this browser"
            );
            Ok(())
        })?;
        self.client.detach().await?;
        Ok(bytes)
    }

    async fn collect(&mut self) -> Result<Vec<u8>> {
        self.client.send("Tracing.end", json!({})).await?;
        let handle = loop {
            let event = self.client.next_event().await?.context(CLOSED)?;
            if event.method == "Tracing.tracingComplete" {
                ensure!(
                    event.params["dataLossOccurred"] != true,
                    "Chromium tracing buffer overflow"
                );
                break event.params["stream"]
                    .as_str()
                    .context("missing Chromium trace stream")?
                    .to_owned();
            }
        };
        let mut bytes = Vec::new();
        loop {
            let mut part = self
                .client
                .send("IO.read", json!({"handle":handle,"size":262144}))
                .await?;
            let Value::String(data) = part["data"].take() else {
                anyhow::bail!("missing trace data")
            };
            let last = part["eof"] == true;
            ensure!(last || !data.is_empty(), "empty trace stream chunk");
            if part["base64Encoded"] == true {
                STANDARD.decode_vec(data, &mut bytes)?;
            } else {
                bytes.extend_from_slice(data.as_bytes());
            }
            ensure!(bytes.len() <= 64 << 20, "Chromium trace exceeds 64 MiB");
            if last {
                break;
            }
        }
        self.client
            .send("IO.close", json!({"handle":handle}))
            .await?;
        Ok(bytes)
    }
}
