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
pub(super) struct Output {
    pub(super) run: Uuid,
    data: Vec<u8>,
}

pub(super) struct ScriptTrace {
    pub(super) run: Uuid,
    shared: bool,
}

impl Sessions {
    // Even a short-lived foreign target can be present in a screenshot
    // or profile event. Once seen, never publish that recording.
    pub(in crate::browser) fn foreign_target(&mut self) {
        for trace in self.channels.values_mut().filter_map(|c| c.trace.as_mut()) {
            trace.shared = true;
        }
    }
}

impl ChromiumTracingOptions {
    fn config(self) -> Result<Value> {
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
                s.sessions
                    .channels
                    .get_mut(&client.id.unwrap())
                    .context(CLOSED)?
                    .trace = Some(ScriptTrace { run, shared: false });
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
                self.wire.state(|s| ids
                    .iter()
                    .all(|id| id.as_str().is_some_and(|v| s.cdp_contexts.contains(v)))),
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
            let mut trace = self
                .begin_chromium_trace(page.as_ref(), serde_json::from_value(p.clone())?, Some(run))
                .await?;
            // The run owns the channel until stop or script teardown.
            trace.client.id.take();
            return Ok(Value::Null);
        }
        let id = self
            .wire
            .state(|s| {
                s.sessions.channels.iter().find_map(|(id, c)| {
                    c.trace
                        .as_ref()
                        .is_some_and(|t| t.run == run)
                        .then_some(*id)
                })
            })
            .context("Chromium tracing is not running for this script")?;
        let trace = ChromiumTrace {
            client: CdpSession {
                wire: &self.wire,
                id: Some(id),
            },
        };
        let bytes = trace.stop().await?;
        let size = bytes.len();
        let mut receipt =
            json!({"mime":"application/json","identifier":id.to_string(),"size":size});
        if p.get("path").is_some() || p.get("filename").is_some() {
            receipt["base64"] = Value::String(STANDARD.encode(&bytes));
        }
        self.wire.state(|s| -> Result<()> {
            let outputs = &mut s.sessions.outputs;
            ensure!(
                outputs.len() < 32
                    && outputs.values().map(|o| o.data.len()).sum::<usize>() + size <= 64 << 20,
                "too many unconsumed Chromium trace bytes"
            );
            outputs.insert(id, Output { run, data: bytes });
            Ok(())
        })?;
        Ok(receipt)
    }

    pub(super) fn chromium_trace_read(&self, p: &Value, run: Uuid) -> Result<Value> {
        let id = Uuid::parse_str(super::text(p, "identifier")?)?;
        let start = usize::try_from(p["offset"].as_u64().context("expected a trace offset")?)?;
        let chunk = self.wire.state(|s| -> Result<Vec<u8>> {
            let outputs = &mut s.sessions.outputs;
            let output = outputs
                .get(&id)
                .filter(|o| o.run == run)
                .context("expired Chromium trace")?;
            ensure!(start < output.data.len(), "invalid trace offset");
            let end = (start + (512 << 10)).min(output.data.len());
            let chunk = output.data[start..end].to_vec();
            if end == output.data.len() {
                outputs.remove(&id);
            }
            Ok(chunk)
        })?;
        Ok(json!({"base64":STANDARD.encode(chunk)}))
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
