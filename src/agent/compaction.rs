//! Compact a closed conversation without admitting a task, enabling tools
//! or opening a desktop connection. Both entry points project exactly the
//! same journal records and commit through the same accounting boundary.
use super::{
    Session,
    conversation::{Conversation, Prefix},
    voice,
};
use crate::config::{Config, Modality, Model};
use anyhow::{Context as _, Result, ensure};
use cyberhand_agent_core::{Checkpoint, History, Record, Stats, compact};
use cyberhand_model_api::Client;
use serde_json::{Value, json};
use std::path::Path;

/// A live checkpoint can archive an entire turn, even its opening user
/// event. Its own position then distinguishes a dropped request from a
/// closed conversation compacted while idle. Receipts appended by recovery
/// never start a new request or supersede a terminal event.
pub(super) fn unfinished(log: &Session) -> bool {
    let last = log
        .history
        .iter()
        .rev()
        .find(|e| !matches!(e.role.as_str(), "task_result" | "child_result"));
    if log.compaction.as_ref().is_some_and(|cp| {
        cp.details["active_request"].is_u64() && last.is_none_or(|e| e.id < cp.id)
    }) {
        return true;
    }
    last.is_some_and(|e| {
        !matches!(
            e.role.as_str(),
            "done" | "handoff" | "interrupted" | "failed"
        )
    })
}

pub(super) fn history(log: &Session, model: &Model) -> Result<History> {
    let mut first_user = log.archived_goal().is_none();
    let mut h = History {
        goal: log
            .archived_goal()
            .filter(|_| {
                !log.compaction
                    .as_ref()
                    .is_some_and(|e| e.details["spoken_goal"] == true)
            })
            .map(str::to_owned),
        summary: log
            .compaction
            .as_ref()
            .map(|e| e.text.clone())
            .unwrap_or_default(),
        ..History::default()
    };
    // Presentation receipts are for the human history viewer. A show and
    // its narration can land between intent and answer. Neither is a new
    // model turn or user recording, even after reloading a checkpoint.
    let mut events = log
        .history
        .iter()
        // Intermediate script jobs have their own journals. Replaying
        // thousands of lifecycle events would bury the selected result.
        .filter(|e| {
            e.role != "presentation"
                && !(matches!(e.role.as_str(), "child_start" | "child_result")
                    && e.details["run"].is_string())
        })
        .peekable();
    while let Some(event) = events.next() {
        // Either marker requires a verified recording. The display
        // label must never stand in for a missing spoken instruction.
        let spoken = event.details["voice"] == true || event.details.get("speech").is_some();
        if event.role == "user" && first_user {
            first_user = false;
            // Text goals stay pinned. Speech is a budgeted record so
            // even a long opening recording can eventually be folded.
            if !spoken {
                h.goal = Some(event.text.clone());
                continue;
            }
        }
        let mut record = match event.role.as_str() {
            // Preserve the role label when a spoken reply was cut short.
            // This recording is quoted history, never a new spoken request.
            "interrupted" if event.details["playback"] == true => {
                let mut clip =
                    voice::instruction(event.id, &event.text, voice::load(log, event, model)?);
                // Close the quote before the next real utterance. Some
                // providers represent both recordings as user-role input.
                clip.input.push(std::sync::Arc::new(super::Part::Text {
                    text: "END ASSISTANT PLAYBACK. The reply stopped here. If asked what you said, use only complete audible words from the recording. Do not fill in missing words from the request or summary. If something was never said, say so.".into()
                }));
                clip
            }
            "user" | "guidance" if spoken => voice::instruction(
                event.id,
                if event.role == "user" {
                    voice::REQUEST
                } else {
                    voice::GUIDANCE
                },
                voice::load(log, event, model)?,
            ),
            "user" => Record::new(event.id, &event.text),
            "voice_answer" | "user_answer" => anyhow::bail!("orphan user answer"),
            _ => Record::new(event.id, format!("{}: {}", event.role, event.text)),
        };
        // Child starts, completions and desktop task creation can occur
        // inside an exchange. They share its retention boundary on replay.
        ensure!(event.role != "tools", "orphan agent tool receipt");
        if event.role == "intent" {
            ensure!(
                event.details["batch_id"] == event.id,
                "invalid agent batch boundary"
            );
            while let Some(extra) = events.next_if(|e| {
                matches!(
                    e.role.as_str(),
                    "child_start"
                        | "child_result"
                        | "task_start"
                        | "task_result"
                        | "desktop"
                        | "voice_answer"
                        | "user_answer"
                ) || (e.role == "guidance" && e.details["in_batch"] == true)
            }) {
                // Rebuild the exact user suffix of an interleaved
                // question. Its files stay one-shot and its recorded
                // utterances stay on this same checkpoint boundary.
                if extra.role == "guidance" {
                    if extra.details["voice"] == true || extra.details.get("speech").is_some() {
                        voice::answer(
                            &mut record.input,
                            voice::GUIDANCE,
                            voice::load(log, extra, model)?,
                        );
                    } else {
                        record.input.push(std::sync::Arc::new(super::Part::Text {
                            text: format!("User guidance: {}", extra.text),
                        }));
                    }
                    continue;
                }
                if extra.role == "user_answer" && extra.details["ordered"] == true {
                    let calls: Vec<String> =
                        serde_json::from_value(extra.details["calls"].clone())?;
                    record.input.push(std::sync::Arc::new(super::Part::Text {
                        text: super::interaction::reply_label(&calls, &extra.text),
                    }));
                    continue;
                }
                if extra.role == "voice_answer" {
                    voice::answer(
                        &mut record.input,
                        &extra.text,
                        voice::load(log, extra, model)?,
                    );
                    continue;
                }
                record
                    .text
                    .push_str(&format!("\n{}: {}", extra.role, extra.text));
            }
            if let Some(end) = events.next_if(|e| e.role == "tools") {
                ensure!(
                    end.details["batch_id"] == event.id,
                    "mismatched agent tool receipt"
                );
                record.text.push_str(&format!("\nResults: {}", end.text));
            } else {
                record
                    .text
                    .push_str("\nIncomplete exchange. Verify effects before repeating.");
            }
        }
        h.records.push_back(record);
    }
    Ok(h)
}

