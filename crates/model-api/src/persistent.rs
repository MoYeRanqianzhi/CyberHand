//! Persistent reasoning uses a relative request setting and an absolute
//! Responses output item. The setting stays unchanged. Replaying the item
//! binds every subsequent call to the original budget, even after compact.
//! See https://developers.openai.com/api/docs/guides/persistent-reasoning

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::Notify;

pub(super) const WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

struct Deadline {
    item: Value,
    absolute: OffsetDateTime,
    end: Instant,
}

pub(super) struct Budget {
    limit: Instant,
    deadline: OnceLock<Deadline>,
    // One task owns this budget. Its watchdog also covers a tool that
    // is blocked on a child or user input with no HTTP request in flight.
    confirmed: Notify,
}

impl Budget {
    pub fn new() -> Self {
        Self {
            limit: Instant::now() + WINDOW,
            deadline: OnceLock::new(),
            confirmed: Notify::new(),
        }
    }

    pub fn remaining(&self) -> Result<Duration> {
        let end = self.deadline.get().map_or(self.limit, |d| d.end);
        let left = end.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "persistent reasoning deadline reached");
        Ok(left)
    }

    pub async fn expired(&self) {
        // notify_one retains the permit if the first item arrived while
        // the run future was still executing on this thread.
        if self.deadline.get().is_none() {
            let _ = tokio::time::timeout_at(self.limit.into(), self.confirmed.notified()).await;
        }
        if let Some(deadline) = self.deadline.get() {
            tokio::time::sleep_until(deadline.end.into()).await;
        }
    }

    pub fn apply(&self, body: &mut Value) -> Result<()> {
        // Retain native function tools, search and the encrypted reasoning
        // continuation used with store=false. The service runs the clock.
        body["reasoning"] = json!({"experimental":{"persistent":{"deadline":"24h"}}});
        if let Some(deadline) = self.deadline.get() {
            // Normal turns replay the exact output sequence. A manual
            // checkpoint, overflow recovery or broken first stream can
            // remove the original turn. Restore just the budget marker
            // before the remaining output, never the discarded actions.
            let input = body["input"]
                .as_array_mut()
                .context("missing Responses input")?;
            if !input.iter().any(|v| v["type"] == "reasoning_deadline") {
                input.insert(1.min(input.len()), deadline.item.clone());
            }
        }
        let tools = body["tools"]
            .as_array_mut()
            .context("persistent reasoning requires agent tools")?;
        tools.push(json!({"type":"clock"}));
        Ok(())
    }

    pub fn observe(&self, item: &Value) -> Result<()> {
        if item["type"] != "reasoning_deadline" {
            return Ok(());
        }
        ensure!(
            item["role"].is_null() && item.to_string().len() <= 4096,
            "invalid reasoning_deadline item"
        );
        let timestamp = item["deadline"]
            .as_str()
            .context("missing Responses reasoning_deadline.deadline")?;
        let absolute = OffsetDateTime::parse(timestamp, &Rfc3339)
            .context("invalid Responses reasoning_deadline timestamp")?;
        let saved = self.deadline.get_or_init(|| {
            // Convert once to a monotonic bound. Adjusting the system
            // clock or receiving a different item can never extend it.
            let now = Instant::now();
            let remaining =
                Duration::try_from(absolute - OffsetDateTime::now_utc()).unwrap_or_default();
            Deadline {
                item: item.clone(),
                absolute,
                end: self.limit.min(now + remaining.min(WINDOW)),
            }
        });
        self.confirmed.notify_one();
        ensure!(
            saved.absolute == absolute,
            "Responses changed the persistent reasoning deadline"
        );
        self.remaining()?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        // A generic gateway can silently drop an unfamiliar parameter.
        // Never start local work under an unconfirmed execution mode.
        ensure!(
            self.deadline.get().is_some(),
            "Responses did not confirm reasoning_deadline. Check gateway support or turn off persistent mode"
        );
        self.remaining()?;
        Ok(())
    }
}
