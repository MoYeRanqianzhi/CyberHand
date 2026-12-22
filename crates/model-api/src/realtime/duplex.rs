//! One Qwen session owns the microphone clock, optional screen frames and
//! output audio. Splitting after negotiation keeps a slow upload from
//! blocking interruption events. Neither half spawns a detached worker.
use super::{
    Api, Client, Decoder, Exchange, Message, REALTIME_FRAME_BYTES, Session, Socket, envelope,
    parse, turn_settings, video,
};
use crate::{Event, Tool, ToolCall, Usage};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::oneshot, time::timeout};

/// Only transport loss is eligible for an idle reconnect. Authentication,
/// protocol errors, capacity limits and stalled writers must surface.
#[derive(Debug)]
pub struct DuplexDisconnected;

impl std::fmt::Display for DuplexDisconnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("duplex connection lost")
    }
}

impl std::error::Error for DuplexDisconnected {}

/// The clock is in milliseconds since enabling VAD. It advances with
/// samples sent, independently of network or audio device latency.
pub enum DuplexEvent {
    Speaking {
        start_ms: u64,
    },
    Committed {
        end_ms: u64,
    },
    Audio(Vec<u8>),
    Interrupted,
    Completed {
        transcript: String,
        calls: Vec<ToolCall>,
        continuation: Option<DuplexContinuation>,
        usage: Usage,
    },
}

/// Only one tool batch can resume the current response. The reader drops
/// its end on speech start, invalidating queued or partially sent results.
pub struct DuplexContinuation {
    calls: Vec<String>,
    ready: oneshot::Sender<()>,
}

pub struct DuplexInput {
    socket: SplitSink<Socket, Message>,
    screen: bool,
    samples: u64,
    last_image: Option<u64>,
}

pub struct DuplexOutput {
    socket: SplitStream<Socket>,
    turns: Turns,
}

pub(super) fn enabled(session: &Value) -> bool {
    let detection = &session["turn_detection"];
    detection["type"] == "server_vad"
        && detection["interrupt_response"] == true
        && detection["create_response"] == true
        && session["input_audio_transcription"].is_null()
        && session["modalities"] == json!(["text", "audio"])
}

impl Client {
    /// Start a full-duplex conversation. Restore accepted history with
    /// detection disabled so past speech cannot authorize a new action.
    /// Only the live stream is permitted to trigger automatic responses.
    pub async fn duplex(
        &self,
        task: &str,
        voice: &str,
        instructions: &str,
        tools: &[Tool],
        history: &[Exchange],
        screen: bool,
    ) -> Result<(DuplexInput, DuplexOutput)> {
        ensure!(
            self.api == Api::QwenRealtime
                && self.supports_live_audio
                && self.live_audio_output
                && !self.search
                && self.screen_request.is_none()
                && self.input().is_empty()
                && (!screen || self.supports_live_video),
            "unsupported duplex profile"
        );
        ensure!(
            !voice.trim().is_empty() && voice.len() <= 256 && !voice.contains(char::is_control),
            "invalid speech voice"
        );
        let mut config = turn_settings(instructions, tools, self.max_tokens());
        config["modalities"] = json!(["text", "audio"]);
        config["output_audio_format"] = json!("pcm");
        config["voice"] = json!(voice);
        if screen {
            video::describe(&mut config, "the primary display");
        }
        let detection = json!({"type":"server_vad","prefix_padding_ms":300,
            "silence_duration_ms":500,"create_response":true,"interrupt_response":true});
        if history.is_empty() {
            config["turn_detection"] = detection.clone();
        }
        let mut s = Session::open(self.endpoint(), self.headers(task)?, config, true).await?;
        if !history.is_empty() {
            for previous in history {
                s.exchange(previous).await?;
            }
            s.send(json!({"type":"session.update","session":{"turn_detection":detection}}))
                .await?;
            loop {
                let event = s.receive().await?;
                match event["type"].as_str() {
                    Some("conversation.item.created" | "input_audio_buffer.committed") => continue,
                    Some("session.updated") if enabled(&event["session"]) => break,
                    _ => bail!("unexpected duplex history acknowledgement"),
                }
            }
        }
        let (tx, rx) = s.socket.split();
        Ok((
            DuplexInput {
                socket: tx,
                screen,
                samples: 0,
                last_image: None,
            },
            DuplexOutput {
                socket: rx,
                turns: Turns::default(),
            },
        ))
    }
}

