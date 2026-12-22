//! One manually committed microphone buffer. The complete local WAV remains
//! authoritative for the journal, a lost connection and subsequent tool
//! turns. No microphone socket is consumed by a summary or a stop report.
use super::{Client, Part, Prompt, Session, turn_settings};
use crate::{Tool, speech::recording};
use anyhow::{Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::Model;
use reqwest::{Url, header::HeaderMap};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout},
};

/// A host-created speech part. Its destination and task are fixed when
/// capture starts. The upload is optional because an explicit send can
/// follow a pause, device failure or a disconnected network.
pub struct Microphone {
    task: String,
    endpoint: String,
    wav: Vec<u8>,
    pending: Mutex<Option<oneshot::Receiver<LiveAudio>>>,
}

impl Microphone {
    pub fn new(
        task: String,
        endpoint: String,
        wav: Vec<u8>,
        pending: Option<oneshot::Receiver<LiveAudio>>,
    ) -> Self {
        Self {
            task,
            endpoint,
            wav,
            pending: Mutex::new(pending),
        }
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn wav(&self) -> &[u8] {
        &self.wav
    }

    pub(crate) fn validate(&self, model: &Model) -> Result<()> {
        ensure!(
            self.endpoint == model.base_url,
            "microphone destination changed"
        );
        recording(&self.wav, 600)?;
        Ok(())
    }
}

/// The uncommitted prefix of one 16 kHz mono PCM16LE recording. Dropping
/// this value discards the remote buffer without requesting generation.
pub struct LiveAudio {
    session: Session,
    task: String,
    endpoint: Url,
    headers: HeaderMap,
    config: Value,
    bytes: usize,
    hash: Sha256,
}

impl Client {
    /// Register the actual agent instructions and tools before the first
    /// sample. Qwen can acknowledge a later update yet keep the original
    /// tool set, instructions and output limit during generation. Use the
    /// reserved output budget only when the model has no explicit ceiling.
    pub async fn live_audio(
        &self,
        task: &str,
        instructions: &str,
        tools: &[Tool],
        reserved_output: Option<u32>,
    ) -> Result<LiveAudio> {
        ensure!(
            self.supports_live_audio && !tools.is_empty() && !self.search,
            "microphone requires qwen-realtime with live_audio input and tools"
        );
        let headers = self.headers(task)?;
        let limit = self.max_tokens().or(reserved_output);
        ensure!(limit != Some(0), "empty output budget");
        let config = turn_settings(instructions, tools, limit);
        let mut session =
            Session::open(&self.endpoint, headers.clone(), config.clone(), false).await?;
        // Capture has its own ten-minute budget. It must neither consume
        // inference time nor extend a stalled individual network write.
        session.deadline = Instant::now() + Duration::from_secs(630);
        Ok(LiveAudio {
            session,
            task: task.into(),
            endpoint: self.endpoint.clone(),
            headers,
            config,
            bytes: 0,
            hash: Sha256::new(),
        })
    }
}

impl LiveAudio {
    /// Pass only contiguous samples beginning at the supplied byte offset.
    /// A failed or cancelled write consumes the socket so a partial frame
    /// cannot be retried on the same connection.
    pub async fn append(mut self, offset: usize, pcm: &[u8]) -> Result<Self> {
        ensure!(
            offset == self.bytes
                && !pcm.is_empty()
                && pcm.len().is_multiple_of(2)
                && pcm.len() <= 32_000 * 600 - offset,
            "invalid microphone packet"
        );
        timeout(Duration::from_secs(5), self.session.append(pcm)).await??;
        self.hash.update(pcm);
        self.bytes += pcm.len();
        Ok(self)
    }

    /// Poll alongside capture to service WebSocket control frames and
    /// detect a peer rejecting the take before the user presses Send.
    pub async fn interrupted(&mut self) -> anyhow::Error {
        match self.session.receive().await {
            Err(error) => error,
            Ok(_) => anyhow!("unexpected realtime event before microphone commit"),
        }
    }

    /// A dedicated recorder runtime must keep driving socket readiness
    /// through the handover to the agent and its first response.
    pub fn closed(&mut self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.session.driver = Some(tx);
        rx
    }
}

/// Reuse one pending recording only at its original chronological position.
/// A second submitted take, an earlier large media item or a pending display
/// batch still has its complete WAV available on a fresh connection.
pub(super) async fn resume(
    client: &Client,
    id: &str,
    prompt: &Prompt<'_>,
    config: &Value,
) -> Result<Option<Session>> {
    if prompt.tools.is_empty() || !client.supports_live_audio {
        return Ok(None);
    }
    let mut eligible = true;
    let mut candidate = None;
    for part in prompt
        .history
        .iter()
        .flat_map(|e| &e.input)
        .chain(client.input())
        .chain(prompt.exchanges.iter().flat_map(|e| &e.input))
    {
        if let Part::Microphone(take) = part.as_ref() {
            ensure!(take.task == id, "microphone belongs to another task");
            let pending = take.pending.lock().unwrap().take();
            if eligible && let Some(pending) = pending {
                candidate = Some((part, take, pending));
            }
        }
        // Qwen has a single append buffer. Older short speech can travel
        // in a bounded inline item while it is occupied by a newer take.
        eligible &= match part.as_ref() {
            Part::Text { .. } | Part::Document { .. } => true,
            Part::Audio { .. } | Part::Microphone(_) => {
                part.byte_len() <= super::REALTIME_FRAME_BYTES
            }
            _ => false,
        };
    }
    let Some((part, take, pending)) = candidate else {
        return Ok(None);
    };
    if client
        .screen_request
        .as_ref()
        .is_some_and(|s| !s.allow_microphone(id, config))
    {
        return Ok(None);
    }
    let Ok(Ok(mut live)) = timeout(Duration::from_secs(5), pending).await else {
        return Ok(None);
    };
    ensure!(
        live.task == id
            && live.endpoint == client.endpoint
            && live.headers == client.headers(id)?,
        "microphone destination changed"
    );
    // Compare every negotiated setting. A lower preselected ceiling fits
    // a larger final budget without another upload. If the prompt leaves
    // less room, only a fresh handshake can enforce the tighter limit.
    let mut negotiated = live.config;
    if let (Some(early), Some(available)) = (
        negotiated["max_tokens"].as_u64(),
        config["max_tokens"].as_u64(),
    ) && early < available
    {
        negotiated["max_tokens"] = json!(available);
    }
    let pcm = recording(&take.wav, 600)?;
    if negotiated != *config
        || live.bytes > pcm.len()
        || live.hash.finalize()[..] != Sha256::digest(&pcm[..live.bytes])[..]
    {
        return Ok(None);
    }
    live.session.deadline = Instant::now() + Duration::from_secs(120);
    live.session.microphone = Some((part.clone(), live.bytes));
    Ok(Some(live.session))
}

impl Session {
    pub(super) async fn recording(&mut self, part: &Arc<Part>, wav: &[u8]) -> Result<()> {
        let pcm = recording(wav, 600)?;
        let Some((target, offset)) = &self.microphone else {
            return self.audio(pcm).await;
        };
        if Arc::ptr_eq(target, part) {
            // The final callback may contain less than a whole packet.
            // The prefix was checked against this exact WAV before reuse.
            let tail = &pcm[*offset..];
            self.microphone = None;
            return self.audio(tail).await;
        }
        self.send(json!({"type":"conversation.item.create","item":{
            "type":"message","role":"user","content":[{"type":"input_audio","audio":STANDARD.encode(pcm)}]
        }})).await
    }
}
