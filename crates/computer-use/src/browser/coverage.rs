//! Chromium's profiler reports execution counts, while DOM/CSS reports
//! rule usage. Both protocols can lose the source when a renderer goes
//! away. Capture it on discovery, using a generation to isolate late
//! replies from later collections on the same tab.
use super::{
    Page,
    events::{Effect, State},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

pub(super) const HELPER_URL: &str = "cyberhand://internal/call.js";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CoverageKind {
    Js,
    Css,
}

/// Start a collector on the given page. With reset disabled, Chromium
/// can still retire JS execution counts during renderer process swaps.
#[derive(Clone, Copy, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CoverageOptions {
    pub reset_on_navigation: bool,
    pub report_anonymous_scripts: bool,
}
impl Default for CoverageOptions {
    fn default() -> Self {
        Self {
            reset_on_navigation: true,
            report_anonymous_scripts: false,
        }
    }
}

/// Intervals include the first UTF-16 code unit and exclude the last.
#[derive(Debug, Serialize, PartialEq)]
pub struct UsedRange {
    pub start: u64,
    pub end: u64,
}
#[derive(Debug, Serialize)]
pub struct StyleCoverage {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub ranges: Vec<UsedRange>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptCoverage {
    pub url: String,
    pub script_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub functions: Vec<FunctionCoverage>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionCoverage {
    pub function_name: String,
    pub is_block_coverage: bool,
    pub ranges: Vec<ExecutionCount>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionCount {
    pub start_offset: u64,
    pub end_offset: u64,
    pub count: u64,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum CoverageReport {
    Js(Vec<ScriptCoverage>),
    Css(Vec<StyleCoverage>),
}

struct Entry {
    url: String,
    source: Option<String>,
    sequence: u64,
    rules: Vec<UsedRange>,
}
struct Collection {
    id: Uuid,
    run: Option<Uuid>,
    options: CoverageOptions,
    files: BTreeMap<String, Entry>,
    pending: usize,
    retained: usize,
    overflow: bool,
    stopping: bool,
    checkpoint: bool,
}

impl Collection {
    // The renderer only retains rules for live style sheets. Accumulate
    // the deltas before a navigation and merge duplicates at export.
    fn add_rules(&mut self, rows: &[Value]) {
        for row in rows {
            if row["used"] == true
                && let (Some(id), Some(start), Some(end)) = (
                    row["styleSheetId"].as_str(),
                    row["startOffset"].as_u64(),
                    row["endOffset"].as_u64(),
                )
                && start < end
                && let Some(file) = self.files.get_mut(id)
            {
                self.retained += size_of::<UsedRange>();
                if self.retained > 32 << 20 {
                    self.overflow = true;
                    return;
                }
                file.rules.push(UsedRange { start, end });
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Coverage {
    js: Option<Collection>,
    css: Option<Collection>,
}
impl Coverage {
    fn slot(&mut self, kind: CoverageKind) -> &mut Option<Collection> {
        match kind {
            CoverageKind::Js => &mut self.js,
            CoverageKind::Css => &mut self.css,
        }
    }
    fn get(&self, kind: CoverageKind) -> Option<&Collection> {
        match kind {
            CoverageKind::Js => self.js.as_ref(),
            CoverageKind::Css => self.css.as_ref(),
        }
    }
    pub fn release(&mut self, session: &str, run: Option<Uuid>, out: &mut Vec<Effect>) {
        for kind in [CoverageKind::Js, CoverageKind::Css] {
            let slot = self.slot(kind);
            if slot
                .as_ref()
                .is_some_and(|c| c.run.is_some() && (run.is_none() || run == c.run))
            {
                *slot = None;
                out.extend(cleanup(session, kind, false));
            }
        }
    }
    pub fn navigate(&mut self) {
        for c in [&mut self.js, &mut self.css].into_iter().flatten() {
            if c.options.reset_on_navigation {
                c.files.clear();
                c.retained = 0;
                c.pending = 0;
                c.overflow = false;
            }
        }
    }
}

/// Metadata for a source request. Internal lookups never go through the
/// user-facing event queue or count against a script's operation budget.
pub(super) struct Source {
    pub session: String,
    pub method: &'static str,
    pub params: Value,
    lookup: Lookup,
}

enum Lookup {
    Text(CoverageKind, String, u64),
    Delta(Uuid),
}

impl Source {
    pub fn checkpoint(state: &mut State, session: &str) -> Option<Self> {
        let t = state.targets.iter_mut().find(|t| t.session == session)?;
        let c = t.coverage.css.as_mut()?;
        if c.options.reset_on_navigation || c.checkpoint || c.stopping || c.files.is_empty() {
            return None;
        }
        c.checkpoint = true;
        c.pending += 1;
        Some(Self {
            session: session.to_owned(),
            method: "CSS.takeCoverageDelta",
            params: json!({}),
            lookup: Lookup::Delta(c.id),
        })
    }
    pub fn discover(state: &mut State, event: &Value, capacity: bool) -> Option<Self> {
        let p = &event["params"];
        let (kind, id, url, method, key) = match event["method"].as_str()? {
            "Page.frameRequestedNavigation" | "Page.frameStartedNavigating" if capacity => {
                return Self::checkpoint(state, event["sessionId"].as_str()?);
            }
            "Debugger.scriptParsed" => (
                CoverageKind::Js,
                p["scriptId"].as_str()?,
                p["url"].as_str().unwrap_or(""),
                "Debugger.getScriptSource",
                "scriptId",
            ),
            "CSS.styleSheetAdded" => {
                let h = &p["header"];
                if h["origin"] == "user-agent" {
                    return None;
                }
                (
                    CoverageKind::Css,
                    h["styleSheetId"].as_str()?,
                    h["sourceURL"].as_str().unwrap_or(""),
                    "CSS.getStyleSheetText",
                    "styleSheetId",
                )
            }
            _ => return None,
        };
        let session = event["sessionId"].as_str()?;
        let t = state.targets.iter_mut().find(|t| t.session == session)?;
        let c = t.coverage.slot(kind).as_mut()?;
        if url == HELPER_URL
            || (url.is_empty()
                && (kind == CoverageKind::Css || !c.options.report_anonymous_scripts))
            || c.files.contains_key(id)
        {
            return None;
        }
        // Source text is optional. Keep the profile usable if a source
        // vanishes or exceeds the memory budget. Never silently omit an
        // entire script or sheet when the metadata limit is reached.
        if c.files.len() >= 8192 || c.retained + id.len() + url.len() > 32 << 20 {
            c.overflow = true;
            return None;
        }
        c.retained += id.len() + url.len();
        let sequence = state.sequence;
        c.files.insert(
            id.to_owned(),
            Entry {
                url: url.to_owned(),
                source: None,
                sequence,
                rules: Vec::new(),
            },
        );
        if !capacity || c.retained >= 24 << 20 {
            return None;
        }
        c.pending += 1;
        Some(Self {
            session: session.to_owned(),
            method,
            params: json!({(key):id}),
            lookup: Lookup::Text(kind, id.to_owned(), sequence),
        })
    }
    pub fn complete(self, state: &mut State, response: &mut Value) {
        let Some(t) = state.targets.iter_mut().find(|t| t.session == self.session) else {
            return;
        };
        let (kind, id, sequence) = match self.lookup {
            Lookup::Delta(id) => {
                if let Some(c) = t.coverage.css.as_mut().filter(|c| c.id == id) {
                    c.pending -= 1;
                    c.checkpoint = false;
                    if let Some(delta) = response["result"]["coverage"].as_array() {
                        c.add_rules(delta);
                    }
                }
                return;
            }
            Lookup::Text(kind, id, sequence) => (kind, id, sequence),
        };
        if let Some(c) = t.coverage.slot(kind).as_mut()
            && let Some(file) = c.files.get_mut(&id)
            && file.sequence == sequence
        {
            c.pending -= 1;
            let key = if kind == CoverageKind::Js {
                "scriptSource"
            } else {
                "text"
            };
            if let Value::String(text) = response["result"][key].take()
                && c.retained + text.len() <= 24 << 20
            {
                c.retained += text.len();
                file.source = Some(text);
            }
        }
    }
}

fn cleanup(session: &str, kind: CoverageKind, stopped: bool) -> Vec<Effect> {
    let methods = match kind {
        CoverageKind::Js => [
            "Profiler.stopPreciseCoverage",
            "Profiler.disable",
            "Debugger.disable",
        ],
        CoverageKind::Css => ["CSS.stopRuleUsageTracking", "CSS.disable", "DOM.disable"],
    };
    methods
        .into_iter()
        .skip(usize::from(stopped))
        .map(|m| (session.to_owned(), m, json!({})))
        .collect()
}

// A dropped start or stop operation must disable precisely the domains
// that it enabled. A completed start transfers that duty to the tab.
struct Guard<'p, 'b> {
    page: &'p Page<'b>,
    kind: CoverageKind,
    id: Uuid,
    armed: bool,
    stopped: bool,
}
impl Drop for Guard<'_, '_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed = self.page.mutate_coverage(self.kind, |slot| {
            Ok(slot.take_if(|c| c.id == self.id).is_some())
        });
        if matches!(removed, Ok(true)) {
            self.page.browser.wire.release_all(cleanup(
                &self.page.session,
                self.kind,
                self.stopped,
            ));
        }
    }
}

impl Page<'_> {
    fn mutate_coverage<R>(
        &self,
        kind: CoverageKind,
        op: impl FnOnce(&mut Option<Collection>) -> Result<R>,
    ) -> Result<R> {
        self.browser.wire.state(|state| {
            let t = state
                .targets
                .iter_mut()
                .find(|t| t.info.id == self.id && t.session == self.session)
                .context("coverage target closed")?;
            op(t.coverage.slot(kind))
        })
    }

    /// Start independent JS or CSS coverage on this tab. The initial
    /// document and subsequent navigations are included.
    pub async fn start_coverage(&self, kind: CoverageKind, options: CoverageOptions) -> Result<()> {
        ensure!(!self.browser.inspector(), "coverage requires Chromium");
        ensure!(self.frame.is_none(), "coverage requires a page");
        let id = Uuid::new_v4();
        self.mutate_coverage(kind, |slot| {
            ensure!(slot.is_none(), "coverage already started on this page");
            *slot = Some(Collection {
                id,
                run: self.run,
                options,
                files: BTreeMap::new(),
                retained: 0,
                pending: 0,
                overflow: false,
                stopping: false,
                checkpoint: false,
            });
            Ok(())
        })?;
        let mut guard = Guard {
            page: self,
            kind,
            id,
            armed: true,
            stopped: false,
        };
        match kind {
            CoverageKind::Js => {
                self.call("Debugger.enable", json!({})).await?;
                self.call("Debugger.setSkipAllPauses", json!({"skip":true}))
                    .await?;
                self.call("Profiler.enable", json!({})).await?;
                self.call(
                    "Profiler.startPreciseCoverage",
                    json!({"callCount":true,"detailed":true}),
                )
                .await?;
            }
            CoverageKind::Css => {
                self.call("DOM.enable", json!({})).await?;
                self.call("CSS.enable", json!({})).await?;
                self.call("CSS.startRuleUsageTracking", json!({})).await?;
            }
        }
        guard.armed = false;
        Ok(())
    }

    /// Stop one collector and return native execution counts or sorted,
    /// disjoint ranges of used CSS. The other collector remains active.
    pub async fn stop_coverage(&self, kind: CoverageKind) -> Result<CoverageReport> {
        let id = self.mutate_coverage(kind, |slot| {
            let c = slot
                .as_mut()
                .context("coverage is not running on this page")?;
            ensure!(
                !c.stopping && c.run == self.run,
                "coverage is in use by another operation"
            );
            c.stopping = true;
            Ok(c.id)
        })?;
        let mut guard = Guard {
            page: self,
            kind,
            id,
            armed: true,
            stopped: false,
        };
        let mut data = match kind {
            CoverageKind::Js => self.call("Profiler.takePreciseCoverage", json!({})).await?,
            CoverageKind::Css => {
                let data = self.call("CSS.stopRuleUsageTracking", json!({})).await?;
                guard.stopped = true;
                data
            }
        };
        // A reply can precede the last asynchronous source fetch.
        // Missing text is valid, so a slow renderer only gets a short
        // grace period and never keeps the profiler enabled indefinitely.
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            self.browser.wire.wait(|s| {
                s.find(&self.session)
                    .and_then(|t| t.coverage.get(kind))
                    .is_none_or(|c| c.id != id || c.pending == 0)
                    .then_some(())
            }),
        )
        .await;
        let mut files = self.mutate_coverage(kind, |slot| {
            let c = slot
                .as_mut()
                .filter(|c| c.id == id)
                .context("coverage was cancelled")?;
            if kind == CoverageKind::Css {
                c.add_rules(data["ruleUsage"].as_array().context("invalid rule usage")?);
            }
            ensure!(!c.overflow, "coverage metadata limit reached");
            Ok(std::mem::take(&mut c.files))
        })?;
        drop(guard);
        match kind {
            CoverageKind::Js => {
                let mut reports = vec![];
                for row in data["result"]
                    .as_array_mut()
                    .context("invalid execution counts")?
                {
                    let Some(id) = row["scriptId"].as_str().map(String::from) else {
                        continue;
                    };
                    if let Some(entry) = files.remove(&id) {
                        reports.push(ScriptCoverage {
                            url: entry.url,
                            script_id: id,
                            source: entry.source,
                            functions: serde_json::from_value(row["functions"].take())?,
                        });
                    }
                }
                Ok(CoverageReport::Js(reports))
            }
            CoverageKind::Css => {
                let reports = files
                    .into_values()
                    .map(|entry| {
                        let ranges = union(entry.rules);
                        StyleCoverage {
                            url: entry.url,
                            text: entry.source,
                            ranges,
                        }
                    })
                    .collect();
                Ok(CoverageReport::Css(reports))
            }
        }
    }
    pub(super) async fn coverage(&self, p: &Value) -> Result<Value> {
        let kind =
            serde_json::from_value(p["kind"].clone()).context("expected js or css coverage")?;
        match p["action"].as_str() {
            Some("coverage-start") => {
                self.start_coverage(kind, serde_json::from_value(p.clone())?)
                    .await?;
                Ok(Value::Null)
            }
            Some("coverage-stop") => Ok(serde_json::to_value(self.stop_coverage(kind).await?)?),
            _ => bail!("invalid coverage operation"),
        }
    }
}

fn union(mut ranges: Vec<UsedRange>) -> Vec<UsedRange> {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<UsedRange> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && last.end >= range.start
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range)
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn covered_intervals_are_sorted_and_disjoint() {
        let range = |start, end| UsedRange { start, end };
        assert_eq!(
            union(vec![
                range(22, 25),
                range(4, 8),
                range(8, 12),
                range(3, 6),
                range(5, 7)
            ]),
            vec![range(3, 12), range(22, 25)]
        );
    }
}
