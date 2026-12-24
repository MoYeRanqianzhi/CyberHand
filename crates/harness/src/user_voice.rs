//! The reference is a separate opt-in setting. Ordinary app reloads, status
//! replies and copies of a draft must never carry the recording. Only the
//! selected agent worker can attach it to an audio-capable turn.
//!
//! Use `user-voice` in both command surfaces and `user_voice` in Rust and
//! JSON. The card, saved sample and model prompt describe the same user.
//! The shorter `voice` command switches input mode without editing a sample.
mod editor;
pub use editor::Editor;

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand::{agent::interaction::Interaction, model_api::speech::recording_pcm};
use cyberhand_computer_use::session;
use cyberhand_config::{Modality, Model};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const FILE: &str = "user-voice.json";

/// Snapshot both possible destinations. A catalog edit while the editor
/// is open must not redirect a sample behind the selected profile name.
#[derive(Clone, PartialEq)]
pub struct Destination(cyberhand_config::Api, String, String);

impl Destination {
    pub fn for_model(model: &Model) -> Option<Self> {
        (model.supports_input(Modality::Audio) || model.supports_input(Modality::LiveAudio))
            .then(|| Self(model.api, model.base_url.clone(), model.image_url.clone()))
    }

    pub fn attach(&self, home: &Path, model: &Model, ui: Interaction) -> Result<Interaction> {
        let Some(sample) = read(home)?.filter(|s| s.enabled) else {
            return Ok(ui);
        };
        ensure!(
            Self::for_model(model).as_ref() == Some(self),
            "user voice destination changed, use /reload"
        );
        ui.with_user_voice(Uuid::parse_str(&sample.activation)?, sample.decode()?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    enabled: bool,
    activation: String,
    data: String,
}

impl Drop for Sample {
    fn drop(&mut self) {
        self.data.zeroize();
    }
}

impl Sample {
    fn decode(&self) -> Result<Vec<u8>> {
        let wav = STANDARD
            .decode(&self.data)
            .context("invalid user voice Base64")?;
        recording_pcm(&wav)?;
        Ok(wav)
    }

    fn status(&self) -> Result<Status> {
        let wav = Zeroizing::new(self.decode()?);
        self.metadata(wav.len())
    }

    fn metadata(&self, bytes: usize) -> Result<Status> {
        Ok(Status {
            enabled: self.enabled,
            present: true,
            duration_ms: (bytes - crate::audio::WAV_HEADER) as u64 / 32,
            activation: Some(Uuid::parse_str(&self.activation)?),
        })
    }
}

#[derive(Default, Serialize, Clone, Copy, PartialEq, Eq)]
struct Status {
    present: bool,
    enabled: bool,
    duration_ms: u64,
    #[serde(skip)]
    activation: Option<Uuid>,
}

fn read(home: &Path) -> Result<Option<Sample>> {
    let mut file = match session::read_private_file(&home.join(FILE)) {
        Ok(file) => file,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Zeroizing::new(Vec::new());
    file.read_to_end(&mut bytes)?;
    // Never print arbitrary JSON values from a malformed voice file.
    let sample: Sample =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid user voice file"))?;
    ensure!(
        session::valid(&sample.activation),
        "invalid user voice activation"
    );
    Ok(Some(sample))
}

/// A standalone checkpoint can be the first action after enrollment.
/// Only the opaque marker belongs in its metadata. There is no reason to
/// decode the recording or provide it to the summarizer.
pub fn active_id(home: &Path) -> Result<Option<Uuid>> {
    Ok(read(home)?
        .filter(|s| s.enabled)
        .map(|s| Uuid::parse_str(&s.activation))
        .transpose()?)
}

fn status(home: &Path) -> Result<Status> {
    read(home)?
        .as_ref()
        .map_or_else(|| Ok(Status::default()), Sample::status)
}

enum Change {
    Set(Zeroizing<Vec<u8>>),
    Enable(bool),
    Clear,
}

/// Atomic replacement keeps inference on a complete snapshot. A dialog
/// opened before another client edited the sample cannot overwrite it.
fn change(home: &Path, change: Change, expected: Option<Status>) -> Result<Status> {
    fs::create_dir_all(home)?;
    let _lease = session::lock(
        &home.join("user-voice.lock"),
        "user voice settings are busy",
    )?;
    let path = home.join(FILE);
    if let Some(old) = expected {
        ensure!(
            old == status(home)?,
            "user voice changed, reopen the recorder"
        );
    }
    let (sample, bytes) = match change {
        Change::Set(wav) => {
            recording_pcm(&wav)?;
            (
                Sample {
                    enabled: true,
                    activation: Uuid::new_v4().to_string(),
                    data: STANDARD.encode(&*wav),
                },
                wav.len(),
            )
        }
        Change::Enable(enabled) => {
            let Some(mut sample) = read(home)? else {
                ensure!(!enabled, "record your voice first");
                return Ok(Status::default());
            };
            if sample.enabled == enabled {
                return sample.status();
            }
            if enabled {
                sample.activation = Uuid::new_v4().to_string();
            }
            sample.enabled = enabled;
            let wav = Zeroizing::new(sample.decode()?);
            (sample, wav.len())
        }
        Change::Clear => {
            if path.try_exists()? {
                ensure!(
                    fs::symlink_metadata(&path)?.is_file(),
                    "expected a user voice file"
                );
                fs::remove_file(path)?;
            }
            return Ok(Status::default());
        }
    };
    let info = sample.metadata(bytes)?;
    let mut pending = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer(&mut pending, &sample)?;
    pending.as_file().sync_all()?;
    pending.persist(path).map_err(|e| e.error)?;
    Ok(info)
}

#[derive(Default, clap::Subcommand)]
pub enum Action {
    /// Inspect presence, enablement and duration without printing audio.
    #[default]
    Status,
    /// Open the recorder in the running Harness. The microphone stays off until Record.
    Record,
    /// Save and enable your recorded 16 kHz mono PCM16 WAV. Use - for Base64 on stdin.
    Set { file: PathBuf },
    /// Use the saved sample on subsequent audio-capable requests.
    On,
    /// Keep the recording locally without sending it on new requests.
    Off,
    /// Remove the saved recording.
    Clear,
}

// Read the file or stdin in the invoking process. No sample travels on
// the command line or through the small desktop control socket.
fn apply(action: Action) -> Result<Status> {
    let home = cyberhand_config::home()?;
    let edit = match action {
        Action::Status => return status(&home),
        Action::Record => unreachable!("the recording surface belongs to the desktop process"),
        Action::Set { file } => {
            let wav = if file == Path::new("-") {
                let mut input = Zeroizing::new(String::new());
                std::io::stdin().read_to_string(&mut input)?;
                STANDARD
                    .decode(input.trim())
                    .context("expected Base64 WAV on stdin")?
            } else {
                ensure!(file.is_file(), "expected a local WAV file");
                fs::read(file)?
            };
            Change::Set(Zeroizing::new(wav))
        }
        Action::On => Change::Enable(true),
        Action::Off => Change::Enable(false),
        Action::Clear => Change::Clear,
    };
    change(&home, edit, None)
}

pub fn command(action: Action) -> Result<()> {
    if matches!(action, Action::Record) {
        return crate::remote::call(crate::remote::Operation::UserVoiceRecorder);
    }
    match apply(action) {
        Ok(info) => {
            let mut result = serde_json::to_value(info)?;
            result["status"] = "ok".into();
            println!("{result}");
            Ok(())
        }
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({"status":"error","error":"user_voice_unavailable"})
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_opt_in_atomic_and_never_part_of_a_status_reply() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        assert!(status(dir)? == Status::default());
        assert!(active_id(dir)?.is_none() && !dir.join(FILE).exists());
        assert!(change(dir, Change::Enable(true), None).is_err());
        let wav = crate::audio::wav(&[0; 160]);
        let set = || Change::Set(Zeroizing::new(wav.clone()));
        let first = change(dir, set(), None)?;
        assert!(first.present && first.enabled);
        assert_eq!(active_id(dir)?, first.activation);
        assert_eq!(first.duration_ms, 10);
        assert!(serde_json::to_value(first)?.get("data").is_none());
        assert_eq!(read(dir)?.unwrap().data, STANDARD.encode(&wav));
        assert!(change(dir, Change::Set(Zeroizing::new(vec![0])), None).is_err());
        assert!(first == status(dir)?);
        let off = change(dir, Change::Enable(false), Some(first))?;
        assert!(off.present && !off.enabled);
        assert!(active_id(dir)?.is_none());
        assert!(change(dir, Change::Clear, Some(first)).is_err());
        let on = change(dir, Change::Enable(true), Some(off))?;
        assert!(on.enabled && on.activation != first.activation);
        assert!(change(dir, Change::Enable(true), None)? == on);
        assert!(change(dir, set(), None)?.activation != on.activation);
        assert!(!change(dir, Change::Clear, None)?.present);
        assert!(!dir.join(FILE).exists());
        Ok(())
    }
}
