//! Optional hands-free input. The resident app owns the detector, independently
//! of any editor window or agent job. Only a matched keyword can start a take.
//! Without a turn service the user finishes the recording in the editor.
use crate::{
    App,
    audio::{self, PACKET, Packet, RATE},
    input::Voice,
    palette::Panel,
    runtime::{Draft, runtime},
    tray::Event,
};
use anyhow::{Context, Result, bail, ensure};
use cyberhand::agent::interaction::Answer;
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
    pub keywords: Vec<String>,
    pub api_key_env: Option<String>,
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

impl Service {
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
        let (url, _) = endpoint(&self.url, true)?;
        let mut req = url.as_str().into_client_request()?;
        if let Some(key) = key {
            let mut value = http::HeaderValue::from_str(&format!("Bearer {key}"))?;
            value.set_sensitive(true);
            req.headers_mut().insert(http::header::AUTHORIZATION, value);
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(4096))
            .max_frame_size(Some(4096));
        let (mut socket, _) = connect_async_with_config(req, Some(config), true).await?;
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
                self.detect(socket, &mut stream.packets).await?;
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
        let Ok(stop) = rx.await else { return Ok(None) };
        let Some(stop) = stop else {
            // A running request already owns the global stop gesture.
            return self.record(key, &mut stream.packets).await;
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
            result = self.record(key, &mut stream.packets) => result,
        }
    }

    async fn detect(&self, mut socket: Socket, audio: &mut mpsc::Receiver<Packet>) -> Result<()> {
        #[derive(Deserialize)]
        struct Hit {
            event: String,
            keyword: String,
        }
        loop {
            tokio::select! {
                item = socket.next() => match item.context("wake connection ended")?? {
                    Message::Text(text) => {
                        let hit: Hit = serde_json::from_str(&text)?;
                        ensure!(hit.event == "wake" && self.keywords.contains(&hit.keyword), "unexpected wake event");
                        return Ok(());
                    }
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Close(Some(frame)) if frame.code == CloseCode::Policy => {
                        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into());
                    }
                    _ => bail!("unexpected wake response"),
                },
                chunk = packet(audio) => {
                    let pcm = chunk?;
                    #[cfg(target_endian = "little")]
                    let raw = bytemuck::cast_slice::<i16, u8>(&pcm[..]).to_vec();
                    #[cfg(target_endian = "big")]
                    let raw = pcm.iter().copied().flat_map(i16::to_le_bytes).collect::<Vec<_>>();
                    timeout(Duration::from_secs(2), socket.send(Message::Binary(raw.into()))).await??;
                }
            }
        }
    }

    async fn finished(&self, key: Option<&str>, wav: Vec<u8>) -> Result<bool> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()?;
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
            ensure!(body.len() + bytes.len() <= 32, "invalid turn response");
            body.extend_from_slice(&bytes);
        }
        Ok(serde_json::from_slice::<bool>(&body)?)
    }

    async fn record(
        &self,
        key: Option<&str>,
        input: &mut mpsc::Receiver<Packet>,
    ) -> Result<Option<Vec<u8>>> {
        let mut turn = Turn::default();
        let mut pending = None;
        loop {
            // If speech resumes during inference, discard that decision
            // before accepting more audio. A response about an earlier
            // pause cannot cut off the rest of a sentence.
            tokio::select! {
                biased;
                chunk = packet(input) => {
                    let chunk = chunk?;
                    match turn.push(&chunk) {
                        Step::Talking => pending = None,
                        Step::Check => {
                            pending = Some(Box::pin(self.finished(key, audio::wav(&turn.samples))));
                        }
                        Step::Discard => return Ok(None),
                        Step::Quiet => {}
                    }
                }
                done = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                    pending = None;
                    if done? {
                        ensure!(!input.is_closed(), "microphone unavailable");
                        return Ok(Some(audio::wav(&turn.samples[..turn.end])));
                    }
                }
            }
        }
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn packet(input: &mut mpsc::Receiver<Packet>) -> Result<Packet> {
    timeout(Duration::from_secs(4), input.recv())
        .await?
        .context("microphone disconnected")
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
    samples: Zeroizing<Vec<i16>>,
    voiced: usize,
    silence: usize,
    end: usize,
}

