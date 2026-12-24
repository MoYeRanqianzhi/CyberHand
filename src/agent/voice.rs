//! Only submitted speech belongs to the conversation. Its original bytes
//! travel with the JSONL event, outside the model's file workspace. Both
//! automatic replay and explicit reads verify the same recording.
use super::{Modality, Part, Record, files};
use crate::{
    config::Model,
    session::{Entry, Payload, Session},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

pub(super) const LABEL: &str = "[Spoken user instruction]";
pub(super) const REQUEST: &str = "The first audio in the next message is the user's spoken request. Any other parts are attachments.";
pub(super) const GUIDANCE: &str = "The next audio is new spoken guidance from the user.";

// The main and duplex prompts call the speaker "the user", as do spoken
// requests, guidance and replies. Keep that same name on the sample so the
// model has no reason to infer a second person or a separate authority.
const REFERENCE: &str = "This is the user's voice.";

/// A reference has no authority to start a task. Only its opaque activation
/// ID can enter a journal. Neither the bytes nor a fingerprint of the
/// recording should survive in old sessions after the sample is cleared.
pub(super) struct UserVoice {
    activation: String,
    audio: Arc<Part>,
}

impl UserVoice {
    pub(super) fn new(activation: uuid::Uuid, wav: Vec<u8>) -> Result<Self> {
        cyberhand_model_api::speech::recording_pcm(&wav)?;
        Ok(Self {
            activation: activation.to_string(),
            audio: Arc::new(Part::Audio {
                mime: "audio/wav".into(),
                data: wav,
            }),
        })
    }

    pub(super) fn reference(&self, log: &Session) -> cyberhand_agent_core::Reference {
        let checkpoint = log.compaction.as_ref();
        let anchor = log
            .history
            .iter()
            .find(|entry| entry.role == "user" && entry.details["user_voice"] == self.activation);
        // Insert immediately before the first admitted request of this
        // activation. If that request opened the session, its text may now
        // be the pinned goal and no longer have a standalone record.
        let first = checkpoint.is_none()
            && log
                .history
                .first()
                .is_none_or(|e| Some(e.id) == anchor.map(|a| a.id));
        let pinned = checkpoint.is_some_and(|cp| {
            cp.details["user_voice"] == self.activation
                || anchor.is_some_and(|entry| entry.id < cp.id)
        });
        cyberhand_agent_core::Reference {
            before: (!first && !pinned).then(|| anchor.map_or_else(|| log.next_id(), |e| e.id)),
            input: vec![
                Arc::new(Part::Text {
                    text: REFERENCE.into(),
                }),
                self.audio.clone(),
            ],
        }
    }
}

impl super::Host {
    pub(super) fn user_voice(&self) -> Option<&UserVoice> {
        let sample = self.interaction.as_ref()?.user_voice.as_ref()?;
        let model = &self.env.config.models[&self.profile];
        (model.supports_input(Modality::Audio) || model.supports_input(Modality::LiveAudio))
            .then_some(sample)
    }

    pub(super) fn mark_user_voice(&self, details: &mut Value) {
        if let Some(sample) = self.user_voice() {
            details["user_voice"] = json!(sample.activation);
        }
    }
}

/// Distinguish a problem with the conversation from an unsupported new
/// attachment. The host can keep the draft and offer a session change.
#[derive(Debug)]
pub enum SpeechHistoryError {
    Incompatible,
    Unavailable,
}

impl std::fmt::Display for SpeechHistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Incompatible => "this conversation contains native speech. Select a compatible audio model or start a new conversation",
            Self::Unavailable => "cannot restore session audio. Restore the session from a backup or start a new conversation",
        })
    }
}