pub(super) fn commit(
    log: &mut Session,
    request_id: u64,
    p: Checkpoint<'_>,
    mut details: Value,
) -> Result<u64> {
    // A second supplied summary may immediately replace a checkpoint
    // that already archived the current request. Never refer back to a
    // byte offset that is no longer in the active journal projection.
    let request_retained = log.history.first().is_some_and(|e| e.id <= request_id);
    let first = if p.includes_current_turn || !request_retained {
        p.first_kept_id.unwrap_or(log.next_id())
    } else {
        p.first_kept_id.unwrap_or(request_id).min(request_id)
    };
    let spoken_goal = log
        .compaction
        .as_ref()
        .is_some_and(|e| e.details["spoken_goal"] == true)
        || (log.archived_goal().is_none()
            && log
                .history
                .iter()
                .find(|e| e.role == "user")
                .is_some_and(|e| e.id < first && e.details.get("speech").is_some()));
    details["first_kept_id"] = json!(first);
    details["reason"] = json!(p.reason);
    details["spoken_goal"] = json!(spoken_goal);
    // An explicitly supplied activation can be newer than every turn.
    // Otherwise carry the latest anchor forward, even when a checkpoint
    // has kept earlier requests with a different sample in its suffix.
    if details.get("user_voice").is_none()
        && let Some(id) = log
            .history
            .iter()
            .rev()
            .take_while(|e| log.compaction.as_ref().is_none_or(|cp| e.id > cp.id))
            .filter(|e| e.role == "user")
            .find_map(|e| e.details["user_voice"].as_str())
            .or_else(|| log.compaction.as_ref()?.details["user_voice"].as_str())
    {
        details["user_voice"] = json!(id);
    }
    details["tokens_before"] = json!(p.tokens_before);
    details["usage"] = json!(p.usage);
    log.record_event("compaction", p.summary, details)?;
    Ok(first)
}