impl Turn {
    fn push(&mut self, packet: &[i16; PACKET]) -> Step {
        if self.samples.len() + PACKET > RATE * 30 {
            return Step::Discard;
        }
        if self.samples.is_empty() {
            self.samples.reserve_exact(RATE * 30);
        }
        let energy: i64 = packet.iter().map(|&s| i64::from(s).pow(2)).sum();
        self.samples.extend_from_slice(packet);
        if energy >= PACKET as i64 * 160 * 160 {
            self.voiced += 1;
            self.silence = 0;
            Step::Talking
        } else {
            self.silence += 1;
            if self.silence == 10 && self.voiced >= 3 {
                // Freeze the take at the pause. Network latency is never
                // part of the user's speech, even for a slow detector.
                self.end = self.samples.len();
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
    Spoken(u64),
    Card(WindowId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Listening,
    Retrying,
}

pub enum Signal {
    Status(Status),
    Triggered(oneshot::Sender<Option<cyberhand_config::Stop>>),
    End(Result<Option<Zeroizing<Vec<u8>>>>),
}

pub struct Listener {
    id: u64,
    target: Option<Target>,
    cancel: Option<oneshot::Sender<()>>,
    status: Status,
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
            self.listener = None;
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

    /// The microphone belongs to the resident app. Keep a single standby
    /// stream across window and task changes, but never send a recording
    /// made in a manual editor to the wake service as well.
    pub fn wake_enabled(&self) -> bool {
        !self.controls.failed
            && self
                .controls
                .app
                .voice_wake
                .as_ref()
                .is_some_and(|s| s.enabled)
    }

    fn monitor_microphone(&self) -> bool {
        self.wake_enabled()
            && !self.voice_failed
            && self.input().recording() != audio::State::Listening
            && !self.delivery.as_ref().is_some_and(|view| view.has_take())
    }

    /// Opening the editor by hand cancels an automatic take. It must not
    /// restart a detector that might be midway through recognizing a word.
    pub fn cancel_spoken_turn(&mut self) {
        if self
            .listener
            .as_ref()
            .is_some_and(|job| job.target.is_some())
        {
            self.listener = None;
            self.sync_tray();
        }
    }

    /// Bind a hit to the current destination, then check the same identity
    /// until delivery. A late answer must never become a new instruction,
    /// and an agent's own narration must not authorize another submission.
    fn listen_target(&self) -> Option<Target> {
        if !self.monitor_microphone()
            || self.input().recording() != audio::State::Off
            || self.input().hovering_files
            || !self.input().pending.is_empty()
            || self.pasting.is_some()
            || self.selecting
            || self.engine.preparing
            || self.engine.dictation.is_some()
        {
            return None;
        }
        if let Some(run) = &self.engine.run {
            if run.stopping || !run.admitted {
                return None;
            }
            if let Some(job) = &self.engine.playback {
                return (job.finished && job.question.is_some()).then_some(Target::Spoken(job.id));
            }
            if let Some(view) = self.delivery.as_ref().filter(|view| view.waiting()) {
                return view.accepts_voice().then(|| Target::Card(view.id()));
            }
            return Some(Target::Guidance(run.id));
        }
        Some(Target::Instruction(self.engine.sequence))
    }

    pub fn sync_listener(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if !self.monitor_microphone() {
            if self.listener.take().is_some() {
                self.sync_tray();
            }
            return Ok(());
        }
        if let Some(job) = &self.listener
            && job
                .target
                .is_none_or(|target| self.listen_target() == Some(target))
        {
            return Ok(());
        }
        self.listener = None;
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
        self.sync_tray();
        if self.delivery.as_ref().is_some_and(|v| v.waiting()) || self.engine.playback.is_some() {
            self.wake_editor(events, false)?;
            if let Some(view) = &mut self.delivery {
                view.wake_paused();
            }
            return Ok(());
        }
        self.panel(
            events,
            Panel::notice(self.controls.tr(
                "语音唤醒已暂停，请检查设备和服务后用 /reload 重试",
                "Voice wake paused. Check microphone and service, then /reload",
            )),
        )
    }

    pub fn voice_event(&mut self, events: &ActiveEventLoop, id: u64, signal: Signal) -> Result<()> {
        let Some(job) = self.listener.as_ref().filter(|job| job.id == id) else {
            return Ok(());
        };
        match signal {
            Signal::Status(status) => self.listener.as_mut().unwrap().status = status,
            Signal::Triggered(accept) => {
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
                if !automatic {
                    // Drop permission before opening any surface. Even a
                    // delayed reply from the old worker cannot auto-send.
                    self.listener = None;
                    drop(accept);
                    match target {
                        Target::Instruction(_) | Target::Guidance(_) => {
                            self.reveal(events, crate::Activation::Keyword)?
                        }
                        Target::Card(_) | Target::Spoken(_) => {
                            self.wake_editor(events, false)?;
                            if self.controls.voice() != Voice::Unavailable
                                && let Some(view) = &mut self.delivery
                            {
                                view.start_recording(self.controls.app.microphone.as_deref());
                            }
                        }
                    }
                } else {
                    let stop = matches!(target, Target::Instruction(_))
                        .then(|| self.controls.stop.clone());
                    if accept.send(stop).is_ok() {
                        self.listener.as_mut().unwrap().target = Some(target);
                    }
                }
            }
            Signal::End(result) => {
                let target = job.target;
                self.listener = None;
                if target.is_some() && self.listen_target() != target {
                    self.sync_tray();
                    return Ok(());
                }
                match (target, result) {
                    (Some(target), Ok(Some(mut wav))) => {
                        if let Err(error) =
                            self.deliver_voice(events, target, std::mem::take(&mut *wav))
                        {
                            self.request_problem(events, error)?;
                        }
                    }
                    (None, Err(_)) => return self.listener_failed(events),
                    (Some(_), Err(_)) => {
                        // Never treat failure as a completed sentence or
                        // retry an old take. Return to keyword detection.
                        self.wake_editor(events, false)?;
                        if let Some(view) = &mut self.delivery
                            && view.waiting()
                        {
                            view.wake_paused();
                        } else if let Some(view) = &mut self.preview {
                            view.notice(
                                "未能完成录音，请重试",
                                "Recording failed. Please try again",
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        self.sync_tray();
        Ok(())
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
            let service = self
                .controls
                .app
                .transcription
                .clone()
                .context("missing transcription service")?;
            let id = self
                .engine
                .transcribe(service, recording(wav), self.controls.stop.clone())?;
            if matches!(target, Target::Instruction(_) | Target::Guidance(_)) {
                if let Some(view) = &mut self.preview {
                    view.notice("正在转写…", "Transcribing…");
                }
            } else if let Some(view) = &mut self.delivery {
                view.dictating(id);
            }
            return Ok(());
        }
        match target {
            Target::Instruction(_) | Target::Guidance(_) => {
                // The speech is independent of any open or parked draft.
                // An admitted request takes it as guidance, never as a
                // second competing worker in the pinned conversation.
                self.engine.submit(
                    &self.controls,
                    Draft {
                        parts: vec![],
                        recording: Some(recording(wav)),
                    },
                    matches!(target, Target::Guidance(_)),
                )?;
                self.engine.preserve_draft = true;
            }
            Target::Spoken(_) => {
                if let Some((_, reply)) = self
                    .engine
                    .playback
                    .take()
                    .and_then(|mut p| p.question.take())
                {
                    let _ = reply.send(Ok(Answer::Voice(wav)));
                }
            }
            Target::Card(_) => {
                if let Some(mut view) = self.delivery.take() {
                    view.answer_voice(wav);
                }
            }
        }
        self.sync_tray();
        Ok(())
    }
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
        assert!(!Activation::Keyword.begin(&mut app.parked));
        app.parked.set_voice(Voice::Native);
        assert!(!Activation::Shortcut.begin(&mut app.parked));
        assert!(Activation::Keyword.begin(&mut app.parked));
        assert_eq!(app.parked.recording(), State::Listening);
        assert!(!app.monitor_microphone());
        app.parked.pause_recording();
        assert!(app.monitor_microphone());
        assert!(app.listen_target().is_none());
        assert!(!Activation::Keyword.begin(&mut app.parked));
        assert_eq!(app.parked.recording(), State::Paused);
        app.parked.set_voice(Voice::Dictation);
        assert!(Activation::Keyword.begin(&mut app.parked));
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
            let (tx, mut rx) = mpsc::channel(2);
            tx.send(Zeroizing::new([258; PACKET])).await?;
            let socket = service.connect(None).await?;
            assert_eq!(
                service.detect(socket, &mut rx).await.is_ok(),
                word == "Example"
            );
            peer.await??;
        }
        Ok(())
    }

    async fn next_wav(server: &TcpListener) -> Result<(tokio::net::TcpStream, usize)> {
        let (mut stream, _) = server.accept().await?;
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
        Ok((stream, size))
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
            let (mut first, length) = next_wav(&server).await?;
            first
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nfalse")
                .await?;
            tokio::time::sleep(Duration::from_millis(30)).await;
            phrase().await;
            let (mut second, size) = next_wav(&server).await?;
            assert!(size > length);
            phrase().await;
            let _ = second.write_all(accept).await;
            let (mut third, total) = next_wav(&server).await?;
            assert!(total > size);
            third.write_all(accept).await?;
            anyhow::Ok(total)
        };
        let (result, total) = timeout(Duration::from_secs(5), async {
            tokio::join!(service.record(None, &mut rx), peer)
        })
        .await?;
        assert_eq!(result?.unwrap().len(), total?);
        Ok(())
    }
}