/// Metadata and audio share one commit boundary. A tool receipt references
/// the answer without adding another copy of the recording.
pub(super) fn record(
    log: &mut Session,
    role: &str,
    text: &str,
    mut details: Value,
    part: &Part,
) -> Result<()> {
    let (mime, data) = match part {
        Part::Audio { mime, data } => (mime.as_str(), data.as_slice()),
        Part::Microphone(take) => ("audio/wav", take.wav()),
        _ => anyhow::bail!("expected a spoken message"),
    };
    details["speech"] = json!({
        "mime":mime, "bytes":data.len(), "sha256":format!("{:x}", Sha256::digest(data))
    });
    if matches!(part, Part::Microphone(_)) {
        details["speech"]["live_audio"] = json!(true);
    }
    log.record_with_payload(role, text, details, data)
}

/// A bad recording must never silently change a spoken constraint. Match
/// the metadata against the exact projection used to validate the prefix.
pub(super) fn load(log: &Session, event: &Entry, model: &Model) -> Result<Arc<Part>> {
    let recording = Recording::open(log.log_path(), event.id, Some(event))
        .context(SpeechHistoryError::Unavailable)?;
    let live = recording.replay(model, &log.id);
    if live.is_none() {
        Part::check_input(model, 0, Modality::Audio, &recording.mime)
            .context(SpeechHistoryError::Incompatible)?;
    }
    let part = recording
        .decode(live)
        .context(SpeechHistoryError::Unavailable)?;
    Part::validate(std::slice::from_ref(&part), model).context(SpeechHistoryError::Incompatible)?;
    Ok(Arc::new(part))
}

/// Defer the allocation until the model's modality and the combined
/// byte budget for this group of reads have been checked.
pub(super) struct Recording {
    pub mime: String,
    pub bytes: usize,
    microphone: bool,
    hash: String,
    payload: Payload,
}

impl Recording {
    pub fn open(log: &Path, id: u64, expected: Option<&Entry>) -> Result<Self> {
        let (event, payload) = Payload::at(files::regular(log)?, id)?;
        let speech = &event.details["speech"];
        ensure!(
            (matches!(event.role.as_str(), "user" | "guidance" | "voice_answer")
                || event.role == "interrupted" && event.details["playback"] == true)
                && speech.is_object(),
            "expected a speech event ID"
        );
        if let Some(expected) = expected {
            ensure!(
                event.role == expected.role && speech == &expected.details["speech"],
                "session recording metadata changed"
            );
        }
        let mime = speech["mime"]
            .as_str()
            .context("missing recording format")?
            .to_owned();
        let bytes = speech["bytes"]
            .as_u64()
            .filter(|n| (1..=32 << 20).contains(n))
            .context("invalid session recording length")? as usize;
        let hash = speech["sha256"]
            .as_str()
            .context("missing recording checksum")?
            .to_owned();
        Ok(Self {
            mime,
            bytes,
            microphone: speech["live_audio"] == true,
            hash,
            payload,
        })
    }

    /// Only a speech event recorded as a microphone can be restored on
    /// a live-only deployment. An audio attachment gets no such grant.
    pub fn replay(&self, model: &Model, task: &str) -> Option<(String, String)> {
        (self.microphone && self.mime == "audio/wav" && model.supports_input(Modality::LiveAudio))
            .then(|| (task.into(), model.base_url.clone()))
    }

    pub fn decode(self, live: Option<(String, String)>) -> Result<Part> {
        let data = self.payload.decode(self.bytes)?;
        ensure!(
            self.hash == format!("{:x}", Sha256::digest(&data)),
            "session recording changed"
        );
        if let Some((task, endpoint)) = live {
            return Ok(Part::Microphone(cyberhand_model_api::Microphone::new(
                task, endpoint, data, None,
            )));
        }
        Ok(Part::Audio {
            mime: self.mime,
            data,
        })
    }
}

pub(super) fn answer(input: &mut Vec<Arc<Part>>, label: &str, audio: Arc<Part>) {
    input.push(Arc::new(Part::Text { text: label.into() }));
    input.push(audio);
}

pub(super) fn instruction(id: u64, label: &str, audio: Arc<Part>) -> Record {
    Record {
        input: vec![audio],
        ..Record::new(id, label)
    }
}
