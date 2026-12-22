//! Manual turns own one socket per inference. A full-duplex conversation
//! keeps both halves of an explicitly admitted connection for multiple turns.
use super::{
    Api, Client, Exchange, MAX_RESPONSE, Observation, Part, Prompt, Stream, decode::Decoder,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::Model;
use futures_util::{SinkExt, StreamExt};
use reqwest::{
    Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

mod duplex;
pub use duplex::{
    DuplexCheckpoint, DuplexContinuation, DuplexDisconnected, DuplexEvent, DuplexInput,
    DuplexOutput, DuplexRemoval,
};
mod microphone;
pub use microphone::{LiveAudio, Microphone};
mod video;
pub(super) use video::ScreenRequest;
pub use video::{LiveBatch, LiveObservation, LiveScreen, REALTIME_FRAME_BYTES};

/// Qwen evicts old media independently of the text context. Count accepted
/// microphone turns and PCM duration even if the last reported token usage
/// is small. This estimate describes one connection, never billing.
#[derive(Clone, Copy, Default)]
pub struct RealtimeMedia {
    audio_turns: usize,
    pcm_bytes: usize,
    video_turns: usize,
    frames: u64,
}

impl RealtimeMedia {
    /// History recordings use one manual commit each, including audio
    /// from an interrupted reply. Still frames have separate video clocks.
    pub fn include(&mut self, part: &Part) {
        match part {
            Part::Audio { .. } | Part::Microphone(_) => {
                self.audio_turns += 1;
                self.pcm_bytes += part.byte_len().saturating_sub(44);
            }
            Part::Image { .. } => self.video(1),
            _ => {}
        }
    }

    /// A correction on the existing connection uses one item per chunk
    /// rather than committing the microphone buffer during a barge-in.
    pub fn playback(&mut self, wav_bytes: usize) {
        let bytes = wav_bytes.saturating_sub(44);
        self.audio_turns += bytes.div_ceil(duplex::EVIDENCE_BYTES);
        self.pcm_bytes += bytes;
    }

    /// The live display sends at most one frame per second. A turn may
    /// contain many frames or no video at all.
    pub fn video(&mut self, frames: u64) {
        self.video_turns += usize::from(frames > 0);
        self.frames += frames;
    }

    // Qwen Omni Realtime's documented history limits are independent
    // of context_window. The 3.5 Flash profile has a smaller allowance.
    fn within(self, client: &Client, reserve: bool) -> bool {
        if client.api != Api::QwenRealtime {
            return true;
        }
        let (audio, seconds, frames) = if client.model.starts_with("qwen3.5-omni-flash-realtime") {
            (80, 480, 120)
        } else {
            (100, 600, 240)
        };
        let allowed = |used: u64, limit: u64| {
            if reserve {
                used < (limit * 3).div_ceil(4)
            } else {
                used <= limit
            }
        };
        allowed(self.audio_turns as u64, audio)
            && allowed(self.pcm_bytes as u64, seconds * 32_000)
            && allowed(self.video_turns as u64, 50)
            && allowed(self.frames, frames)
    }

    /// A one-shot summary can use the full media window.
    pub fn fits(self, client: &Client) -> bool {
        self.within(client, false)
    }

    /// A live connection needs room for another utterance and its reply.
    pub fn needs_compaction(self, client: &Client) -> bool {
        !self.within(client, true)
    }
}

/// Keep the configured WebSocket host and gateway path intact. Only the
/// model is a query parameter. The key travels in the upgrade header.
pub(super) fn endpoint(model: &Model) -> Result<(Url, bool)> {
    let (mut url, local) = super::destination(&model.base_url, None, true)?;
    url.query_pairs_mut().append_pair("model", &model.id);
    Ok((url, local))
}

fn authorization(key: Option<&str>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    if let Some(key) = key {
        ensure!(!key.trim().is_empty(), "empty speech credential");
        let mut value = HeaderValue::from_str(&format!("Bearer {key}"))?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    Ok(headers)
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn envelope(mut event: Value) -> Message {
    event["event_id"] = json!(uuid::Uuid::new_v4().simple().to_string());
    Message::Text(event.to_string().into())
}

fn parse(data: &str, correcting: bool) -> Result<Value> {
    let event: Value = serde_json::from_str(data)
        .ok()
        .context("invalid realtime event")?;
    ensure!(event["type"].is_string(), "missing realtime event type");
    if event["type"] == "error" || !event["error"].is_null() {
        // A rejected history repair leaves the old connection ambiguous.
        // Restore the journal on a fresh socket before any new generation.
        if correcting {
            return Err(DuplexDisconnected.into());
        }
        if super::decode::overflow(&event["error"]) {
            return Err(super::ContextOverflow.into());
        }
        bail!("realtime service rejected request");
    }
    Ok(event)
}

pub(super) struct Session {
    socket: Socket,
    deadline: Instant,
    remaining: usize,
    response_id: Option<String>,
    // A microphone may begin on a different I/O driver from the agent.
    // Release that driver only after the response socket is dropped.
    driver: Option<tokio::sync::oneshot::Sender<()>>,
    microphone: Option<(Arc<Part>, usize)>,
}

impl Session {
    async fn open(url: &Url, headers: HeaderMap, settings: Value, speech: bool) -> Result<Self> {
        let mut request = url
            .as_str()
            .into_client_request()
            .ok()
            .context("invalid realtime URL")?;
        request.headers_mut().extend(headers);
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_RESPONSE))
            .max_frame_size(Some(MAX_RESPONSE));
        // A single upgrade with no redirects. Neither a rejected handshake
        // nor a close reason may expose a provider's copy of the prompt.
        let (socket, _) = timeout(
            Duration::from_secs(15),
            connect_async_with_config(request, Some(config), true),
        )
        .await
        .map_err(|_| DuplexDisconnected)
        .context("realtime connection timed out")?
        .map_err(|e| match e {
            tokio_tungstenite::tungstenite::Error::Http(r)
                if matches!(r.status().as_u16(), 408 | 502..=504) =>
            {
                anyhow::Error::new(DuplexDisconnected).context("realtime gateway unavailable")
            }
            tokio_tungstenite::tungstenite::Error::Http(r) => {
                anyhow::anyhow!("realtime HTTP {}", r.status())
            }
            tokio_tungstenite::tungstenite::Error::Io(_) => {
                anyhow::Error::new(DuplexDisconnected).context("realtime connection failed")
            }
            _ => anyhow::anyhow!("realtime connection failed"),
        })?;
        let mut session = Self {
            socket,
            deadline: Instant::now() + Duration::from_secs(if speech { 630 } else { 120 }),
            remaining: if speech { 64 << 20 } else { 16 << 20 },
            response_id: None,
            driver: None,
            microphone: None,
        };
        ensure!(
            session.receive().await?["type"] == "session.created",
            "missing realtime session"
        );
        // Never allow automatic generation on a manual request or ASR
        // on either path. Live detection needs explicit acknowledgement.
        session
            .send(json!({"type":"session.update","session":settings}))
            .await?;
        let ack = session.receive().await?;
        ensure!(
            ack["type"] == "session.updated"
                && if settings["turn_detection"].is_null() {
                    ack["session"]["turn_detection"].is_null()
                } else {
                    duplex::enabled(&ack["session"])
                }
                && ack["session"]["input_audio_transcription"].is_null()
                && ack["session"]["modalities"] == settings["modalities"],
            "unexpected realtime session settings"
        );
        Ok(session)
    }

    async fn send(&mut self, event: Value) -> Result<()> {
        timeout_at(self.deadline, self.socket.send(envelope(event)))
            .await
            .map_err(|_| DuplexDisconnected)
            .context("realtime upload timed out")?
            .ok()
            .context(DuplexDisconnected)
            .context("realtime send failed")
    }

    async fn receive(&mut self) -> Result<Value> {
        loop {
            let deadline = self.deadline.min(Instant::now() + Duration::from_secs(30));
            let message = timeout_at(deadline, self.socket.next())
                .await
                .map_err(|_| DuplexDisconnected)
                .context("realtime read timed out")?
                .and_then(Result::ok)
                .context(DuplexDisconnected)
                .context("realtime stream interrupted")?;
            self.remaining = self
                .remaining
                .checked_sub(message.len() + 1)
                .context("oversized realtime stream")?;
            let data = match message {
                Message::Text(data) => data,
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => return Err(DuplexDisconnected.into()),
                _ => bail!("unexpected end of realtime stream"),
            };
            return parse(&data, false);
        }
    }

    /// Item acknowledgements can include the original user message. Only
    /// events for this generation can feed text, tool and audio decoders.
    pub(super) async fn event(&mut self) -> Result<Value> {
        loop {
            let event = self.receive().await?;
            let kind = event["type"].as_str().unwrap();
            if !kind.starts_with("response.") {
                continue;
            }
            if kind == "response.created" {
                ensure!(
                    self.response_id.is_none(),
                    "unexpected second realtime response"
                );
                self.response_id = Some(
                    event["response"]["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 512)
                        .context("missing realtime response ID")?
                        .to_owned(),
                );
                continue;
            }
            let id = self
                .response_id
                .as_deref()
                .context("missing realtime response")?;
            if kind == "response.done" {
                let r = &event["response"];
                ensure!(
                    r["id"] == id && r["status"] == "completed" && r["error"].is_null(),
                    "realtime response interrupted"
                );
            } else {
                ensure!(
                    event["response_id"] == id,
                    "unexpected realtime response ID"
                );
            }
            return Ok(event);
        }
    }

    async fn text(&mut self, role: &str, text: &str) -> Result<()> {
        // Even replayed assistant messages need input_text. The service
        // acknowledges an output-style text part but omits it from context.
        self.send(json!({"type":"conversation.item.create","item":{
            "type":"message","role":role,"content":[{"type":"input_text","text":text}]
        }}))
        .await
    }

    async fn append(&mut self, pcm: &[u8]) -> Result<()> {
        // At most one second per append keeps Base64 allocations independent
        // of the take length. A microphone typically supplies just 40 ms.
        for chunk in pcm.chunks(32_000) {
            self.send(json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(chunk)}))
                .await?;
        }
        Ok(())
    }

    async fn audio(&mut self, pcm: &[u8]) -> Result<()> {
        self.append(pcm).await?;
        self.send(json!({"type":"input_audio_buffer.commit"})).await
    }

    async fn image(&mut self, data: &[u8]) -> Result<()> {
        // This API treats a still frame as video synchronized with audio.
        // A short synthetic silent interval opens the buffer without ever
        // starting a microphone or mixing an image into a real recording.
        self.frame(&STANDARD.encode([0u8; 6400]), data).await?;
        self.send(json!({"type":"input_audio_buffer.commit"})).await
    }

    async fn frame(&mut self, silence: &str, jpeg: &[u8]) -> Result<()> {
        ensure!(
            !jpeg.is_empty() && jpeg.len() <= REALTIME_FRAME_BYTES,
            "realtime image must be at most 180 KiB"
        );
        self.send(json!({"type":"input_audio_buffer.append","audio":silence}))
            .await?;
        self.send(json!({"type":"input_image_buffer.append","image":STANDARD.encode(jpeg)}))
            .await
    }

    async fn parts(&mut self, parts: &[Arc<Part>]) -> Result<()> {
        for part in parts {
            match part.as_ref() {
                Part::Text { text } | Part::Document { text } => self.text("user", text).await?,
                Part::Image { data, .. } => self.image(data).await?,
                Part::Audio { data, .. } => self.recording(part, data).await?,
                Part::Microphone(take) => self.recording(part, take.wav()).await?,
                Part::Video { .. } => bail!("qwen-realtime does not accept video files"),
            }
        }
        Ok(())
    }

    async fn exchange(&mut self, exchange: &Exchange) -> Result<()> {
        if let Some(turn) = &exchange.turn {
            if !turn.text.is_empty() {
                self.text("assistant", &turn.text).await?;
            }
            if turn.batch.calls.is_empty() {
                self.text("user", &turn.outputs[0]).await?;
            } else {
                // Qwen rejects function_call_output for IDs issued on another
                // socket. Replay completed pairs as a quoted historical record,
                // never a fresh invocation or a user instruction.
                for (call, output) in turn.batch.calls.iter().zip(&turn.outputs) {
                    let record = json!({
                        "function_call":{"call_id":call.id,"name":call.name,"arguments":call.arguments},
                        "function_call_output":{"call_id":call.id,"output":output}
                    });
                    self.text("assistant", &record.to_string()).await?;
                }
            }
        }
        self.parts(&exchange.input).await
    }

    async fn generate(mut self) -> Result<Self> {
        ensure!(self.microphone.is_none(), "uncommitted microphone input");
        self.send(json!({"type":"response.create"})).await?;
        Ok(self)
    }
}

fn settings(instructions: &str) -> Value {
    json!({"instructions":instructions,"modalities":["text"],"turn_detection":null,
        "input_audio_format":"pcm","input_audio_transcription":null})
}

fn turn_settings(instructions: &str, tools: &[super::Tool], limit: Option<u32>) -> Value {
    let mut config = settings(instructions);
    if let Some(n) = limit {
        // Qwen echoes max_response_output_tokens but applies max_tokens
        // from the session in effect when the first media packet arrives.
        config["max_tokens"] = json!(n);
    }
    if !tools.is_empty() {
        config["tools"] = Value::Array(tools.iter().map(|t| json!({
            "type":"function","name":t.name,"description":t.description,"parameters":t.parameters
        })).collect());
    }
    config
}

pub(super) async fn turn(
    client: &Client,
    id: &str,
    p: &Prompt<'_>,
    limit: Option<u32>,
) -> Result<Stream> {
    ensure!(!p.user.trim().is_empty(), "empty user message");
    ensure!(
        !client.search,
        "qwen-realtime does not support hosted search"
    );
    let config = turn_settings(p.instructions, p.tools, limit);
    let mut session = if let Some(session) = microphone::resume(client, id, p, &config).await? {
        session
    } else if let Some(request) = &client.screen_request
        && !p.tools.is_empty()
    {
        request.open(id, config).await?
    } else {
        Session::open(client.endpoint(), client.headers(id)?, config, false).await?
    };
    session.text("user", p.user).await?;
    for exchange in p.history {
        session.exchange(exchange).await?;
    }
    if !p.tools.is_empty() {
        session.parts(client.input()).await?;
    }
    for exchange in p.exchanges {
        session.exchange(exchange).await?;
    }
    match p.observation {
        Some(Observation::Text(text)) => session.text("user", text).await?,
        Some(Observation::Parts(parts)) => session.parts(parts).await?,
        Some(Observation::Jpeg(data)) => session.image(data).await?,
        None => {}
    }
    Ok(Stream::realtime(
        session.generate().await?,
        Decoder::new(Api::QwenRealtime),
    ))
}

pub(super) async fn dictate(
    url: &Url,
    key: Option<&str>,
    instructions: &str,
    pcm: &[u8],
) -> Result<Stream> {
    let mut session =
        Session::open(url, authorization(key)?, settings(instructions), false).await?;
    session.audio(pcm).await?;
    Ok(Stream::realtime(
        session.generate().await?,
        Decoder::text_only(Api::QwenRealtime),
    ))
}

/// Only explicit read-aloud requests may enable audio. Transcript events
/// are not spoken or exposed as model text. Require both the end of the
/// audio part and a successful response before reporting delivery.
pub(super) struct Audio {
    session: Session,
    audio_done: bool,
    finished: bool,
}

impl Audio {
    pub(super) async fn start(
        url: &Url,
        key: Option<&str>,
        voice: &str,
        text: &str,
    ) -> Result<Self> {
        let mut config = settings(super::speech::READ_ALOUD);
        config["modalities"] = json!(["text", "audio"]);
        config["voice"] = json!(voice);
        config["output_audio_format"] = json!("pcm");
        let mut session = Session::open(url, authorization(key)?, config, true).await?;
        session.text("user", text).await?;
        Ok(Self {
            session: session.generate().await?,
            audio_done: false,
            finished: false,
        })
    }

    pub(super) async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        while !self.finished {
            let event = self.session.event().await?;
            match event["type"].as_str() {
                Some("response.audio.delta") if !self.audio_done => {
                    let encoded = event["delta"].as_str().context("invalid realtime audio")?;
                    let bytes = STANDARD
                        .decode(encoded)
                        .ok()
                        .context("invalid realtime audio")?;
                    if !bytes.is_empty() {
                        return Ok(Some(bytes));
                    }
                }
                Some("response.audio.done") if !self.audio_done => self.audio_done = true,
                Some("response.done") => {
                    let items = event["response"]["output"]
                        .as_array()
                        .context("missing speech output")?;
                    ensure!(
                        self.audio_done
                            && items.len() == 1
                            && items[0]["type"] == "message"
                            && items[0]["role"] == "assistant"
                            && items[0]["status"] == "completed"
                            && super::decode::standalone_reply(&items[0])
                            && items[0]["content"].as_array().is_some_and(
                                |parts| parts.len() == 1 && parts[0]["type"] == "audio"
                            ),
                        "incomplete realtime speech"
                    );
                    self.finished = true;
                }
                Some(
                    "response.audio.delta"
                    | "response.audio.done"
                    | "response.refusal.delta"
                    | "response.refusal.done"
                    | "response.function_call_arguments.delta",
                ) => bail!("unexpected realtime speech event"),
                _ => {}
            }
        }
        Ok(None)
    }
}
