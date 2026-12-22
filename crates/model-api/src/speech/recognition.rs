//! One complete WAV per request. Segmentation, activation and insertion of
//! the returned text are controlled by the recording application.
use super::{Auth, Target, deepseek, elevenlabs, openai};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_config::{Api, AsrApi, LanguageApi, Modality, Model};
use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use std::{sync::OnceLock, time::Duration};

/// Limit the transcript independently of audio and service metadata.
pub const MAX_TRANSCRIPT: usize = 128 << 10;

/// A full endpoint accepts a file only. Catalog deployments can add named
/// form fields or use their ordinary chat audio input for dictation.
pub(super) enum Input {
    Multipart(Vec<(&'static str, String)>),
    Completions(String),
}

pub struct Transcriber {
    pub(super) target: Target,
    input: Input,
    max_seconds: usize,
    // Validation must stay offline. Reuse the pool only within one take.
    client: OnceLock<Client>,
}

impl Transcriber {
    /// Use the deployment's advertised input, output and protocol. A model
    /// name never grants permission to send audio or selects an adapter.
    pub fn new(model: &Model) -> Result<Self> {
        ensure!(
            model.input.contains(&Modality::Audio) && model.output.contains(&Modality::Text),
            "transcription requires audio input and text output"
        );
        ensure!(
            !model.id.trim().is_empty()
                && model.id.len() <= 1024
                && !model.id.contains(char::is_control),
            "invalid transcription model ID"
        );
        match (model.kind.as_str(), model.api) {
            ("asr", Api::Asr(api)) => match api {
                AsrApi::Openai => openai::recognition(model),
                AsrApi::Deepseek => deepseek::recognition(model),
                AsrApi::Elevenlabs => elevenlabs::recognition(model),
            },
            ("chat" | "omni", Api::Language(LanguageApi::OpenaiCompletions)) => {
                openai::dictation(model)
            }
            _ => bail!("unsupported transcription API"),
        }
    }

    /// A complete URL is independent of the model catalog. Keep its query
    /// for services that use it for language hints, but never forward the
    /// configured credential through redirects or attach it to diagnostics.
    pub fn file_endpoint(raw: &str) -> Result<Self> {
        let url = Url::parse(raw)?;
        let mut base = url.clone();
        base.set_query(None);
        let (_, local) = super::destination(base.as_str(), None, false)?;
        Ok(Self::with(
            Target {
                url,
                local,
                auth: Auth::Bearer,
            },
            Input::Multipart(vec![]),
            600,
        ))
    }

    pub(super) fn with(target: Target, input: Input, max_seconds: usize) -> Self {
        Self {
            target,
            input,
            max_seconds,
            client: OnceLock::new(),
        }
    }

    /// The recorder can cut longer takes near pauses before uploading.
    pub fn max_seconds(&self) -> usize {
        self.max_seconds
    }

    /// Accept one 16 kHz mono PCM16 WAV. The size bound includes its header.
    /// Dropping this future cancels the request without submitting it again.
    pub async fn transcribe(&self, key: Option<&str>, wav: &[u8]) -> Result<String> {
        ensure!(
            self.target.local || key.is_some(),
            "missing transcription credential"
        );
        ensure!(
            wav.len() > 44
                && wav.len() <= 44 + 32_000 * self.max_seconds
                && wav.starts_with(b"RIFF")
                && &wav[8..12] == b"WAVE",
            "invalid transcription recording"
        );
        let client = if let Some(client) = self.client.get() {
            client
        } else {
            let client = self.target.client(Duration::from_secs(60))?;
            self.client.get_or_init(|| client)
        };
        let request = self.target.post(client, key)?;
        let request = match &self.input {
            Input::Multipart(fields) => multipart(request, fields, wav),
            Input::Completions(id) => request.json(&openai::dictation_body(id, wav)),
        };
        let mut response = request.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "transcription HTTP {}",
            response.status()
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= MAX_TRANSCRIPT as u64),
            "transcription response too large"
        );
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                data.len() + chunk.len() <= MAX_TRANSCRIPT,
                "transcription response too large"
            );
            data.extend_from_slice(&chunk);
        }
        match self.input {
            Input::Multipart(_) => {
                #[derive(Deserialize)]
                struct Transcript {
                    text: String,
                }
                let transcript = serde_json::from_slice::<Transcript>(&data)
                    .ok()
                    .context("invalid transcription response")?;
                Ok(transcript.text)
            }
            Input::Completions(_) => openai::dictation_text(&data),
        }
    }
}

// Only protocol constants enter Content-Disposition. Values are separate
// text parts and the filename never includes a path from the local system.
fn multipart(request: RequestBuilder, fields: &[(&str, String)], wav: &[u8]) -> RequestBuilder {
    let boundary = uuid::Uuid::new_v4().simple().to_string();
    let extra = fields
        .iter()
        .map(|(_, value)| value.len() + 128)
        .sum::<usize>();
    let mut body = Vec::with_capacity(wav.len() + 256 + extra);
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    request
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
}
