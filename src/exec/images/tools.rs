//! Schedule only completed native calls. Each task owns one observation,
//! one desktop target and one notebook. The scheduler sees resource
//! conflicts, never the provider's raw IDs or any private reasoning.
use super::{Finish, Route, ToolCall, Turn, desktop_batch, function_action, handoff, memory};
use anyhow::Result;
use cyberhand_agent_core::schedule;
use cyberhand_computer_use::desktop::InputError;
use cyberhand_model_api::Usage;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

enum Job {
    Desktop(super::Batch),
    Annotate(crate::annotations::Batch),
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
            (
                Self::Desktop(_) | Self::Screenshot | Self::Annotate(_),
                Self::Desktop(_) | Self::Screenshot | Self::Annotate(_),
            ) => true,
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
        } else if call.name == "annotate"
            && !turn.request.line_actions
            && turn.request.route != Route::Accessibility
        {
            if screenshot {
                Job::Reject("Wait for the requested observation before drawing.".into())
            } else {
                match serde_json::from_str(&call.arguments)
                    .map_err(|_| anyhow::anyhow!("Supply an edits array."))
                    .and_then(|args| crate::annotations::Batch::parse(args, false))
                {
                    Ok(batch) => Job::Annotate(batch),
                    Err(error) => Job::Reject(error.to_string()),
                }
            }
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
                Ok(action) if stopped => match handoff(&action) {
                    Ok(done)
                        if !screenshot
                            && !calls[..i]
                                .iter()
                                .any(|c| matches!(c.name.as_str(), "computer" | "annotate")) =>
                    {
                        Job::Finish(done)
                    }
                    Ok(_) => {
                        Job::Reject("Verify the desktop in the next turn before handoff.".into())
                    }
                    Err(error) => Job::Reject(error.to_string()),
                },
                // The only other accepted function is screenshot. A
                // duplicate must not schedule a second capture.
                Ok(_) if turn.request.route != Route::OnDemand => Job::Reject(
                    "screenshot is unavailable in this mode. Use the supplied observation.".into(),
                ),
                Ok(_) if screenshot => Job::Reject(
                    "Screenshot already requested. Wait for the next observation.".into(),
                ),
                Ok(_) => {
                    screenshot = true;
                    Job::Screenshot
                }
                Err(error) => Job::Reject(error.to_string()),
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
    pub input_error: Option<InputError>,
}

