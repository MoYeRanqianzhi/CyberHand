//! Optional hands-free input. The resident app owns the detector, independently
//! of any editor window or agent job. Only a matched keyword can start a take.
//! Without a turn service the user finishes the recording in the editor.
mod activity;

use crate::{
    App,
    audio::{self, PACKET, Packet, TURN_LIMIT, WakeTake},
    input::Voice,
    runtime::{Draft, runtime},
    tray::Event,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::{net::IpAddr, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        Error as WsError, Message,
        client::IntoClientRequest,
        protocol::{WebSocketConfig, frame::coding::CloseCode},
    },
};
use winit::{event_loop::ActiveEventLoop, window::WindowId};
use zeroize::Zeroizing;

// Do not repeatedly offer a rejected credential or keyword list. A
// temporary outage, a rate limit or an ordinary close can recover.
fn rejected(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<WsError>() {
        Some(WsError::Http(response)) => {
            matches!(response.status().as_u16(), 400 | 401 | 403 | 404)
        }
        _ => error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    // Configuring endpoints alone does not grant permission to stream
    // microphone audio. Enabling the switch is an explicit separate step.
    #[serde(default)]
    pub enabled: bool,
    pub url: String,
    pub turn_url: Option<String>,
    #[serde(deserialize_with = "keywords")]
    pub keywords: Vec<String>,
    pub api_key_env: Option<String>,
}

// A single phrase is the common case. Keep its spelling and the array
// sent to the server identical for both forms, including internal spaces.
fn keywords<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Words {
        Phrase(String),
        List(Vec<String>),
    }
    Ok(match Words::deserialize(d)? {
        Words::Phrase(s) => vec![s],
        Words::List(v) => v,
    })
}

// All microphone services carry private audio. Parse with the same URL
// rules used for transmission and bypass proxies for cleartext loopback.
pub fn endpoint(raw: &str, websocket: bool) -> Result<(reqwest::Url, bool)> {
    let url = reqwest::Url::parse(raw)?;
    let host = url.host_str().context("missing voice service host")?;
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let (plain, tls) = if websocket {
        ("ws", "wss")
    } else {
        ("http", "https")
    };
    ensure!(
        (url.scheme() == tls || local && url.scheme() == plain)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "use a secure or loopback voice endpoint"
    );
    Ok((url, local))
}

/// Both streaming microphone endpoints accept a single authenticated
/// connection. No proxy or redirection may forward its credential.
pub(crate) async fn socket(raw: &str, key: Option<&str>, max: usize) -> Result<Socket> {
    let (url, _) = endpoint(raw, true)?;
    let mut req = url.as_str().into_client_request()?;
    if let Some(key) = key {
        let mut value = http::HeaderValue::from_str(&format!("Bearer {key}"))?;
        value.set_sensitive(true);
        req.headers_mut().insert(http::header::AUTHORIZATION, value);
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max));
    let (socket, _) = connect_async_with_config(req, Some(config), true).await?;
    Ok(socket)
}

impl Service {
    // Compare every service attribute except the switch being edited. A
    // new transport field must also narrow consent without another change.
    pub(super) fn same_service(&self, expected: &Self) -> bool {
        let mut configured = self.clone();
        configured.enabled = expected.enabled;
        &configured == expected
    }

    pub fn validate(&self) -> Result<()> {
        let (wake, _) = endpoint(&self.url, true)?;
        let turn = self
            .turn_url
            .as_deref()
            .map(|s| endpoint(s, false))
            .transpose()?;
        if let Some(name) = &self.api_key_env {
            ensure!(
                !name.trim().is_empty()
                    && !name.contains(['=', '\0'])
                    && turn
                        .as_ref()
                        .is_none_or(|(url, _)| wake.host_str() == url.host_str()),
                "invalid shared voice credential"
            );
        }
        ensure!(
            (1..=16).contains(&self.keywords.len()),
            "supply 1 to 16 wake words"
        );
        // The detector treats case and repeated word separators as
        // insignificant. Keep the original spelling on the wire so the
        // response must still identify a word we actually supplied.
        let mut unique = std::collections::HashSet::new();
        for word in &self.keywords {
            ensure!(
                !word.is_empty()
                    && word == word.trim()
                    && word.chars().count() <= 64
                    && !word
                        .chars()
                        .any(|c| c.is_control() || c != ' ' && c.is_whitespace())
                    && unique.insert(
                        word.split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .to_lowercase()
                    ),
                "invalid or repeated wake word"
            );
        }
        Ok(())
    }

    fn credential(&self) -> Result<Option<String>> {
        self.api_key_env
            .as_ref()
            .map(|name| {
                let token = std::env::var(name).context("voice service key unavailable")?;
                ensure!(!token.trim().is_empty(), "empty voice service key");
                Ok(token)
            })
            .transpose()
    }

    async fn connect(&self, key: Option<&str>) -> Result<Socket> {
        let mut socket = socket(&self.url, key, 4096).await?;
        let words = serde_json::json!({"keywords":self.keywords});
        socket.send(Message::Text(words.to_string().into())).await?;
        Ok(socket)
    }

