//! A debugger belongs to a single remote context and one script run.
//! Channel events are buffered separately from page traffic so a busy
//! page cannot evict the notification that allows a script to resume.
use super::{PlaywrightBrowser, commands::fields};
use crate::browser::{actions::text, callbacks::run_id};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use uuid::Uuid;

pub(super) struct Subscription {
    owner: Uuid,
    context: String,
    armed: bool,
    paused: bool,
    updates: VecDeque<(Value, usize)>,
    bytes: usize,
}

impl Subscription {
    pub(super) fn push(&mut self, method: &str, data: Value) {
        let state = method == "pausedStateChanged";
        if state {
            self.paused = data["pausedDetails"].is_object();
            if self.paused {
                self.armed = false;
            }
        }
        let mut row = if state {
            json!({"event":"pausedstatechanged","value":data["pausedDetails"]})
        } else {
            json!({"event":"apicallsupdated","value":data["apiCalls"]})
        };
        let mut size = row.to_string().len();
        // A peer may attach large logs to a single API invocation.
        // Drop oversized logs and keep pause state even for long stacks.
        if size > 256 << 10 {
            if !state {
                return;
            }
            row["value"] = json!({"title":"Paused","location":{"file":""}});
            size = row.to_string().len();
        }
        while self.updates.len() >= 256 || self.bytes + size > 512 << 10 {
            let index = self
                .updates
                .iter()
                .position(|(item, _)| item["event"] == "apicallsupdated");
            if index.is_none() && !state {
                return;
            }
            self.bytes -= self.updates.remove(index.unwrap_or_default()).unwrap().1;
        }
        self.bytes += size;
        self.updates.push_back((row, size));
    }

    fn drain(&mut self) -> Value {
        self.bytes = 0;
        Value::Array(self.updates.drain(..).map(|(row, _)| row).collect())
    }
}

impl PlaywrightBrowser {
    pub(super) async fn debugger(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let context = self.scope(tab, p)?;
        let ctx = self
            .rpc
            .state(|s| s.guid(context, "BrowserContext").map(String::from))?;
        if action == "show-recorder" {
            // An interpreted script may configure the UI. Files, process
            // options and signal handlers on the peer remain host-only.
            let empty = json!({});
            let options = p.get("options").unwrap_or(&empty);
            ensure!(
                options
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| matches!(
                        k.as_str(),
                        "language"
                            | "mode"
                            | "pauseOnNextStatement"
                            | "testIdAttributeName"
                            | "device"
                            | "launchOptions"
                            | "contextOptions"
                            | "omitCallTracking"
                    ))),
                "unsupported remote recorder options"
            );
            ensure!(
                options
                    .get("mode")
                    .is_none_or(|v| v == "inspecting" || v == "recording"),
                "invalid recorder mode"
            );
            let (launch, context) = crate::browser::server::replay_options(options)?;
            let mut settings = options.clone();
            if options.get("launchOptions").is_some() {
                settings["launchOptions"] = launch;
            }
            if options.get("contextOptions").is_some() {
                settings["contextOptions"] = context;
            }
            self.rpc.call(&ctx, "showRecorder", settings, limit).await?;
            return Ok(Value::Null);
        }
        if action == "inspector-pause" {
            self.rpc
                .call(&ctx, "pause", json!({}), Duration::ZERO)
                .await?;
            return Ok(Value::Null);
        }
        let owner = run_id(p)?;
        let method = if action == "debugger-events" {
            None
        } else {
            Some(text(p, "method")?)
        };
        let params = match method {
            None | Some("requestPause" | "resume" | "next" | "enable") => json!({}),
            Some("runTo") => {
                let loc = &p["location"];
                let name = text(loc, "file")?;
                ensure!(
                    !name.is_empty()
                        && name.len() <= 8192
                        && ["line", "column"]
                            .iter()
                            .all(|key| loc.get(key).is_none_or(|v| v
                                .as_u64()
                                .is_some_and(|n| n > 0 && n <= u32::MAX as u64))),
                    "invalid debugger source position"
                );
                json!({"location":fields(loc,"file line column")})
            }
            _ => bail!("unknown debugger command"),
        };
        let guid = self.rpc.state(|s| -> Result<_> {
            let init = &s.object(&ctx, "BrowserContext")?.init;
            let debugger = s.target(init, "debugger", "Debugger")?;
            ensure!(debugger.parent == ctx, "foreign Playwright debugger");
            let guid = text(&init["debugger"], "guid")?.to_owned();
            let sub = s
                .debuggers
                .entry(guid.clone())
                .or_insert_with(|| Subscription {
                    owner,
                    context: ctx,
                    armed: false,
                    paused: false,
                    updates: VecDeque::new(),
                    bytes: 0,
                });
            ensure!(sub.owner == owner, "debugger belongs to another run");
            // Record intent before the RPC. The reader may receive the
            // next stop before the response to a stepping command.
            if method == Some("requestPause") && !sub.paused
                || matches!(method, Some("next" | "runTo")) && sub.paused
            {
                sub.armed = true;
            }
            Ok(guid)
        })?;
        if let Some(method) = method {
            self.rpc.call(&guid, method, params, limit).await?;
        }
        self.rpc.state(|s| {
            s.debuggers
                .get_mut(&guid)
                .filter(|d| d.owner == owner)
                .map(Subscription::drain)
                .context("debugger disconnected")
        })
    }

    pub(super) async fn release_debuggers(&self, run: Option<Uuid>) {
        let ids = self.rpc.state(|s| {
            s.debuggers
                .iter()
                .filter(|(_, d)| run.is_none_or(|r| d.owner == r))
                .map(|(id, d)| (id.clone(), d.context.clone(), d.armed, d.paused))
                .collect::<Vec<_>>()
        });
        for (guid, ctx, armed, paused) in ids {
            let limit = Duration::from_secs(1);
            if paused {
                let _ = self.rpc.call(&guid, "resume", json!({}), limit).await;
            } else if armed {
                // There is no disarm command. Consume a pending step
                // with a context pause instead of moving the next user's
                // pointer or pausing a later script's first action.
                let resume = async {
                    self.rpc
                        .wait(|s| {
                            Ok(s.debuggers
                                .get(&guid)
                                .context("debugger closed")?
                                .paused
                                .then_some(()))
                        })
                        .await?;
                    self.rpc.call(&guid, "resume", json!({}), limit).await
                };
                let cancel = async {
                    tokio::try_join!(self.rpc.call(&ctx, "pause", json!({}), limit), resume)
                };
                let _ = tokio::time::timeout(limit, cancel).await;
            }
            self.rpc.state(|s| s.debuggers.remove(&guid));
        }
    }
}