pub(super) async fn dispatch(
    turn: &mut Turn<'_>,
    calls: &[ToolCall],
    refs: &HashSet<String>,
    usage: Usage,
    current: Option<&cyberhand_model_api::Part>,
    line_result: Option<&Value>,
) -> Result<Results> {
    // Some endpoints stream desktop lines before native function calls.
    // A blocked line invalidates a same-response handoff just as it does
    // the other queued actions. Preserve one output per function ID.
    let jobs = if line_result.is_some_and(|r| r.get("error_code").is_some()) {
        calls
            .iter()
            .map(|_| {
                Job::Reject("Skipped after a pointer conflict. Inspect the current target.".into())
            })
            .collect()
    } else {
        prepare(turn, calls, refs)?
    };
    let batch = turn.session.next_id();
    let mut ids = Vec::with_capacity(calls.len());
    // Write every intent before scheduling any effect. A process exit can
    // leave several missing receipts, including for jobs still in the queue.
    for call in calls {
        let name = match call.name.as_str() {
            known @ ("computer" | "annotate" | "screenshot" | "handoff") => known,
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
    let isolation = turn.session.id.clone();
    let policy = turn.stop;
    let session = RefCell::new(&mut *turn.session);
    let actions = Cell::from_mut(&mut turn.actions.confirmed);
    let operator = turn.operator;
    let memory = &turn.memory;
    let stop = operator.stop_token();
    let requested = Cell::new(false);
    let rejected = Cell::new(false);
    let rejected_desktop = Cell::new(false);
    // A busy device can clear between two calls in the same model turn.
    // The later gesture still depends on a target the earlier one may
    // have missed. Allow the observation, never the queued gestures.
    let input_error = Cell::new(None);
    let finish = Cell::new(None);
    let run = async |i: usize, job: Job| {
        let (id, name) = ids[i];
        stop.check()?;
        // A note lookup may finish long before another desktop gesture
        // in the same response. Publish only dispatched jobs and retire
        // each phase on its own completion, including cancellation.
        let _working = (!matches!(job, Job::Reject(_))).then(|| turn.naming.live.working(name));
        let desktop_call = matches!(job, Job::Desktop(_));
        let mut value = match job {
            Job::Memory(operation) => memory.apply(operation).await,
            Job::Annotate(batch) => {
                // Bind to the observed display before decoding any images.
                // A delegation has no access to the main agent's files.
                let display = &operator.desktop()?.capture_display().id;
                let result = async {
                    let edits =
                        batch.typed(current, |_| anyhow::bail!("File access unavailable."))?;
                    crate::annotations::apply(
                        &operator.annotations,
                        operator.annotation_service.as_deref(),
                        &isolation,
                        display,
                        edits,
                        policy,
                    )
                    .await
                }
                .await;
                match result {
                    Ok(value) => value,
                    Err(e) if e.is::<cyberhand_computer_use::desktop::Takeover>() => return Err(e),
                    Err(e) => json!({"error":e.to_string()}),
                }
            }
            Job::Desktop(_) if input_error.get().is_some() => {
                json!({"executed":0,"error_code":"skipped_after_input_failure",
                    "error":"Skipped after an earlier input failure. Inspect the target before continuing."})
            }
            Job::Desktop(batch) => 'desktop: {
                // Apply display metadata at dispatch. Preflight can reject
                // an entire sequence without letting it affect the badge.
                let _step = turn.naming.live.step(
                    "main",
                    batch.cursor_name.as_deref(),
                    batch.cursor_summary.as_deref(),
                );
                let count = batch.actions.len();
                for (index, action) in batch.actions.into_iter().enumerate() {
                    let summary = match super::super::deliver(operator, action, turn.gesture).await
                    {
                        Ok(summary) => summary,
                        Err(error) => {
                            // Only a known, non-sensitive input failure is
                            // recoverable here. Stops, lost sessions and
                            // transport failures stay on the terminal path.
                            let Some(&reason) = error.downcast_ref::<InputError>() else {
                                return Err(error);
                            };
                            // Never reuse a device with an unconfirmed
                            // release or an incomplete native event batch.
                            if reason == InputError::InputRejected
                                || !operator.desktop()?.input_released()
                            {
                                return Err(error);
                            }
                            input_error.set(Some(reason));
                            break 'desktop json!({"error_code":reason,"executed":index,"failed_index":index,
                                "error":super::super::input_failure(reason, false)});
                        }
                    };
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
        // The scheduler serializes desktop jobs, but a memory call may
        // finish between two gestures. It must never drain their notice.
        if desktop_call && let Some(notice) = operator.take_pointer_notice() {
            value["pointer_notice"] = notice.receipt();
        }
        if i == 0
            && let Some(result) = line_result
        {
            // Retain the native tool's top-level fields, including error
            // and requested. The preceding lines have their own counts.
            value["desktop_result"] = result.clone();
        }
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
        let mut details = json!({"call_id":id,"ok":!failed});
        let text = if name == "computer"
            && let Some(code) = value["error_code"].as_str()
        {
            // The text projection also reaches a resumed execution. Do
            // not store the model's raw actions or a native error chain.
            details["error_code"] = json!(code);
            details["executed"] = value["executed"].clone();
            if let Some(index) = value["failed_index"].as_u64() {
                details["failed_index"] = json!(index);
            }
            format!(
                "computer {code}. {} complete actions. Verify effects before continuing.",
                value["executed"]
            )
        } else {
            format!("{name} {outcome}")
        };
        session.borrow_mut().record_event("tool", &text, details)?;
        Ok(value.to_string())
    };
    let outputs = schedule(jobs, 4, Job::conflicts, run).await?;
    Ok(Results {
        outputs,
        requested: requested.get(),
        finish: finish.take(),
        rejected_desktop: rejected_desktop.get(),
        input_error: input_error.get(),
    })
}
