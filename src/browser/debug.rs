//! A debugger belongs to a single live browser instance. Suspension is
//! outside the instance mutex so inspection, user takeover, resume and
//! cancellation can all make progress while the original call is parked.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Clone, Default)]
pub(super) struct Debugger(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    manual: bool,
    test: Option<Uuid>,
    stop: Option<Breakpoint>,
    paused: Option<Paused>,
}
struct Breakpoint {
    run: Option<Uuid>,
    at: Option<(String, u32)>,
    // The script may still have to submit the operation that just
    // resumed. Stepping must stop at the following operation.
    resumed: Option<Uuid>,
}
struct Paused {
    id: Uuid,
    run: Uuid,
    tab: String,
    info: Value,
    reply: Option<oneshot::Sender<()>>,
}

// A context debugger can resume from a sibling promise on the same
// interpreter. Return that pause to the caller without holding the
// script's only command channel. Ordinary breakpoints wait in Rust.
pub(super) enum Suspension {
    Script(Value),
    External(Wait),
}
pub(super) struct Wait {
    id: Uuid,
    state: Weak<Mutex<State>>,
    signal: oneshot::Receiver<()>,
}
impl Wait {
    pub async fn resume(mut self) -> Result<()> {
        (&mut self.signal)
            .await
            .context("paused browser was closed or interrupted")
    }
}
impl Drop for Wait {
    fn drop(&mut self) {
        // Dropping a script or its IPC pipe also invalidates the old
        // resume button. Never clear a different pause on the same tab.
        if let Some(state) = self.state.upgrade() {
            let mut state = state.lock().unwrap();
            if state.paused.as_ref().is_some_and(|p| p.id == self.id) {
                state.paused = None;
            }
        }
    }
}
fn location(input: &str) -> Result<(String, u32)> {
    let (file, line) = input.rsplit_once(':').context("expected file:line")?;
    let line = line.parse::<u32>().context("expected a line number")?;
    ensure!(
        line > 0
            && !file.trim().is_empty()
            && file.len() <= 1024
            && !file.chars().any(char::is_control),
        "invalid breakpoint"
    );
    Ok((file.replace('\\', "/"), line))
}

impl Debugger {
    // A Harness can resume from its own UI thread. Serialize the
    // takeover with resume, even while the browser loop is busy.
    pub fn manual(&self, active: bool) {
        self.0.lock().unwrap().manual = active;
    }
    // Tests share a worker but a step belongs to one attempt. Only
    // the original interpreter can consume the initial breakpoint.
    pub fn arm(&self, run: Uuid) {
        let mut state = self.0.lock().unwrap();
        state.test = Some(run);
        state.stop = Some(Breakpoint {
            run: Some(run),
            at: None,
            resumed: None,
        });
    }
    pub fn status(&self) -> Value {
        let state = self.0.lock().unwrap();
        if let Some(paused) = &state.paused {
            let mut status = paused.info.clone();
            if state.manual {
                status["manual"] = json!(true);
            }
            return status;
        }
        let mut info = json!({"paused":false});
        if state.manual {
            info["manual"] = json!(true);
        }
        if let Some(bp) = &state.stop {
            info["next"] = bp
                .at
                .as_ref()
                .map_or(json!(true), |(file, line)| json!(format!("{file}:{line}")));
        }
        info
    }
    pub fn release(&self, run: Option<Uuid>) {
        let mut state = self.0.lock().unwrap();
        if state.test.is_some() && (run.is_none() || state.test == run) {
            state.test = None;
            state.stop = None;
        }
        if state
            .paused
            .as_ref()
            .is_some_and(|p| run.is_none_or(|r| r == p.run))
        {
            state.paused = None
        }
        if state
            .stop
            .as_ref()
            .is_some_and(|bp| bp.run.is_some() && (run.is_none() || run == bp.run))
        {
            state.stop = None
        }
    }
    pub fn control(&self, action: &str, p: &Value) -> Result<Value> {
        if action == "debug-status" {
            return Ok(self.status());
        }
        let step = action == "step-over" || p["step"] == true;
        let at = p
            .get("location")
            .map(|v| location(v.as_str().context("expected a file location")?))
            .transpose()?;
        ensure!(!step || at.is_none(), "choose step or location");
        ensure!(action != "pause-at" || at.is_some(), "provide file:line");
        let mut state = self.0.lock().unwrap();
        ensure!(
            !state.manual,
            "release manual browser control before resuming"
        );
        let paused = state.paused.as_ref();
        ensure!(
            paused.is_some() || matches!(action, "pause-at" | "pause-next" | "clear-breakpoint"),
            "no paused script in this session"
        );
        if let Some(pause) = paused {
            ensure!(
                p.get("pauseId").is_none_or(|v| v == &pause.id.to_string()),
                "stale pause ID"
            );
            ensure!(
                p.get("tab").is_none_or(|v| v == &pause.tab),
                "script paused in another tab"
            );
        }
        if action == "clear-breakpoint" {
            state.stop = None;
        } else {
            let run = paused.map(|p| p.run);
            let resumed = paused.filter(|p| p.reply.is_none()).map(|p| p.id);
            state.stop = (step || at.is_some() || action == "pause-next").then_some(Breakpoint {
                run,
                at,
                resumed,
            });
            if let Some(pause) = state.paused.take()
                && let Some(reply) = pause.reply
            {
                reply
                    .send(())
                    .map_err(|_| anyhow::anyhow!("script already stopped"))?;
            }
        }
        drop(state);
        Ok(self.status())
    }

