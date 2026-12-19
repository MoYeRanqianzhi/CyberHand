//! Only submitted speech belongs to the conversation. Store the original
//! encoding separately from JSONL, outside the model's file workspace.
//! A journal entry never supplies a path or a different session's ID.
use super::{Modality, Part, Record, files};
use crate::{
    config::Model,
    session::{self, Entry, Session},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::Arc,
};
use uuid::Uuid;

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
            Self::Unavailable => "cannot restore session audio. Restore the recording or start a new conversation",
        })
    }
}

// The same recording can occur twice. Give each event its own lifetime
// and avoid colliding with an interrupted write at the same log offset.
fn path(log: &Session, offset: u64, clip: &str) -> Result<PathBuf> {
    ensure!(session::valid(clip), "invalid session recording ID");
    Ok(log
        .log_path()
        .with_extension(format!("{offset}.{clip}.voice")))
}

/// Publish the reference only after the entire clip was written under the
/// journal's exclusive writer lock. Never put audio in a tool receipt.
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
    let clip = Uuid::new_v4().to_string();
    let file = path(log, log.next_id(), &clip)?;
    let mut output = session::private_file(&file, true).context("cannot save session recording")?;
    let result = (|| {
        output.write_all(data)?;
        details["speech"] = json!({
            "id":clip, "mime":mime, "bytes":data.len(),
            "sha256":format!("{:x}", Sha256::digest(data))
        });
        log.record_event(role, text, details)
    })();
    drop(output);
    if result.is_err() {
        let _ = fs::remove_file(file);
    }
    result
}

/// Old journals have no speech reference. An unavailable or damaged new
/// recording must not silently change the meaning of a resumed request.
pub(super) fn load(log: &Session, event: &Entry, model: &Model) -> Result<Arc<Part>> {
    let speech = &event.details["speech"];
    let clip = speech["id"].as_str().context("missing recording ID")?;
    let mime = speech["mime"]
        .as_str()
        .context("missing recording format")?;
    let bytes = speech["bytes"]
        .as_u64()
        .context("missing recording length")?;
    ensure!(
        (1..=32 << 20).contains(&bytes),
        "invalid session recording length"
    );
    Part::check_input(model, 0, Modality::Audio, mime).context(SpeechHistoryError::Incompatible)?;
    let hash = speech["sha256"]
        .as_str()
        .context("missing recording checksum")?;
    read(log, event.id, clip, mime, bytes, hash).context(SpeechHistoryError::Unavailable)
}

fn read(
    log: &Session,
    event: u64,
    clip: &str,
    mime: &str,
    bytes: u64,
    hash: &str,
) -> Result<Arc<Part>> {
    let file = files::regular(&path(log, event, clip)?)?;
    ensure!(
        file.metadata()?.len() == bytes,
        "session recording length changed"
    );
    let mut data = Vec::with_capacity(bytes as usize);
    file.take(bytes + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 == bytes && hash == format!("{:x}", Sha256::digest(&data)),
        "session recording changed"
    );
    Ok(Arc::new(Part::Audio {
        mime: mime.into(),
        data,
    }))
}

/// Hold cleanup until the checkpoint has committed. A failed or cancelled
/// summary must leave all files needed by the previous projection intact.
pub(super) fn archived(log: &Session, first: u64) -> Result<Vec<PathBuf>> {
    log.history
        .iter()
        .take_while(|e| e.id < first)
        .filter_map(|e| {
            e.details["speech"]["id"]
                .as_str()
                .map(|id| path(log, e.id, id))
        })
        .collect()
}

pub(super) fn answer(input: &mut Vec<Arc<Part>>, label: &str, audio: Arc<Part>) {
    input.push(Arc::new(Part::Text { text: label.into() }));
    input.push(audio);
}

pub(super) fn instruction(id: u64, label: &str, audio: Arc<Part>) -> Record {
    Record {
        id,
        text: label.into(),
        input: vec![audio],
    }
}