impl DuplexInput {
    async fn send(&mut self, event: Value) -> Result<()> {
        timeout(Duration::from_secs(2), self.socket.send(envelope(event)))
            .await
            .context("duplex upload stalled")?
            .ok()
            .context(DuplexDisconnected)
    }

    /// Append contiguous little-endian 16 kHz mono PCM16. An unsuccessful
    /// or cancelled write invalidates the connection. Never retry a suffix.
    pub async fn audio(&mut self, offset: u64, pcm: &[u8]) -> Result<()> {
        ensure!(
            offset == self.samples
                && !pcm.is_empty()
                && pcm.len() <= 32000
                && pcm.len().is_multiple_of(2),
            "discontinuous duplex audio"
        );
        self.send(json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(pcm)}))
            .await?;
        self.samples += pcm.len() as u64 / 2;
        Ok(())
    }

    /// The preceding real microphone samples timestamp this frame. Adding
    /// synthetic silence would end speech early and shift all later cuts.
    pub async fn image(&mut self, jpeg: &[u8]) -> Result<()> {
        ensure!(
            self.screen
                && self.samples > 0
                && self.last_image != Some(self.samples)
                && !jpeg.is_empty()
                && jpeg.len() <= REALTIME_FRAME_BYTES,
            "invalid duplex frame"
        );
        self.send(json!({"type":"input_image_buffer.append","image":STANDARD.encode(jpeg)}))
            .await?;
        self.last_image = Some(self.samples);
        Ok(())
    }

    /// VAD generates its own response. Only completed tool results need
    /// an explicit continuation, and only while the user has not barged in.
    pub async fn results(&mut self, batch: DuplexContinuation, outputs: Vec<String>) -> Result<()> {
        ensure!(outputs.len() == batch.calls.len(), "invalid tool results");
        for (id, output) in batch.calls.into_iter().zip(outputs) {
            if batch.ready.is_closed() {
                return Ok(());
            }
            self.send(json!({"type":"conversation.item.create","item":{
                "type":"function_call_output","call_id":id,"output":output}}))
                .await?;
        }
        if batch.ready.send(()).is_ok() {
            self.send(json!({"type":"response.create"})).await?;
        }
        Ok(())
    }
}

impl DuplexOutput {
    /// Quiet microphones may generate no application events for minutes.
    /// Ping frames are serviced by the WebSocket while waiting for speech.
    pub async fn next(&mut self) -> Result<DuplexEvent> {
        loop {
            let packet = self
                .socket
                .next()
                .await
                .and_then(Result::ok)
                .context(DuplexDisconnected)?;
            match packet {
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Text(data) => {
                    if let Some(event) = self.turns.receive(parse(&data)?)? {
                        return Ok(event);
                    }
                }
                Message::Close(_) => return Err(DuplexDisconnected.into()),
                _ => bail!("unexpected duplex message"),
            }
        }
    }
}

#[derive(Default)]
struct Turns {
    speech: Option<(String, u64, Option<u64>)>,
    generation: Option<Generation>,
    // A cancellation can precede speech_started or arrive after a new
    // response. Retain only the previous ID to discard its late deltas.
    retired: Option<String>,
    admitted: bool,
    continuation: Option<oneshot::Receiver<()>>,
}

struct Generation {
    id: String,
    audio_bytes: usize,
    audio_done: bool,
}

fn identity(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 512)
        .context("invalid duplex event identity")
}