    // Only page operations have a frame scope and a tab. A test
    // worker also sends setup, tracing and context disposal commands
    // through the same channel. They must not consume a step.
    pub fn page_action(p: &Value) -> bool {
        p["tab"].is_string()
            && p["frames"].is_array()
            && !matches!(
                p["action"].as_str(),
                Some("events" | "realms" | "event-cursor" | "debug-hold" | "debug-status")
            )
    }
    pub fn before(&self, action: &str, p: &Value, tab: &str) -> Result<Option<Suspension>> {
        // Internal housekeeping is invisible to the user. A step stops
        // before an actual action, never halfway through a callback reply.
        if p.get("_site").is_none()
            || matches!(
                action,
                "events"
                    | "debugger-events"
                    | "debugger-command"
                    | "cdp-events"
                    | "cdp-tracing-read"
                    | "event-cursor"
                    | "realms"
                    | "resume-operation"
                    | "abandon-operation"
                    | "binding-answer"
                    | "route-answer"
                    | "socket-answer"
                    | "info"
                    | "video-drain"
            )
        {
            return Ok(None);
        }
        let mut state = self.0.lock().unwrap();
        let local = action == "debug-hold";
        let immediate = local || action == "pause";
        if state.stop.is_none() && !immediate {
            return Ok(None);
        }
        let site = &p["_site"];
        let run = Uuid::parse_str(site["run"].as_str().context("missing script ID")?)?;
        if !immediate
            && let Some(test) = state.test
            && (test != run || !Self::page_action(p))
        {
            return Ok(None);
        }
        let file = site["file"].as_str().unwrap_or("run.js").replace('\\', "/");
        let line = site["line"].as_u64().unwrap_or(0);
        if !immediate
            && !state.stop.as_ref().is_some_and(|bp| {
                bp.run.is_none_or(|r| r == run)
                    && !bp
                        .resumed
                        .is_some_and(|id| p["_resumedPause"] == id.to_string())
                    && bp.at.as_ref().is_none_or(|(name, row)| {
                        u64::from(*row) == line
                            && (file == *name || file.ends_with(&format!("/{name}")))
                    })
            })
        {
            return Ok(None);
        }
        ensure!(
            state.paused.is_none(),
            "a script is already paused in this session"
        );
        let action = if local {
            p["command"]
                .as_str()
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 80
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b == b'-' || b.is_ascii_digit())
                })
                .context("expected a browser action to pause")?
        } else {
            action
        };
        if state
            .stop
            .as_ref()
            .is_none_or(|bp| bp.run.is_none_or(|owner| owner == run))
        {
            state.stop = None;
        }
        let id = Uuid::new_v4();
        let (reply, signal) = oneshot::channel();
        let info = json!({"paused":true,"pauseId":id.to_string(),"tab":tab,"action":action,
            "file":file,"line":line,"column":site["column"],"location":format!("{file}:{line}")});
        state.paused = Some(Paused {
            id,
            run,
            tab: tab.to_owned(),
            info: info.clone(),
            reply: (!local).then_some(reply),
        });
        if local {
            return Ok(Some(Suspension::Script(info)));
        }
        Ok(Some(Suspension::External(Wait {
            id,
            state: Arc::downgrade(&self.0),
            signal,
        })))
    }
}