    /// A device or server can disappear while the window is closed. Retry
    /// only the standby connection. Each attempt has a fresh device stream,
    /// never a queue of old audio to replay when connectivity returns.
    async fn standby(
        &self,
        microphone: Option<String>,
        key: Option<&str>,
        notify: &impl Fn(Signal) -> Result<()>,
    ) -> Result<audio::Stream> {
        let mut delay = Duration::from_secs(1);
        loop {
            let start = tokio::time::Instant::now();
            let attempt = async {
                let socket = timeout(Duration::from_secs(10), self.connect(key)).await??;
                let mut stream = audio::Stream::start(microphone.clone())?;
                notify(Signal::Status(Status::Listening))?;
                self.detect(socket, &mut stream.packets, key).await?;
                anyhow::Ok(stream)
            }
            .await;
            match attempt {
                Ok(stream) => return Ok(stream),
                Err(error) if rejected(&error) => return Err(error),
                Err(_) => {}
            }
            notify(Signal::Status(Status::Retrying))?;
            if start.elapsed() >= Duration::from_secs(30) {
                delay = Duration::from_secs(1);
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }

    async fn listen(
        &self,
        microphone: Option<String>,
        notify: impl Fn(Signal) -> Result<()>,
    ) -> Result<Option<Vec<u8>>> {
        let key = self.credential()?.map(Zeroizing::new);
        let key = key.as_ref().map(|s| s.as_str());
        let mut stream = self.standby(microphone, key, &notify).await?;
        // Ask the UI to bind the utterance at the instant of the hit. A
        // request, question or editor can change while the socket stays open.
        // Closing the channel declines automatic capture, including when
        // the user must explicitly send the take from the manual editor.
        let (tx, rx) = oneshot::channel();
        if self.turn_url.is_none() {
            drop(stream);
            notify(Signal::Triggered(tx))?;
            return Ok(None);
        }
        notify(Signal::Triggered(tx))?;
        let Ok(Capture { stop, take }) = rx.await else {
            return Ok(None);
        };
        let Some(stop) = stop else {
            // A running request already owns the global stop gesture.
            return self.record(key, &mut stream.packets, take).await;
        };
        let token = cyberhand::desktop::StopToken::default();
        tokio::select! {
            biased;
            result = cyberhand::operator::Operator::listen(&stop, token.clone()) => {
                if token.check().is_err() {
                    return Ok(None);
                }
                result?;
                bail!("stop listener ended")
            }
            result = self.record(key, &mut stream.packets, take) => result,
        }
    }

    async fn detect(
        &self,
        initial: Socket,
        audio: &mut mpsc::Receiver<Packet>,
        key: Option<&str>,
    ) -> Result<()> {
        #[derive(Deserialize)]
        struct Hit {
            event: String,
            keyword: String,
        }
        let mut socket = Some(initial);
        let mut activity = activity::Activity::default();
        let mut sent = false;
        let mut idle = 0_usize;
        loop {
            tokio::select! {
                biased;
                item = async { socket.as_mut().unwrap().next().await }, if socket.is_some() => {
                    match item.context("wake connection ended")?? {
                        Message::Text(text) => {
                            let hit: Hit = serde_json::from_str(&text)?;
                            ensure!(sent && hit.event == "wake" && self.keywords.contains(&hit.keyword), "unexpected wake event");
                            return Ok(());
                        }
                        Message::Ping(_) | Message::Pong(_) => {}
                        Message::Close(Some(frame)) if frame.code == CloseCode::Policy => {
                            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
                        }
                        Message::Close(_) if idle > 0 => socket = None,
                        _ => bail!("unexpected wake response"),
                    }
                },
                chunk = packet(audio) => {
                    let ready = activity.push(chunk?);
                    if ready.len() == 0 {
                        idle = idle.saturating_add(1);
                        // Leave a short window for an in-flight detection.
                        // Park even a never-used connection before server
                        // idle timeouts start a cycle of reconnect attempts.
                        if idle >= if sent { 12 } else { 125 } {
                            socket = None;
                        }
                        continue;
                    }
                    if socket.is_none() || (sent && idle > 0) {
                        // Never splice separate bursts across a dropped
                        // gap. The microphone's bounded queue preserves
                        // the onset while this fresh handshake completes.
                        socket = Some(timeout(Duration::from_secs(2), self.connect(key)).await??);
                    }
                    let socket = socket.as_mut().unwrap();
                    timeout(Duration::from_secs(2), async {
                        for frame in ready {
                            socket.feed(pcm_message(frame)).await?;
                        }
                        socket.flush().await
                    }).await??;
                    idle = 0;
                    sent = true;
                }
            }
        }
    }

    async fn finished(
        &self,
        client: &reqwest::Client,
        key: Option<&str>,
        wav: Vec<u8>,
    ) -> Result<Verdict> {
        let mut request = client
            .post(
                self.turn_url
                    .as_deref()
                    .context("turn service unavailable")?,
            )
            .header("Content-Type", "audio/wav");
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let mut response = request.body(wav).send().await?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "turn service unavailable"
        );
        let mut body = Vec::new();
        while let Some(bytes) = response.chunk().await? {
            ensure!(body.len() + bytes.len() <= 256, "invalid turn response");
            body.extend_from_slice(&bytes);
        }
        Verdict::parse(&body)
    }

    async fn record(
        &self,
        key: Option<&str>,
        input: &mut mpsc::Receiver<Packet>,
        take: WakeTake,
    ) -> Result<Option<Vec<u8>>> {
        let mut turn = Turn::default();
        // Multiple pauses in one utterance share the same connection.
        // The client is dropped together with the recording and never
        // follows a redirect or repeats a failed audio upload.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()?;
        let mut pending = None;
        loop {
            // If speech resumes during inference, discard that decision
            // before accepting more audio. A response about an earlier
            // pause cannot cut off the rest of a sentence.
            tokio::select! {
                biased;
                chunk = packet(input) => {
                    let chunk = chunk?;
                    let step = turn.push(&chunk);
                    if step == Step::Discard || !take.append(&chunk) {
                        return Ok(None);
                    }
                    match step {
                        Step::Talking => pending = None,
                        Step::Check => {
                            let Some(wav) = take.wav(turn.end) else { return Ok(None) };
                            pending = Some(Box::pin(self.finished(&client, key, wav)));
                        }
                        Step::Quiet | Step::Discard => {}
                    }
                }
                done = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                    pending = None;
                    match done? {
                        Verdict::Wait => {}
                        Verdict::Ignore => return Ok(None),
                        Verdict::Accept => {
                            ensure!(!input.is_closed(), "microphone unavailable");
                            return Ok(take.accepted(turn.end));
                        }
                    }
                }
            }
        }
    }
}