/// The idle trigger is tied to the exact last completed inference. Never
/// apply an old timer to new history, a different model or an interrupted
/// session, even when another process released its lock in the meantime.
pub enum Request {
    Manual(Option<String>),
    Idle { last_event: u64 },
}

struct Writer<'a, F> {
    log: &'a mut Session,
    conversation: &'a Conversation,
    user_voice: Option<uuid::Uuid>,
    guard: F,
}

impl<F: Fn() -> Result<()>> compact::Store for Writer<'_, F> {
    fn check(&self) -> Result<()> {
        (self.guard)()
    }

    fn checkpoint(&mut self, checkpoint: Checkpoint<'_>) -> Result<()> {
        let previous = Prefix::journal(self.log);
        let mut details = json!({"pointers": super::desktop::pointers(self.log)});
        if let Some(id) = self.user_voice {
            details["user_voice"] = json!(id.to_string());
        }
        // A failed or cancelled summary has not consumed the in-memory
        // prefix. Update it only after the matching journal append.
        self.check()?;
        let first = commit(self.log, 0, checkpoint, details)?;
        self.conversation.compacted(previous, self.log, first);
        Ok(())
    }
}

/// The caller chooses the main profile in config and holds the pin stable.
/// Dropping this future cancels outstanding requests and leaves the original
/// projection in place. The guard can revoke consent before the final append.
/// Pass the current voice activation when enabled, even before the first
/// request that uses it. The checkpoint never receives the recording.
pub async fn run(
    home: &Path,
    config: &Config,
    session: &str,
    request: Request,
    conversation: &Conversation,
    user_voice: Option<uuid::Uuid>,
    guard: impl Fn() -> Result<()>,
) -> Result<bool> {
    guard()?;
    let profile = &config.agent.model;
    let model = config.models.get(profile).context("unknown agent model")?;
    let effort = config
        .agent
        .effort
        .as_deref()
        .or(model.default_effort.as_deref());
    let speed = model.resolve_speed(config.agent.speed.as_deref())?;
    ensure!(
        model.input.contains(&Modality::Text)
            && model.output.contains(&Modality::Text)
            && model.tools,
        "invalid main model"
    );
    let mut log = Session::open(
        &home.join("agent"),
        Some(session.into()),
        false,
        String::new(),
        String::new(),
    )?;
    ensure!(
        !unfinished(&log),
        "cannot summarize a session with an incomplete turn"
    );
    let Some(last) = log.history.last() else {
        return Ok(false);
    };
    let mode = match request {
        Request::Manual(focus) => compact::Request::Manual(focus),
        Request::Idle { last_event } => {
            // The catalog is read again by the worker. A change to the
            // default effort can invalidate the timer even when the model
            // ID and the editor's explicit override have not changed.
            if last.id != last_event
                || !matches!(last.role.as_str(), "done" | "handoff")
                || last.details["run"]["model"].as_str() != Some(profile.as_str())
                || last.details["run"]["effort"].as_str() != effort
                || last.details["run"]["speed"].as_str() != speed
                || last.details["destination_id"] != model.destination_id()
                || log.compaction.as_ref().is_some_and(|cp| cp.id > last.id)
            {
                return Ok(false);
            }
            compact::Request::Idle
        }
    };
    let history = history(&log, model)?;
    if history.records.is_empty() {
        return Ok(false);
    }
    let client = Client::new(model, effort, model.key(home)?.as_deref())?.with_speed(speed)?;
    let mut writer = Writer {
        log: &mut log,
        conversation,
        user_voice: user_voice.filter(|_| {
            model.supports_input(Modality::Audio) || model.supports_input(Modality::LiveAudio)
        }),
        guard,
    };
    compact::history(
        &client,
        session,
        history,
        mode,
        &mut writer,
        &mut Stats::default(),
    )
    .await
}
