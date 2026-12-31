//! Dictation belongs to the editor. Only microphone audio enters this
//! module. Draft text, attachments and the main conversation stay out
//! of the request, and only a complete result can become an editor change.
mod segments;
mod stream;
pub use stream::{Live, Online};
#[cfg(test)]
mod tests;

use crate::{audio, controls::LoadedModels, voice::endpoint};
use anyhow::{Context, Result, ensure};
use cyberhand::model_api::speech::{MAX_TRANSCRIPT as MAX_RESPONSE, Transcriber};
use cyberhand_config::{Config, Model};
use reqwest::Url;
use serde::Deserialize;
use zeroize::Zeroizing;

/// A full endpoint and a catalog model have different credential sources.
/// Reject mixtures so a URL override cannot inherit a stored provider key.
#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged, deny_unknown_fields)]
pub enum Transcription {
    Model { model: String },
    Endpoint { url: String, api_key_env: String },
}

/// Resolve a deployment without opening the credential store. Native audio
/// input to the main conversation takes precedence in the editor.
fn profile<'a>(config: &'a Config, id: &str) -> Result<(&'a Model, Transcriber)> {
    let model = config
        .models
        .get(id)
        .context("unknown transcription model")?;
    Ok((model, Transcriber::new(model)?))
}

impl Transcription {
    /// The settings editor can check the syntax without reading the model
    /// catalog. A reload also resolves the model before changing the UI.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Model { model } => ensure!(!model.trim().is_empty(), "empty transcription model"),
            Self::Endpoint { url, api_key_env } => {
                endpoint(url, self.online().is_some())?;
                ensure!(
                    !api_key_env.trim().is_empty() && !api_key_env.contains(['=', '\0']),
                    "expected a transcription key environment variable"
                );
            }
        }
        Ok(())
    }

    pub fn validate_profile(&self, config: &Config) -> Result<()> {
        if let Self::Model { model } = self {
            profile(config, model)?;
        }
        Ok(())
    }

    /// A WebSocket URL is the explicit opt-in to live transmission.
    /// HTTP services and catalog ASR entries receive completed WAVs.
    pub fn online(&self) -> Option<Online> {
        if let Self::Endpoint { url, api_key_env } = self
            && Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "ws" | "wss"))
        {
            Some(Online::new(url, api_key_env))
        } else {
            None
        }
    }

    pub async fn transcribe(
        &self,
        loaded: &LoadedModels,
        wav: Vec<u8>,
        live: Option<Live>,
    ) -> Result<String> {
        let wav = Zeroizing::new(wav);
        if let Some(live) = live {
            return live.finish(&wav[audio::WAV_HEADER..]).await;
        }
        if let Some(online) = self.online() {
            // Automatic takes only reach ASR after the turn API accepts
            // them. An explicit retry can also replay a retained take.
            return online.recorded(&wav[audio::WAV_HEADER..]).await;
        }
        let (destination, key) = match self {
            Self::Model { model } => {
                let home = cyberhand_config::home()?;
                let config = Config::read(&home)?;
                let profile = loaded.check(&config, model)?;
                let destination = Transcriber::new(profile)?;
                (destination, profile.key(&home)?.map(Zeroizing::new))
            }
            Self::Endpoint { url, api_key_env } => {
                let destination = Transcriber::file_endpoint(url)?;
                let key = std::env::var(api_key_env).context("missing transcription credential")?;
                (destination, Some(Zeroizing::new(key)))
            }
        };
        recognize(destination, key.as_deref().map(String::as_str), &wav).await
    }
}

/// Preserve the recorder's WAV directly for the common single upload.
/// For longer takes rebuild only the current segment with exact RIFF sizes.
/// The editor sees one result after every upload has succeeded.
async fn recognize(destination: Transcriber, key: Option<&str>, wav: &[u8]) -> Result<String> {
    let mut pcm = &wav[audio::WAV_HEADER..];
    let mut text = String::new();
    while !pcm.is_empty() {
        let size = segments::part_len(pcm, destination.max_seconds());
        let (part, rest) = pcm.split_at(size);
        let next = if size == wav.len() - audio::WAV_HEADER {
            destination.transcribe(key, wav).await?
        } else {
            let mut piece = Zeroizing::new(Vec::with_capacity(size + audio::WAV_HEADER));
            audio::write_wav_header(&mut piece, size);
            piece.extend_from_slice(part);
            destination.transcribe(key, &piece).await?
        };
        if !next.trim().is_empty() {
            // Avoid joining successive Latin words or inserting an
            // artificial space between Chinese characters.
            if text.ends_with(|c: char| c.is_ascii_graphic())
                && next.starts_with(|c: char| c.is_ascii_alphanumeric())
            {
                text.push(' ');
            }
            ensure!(
                text.len() + next.len() <= MAX_RESPONSE,
                "transcription too large"
            );
            text.push_str(&next);
        }
        pcm = rest;
    }
    ensure!(!text.trim().is_empty(), "no speech recognized");
    Ok(text)
}