pub(crate) type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

// Give the WebSocket writer ownership of the same zeroizing samples.
// On a big-endian host normalize them in place before exposing bytes.
pub(crate) fn pcm_message(mut packet: Packet) -> Message {
    struct Pcm(Packet);
    impl AsRef<[u8]> for Pcm {
        fn as_ref(&self) -> &[u8] {
            bytemuck::cast_slice(&self.0[..])
        }
    }
    for value in packet.iter_mut() {
        *value = value.to_le();
    }
    Message::Binary(tokio_tungstenite::tungstenite::Bytes::from_owner(Pcm(
        packet,
    )))
}

async fn packet(input: &mut mpsc::Receiver<Packet>) -> Result<Packet> {
    timeout(Duration::from_secs(4), input.recv())
        .await?
        .context("microphone disconnected")
}

// A plain endpoint detector answers only the pause question. A richer
// service can explicitly decline a completed utterance (background
// conversation, playback or noise). A partial utterance never grants
// permission to submit, even when its addressee is already known.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Wait,
    Ignore,
    Accept,
}

impl Verdict {
    fn parse(body: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Reply {
            End(bool),
            Directed {
                finished: bool,
                directed_to_agent: bool,
            },
        }
        Ok(match serde_json::from_slice(body)? {
            Reply::End(false)
            | Reply::Directed {
                finished: false, ..
            } => Self::Wait,
            Reply::Directed {
                directed_to_agent: false,
                ..
            } => Self::Ignore,
            Reply::End(true)
            | Reply::Directed {
                directed_to_agent: true,
                ..
            } => Self::Accept,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Talking,
    Quiet,
    Check,
    Discard,
}

/// Energy only schedules an API request after a pause. It cannot decide
/// that speech is complete. Every new phrase re-arms the next pause and
/// retains the previous words, including hesitation and intervening gaps.
#[derive(Default)]
struct Turn {
    samples: usize,
    voiced: usize,
    silence: usize,
    end: usize,
}

impl Turn {
    fn push(&mut self, packet: &[i16; PACKET]) -> Step {
        if self.samples + PACKET > TURN_LIMIT {
            return Step::Discard;
        }
        let energy: i64 = packet.iter().map(|&s| i64::from(s).pow(2)).sum();
        self.samples += PACKET;
        if energy >= PACKET as i64 * 160 * 160 {
            self.voiced += 1;
            self.silence = 0;
            Step::Talking
        } else {
            self.silence += 1;
            if self.silence == 10 && self.voiced >= 3 {
                // Freeze the take at the pause. Network latency is never
                // part of the user's speech, even for a slow detector.
                self.end = self.samples;
                Step::Check
            } else if self.silence >= 200 {
                Step::Discard
            } else {
                Step::Quiet
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    // While idle there is no run ID. Its generation still changes across
    // a request that starts and finishes before a pending decision arrives.
    Instruction(u64),
    Guidance(u64),
    Card(WindowId),
}

pub struct Capture {
    stop: Option<cyberhand_config::Stop>,
    take: WakeTake,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Listening,
    Retrying,
}

pub enum Signal {
    Status(Status),
    Triggered(oneshot::Sender<Capture>),
    End(Result<Option<Zeroizing<Vec<u8>>>>),
}

pub struct Listener {
    id: u64,
    target: Option<Target>,
    cancel: Option<oneshot::Sender<()>>,
    status: Status,
}

impl Listener {
    pub(super) fn taking_input(&self) -> bool {
        self.target.is_some()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

impl App {
    pub fn set_voice_wake(&mut self, enabled: bool) {
        if let Some(service) = &mut self.controls.app.voice_wake {
            service.enabled = enabled;
            self.clear_listener();
            self.voice_failed = false;
            self.sync_tray();
        }
    }

    /// The status command is also available on desktops with no tray host.
    pub fn voice_status(&self) -> Option<&'static str> {
        let c = &self.controls;
        if self.voice_failed {
            return Some(c.tr("语音唤醒已暂停", "Voice wake paused"));
        }
        let job = self.listener.as_ref()?;
        if job.target.is_some() {
            return Some(c.tr("正在听取语音", "Listening for speech"));
        }
        Some(match job.status {
            Status::Connecting => c.tr("正在连接唤醒服务", "Connecting to wake service"),
            Status::Listening => c.tr("正在监听唤醒词", "Listening for wake word"),
            Status::Retrying => c.tr("正在重连唤醒服务", "Reconnecting to wake service"),
        })
    }

    /// Opt-in alone does not mean the detector can currently hear audio.
    /// Report the live connection independently from the saved preference.
    /// A manual take temporarily owns the microphone, even while enabled.
    pub(super) fn wake_state(&self) -> &'static str {
        if self.voice_failed {
            return "failed";
        }
        if !self.wake_enabled() {
            return "off";
        }
        let Some(job) = &self.listener else {
            return "suspended";
        };
        if job.target.is_some() {
            return "capturing";
        }
        match job.status {
            Status::Connecting => "connecting",
            Status::Listening => "listening",
            Status::Retrying => "retrying",
        }
    }

    /// The microphone belongs to the resident app. Keep a single standby
    /// stream across window and task changes, but never send a recording
    /// made in a manual editor to the wake service as well.
    pub fn wake_enabled(&self) -> bool {
        self.controls.valid()
            && self
                .controls
                .app
                .voice_wake
                .as_ref()
                .is_some_and(|s| s.enabled)
    }

    fn monitor_microphone(&self) -> bool {
        self.wake_enabled()
            && self.user_voice.is_none()
            && self.engine.duplex().is_none()
            && !self.replaying()
            && !self.voice_failed
            && (self.input().recording() != audio::State::Listening || self.editor_automatic())
            && !self
                .delivery
                .as_ref()
                .is_some_and(|view| view.has_take() && !view.automatic())
    }

    fn editor_automatic(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|view| view.recorder.automatic())
    }

    // A recording can move to manual control before its HTTP decision
    // reaches the event queue. Only the surface still displaying this
    // automatic take may submit it or have its recording state cleared.
    fn still_listening(&self, target: Target) -> bool {
        self.listen_target() == Some(target)
            && match target {
                Target::Instruction(_) | Target::Guidance(_) => self.editor_automatic(),
                Target::Card(id) => self
                    .delivery
                    .as_ref()
                    .is_some_and(|view| view.id() == Some(id) && view.automatic()),
            }
    }

    pub fn clear_listener(&mut self) {
        self.listener = None;
        if let Some(view) = &mut self.preview
            && view.recorder.automatic()
        {
            view.input.cancel_voice();
            view.refresh_state();
        }
        if let Some(view) = &mut self.delivery {
            view.end_automatic();
        }
    }

    /// Opening the editor by hand cancels an automatic take. It must not
    /// restart a detector that might be midway through recognizing a word.
    pub fn cancel_spoken_turn(&mut self) {
        if self
            .listener
            .as_ref()
            .is_some_and(|job| job.target.is_some())
        {
            self.clear_listener();
            self.sync_tray();
        }
    }

    /// Bind a hit to the current destination, then check the same identity
    /// until delivery. A late answer must never become a new instruction,
    /// and an agent's own narration must not authorize another submission.
    fn listen_target(&self) -> Option<Target> {
        if !self.monitor_microphone()
            || self.input().device_state() == audio::State::Paused
            || self.input().hovering_files
            || self.input().overflow
            || !self.input().pending.is_empty()
            || self.pasting.is_some()
            || self.insertion_pending()
            || self.snip.is_some()
            || self.engine.preparing
            || self.engine.dictation.is_some()
        {
            return None;
        }
        if let Some(run) = &self.engine.run {
            if run.stopping || !run.admitted {
                return None;
            }
            if self.engine.playback.is_some() {
                return None;
            }
            if let Some(view) = self.delivery.as_ref().filter(|view| view.waiting()) {
                return view.id().filter(|_| view.accepts_voice()).map(Target::Card);
            }
            return self.can_dictate_here().then_some(Target::Guidance(run.id));
        }
        self.can_dictate_here()
            .then_some(Target::Instruction(self.engine.sequence))
    }

    // A separate question has its own editor. Only dictation into the
    // main line competes with a local slash command in progress.
    fn can_dictate_here(&self) -> bool {
        self.controls.voice() != Voice::Dictation || !self.input().editing_command()
    }

    pub fn sync_listener(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if let Some(target) = self.listener.as_ref().and_then(|job| job.target) {
            if self.still_listening(target) {
                return Ok(());
            }
            self.cancel_spoken_turn();
        }
        if !self.monitor_microphone() {
            if self.listener.take().is_some() {
                self.sync_tray();
            }
            return Ok(());
        }
        if self.listener.is_some() {
            return Ok(());
        }
        let service = self.controls.app.voice_wake.as_ref().unwrap().clone();
        let microphone = self.controls.app.microphone.clone();
        let proxy = self.engine.proxy.clone().context("missing event loop")?;
        self.engine.sequence += 1;
        let id = self.engine.sequence;
        let (cancel, rx) = oneshot::channel();
        let worker = std::thread::Builder::new()
            .name("voice-wake".into())
            .spawn(move || {
                let notify = |signal| {
                    proxy
                        .send_event(Event::Voice(id, signal))
                        .map_err(|_| anyhow::anyhow!("desktop closed"))
                };
                let result = runtime().and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            biased;
                            _ = rx => Ok(None),
                            result = service.listen(microphone, notify) => result,
                        }
                    })
                });
                let signal = Signal::End(result.map(|v| v.map(Zeroizing::new)));
                let _ = proxy.send_event(Event::Voice(id, signal));
            });
        if worker.is_err() {
            return self.listener_failed(events);
        }
        self.listener = Some(Listener {
            id,
            target: None,
            cancel: Some(cancel),
            status: Status::Connecting,
        });
        self.sync_tray();
        Ok(())
    }

