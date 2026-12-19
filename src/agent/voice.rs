//! Only submitted speech belongs to the conversation. Its original bytes
//! travel with the JSONL event, outside the model's file workspace. Both
//! automatic replay and explicit reads verify the same recording.
use super::{Modality, Part, Record, files};
use crate::{
    config::Model,
    session::{self, Entry, Payload, Session},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path, sync::Arc};

pub(super) const LABEL: &str = "[Spoken user instruction]";
pub(super) const REQUEST: &str = "The first audio in the next message is the user's spoken request. Any other parts are attachments.";
pub(super) const GUIDANCE: &str = "The next audio is new spoken guidance from the user.";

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
    let Part::Audio { mime, data } = part else {
        anyhow::bail!("expected a spoken message")
    };
    details["speech"] = json!({
        "mime":mime, "bytes":data.len(), "sha256":format!("{:x}", Sha256::digest(data))
    });
    log.record_with_payload(role, text, details, data)
}

/// A bad recording must never silently change a spoken constraint. Match
/// the metadata against the exact projection used to validate the prefix.
pub(super) fn load(log: &Session, event: &Entry, model: &Model) -> Result<Arc<Part>> {
    let recording = Recording::open(log.log_path(), event.id, Some(event))
        .context(SpeechHistoryError::Unavailable)?;
    Part::check_input(model, 0, Modality::Audio, &recording.mime)
        .context(SpeechHistoryError::Incompatible)?;
    recording
        .decode()
        .map(Arc::new)
        .context(SpeechHistoryError::Unavailable)
}

enum Source {
    Inline(Payload),
    Legacy(File),
}

/// Defer the allocation until the model's modality and the combined
/// byte budget for this group of reads have been checked.
pub(super) struct Recording {
    pub mime: String,
    pub bytes: usize,
    hash: String,
    source: Source,
}

impl Recording {
    pub fn open(log: &Path, id: u64, expected: Option<&Entry>) -> Result<Self> {
        let (event, payload) = Payload::at(files::regular(log)?, id)?;
        let speech = &event.details["speech"];
        ensure!(
            matches!(event.role.as_str(), "user" | "guidance" | "voice_answer")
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
        let source = match (payload, speech.get("id")) {
            (Some(data), None) => Source::Inline(data),
            (None, Some(clip)) => {
                // Old sessions bind each file to this journal and event.
                // Never follow a path or another session ID from JSON.
                let clip = clip
                    .as_str()
                    .filter(|id| session::valid(id))
                    .context("invalid session recording ID")?;
                let file = files::regular(&log.with_extension(format!("{id}.{clip}.voice")))?;
                ensure!(
                    file.metadata()?.len() == bytes as u64,
                    "session recording length changed"
                );
                Source::Legacy(file)
            }
            _ => anyhow::bail!("missing or ambiguous session recording"),
        };
        Ok(Self {
            mime,
            bytes,
            hash,
            source,
        })
    }

    pub fn decode(self) -> Result<Part> {
        let data = match self.source {
            Source::Inline(payload) => payload.decode(self.bytes)?,
            Source::Legacy(file) => {
                let mut data = Vec::with_capacity(self.bytes);
                file.take(self.bytes as u64 + 1).read_to_end(&mut data)?;
                data
            }
        };
        ensure!(
            data.len() == self.bytes && self.hash == format!("{:x}", Sha256::digest(&data)),
            "session recording changed"
        );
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
