//! Streaming speech synthesis. The transport returns little-endian 16-bit
//! mono samples without owning a speaker or retaining the user's message.
mod deepseek;
mod openai;

use super::destination;
use anyhow::{Result, ensure};
use cyberhand_config::{Api, Modality, Model};
use reqwest::{Client, Response, Url, redirect::Policy};
use std::time::Duration;

/// A synthesis adapter describes the wire format only. All adapters return
/// the same raw PCM so the HTTP limits and playback queue stay independent
/// of the provider. An empty voice list leaves validation to the service.
struct Adapter {
    path: &'static str,
    voices: &'static [&'static str],
    content_types: &'static [&'static str],
    body: fn(&Model, &str, &str) -> serde_json::Value,
}

/// Each block ends on a whole sample even when a network packet splits
/// the two bytes of that sample.
pub struct Speech {
    response: Response,
    total: usize,
    partial: Option<u8>,
}

impl Speech {
    pub const RATE: u32 = 24_000;
    const LIMIT: usize = Self::RATE as usize * 2 * 600;

    pub fn validate(model: &Model, voice: &str) -> Result<()> {
        Self::resolve(model, voice).map(|_| ())
    }

    fn resolve(model: &Model, voice: &str) -> Result<(&'static Adapter, Url, bool)> {
        ensure!(
            model.kind == "tts"
                && model.api != Api::Anthropic
                && model.input.contains(&Modality::Text)
                && model.output.contains(&Modality::Audio),
            "speech requires a text-to-audio tts model"
        );
        ensure!(
            !voice.trim().is_empty() && voice.len() <= 256 && !voice.contains(char::is_control),
            "invalid speech voice"
        );
        // Only the built-in service profile selects the tools API. A mirror
        // keeps that protocol, and an unrelated model with the same ID or
        // display name keeps its existing OpenAI-compatible contract.
        let adapter = match (model.provider.as_str(), model.id.as_str()) {
            ("deepseek", "tts") => &deepseek::ADAPTER,
            _ => &openai::ADAPTER,
        };
        ensure!(
            adapter.voices.is_empty() || adapter.voices.contains(&voice),
            "unsupported speech voice for {}/{} (available: {})",
            model.provider,
            model.id,
            adapter.voices.join(", ")
        );
        let (url, local) = destination(&model.base_url, Some(adapter.path), false)?;
        Ok((adapter, url, local))
    }

    pub async fn start(model: &Model, key: Option<&str>, voice: &str, text: &str) -> Result<Self> {
        let (adapter, url, local) = Self::resolve(model, voice)?;
        ensure!(
            !text.trim().is_empty() && text.len() <= 8192,
            "invalid speech text"
        );
        let mut http = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(630));
        if local {
            http = http.no_proxy();
        }
        let mut request = http
            .build()?
            .post(url)
            .json(&(adapter.body)(model, voice, text));
        if let Some(token) = key {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "speech HTTP {}",
            response.status()
        );
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim();
        ensure!(
            adapter
                .content_types
                .iter()
                .any(|t| mime.eq_ignore_ascii_case(t)),
            "expected raw speech PCM"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= Self::LIMIT as u64),
            "speech too long"
        );
        Ok(Self {
            response,
            total: 0,
            partial: None,
        })
    }

    /// Dropping the stream immediately cancels the remaining response.
    pub async fn next_pcm(&mut self) -> Result<Option<Vec<u8>>> {
        while let Some(chunk) = self
            .response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            self.total += chunk.len();
            ensure!(self.total <= Self::LIMIT, "speech too long");
            let mut block = Vec::with_capacity(chunk.len() + 1);
            if let Some(byte) = self.partial.take() {
                block.push(byte);
            }
            block.extend_from_slice(&chunk);
            if !block.len().is_multiple_of(2) {
                self.partial = block.pop();
            }
            if !block.is_empty() {
                return Ok(Some(block));
            }
        }
        ensure!(
            self.total > 0 && self.partial.is_none(),
            "empty or incomplete speech PCM"
        );
        Ok(None)
    }
}