    fn listener_failed(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.voice_failed = true;
        self.voice_problem(events)
    }

    /// A failed take is never replayed. Keep the same question eligible
    /// for a fresh wake unless the user actually takes over the reply.
    fn voice_problem(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.sync_tray();
        self.reveal_spoken_question(events)?;
        if let Some(view) = &mut self.delivery
            && view.waiting()
        {
            view.wake_problem(self.voice_failed);
            return Ok(());
        }
        // Start the notice timer after the first window and its graphics
        // device exist. Cold initialization can outlast the notice itself.
        self.show(events)?;
        if let Some(view) = &mut self.preview {
            if self.voice_failed {
                view.notice(
                    "语音唤醒已暂停，请检查配置后用 /reload 重试",
                    "Voice wake paused. Check settings, then /reload",
                );
            } else {
                view.notice("未能完成录音，请重试", "Recording failed. Please try again");
            }
        }
        Ok(())
    }

    pub fn voice_event(&mut self, events: &ActiveEventLoop, id: u64, signal: Signal) -> Result<()> {
        let Some(job) = self.listener.as_ref().filter(|job| job.id == id) else {
            return Ok(());
        };
        match signal {
            Signal::Status(status) => self.listener.as_mut().unwrap().status = status,
            Signal::Triggered(accept) => {
                // A spoken question has a reply channel but no window
                // until now. Bind the take to the resulting card, never
                // to generic guidance if presenting that question fails.
                if self
                    .engine
                    .playback
                    .as_ref()
                    .is_some_and(|p| p.finished && p.question.is_some())
                {
                    self.reveal_spoken_question(events)?;
                    if !self.delivery.as_ref().is_some_and(|v| v.waiting()) {
                        return Ok(());
                    }
                }
                let Some(target) = self.listen_target() else {
                    return Ok(());
                };
                let automatic = self
                    .controls
                    .app
                    .voice_wake
                    .as_ref()
                    .is_some_and(|s| s.turn_url.is_some())
                    && !self.controls.selected.is_empty()
                    && self.controls.voice() != Voice::Unavailable;
                let take = if automatic {
                    // Start draining the existing stream before allocating
                    // a cold GPU surface. The first word and the displayed
                    // waveform must come from the very same recording.
                    let take = WakeTake::new();
                    let stop = matches!(target, Target::Instruction(_))
                        .then(|| self.controls.stop.clone());
                    if accept
                        .send(Capture {
                            stop,
                            take: take.clone(),
                        })
                        .is_err()
                    {
                        self.listener = None;
                        return self.voice_problem(events);
                    }
                    Some(take)
                } else {
                    self.listener = None;
                    drop(accept);
                    None
                };
                self.menu = None;
                match target {
                    Target::Instruction(_) | Target::Guidance(_) => {
                        self.reveal(events, crate::Activation::Keyword(take))?;
                    }
                    Target::Card(_) => {
                        self.focus_delivery(events)?;
                        let view = self.delivery.as_mut().unwrap();
                        if let Some(take) = take {
                            view.start_automatic(&self.controls, take);
                        } else if self.controls.voice() != Voice::Unavailable {
                            view.start_recording(&self.controls, true);
                        }
                    }
                }
                if let Some(listener) = &mut self.listener {
                    listener.target = Some(target);
                }
            }
            Signal::End(result) => {
                let target = job.target;
                let stale = target.is_some_and(|t| !self.still_listening(t));
                if !stale
                    && matches!(&result, Ok(Some(_)))
                    && let Some(target) = target
                {
                    self.retain_accepted_turn(target);
                }
                self.clear_listener();
                if stale {
                    self.sync_tray();
                    return Ok(());
                }
                match (target, result) {
                    (Some(target), Ok(Some(mut wav))) => {
                        if let Err(error) =
                            self.deliver_voice(events, target, std::mem::take(&mut *wav))
                        {
                            self.request_problem(error);
                        }
                    }
                    (None, Err(_)) => return self.listener_failed(events),
                    (Some(_), Err(_)) => return self.voice_problem(events),
                    _ => {}
                }
            }
        }
        self.sync_tray();
        Ok(())
    }

