//! Schedule only completed native calls. Each task owns one observation,
//! one desktop target and one notebook. The scheduler sees resource
//! conflicts, never the provider's raw IDs or any private reasoning.
use super::{Finish, Route, ToolCall, Turn, desktop_batch, function_action, handoff, memory};
use anyhow::Result;
use cyberhand_agent_core::schedule;
use cyberhand_model_api::Usage;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

enum Job {
    Desktop(Vec<Value>),
    Memory(memory::Operation),
    Screenshot,
    Finish(Finish),
    Reject(String),
}

impl Job {
    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Finish(_), _) | (_, Self::Finish(_)) => true,
            (Self::Memory(a), Self::Memory(b)) => a.conflicts(b),
            // All refs come from one window generation. Distinct controls
            // can still affect each other, as can a focus change and input.
            (Self::Desktop(_) | Self::Screenshot, Self::Desktop(_) | Self::Screenshot) => true,
            _ => false,
        }
    }
}

fn prepare(turn: &Turn<'_>, calls: &[ToolCall], refs: &HashSet<String>) -> Result<Vec<Job>> {
    let mut jobs = Vec::with_capacity(calls.len());
    let mut stopped = false;
    let mut screenshot = false;
    let mut invalid_desktop = false;
    for (i, call) in calls.iter().enumerate() {
        let job = if stopped {
            Job::Reject("No tools may follow handoff.".into())
        } else if call.name == "computer" && !turn.request.line_actions {
            if screenshot {
                Job::Reject("Wait for the requested observation before acting.".into())
            } else {
                let bounds = if turn.request.route == Route::Accessibility {
                    None
                } else {
                    Some(turn.operator.desktop()?.size())
                };
                match desktop_batch(&call.arguments, bounds, refs, |action| {
                    turn.operator.desktop()?.validate_keys(action)
                }) {
                    Ok(actions) => Job::Desktop(actions),
                    Err(error) => {
                        invalid_desktop = true;
                        Job::Reject(error.to_string())
                    }
                }
            }
        } else {
            stopped = call.name == "handoff";
            match function_action(call) {
                Ok(action) if memory::is_tool(&call.name) => {
                    Job::Memory(memory::Operation::parse(action))
                }
                Ok(_)
                    if call.name == "screenshot"
                        && turn.request.route == Route::OnDemand
                        && !screenshot =>
                {
                    screenshot = true;
                    Job::Screenshot
                }
                Ok(action) if stopped => match handoff(&action) {
                    Ok(done) if !screenshot && !calls[..i].iter().any(|c| c.name == "computer") => {
                        Job::Finish(done)
                    }
                    Ok(_) => {
                        Job::Reject("Verify the desktop in the next turn before handoff.".into())
                    }
                    Err(_) => Job::Reject("Supply completed and text to handoff.".into()),
                },
                _ => Job::Reject("Invalid function or arguments. Use the supplied schema.".into()),
            }
        };
        jobs.push(job);
    }
    // Validate the whole desktop sequence before injecting its first
    // gesture. A bad middle batch must not redirect the following input.
    if invalid_desktop {
        for job in &mut jobs {
            if matches!(job, Job::Desktop(_)) {
                *job = Job::Reject(
                    "Another computer call failed validation. No desktop actions ran.".into(),
                );
            }
        }
    }
    Ok(jobs)
}

pub(super) struct Results {
    pub outputs: Vec<String>,
    pub requested: bool,
    pub finish: Option<Finish>,
    pub rejected_desktop: bool,
}

pub(super) async fn dispatch(
    turn: &mut Turn<'_>,
    calls: &[ToolCall],
    refs: &HashSet<String>,
    usage: Usage,
) -> Result<Results> {
    let jobs = prepare(turn, calls, refs)?;
    let batch = turn.session.next_id();
    let mut ids = Vec::with_capacity(calls.len());
    // Write every intent before scheduling any effect. A process exit can
    // leave several missing receipts, including for jobs still in the queue.
    for call in calls {
        let name = match call.name.as_str() {
            known @ ("computer" | "screenshot" | "handoff") => known,
            known if memory::is_tool(known) => known,
            _ => "unknown",
        };
        let id = turn.session.next_id();
        let mut details = json!({"call_id":id});
        if calls.len() > 1 {
            details["batch_id"] = json!(batch);
        }
        if id == batch {
            details["usage"] = json!(usage);
        }
        turn.session.record_event("assistant", name, details)?;
        ids.push((id, name));
    }

    // The local futures share only synchronous bookkeeping. Never borrow
    // the journal across an await. Each receipt is durable immediately,
    // even if a slower sibling is interrupted before the turn completes.
    let session = RefCell::new(&mut *turn.session);
    let actions = Cell::from_mut(&mut turn.actions);
    let operator = turn.operator;
    let memory = &turn.memory;
    let stop = operator.stop_token();
    let requested = Cell::new(false);
    let rejected = Cell::new(false);
    let rejected_desktop = Cell::new(false);
    let finish = Cell::new(None);
    let run = async |i: usize, job: Job| {
        let (id, name) = ids[i];
        stop.check()?;
        let value = match job {
            Job::Memory(operation) => memory.apply(operation).await,
            Job::Desktop(batch) => {
                let count = batch.len();
                for action in batch {
                    let summary = super::super::deliver(operator, action).await?;
                    actions.set(actions.get() + 1);
                    session
                        .borrow_mut()
                        .record_event("action", &summary, json!({"call_id":id}))?;
                }
                json!({"executed":count})
            }
            Job::Screenshot => {
                requested.set(true);
                json!({"requested":true})
            }
            Job::Finish(done) if !rejected.get() => {
                finish.set(Some(done));
                json!({"completed":true})
            }
            Job::Finish(_) => {
                json!({"error":"A previous call failed. Check the results before handoff."})
            }
            Job::Reject(error) => json!({"executed":0,"error":error}),
        };
        stop.check()?;
        let failed = value.get("error").is_some();
        let outcome = if failed {
            rejected.set(true);
            if name == "computer" {
                rejected_desktop.set(true);
            }
            "rejected"
        } else if name == "screenshot" {
            "requested"
        } else {
            "delivered"
        };
        session.borrow_mut().record_event(
            "tool",
            &format!("{name} {outcome}"),
            json!({"call_id":id,"ok":!failed}),
        )?;
        Ok(value.to_string())
    };
    let outputs = schedule(jobs, 4, Job::conflicts, run).await?;
    Ok(Results {
        outputs,
        requested: requested.get(),
        finish: finish.take(),
        rejected_desktop: rejected_desktop.get(),
    })
}
