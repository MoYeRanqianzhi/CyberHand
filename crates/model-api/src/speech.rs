//! Stateless speech protocols. The host decides which recordings or text to
//! send, how to keep a draft, and when to open playback or cancel a request.
mod deepseek;
mod elevenlabs;
mod openai;
mod recognition;
pub use recognition::{MAX_TRANSCRIPT, Transcriber};

use super::destination;
use anyhow::{Result, ensure};
use cyberhand_config::{Api, Modality, Model, TtsApi};
use reqwest::{Client, RequestBuilder, Response, Url, header::HeaderValue, redirect::Policy};
use std::time::Duration;

/// Only the selected wire protocol decides which header carries a secret.
/// The base URL comes from the deployment and can include a gateway prefix.
#[derive(Clone, Copy)]
enum Auth {
    Bearer,
    XiApiKey,
}

struct Target {
    url: Url,
    local: bool,
    auth: Auth,
}

impl Target {
    fn new(base: &str, path: &str, auth: Auth) -> Result<Self> {
        let (url, local) = destination(base, Some(path), false)?;
        Ok(Self { url, local, auth })
    }

    fn client(&self, timeout: Duration) -> Result<Client> {
        // A replay could double bill or disclose audio to another host.
        let mut http = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(15))
            .timeout(timeout);
        if self.local {
            http = http.no_proxy();
        }
        Ok(http.build()?)
    }

    fn post(&self, client: &Client, key: Option<&str>) -> Result<RequestBuilder> {
        let request = client.post(self.url.clone());
        let Some(key) = key else { return Ok(request) };
        ensure!(!key.trim().is_empty(), "empty speech credential");
        Ok(match self.auth {
            Auth::Bearer => request.bearer_auth(key),
            Auth::XiApiKey => {
                let mut value = HeaderValue::from_str(key)?;
                value.set_sensitive(true);
                request.header("xi-api-key", value)
            }
        })
    }
}

/// A synthesis adapter describes the wire format only. All adapters return
/// the same raw PCM so the HTTP limits and playback queue stay independent
/// of the provider. Voice inventories belong to the deployment.
struct Adapter {
    path: &'static str,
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
                && model.input.contains(&Modality::Text)
                && model.output.contains(&Modality::Audio),
            "speech requires a text-to-audio tts model"
        );
        ensure!(
            !voice.trim().is_empty() && voice.len() <= 256 && !voice.contains(char::is_control),
            "invalid speech voice"
        );
        let adapter = match model.api {
            Api::Tts(TtsApi::Deepseek) => &deepseek::ADAPTER,
            Api::Tts(TtsApi::Openai) => &openai::ADAPTER,
            _ => anyhow::bail!("unsupported synthesis API"),
        };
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