    // Transfer only an accepted take to the regular paused recorder.
    // A rejected turn, stale target, timeout or explicit cancellation
    // still goes directly through clear_listener and retains no samples.
    fn retain_accepted_turn(&mut self, target: Target) {
        match target {
            Target::Instruction(_) | Target::Guidance(_) => {
                if let Some(editor) = &mut self.preview {
                    // The turn service trims silence recorded during its
                    // decision. Restore its actual duration, even if the
                    // last painted timer tick still includes that silence.
                    editor
                        .input
                        .set_voice_seconds(editor.recorder.snapshot().seconds);
                    editor.input.pause_recording();
                    editor.refresh_state();
                }
            }
            Target::Card(_) => {
                if let Some(card) = &mut self.delivery {
                    card.manual_reply();
                    card.pause_reply();
                }
            }
        }
    }

    // New instructions release their microphone only on admission.
    // For a correction the queue already owns its recorder, so this
    // retires the waveform while leaving the parked editor untouched.
    pub(super) fn finish_keyword_take(&mut self) {
        self.input_mut().discard_recording();
        if let Some(view) = &mut self.preview {
            view.refresh_state();
        } else if let Some(resources) = &mut self.resources {
            resources.recorder.discard();
        }
    }

    fn deliver_voice(
        &mut self,
        events: &ActiveEventLoop,
        target: Target,
        wav: Vec<u8>,
    ) -> Result<()> {
        let recording = |bytes| {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(bytes);
            rx
        };
        if self.controls.voice() == Voice::Dictation {
            // A transcript is an edit. The same voice gesture may insert
            // text into a reply or the main draft but can never send it.
            self.wake_editor(events, false)?;
            let id = self
                .engine
                .transcribe(&self.controls, recording(wav), None)?;
            if matches!(target, Target::Instruction(_) | Target::Guidance(_)) {
                if let Some(view) = &mut self.preview {
                    view.notice("正在转写…", "Transcribing…");
                }
            } else if let Some(view) = &mut self.delivery {
                view.dictating(id);
            }
            return Ok(());
        }
        let spoken = audio::Spoken::recorded(recording(wav), self.controls.live_audio().as_ref());
        match target {
            Target::Instruction(_) | Target::Guidance(_) => {
                // The speech is independent of any open or parked draft.
                // An admitted request takes it as guidance, never as a
                // second competing worker in the pinned conversation.
                let draft = Draft {
                    parts: vec![],
                    recording: Some(spoken),
                };
                if matches!(target, Target::Guidance(_)) {
                    self.stage_keyword_guidance(draft)?;
                } else {
                    self.engine
                        .submit(&self.controls, draft, crate::runtime::Submission::Start)?;
                    self.engine.preserve_draft = true;
                }
            }
            Target::Card(_) => {
                let answer = spoken.answer()?;
                if let Some(mut view) = self.delivery.take() {
                    view.answer_voice(answer);
                }
            }
        }
        self.sync_tray();
        Ok(())
    }
}

