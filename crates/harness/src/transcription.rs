//! Dictation belongs to the editor. Only microphone audio enters this
//! module. Draft text, attachments and the main conversation stay out
//! of the request, and only a complete result can become an editor change.
mod deepseek;
mod stream;
pub use stream::{Live, Online};
#[cfg(test)]
mod tests;

use crate::{audio, voice::endpoint};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_config::{Api, AsrApi, Config, Modality, Model};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::time::Duration;
use zeroize::Zeroizing;

// Bound both a single JSON response and the accumulated result. A long
// recording must not multiply the amount of text retained by the editor.
const MAX_RESPONSE: usize = 128 << 10;

/// A full endpoint and a catalog model have different credential sources.
/// Reject mixtures so a URL override cannot inherit a stored provider key.
#[derive(Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Transcription {
    Model { model: String },
    Endpoint { url: String, api_key_env: String },
}

/// Keep the service's file limit bound to the destination. Custom endpoints
/// receive a whole take unless the configured service defines a shorter cap.
struct Destination {
    url: Url,
    local: bool,
    part_len: fn(&[u8]) -> usize,
}

/// Resolve the destination without opening the credential store. A model's
/// audio input alone does not make it a dedicated recognition service.
fn profile<'a>(config: &'a Config, id: &str) -> Result<(&'a Model, Destination)> {
    let model = config
        .models
        .get(id)
        .context("unknown transcription model")?;
    ensure!(
        model.kind == "asr"
            && model.input.contains(&Modality::Audio)
            && model.output.contains(&Modality::Text),
        "transcription requires an audio-to-text asr model"
    );
    let destination = match model.api {
        Api::Asr(AsrApi::Deepseek) => deepseek::destination(&model.base_url)?,
        _ => bail!("unsupported transcription API"),
    };
    Ok((model, destination))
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

    pub async fn transcribe(&self, wav: Vec<u8>, live: Option<Live>) -> Result<String> {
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
                let (profile, destination) = profile(&config, model)?;
                let key = profile
                    .key(&home)?
                    .context("missing transcription credential")?;
                (destination, key)
            }
            Self::Endpoint { url, api_key_env } => {
                let (url, local) = endpoint(url, false)?;
                let key = std::env::var(api_key_env).context("missing transcription credential")?;
                let part_len = if deepseek::official(&url) {
                    deepseek::part_len
                } else {
                    <[u8]>::len
                };
                (
                    Destination {
                        url,
                        local,
                        part_len,
                    },
                    key,
                )
            }
        };
        recognize(destination, Zeroizing::new(key), &wav).await
    }
}

// Each upload has its own deadline. Share the connection across the pieces
// of a long take, without retaining audio or credentials between recordings.
async fn recognize(destination: Destination, key: Zeroizing<String>, wav: &[u8]) -> Result<String> {
    ensure!(!key.trim().is_empty(), "empty transcription credential");
    let mut client = Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if destination.local {
        client = client.no_proxy();
    }
    let client = client.build()?;
    // The only input is audio::wav, including for hands-free requests.
    // Prepare one file per range directly in the HTTP body.
    let mut pcm = &wav[audio::WAV_HEADER..];
    let mut text = String::new();
    while !pcm.is_empty() {
        let size = (destination.part_len)(pcm);
        let (part, rest) = pcm.split_at(size);
        let next = upload(&client, destination.url.clone(), &key, part).await?;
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

/// DeepSeek and user-configured multipart services accept a single WAV file
/// and return a text field. Do not include server error bodies in diagnostics.
async fn upload(client: &Client, url: Url, key: &str, pcm: &[u8]) -> Result<String> {
    let boundary = uuid::Uuid::new_v4().simple().to_string();
    let mut body = Vec::with_capacity(pcm.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    audio::write_wav_header(&mut body, pcm.len());
    body.extend_from_slice(pcm);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut response = client
        .post(url)
        .bearer_auth(key)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "transcription HTTP {}",
        response.status()
    );
    // Check the length again while reading, since chunked transfers do
    // not announce the final size. Reject invalid replies without echoing
    // arbitrary server data or the recording back into the error message.
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= MAX_RESPONSE as u64),
        "transcription response too large"
    );
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            data.len() + chunk.len() <= MAX_RESPONSE,
            "transcription response too large"
        );
        data.extend_from_slice(&chunk);
    }
    #[derive(Deserialize)]
    struct Transcript {
        text: String,
    }
    let transcript: Transcript = serde_json::from_slice(&data)
        .map_err(|_| anyhow::anyhow!("invalid transcription response"))?;
    Ok(transcript.text)
}