impl Turns {
    fn receive(&mut self, mut event: Value) -> Result<Option<DuplexEvent>> {
        let kind = event["type"].as_str().unwrap();
        match kind {
            "input_audio_buffer.speech_started" => {
                ensure!(self.speech.is_none(), "overlapping speech intervals");
                let start_ms = event["audio_start_ms"]
                    .as_u64()
                    .context("missing speech start")?;
                self.speech = Some((identity(&event["item_id"])?.into(), start_ms, None));
                self.admitted = false;
                self.continuation = None;
                if let Some(g) = self.generation.take() {
                    self.retired = Some(g.id)
                }
                return Ok(Some(DuplexEvent::Speaking { start_ms }));
            }
            "input_audio_buffer.speech_stopped" => {
                let (id, start, end) = self.speech.as_mut().context("missing speech interval")?;
                let ms = event["audio_end_ms"]
                    .as_u64()
                    .context("missing speech end")?;
                ensure!(
                    event["item_id"] == *id && end.is_none() && ms > *start,
                    "invalid speech interval"
                );
                *end = Some(ms);
            }
            "input_audio_buffer.committed" => {
                let (id, _, end) = self.speech.take().context("unsolicited audio commit")?;
                ensure!(event["item_id"] == id, "unrelated audio commit");
                let end_ms = end.context("unclosed speech interval")?;
                self.admitted = true;
                return Ok(Some(DuplexEvent::Committed { end_ms }));
            }
            "response.created" => {
                let id = identity(&event["response"]["id"])?;
                ensure!(
                    self.generation.is_none() && self.retired.as_deref() != Some(id),
                    "duplicate duplex response"
                );
                if self.speech.is_some() {
                    self.retired = Some(id.to_owned());
                } else {
                    ensure!(
                        std::mem::take(&mut self.admitted)
                            || self
                                .continuation
                                .take()
                                .is_some_and(|mut c| c.try_recv().is_ok()),
                        "unsolicited duplex response"
                    );
                    self.generation = Some(Generation {
                        id: id.into(),
                        audio_bytes: 0,
                        audio_done: false,
                    });
                }
            }
            _ if kind.starts_with("response.") => {
                let id = identity(if kind == "response.done" {
                    &event["response"]["id"]
                } else {
                    &event["response_id"]
                })?;
                if self.retired.as_deref() == Some(id) {
                    return Ok(None);
                }
                let g = self
                    .generation
                    .as_mut()
                    .context("missing duplex response")?;
                ensure!(g.id == id, "unrelated duplex response");
                match kind {
                    "response.audio.delta" => {
                        ensure!(!g.audio_done, "late audio packet");
                        let bytes = STANDARD
                            .decode(event["delta"].as_str().context("missing audio")?)
                            .ok()
                            .context("invalid PCM")?;
                        g.audio_bytes += bytes.len();
                        ensure!(
                            bytes.len().is_multiple_of(2) && g.audio_bytes <= 48_000 * 600,
                            "invalid duplex audio"
                        );
                        if !bytes.is_empty() {
                            return Ok(Some(DuplexEvent::Audio(bytes)));
                        }
                    }
                    "response.audio.done" => g.audio_done = true,
                    "response.done" => {
                        let g = self.generation.take().unwrap();
                        self.retired = Some(g.id);
                        let response = &mut event["response"];
                        if response["status"] == "cancelled" {
                            self.admitted = false;
                            return Ok(Some(DuplexEvent::Interrupted));
                        }
                        let mut transcript = String::new();
                        let mut spoken = false;
                        for item in response["output"]
                            .as_array_mut()
                            .context("missing duplex output")?
                        {
                            if item["type"] == "message" {
                                for part in item["content"]
                                    .as_array_mut()
                                    .context("missing audio content")?
                                {
                                    ensure!(
                                        !spoken
                                            && part["type"] == "audio"
                                            && g.audio_done
                                            && g.audio_bytes > 0,
                                        "incomplete duplex audio"
                                    );
                                    spoken = true;
                                    transcript =
                                        part["transcript"].as_str().unwrap_or_default().to_owned();
                                    // Reuse the complete tool-batch checks. An audio transcript
                                    // is descriptive text and can never become a tool call.
                                    *part = json!({"type":"text","text":transcript});
                                }
                            }
                        }
                        ensure!(
                            spoken || g.audio_bytes == 0,
                            "missing duplex audio completion"
                        );
                        let mut decoder = Decoder::new(Api::QwenRealtime);
                        decoder.consume(event, true)?;
                        let Some(Event::Done { batch, usage }) = decoder.queue.pop_back() else {
                            bail!("incomplete duplex response")
                        };
                        ensure!(spoken || !batch.calls.is_empty(), "empty duplex response");
                        let continuation = (!batch.calls.is_empty()).then(|| {
                            let (ready, rx) = oneshot::channel();
                            self.continuation = Some(rx);
                            DuplexContinuation {
                                calls: batch.calls.iter().map(|c| c.id.clone()).collect(),
                                ready,
                            }
                        });
                        return Ok(Some(DuplexEvent::Completed {
                            transcript,
                            calls: batch.calls,
                            continuation,
                            usage,
                        }));
                    }
                    "response.failed" | "response.refusal.delta" | "response.refusal.done" => {
                        bail!("duplex response failed")
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