#[cfg(all(test, windows))]
pub(super) fn check_keyword_admission(app: &mut App, events: &ActiveEventLoop) -> Result<()> {
    // Inject the detector's deterministic completion into the real native
    // event path. The missing worker proxy rejects submission before any
    // network access, exposing what remains for the user's next gesture.
    assert!(app.engine.proxy.is_none());
    let saved = app.controls.app.voice_wake.replace(Service {
        enabled: true,
        url: "ws://127.0.0.1:9/wake".into(),
        turn_url: Some("http://127.0.0.1:9/turn".into()),
        api_key_env: None,
        keywords: vec!["Example".into()],
    });
    for accepted in [false, true] {
        let take = WakeTake::new();
        assert!(take.append(&[31; PACKET]));
        let wav = take.accepted(PACKET).unwrap();
        app.reveal(events, crate::Activation::Keyword(Some(take)))?;
        let target = app.listen_target().expect("eligible instruction");
        assert!(matches!(target, Target::Instruction(_)));
        app.listener = Some(Listener {
            id: 9,
            target: Some(target),
            cancel: None,
            status: Status::Listening,
        });
        app.voice_event(
            events,
            9,
            Signal::End(Ok(accepted.then(|| Zeroizing::new(wav.clone())))),
        )?;
        let view = app.preview.as_mut().unwrap();
        assert_eq!(view.recorder.snapshot().ready, accepted);
        assert!(!view.recorder.automatic());
        if accepted {
            assert_eq!(view.input.device_state(), audio::State::Paused);
            assert_eq!(view.recorder.export()?.blocking_recv()?, wav);
            // Now exercise the successful receipt after the user parks
            // this exact take. Hiding must cancel only the next recording,
            // never leave the delivered utterance available to send twice.
            let auto = app.controls.app.auto_record_next_turn;
            app.controls.app.auto_record_next_turn = true;
            app.engine.submitted_medium(true);
            app.engine.preserve_draft = true;
            app.engine.preparing = true;
            app.execute(events, crate::Command::Key(crate::Shortcut::HideAll))?;
            assert!(app.preview.is_none());
            assert_eq!(app.input().device_state(), audio::State::Paused);
            app.admitted(events)?;
            assert!(!app.input().next_take_pending());
            assert!(!app.resources.as_ref().unwrap().recorder.snapshot().ready);
            app.input_mut().task = crate::input::Task::Idle;
            app.controls.app.auto_record_next_turn = auto;
            app.engine.preserve_draft = false;
            app.show(events)?;
        }
        assert_eq!(app.input().device_state(), audio::State::Off);
    }
    app.controls.app.voice_wake = saved;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn example() -> Service {
        Service {
            enabled: true,
            url: "ws://127.0.0.1:9/v1/wake".to_owned(),
            turn_url: Some("http://127.0.0.1:9/v1/turn".to_owned()),
            api_key_env: None,
            keywords: vec!["Example".to_owned()],
        }
    }

    #[test]
    fn single_wake_phrase_and_directed_turn_results() -> Result<()> {
        let service: Service =
            serde_json::from_str(r#"{"url":"ws://localhost/wake","keywords":"Cyber Hand"}"#)?;
        service.validate()?;
        assert_eq!(service.keywords, ["Cyber Hand"]);
        assert!(!service.enabled);
        assert_eq!(
            Verdict::parse(br#"{"finished":false,"directed_to_agent":true}"#)?,
            Verdict::Wait
        );
        assert_eq!(
            Verdict::parse(br#"{"finished":true,"directed_to_agent":true}"#)?,
            Verdict::Accept
        );
        assert_eq!(
            Verdict::parse(br#"{"finished":true,"directed_to_agent":false}"#)?,
            Verdict::Ignore
        );
        assert!(Verdict::parse(br#"{"finished":true}"#).is_err());
        Ok(())
    }

    #[test]
    fn requires_client_words_and_secure_or_local_endpoints() {
        let mut service = example();
        assert!(service.validate().is_ok());
        for words in [
            vec![],
            vec!["  "],
            vec![" Hello "],
            vec!["A", " A "],
            vec!["Hey Computer", "HEY  computer"],
            vec!["A\nB"],
            vec!["A\u{a0}B"],
            vec!["a"; 17],
        ] {
            service.keywords = words.into_iter().map(str::to_owned).collect();
            assert!(service.validate().is_err());
        }
        service = example();
        for url in [
            "ws://remote.example/wake",
            "wss://user@remote.example/api",
            "http://localhost/wake",
        ] {
            service.url = url.to_owned();
            assert!(service.validate().is_err());
        }
        service.url = "wss://voice.example/wake".into();
        service.api_key_env = Some("VOICE_KEY".into());
        assert!(service.validate().is_err());
        service.turn_url = Some("https://voice.example/turn".into());
        assert!(service.validate().is_ok());
        service.turn_url = None;
        assert!(service.validate().is_ok());
    }

    #[test]
    fn standby_is_opt_in_and_does_not_replace_a_manual_take() -> Result<()> {
        use crate::Activation;
        use audio::State;
        let mut app = App::default();
        assert!(!app.monitor_microphone());
        let service: Service = serde_json::from_str(
            r#"{
            "url":"ws://127.0.0.1:8765/v1/wake", "keywords":["你好赛博"]
        }"#,
        )?;
        service.validate()?;
        assert!(service.turn_url.is_none());
        app.controls.app.voice_wake = Some(service);
        assert!(!app.monitor_microphone());
        app.set_voice_wake(true);
        assert!(app.monitor_microphone());
        let first = app.listen_target();
        app.engine.sequence += 1;
        assert!(first.is_some() && first != app.listen_target());
        assert!(!Activation::Keyword(None).begin(&mut app.parked));
        app.parked.set_voice(Voice::Native);
        assert!(!Activation::Shortcut.begin(&mut app.parked));
        assert!(Activation::Keyword(None).begin(&mut app.parked));
        assert_eq!(app.parked.recording(), State::Listening);
        assert!(!app.monitor_microphone());
        app.parked.pause_recording();
        assert!(app.monitor_microphone());
        assert!(app.listen_target().is_none());
        assert!(!Activation::Keyword(None).begin(&mut app.parked));
        assert_eq!(app.parked.recording(), State::Paused);
        assert!(app.parked.toggle_voice());
        assert!(app.monitor_microphone());
        assert!(app.listen_target().is_none());
        assert_eq!(app.parked.device_state(), State::Paused);
        app.parked.set_voice(Voice::Dictation);
        assert!(Activation::Keyword(None).begin(&mut app.parked));
        assert_eq!(app.parked.recording(), State::Listening);
        app.parked.cancel_voice();
        assert!(app.monitor_microphone());
        app.set_voice_wake(false);
        assert!(!app.monitor_microphone());
        app.set_voice_wake(true);
        app.controls.failed = true;
        assert!(!app.monitor_microphone());
        Ok(())
    }

    #[test]
    fn manual_focus_cancels_only_an_accepted_utterance() {
        let mut app = App::default();
        let (tx, mut cancelled) = oneshot::channel();
        app.listener = Some(Listener {
            id: 1,
            target: None,
            cancel: Some(tx),
            status: Status::Listening,
        });
        app.cancel_spoken_turn();
        assert!(matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        app.listener.as_mut().unwrap().target = Some(Target::Guidance(8));
        app.cancel_spoken_turn();
        assert!(app.listener.is_none());
        assert_eq!(cancelled.try_recv(), Ok(()));
    }

    // Neither handshake is successful. This exercises the actual reconnect
    // loop and authentication headers without opening any audio device.
    #[tokio::test]
    async fn retry_a_temporary_outage_but_stop_on_denied_credentials() -> Result<()> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut service = example();
        service.url = format!("ws://{}/wake", server.local_addr()?);
        let peer = async {
            for status in ["503 Unavailable", "401 Unauthorized"] {
                let (mut stream, _) = server.accept().await?;
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    header.push(stream.read_u8().await?);
                }
                let header = String::from_utf8(header)?.to_ascii_lowercase();
                assert!(header.starts_with("get /wake "));
                assert!(header.contains("authorization: bearer test-voice\r\n"));
                let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
                stream.write_all(reply.as_bytes()).await?;
            }
            anyhow::Ok(())
        };
        let retries = std::cell::Cell::new(0);
        let notify = |signal| {
            assert!(matches!(signal, Signal::Status(Status::Retrying)));
            retries.set(retries.get() + 1);
            Ok(())
        };
        let (result, checked) = timeout(Duration::from_secs(5), async {
            tokio::join!(service.standby(None, Some("test-voice"), &notify), peer)
        })
        .await?;
        checked?;
        assert!(result.as_ref().is_err_and(rejected));
        assert_eq!(retries.get(), 1);
        Ok(())
    }

    #[test]
    fn silence_and_clicks_never_authorize_a_request() {
        let mut turn = Turn::default();
        let quiet = [0; PACKET];
        let speech = [2000; PACKET];
        assert_eq!(turn.push(&speech), Step::Talking);
        for _ in 0..199 {
            assert_eq!(turn.push(&quiet), Step::Quiet);
        }
        assert_eq!(turn.push(&quiet), Step::Discard);
        for _ in 0..4 {
            assert_eq!(turn.push(&speech), Step::Talking);
        }
        for _ in 0..9 {
            assert_eq!(turn.push(&quiet), Step::Quiet);
        }
        assert_eq!(turn.push(&quiet), Step::Check);
        assert_eq!(turn.push(&quiet), Step::Quiet);
        for _ in 0..750 - 216 {
            assert_eq!(turn.push(&speech), Step::Talking);
        }
        assert_eq!(turn.push(&speech), Step::Discard);
    }

    #[tokio::test]
    async fn wake_opens_with_keywords_and_matches_only_configured_events() -> Result<()> {
        use tokio_tungstenite::accept_async;
        for word in ["Example", "other"] {
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let mut service = example();
            service.url = format!("ws://{}/wake", server.local_addr()?);
            let peer = tokio::spawn(async move {
                let mut socket = accept_async(server.accept().await?.0).await?;
                let first = socket.next().await.unwrap()?.into_text()?;
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&first)?,
                    serde_json::json!({"keywords":["Example"]})
                );
                let packet = socket.next().await.unwrap()?.into_data();
                assert_eq!(packet.len(), 2 * PACKET);
                assert_eq!(&packet[..4], &[2, 1, 2, 1]);
                let hit = serde_json::json!({"event":"wake", "keyword":word});
                socket.send(Message::Text(hit.to_string().into())).await?;
                anyhow::Ok(())
            });
            let (tx, mut rx) = mpsc::channel(3);
            tx.send(Zeroizing::new([258; PACKET])).await?;
            let speech = Zeroizing::new(std::array::from_fn(
                |i| if i % 32 < 16 { 200 } else { -200 },
            ));
            tx.send(speech.clone()).await?;
            tx.send(speech).await?;
            let socket = service.connect(None).await?;
            assert_eq!(
                service.detect(socket, &mut rx, None).await.is_ok(),
                word == "Example"
            );
            peer.await??;
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an explicit synthetic PCM fixture and loopback keyword API"]
    async fn replay_wake_after_idle() -> Result<()> {
        // A deterministic alternative to opening a user's microphone.
        // The fixture is raw mono S16LE at 16 kHz. Fast-forward only the
        // idle part so the decoder sees the real cadence of the phrase.
        if std::env::var_os("CYBERHAND_TEST_WAKE_URL").is_none() {
            eprintln!("Skipped keyword API replay. Set CYBERHAND_TEST_WAKE_URL to opt in.");
            return Ok(());
        }
        let mut service = example();
        service.url = std::env::var("CYBERHAND_TEST_WAKE_URL")?;
        ensure!(
            endpoint(&service.url, true)?.1,
            "requires a loopback service"
        );
        service.keywords = vec![std::env::var("CYBERHAND_TEST_WAKE_WORD")?];
        service.validate()?;
        let pcm = std::fs::read(std::env::var("CYBERHAND_TEST_WAKE_PCM")?)?;
        ensure!(
            pcm.len() <= 320_000 && pcm.len().is_multiple_of(2),
            "invalid test PCM"
        );
        let mut samples = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| i16::from_le_bytes(*v));
        let (tx, mut rx) = mpsc::channel(8);
        let initial = service.connect(None).await?;
        let feed = async {
            for _ in 0..1500 {
                tx.send(Zeroizing::new([0; PACKET])).await.unwrap();
            }
            let mut timer = tokio::time::interval(Duration::from_millis(40));
            for _ in 0..pcm.len().div_ceil(PACKET * 2) + 50 {
                timer.tick().await;
                let frame = std::array::from_fn(|_| samples.next().unwrap_or(0));
                tx.send(Zeroizing::new(frame)).await.unwrap();
            }
        };
        tokio::select! {
            result = service.detect(initial, &mut rx, None) => result,
            () = feed => bail!("no match after the first phrase"),
        }
    }

    #[tokio::test]
    async fn long_idle_parks_transport_and_never_joins_distant_sounds() -> Result<()> {
        use tokio_tungstenite::accept_async;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut service = example();
        service.url = format!("ws://{}/wake", server.local_addr()?);
        let (tx, mut rx) = mpsc::channel(16);
        let peer = async {
            // Feed 60 s of microphone samples with no wall-clock sleep.
            // Only the initial credential check and two phrases should
            // create connections. Neither idle interval sends more PCM.
            let mut connections = Vec::new();
            for peak in [0_i16, 200, 500] {
                let mut socket = accept_async(server.accept().await?.0).await?;
                assert!(socket.next().await.unwrap()?.is_text());
                let mut packets = 0;
                while let Some(Ok(Message::Binary(frame))) = socket.next().await {
                    let high = frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|s| i16::from_le_bytes(*s))
                        .max()
                        .unwrap();
                    assert!(
                        high == 0 || high == peak,
                        "audio leaked from a previous phrase"
                    );
                    packets += 1;
                    if peak == 500 && high == peak {
                        socket
                            .send(Message::Text(
                                r#"{"event":"wake","keyword":"Example"}"#.into(),
                            ))
                            .await?;
                        break;
                    }
                }
                connections.push(packets);
            }
            assert_eq!(connections, [0, 34, 9]);
            anyhow::Ok(())
        };
        let feed = async {
            for peak in [200, 500] {
                for _ in 0..750 {
                    tx.send(Zeroizing::new([0; PACKET])).await.unwrap();
                }
                for _ in 0..6 {
                    let frame = std::array::from_fn(|i| if i % 32 < 16 { peak } else { -peak });
                    tx.send(Zeroizing::new(frame)).await.unwrap();
                }
            }
        };
        let run = async {
            let initial = service.connect(None).await?;
            service.detect(initial, &mut rx, None).await
        };
        let ((), result, checked) = timeout(Duration::from_secs(6), async {
            tokio::join!(feed, run, peer)
        })
        .await?;
        checked?;
        result
    }

    async fn next_wav(stream: &mut tokio::net::TcpStream) -> Result<usize> {
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(stream.read_u8().await?);
        }
        let header = String::from_utf8(header)?.to_ascii_lowercase();
        assert!(header.starts_with("post /turn "));
        assert!(header.contains("content-type: audio/wav"));
        let size: usize = header
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse()?;
        let mut wav = vec![0; size];
        stream.read_exact(&mut wav).await?;
        assert_eq!(&wav[..4], b"RIFF");
        Ok(size)
    }

    #[tokio::test]
    async fn thinking_and_speech_during_a_pending_decision_preserve_the_turn() -> Result<()> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut service = example();
        service.turn_url = Some(format!("http://{}/turn", server.local_addr()?));
        let (tx, mut rx) = mpsc::channel(20);
        let phrase = || async {
            for i in 0..14 {
                let value = if i < 4 { 1024 } else { 0 };
                tx.send(Zeroizing::new([value; PACKET])).await.unwrap();
            }
        };
        let accept = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntrue";
        let peer = async {
            phrase().await;
            let (mut first, _) = server.accept().await?;
            let length = next_wav(&mut first).await?;
            first
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfalse")
                .await?;
            tokio::time::sleep(Duration::from_millis(30)).await;
            phrase().await;
            // A negative decision keeps the first connection reusable.
            let size = next_wav(&mut first).await?;
            assert!(size > length);
            phrase().await;
            // Speech interrupted the pending request. The client must
            // discard its response, even if the server did finish it.
            let _ = first.write_all(accept).await;
            drop(first);
            let (mut third, _) = server.accept().await?;
            let total = next_wav(&mut third).await?;
            assert!(total > size);
            third.write_all(accept).await?;
            anyhow::Ok(total)
        };
        let (result, total) = timeout(Duration::from_secs(5), async {
            tokio::join!(service.record(None, &mut rx, WakeTake::new()), peer)
        })
        .await?;
        assert_eq!(result?.unwrap().len(), total?);
        Ok(())
    }
}
