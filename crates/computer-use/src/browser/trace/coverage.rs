//! Istanbul counters belong to a document, including subframes and popups.
//! Collect only from live application worlds in the traced context. Keep
//! untrusted JSON out of the event pump until the archive is compiled.
use super::{Browser, Chunk, Wire};
use crate::browser::{events::State, init::Registration};
use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

/// Instrumented source locations and hit counters for one application
/// file. Map values preserve Istanbul's optional and nested source ranges.
/// The path is an identifier from the application, never a host file grant.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IstanbulFileCoverage {
    pub path: String,
    pub statement_map: BTreeMap<String, Value>,
    pub fn_map: BTreeMap<String, Value>,
    pub branch_map: BTreeMap<String, Value>,
    #[serde(rename = "s")]
    pub statements: BTreeMap<String, u64>,
    #[serde(rename = "f")]
    pub functions: BTreeMap<String, u64>,
    #[serde(rename = "b")]
    pub branches: BTreeMap<String, Vec<u64>>,
}

/// Deterministically ordered Istanbul coverage, shared by the trace
/// recorder and offline report readers. Serializes as coverage-final.json.
#[derive(Default, Serialize)]
#[serde(transparent)]
pub struct IstanbulCoverage(BTreeMap<String, IstanbulFileCoverage>);

impl IstanbulCoverage {
    /// Read files by the application-provided source identifier.
    pub fn files(&self) -> &BTreeMap<String, IstanbulFileCoverage> {
        &self.0
    }

    /// Add a trace.coverage entry or a document delta. Missing hit counters
    /// are zero, and branch indexes refer to positions in the locations array.
    /// Limit the total size of input archives before calling this method.
    pub fn merge(&mut self, data: &[u8]) -> Result<()> {
        ensure!(
            data.len() <= super::LIMIT,
            "coverage entry exceeds trace limit"
        );
        let files: BTreeMap<String, IstanbulFileCoverage> = serde_json::from_slice(data)?;
        for (path, file) in files {
            let entry = self
                .0
                .entry(path.clone())
                .or_insert_with(|| IstanbulFileCoverage {
                    path,
                    ..Default::default()
                });
            merge_counts(
                &mut entry.statement_map,
                &mut entry.statements,
                file.statement_map,
                file.statements,
            );
            merge_counts(
                &mut entry.fn_map,
                &mut entry.functions,
                file.fn_map,
                file.functions,
            );
            for (id, range) in file.branch_map {
                let count = range["locations"].as_array().map_or(0, Vec::len);
                let hits = entry.branches.entry(id.clone()).or_default();
                hits.resize(count.max(hits.len()), 0);
                entry.branch_map.entry(id).or_insert(range);
            }
            for (id, counts) in file.branches {
                let hits = entry.branches.entry(id).or_default();
                hits.resize(counts.len().max(hits.len()), 0);
                for (sum, count) in hits.iter_mut().zip(counts) {
                    *sum = sum.saturating_add(count);
                }
            }
        }
        Ok(())
    }
}

fn merge_counts(
    ranges: &mut BTreeMap<String, Value>,
    totals: &mut BTreeMap<String, u64>,
    incoming: BTreeMap<String, Value>,
    counts: BTreeMap<String, u64>,
) {
    for (id, range) in incoming {
        totals.entry(id.clone()).or_default();
        ranges.entry(id).or_insert(range);
    }
    for (id, count) in counts {
        let sum = totals.entry(id).or_default();
        *sum = sum.saturating_add(count);
    }
}

pub(in crate::browser) fn key(id: Uuid) -> String {
    format!("__ch_coverage_{}", id.simple())
}

impl Chunk {
    fn append_coverage(&mut self, data: &str) {
        if !data.is_empty() && self.reserve(data.len() + 32) {
            self.coverage.push(data.to_owned());
        }
    }

    pub(super) fn coverage_bytes(&mut self) -> Result<Option<Vec<u8>>> {
        let mut data = IstanbulCoverage::default();
        for packet in self.coverage.drain(..) {
            if data.merge(packet.as_bytes()).is_err() {
                self.truncated = true;
            }
        }
        if data.files().is_empty() {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() > super::LIMIT {
            self.truncated = true;
            return Ok(None);
        }
        Ok(Some(bytes))
    }
}

impl State {
    pub(in crate::browser) fn coverage_event(&mut self, session: &str, params: &Value) {
        let Some(target) = self
            .targets
            .iter()
            .find(|t| t.session == session && !t.storage_document)
        else {
            return;
        };
        // The native session determines the context. A page cannot route
        // packets to a different controller by naming another binding.
        if let Some(trace) = self.traces.get_mut(&target.info.context)
            && trace.options.coverage
            && let Some(chunk) = trace.chunk.as_mut()
            && params["name"] == key(chunk.id)
            && let Some(data) = params["payload"].as_str()
        {
            chunk.append_coverage(data);
        }
    }
}

pub(super) async fn collect(wire: &Wire, context: &str, chunk: Uuid, page: Option<&str>) {
    let worlds = wire.state(|s| {
        s.targets
            .iter()
            .filter(|t| {
                t.info.context == context
                    && !t.storage_document
                    && t.dialog.is_none()
                    && matches!(t.info.kind.as_str(), "page" | "iframe")
                    && page.is_none_or(|tab| s.page_owner(&t.session).as_deref() == Some(tab))
            })
            .flat_map(|t| t.worlds.values().map(|&world| (t.session.clone(), world)))
            .take(512)
            .collect::<Vec<_>>()
    });
    let expression = format!("globalThis[{}]?.collect?.()", json!(key(chunk)));
    // A disappearing frame or modal dialog must not stall the rest of
    // the context. Sampling the existing worlds grants no user gesture.
    let _ = timeout(
        Duration::from_secs(2),
        stream::iter(worlds).for_each_concurrent(8, |(session, world)| {
            let params = json!({"expression":expression,"contextId":world,"returnByValue":true});
            async move {
                if let Ok(reply) = wire.call(&session, "Runtime.evaluate", params).await
                    && let Some(data) = reply["result"]["value"].as_str()
                {
                    wire.state(|s| {
                        if let Some(active) =
                            s.traces.get_mut(context).and_then(|t| t.chunk.as_mut())
                            && active.id == chunk
                        {
                            active.append_coverage(data);
                        }
                    });
                }
            }
        }),
    )
    .await;
}

// The trace is visible to the event pump during installation. A failed
// or cancelled start must retire only that generation and its binding.
pub(super) struct Installing<'a> {
    pub browser: &'a Browser,
    pub context: &'a str,
    pub script: Option<Registration>,
    pub id: Option<Uuid>,
}

impl Installing<'_> {
    pub async fn install(&mut self) -> Result<()> {
        if let Some(script) = self.script.take() {
            self.browser.install_script(script).await?;
        }
        Ok(())
    }
}

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let effects = self.browser.wire.state(|s| {
                if s.traces
                    .get(self.context)
                    .and_then(|trace| trace.chunk.as_ref())
                    .is_some_and(|chunk| chunk.id == id)
                {
                    s.traces.remove(self.context);
                }
                s.remove_script(id)
            });
            self.browser.wire.release_all(effects);
        }
    }
}
