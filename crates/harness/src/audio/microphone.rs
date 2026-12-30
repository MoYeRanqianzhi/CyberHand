//! A manual microphone stream starts with the first complete packet and
//! has no authority to commit a turn. Only the recording exported by the
//! editor can transfer its uncommitted socket to the main agent.
use super::Recording;
use crate::{controls::AppSettings, runtime::runtime};
use anyhow::{Context, Result, ensure};
use cyberhand::{
    agent::{self, Part, interaction::Answer},
    model_api::{LiveAudio, Microphone},
};
use cyberhand_config::{Config, Model};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

// At most 2.56 seconds of device packets can accumulate during setup.
// A resumed take also has one prefix, bounded by the recorder's own cap.
// Retain the offset so a slow connection cannot silently splice speech.
type Frame = (usize, Zeroizing<Vec<i16>>);
pub(super) type Sender = mpsc::Sender<Frame>;

pub(super) fn publish(sender: &Sender, start: usize, samples: &[i16]) {
    if let Ok(slot) = sender.try_reserve() {
        slot.send((start, Zeroizing::new(samples.to_vec())));
    }
}

/// Selection is offline. Resolve the credential on the network thread
/// only after verifying that the selected route is still the same one.
#[derive(Clone, PartialEq)]
pub struct Route {
    pub home: PathBuf,
    pub profile: String,
    pub model: Arc<Model>,
    pub session: Option<String>,
    pub speech: bool,
    // The socket may be opened before a message is submitted. Carry
    // temporary prompt choices in its identity so a stale prefix cannot
    // be reused on a later turn with a different collaboration mode.
    pub ultrahand: bool,
}

pub(super) struct Upload {
    task: String,
    sent: Arc<AtomicBool>,
    finish: oneshot::Sender<()>,
    pending: oneshot::Receiver<LiveAudio>,
}

impl Upload {
    pub(super) fn active(&self) -> bool {
        !self.finish.is_closed() && self.sent.load(Ordering::Acquire)
    }
}

impl Route {
    fn task(&self) -> String {
        self.session
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    }

    pub(super) fn start(&self) -> Result<(Sender, Upload)> {
        let (tx, rx) = mpsc::channel(64);
        let (finish, end) = oneshot::channel();
        let (mut give, pending) = oneshot::channel();
        let task = self.task();
        let sent = Arc::<AtomicBool>::default();
        let route = self.clone();
        let worker_task = task.clone();
        let progress = sent.clone();
        std::thread::Builder::new()
            .name("live-microphone".into())
            .spawn(move || {
                let Ok(rt) = runtime() else { return };
                rt.block_on(async move {
                    // Discard, pause and cancellation must also interrupt DNS,
                    // the handshake and blocked writes. No network failure can
                    // take the authoritative PCM away from the editor.
                    let mut live = tokio::select! {
                        biased;
                        _ = give.closed() => return,
                        result = route.stream(&worker_task, rx, end, &progress) => {
                            let Ok(live) = result else { return };
                            live
                        }
                    };
                    let closed = live.closed();
                    if give.send(live).is_ok() {
                        // Socket readiness belongs to this runtime even when
                        // the agent reads the response on its own thread.
                        let _ = closed.await;
                    }
                });
            })?;
        Ok((
            tx,
            Upload {
                task,
                sent,
                finish,
                pending,
            },
        ))
    }

    async fn stream(
        &self,
        task: &str,
        mut packets: mpsc::Receiver<Frame>,
        mut end: oneshot::Receiver<()>,
        sent: &AtomicBool,
    ) -> Result<LiveAudio> {
        let mut frame = packets.recv().await.context("no microphone packets")?;
        let mut config = Config::read(&self.home)?;
        config.agent.ultrahand = self.ultrahand;
        let app: AppSettings = cyberhand_config::read_jsonc(&self.home, "app")?;
        ensure!(
            self.session == app.pinned_session
                && config.models.get(&self.profile) == Some(self.model.as_ref()),
            "microphone destination changed"
        );
        let mut live =
            agent::live_audio(&self.home, &config, &self.profile, task, self.speech).await?;
        loop {
            for sample in frame.1.iter_mut() {
                *sample = sample.to_le();
            }
            live = live
                .append(frame.0 * 2, bytemuck::cast_slice(&frame.1))
                .await?;
            sent.store(true, Ordering::Release);
            // The WAV covers queued packets and the final partial packet.
            // On send, hand off only the prefix already written successfully.
            frame = tokio::select! {
                biased;
                done = &mut end => {done?; return Ok(live)},
                error = live.interrupted() => return Err(error),
                Some(packet) = packets.recv() => packet,
            };
        }
    }
}

/// The capture worker serializes export after its last device callback.
/// Keep the UI nonblocking and use the same transfer for a request,
/// guidance or a question, including a take sent while paused.
pub struct Spoken {
    recording: Recording,
    live: Option<(String, String, Option<oneshot::Receiver<LiveAudio>>)>,
}

impl Spoken {
    pub(super) fn new(recording: Recording, route: Option<&Route>, upload: Option<Upload>) -> Self {
        let live = route.map(|route| {
            if let Some(upload) = upload {
                let _ = upload.finish.send(());
                (
                    upload.task,
                    route.model.base_url.clone(),
                    Some(upload.pending),
                )
            } else {
                (route.task(), route.model.base_url.clone(), None)
            }
        });
        Self { recording, live }
    }

    /// A detector's accepted turn has never published live packets.
    pub fn recorded(recording: Recording, route: Option<&Route>) -> Self {
        Self::new(recording, route, None)
    }

    pub fn part(self) -> Result<Part> {
        let wav = self
            .recording
            .blocking_recv()
            .context("recording unavailable")?;
        Ok(match self.live {
            Some((task, endpoint, pending)) => {
                Part::Microphone(Microphone::new(task, endpoint, wav, pending))
            }
            None => Part::Audio {
                mime: "audio/wav".into(),
                data: wav,
            },
        })
    }

    pub fn answer(self) -> Result<Answer> {
        Ok(match self.part()? {
            Part::Audio { data, .. } => Answer::Voice(data),
            Part::Microphone(take) => Answer::Microphone(take),
            _ => unreachable!(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Controls,
        audio::{Inbox, PACKET, Recorder, Request, State, Take, wav},
        input::Voice,
    };
    use cyberhand::agent::interaction::{Event, Interaction};
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use std::{fs, path::Path, time::Duration};
    use tokio::{
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

    type Peer = WebSocketStream<TcpStream>;

    /// Substitute only the device callbacks. Use the production meter,
    /// recording intervals, upload worker and credential-free loopback route.
    async fn fixture(home: &Path) -> Result<(TcpListener, Controls, Recorder)> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let models = json!({"providers":{"local":{
            "base_url":format!("ws://{}/live",server.local_addr()?),"api":"qwen-realtime",
            "models":[{"id":"voice","input":["text","live_audio","live_video"],
                "context_window":65536,"tools":true}]
        },"dictation":{"base_url":"http://127.0.0.1:9/v1",
            "models":[{"id":"asr","type":"asr","api":"deepseek-asr","input":["audio"]}]
        }}});
        fs::write(home.join("models.json"), models.to_string())?;
        fs::write(
            home.join("app.json"),
            r#"{"model":"local/voice","transcription":{"model":"dictation/asr"}}"#,
        )?;
        let mut controls = Controls::default();
        controls.load(home)?;
        assert_eq!(controls.voice(), Voice::Native);
        assert!(controls.streaming_asr().is_none());
        let mut recorder = Recorder::default();
        recorder.configure(&controls, false);
        recorder.inbox = Some(Arc::<Inbox>::default());
        Ok((server, controls, recorder))
    }

    fn listen(recorder: &mut Recorder, take: Option<Take>) -> Result<Take> {
        recorder.set(State::Listening)?;
        let Request::Listen(interval) = recorder.inbox.as_ref().unwrap().receive() else {
            panic!()
        };
        let mut take = match take {
            Some(take) => take,
            None => Take::new(interval.meter.clone())?,
        };
        take.bind(&interval);
        Ok(take)
    }

    async fn event(peer: &mut Peer) -> Result<Value> {
        let message = timeout(Duration::from_secs(3), peer.next())
            .await?
            .context("closed")??;
        Ok(serde_json::from_str(message.to_text()?)?)
    }

    async fn accept(server: &TcpListener) -> Result<Peer> {
        let (socket, _) = timeout(Duration::from_secs(4), server.accept()).await??;
        let mut peer = accept_async(socket).await?;
        peer.send(Message::text(r#"{"type":"session.created"}"#))
            .await?;
        let config = event(&mut peer).await?;
        assert_eq!(config["type"], "session.update");
        let session = &config["session"];
        assert!(session["turn_detection"].is_null());
        // No explicit model ceiling. Even before the recording length is
        // known the agent reserves output at its compaction threshold.
        assert_eq!(session["max_tokens"], 14_336);
        assert!(
            session["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "handoff")
        );
        peer.send(Message::text(
            json!({"type":"session.updated","session":session}).to_string(),
        ))
        .await?;
        Ok(peer)
    }

    async fn disconnected(peer: &mut Peer) -> Result<()> {
        assert!(!matches!(
            timeout(Duration::from_secs(3), peer.next()).await?,
            Some(Ok(Message::Text(_) | Message::Binary(_)))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn pause_resume_and_discard_never_commit_or_open_a_journal() -> Result<()> {
        let home = tempfile::tempdir()?;
        let (server, controls, mut recorder) = fixture(home.path()).await?;
        let mut take = listen(&mut recorder, None)?;
        take.append(Some(&[1; 17]), 17);
        take.append(None, PACKET);
        let mut peer = accept(&server).await?;
        let frame = event(&mut peer).await?;
        assert_eq!(frame["type"], "input_audio_buffer.append");
        assert!(frame["audio"].as_str().unwrap().starts_with("AQABAAEA"));
        // The peer may observe the write before the other thread has
        // returned from send and published the UI's first-packet flag.
        timeout(Duration::from_secs(1), async {
            while !recorder.live_audio() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await?;
        recorder.set(State::Paused)?;
        assert!(!recorder.live_audio());
        disconnected(&mut peer).await?;
        let mut take = listen(&mut recorder, Some(take))?;
        take.append(Some(&[2; PACKET]), PACKET);
        let mut peer = accept(&server).await?;
        assert_eq!(event(&mut peer).await?["audio"], frame["audio"]);
        let next = event(&mut peer).await?;
        assert!(next["audio"].as_str().unwrap().starts_with(&"A".repeat(45)));
        recorder.discard();
        disconnected(&mut peer).await?;
        assert!(!home.path().join("agent/sessions").exists());
        // Standby, keyword-triggered takes and a display already owning
        // the buffer must not start another uncommitted session.
        for sharing in [false, true] {
            recorder.configure(&controls, sharing);
            recorder.defer = !sharing;
            let mut take = listen(&mut recorder, None)?;
            take.append(None, PACKET);
            assert!(take.upload.is_none() && recorder.upload.is_none());
            recorder.discard();
        }
        Ok(())
    }

    #[tokio::test]
    async fn stale_microphone_route_cannot_follow_a_config_edit() -> Result<()> {
        let home = tempfile::tempdir()?;
        let (server, controls, mut recorder) = fixture(home.path()).await?;
        let other = TcpListener::bind("127.0.0.1:0").await?;
        let path = home.path().join("models.json");
        let edited = fs::read_to_string(&path)?.replace(
            &server.local_addr()?.to_string(),
            &other.local_addr()?.to_string(),
        );
        fs::write(path, edited)?;
        let mut take = listen(&mut recorder, None)?;
        take.append(None, PACKET);
        timeout(
            Duration::from_secs(3),
            take.upload.as_ref().unwrap().closed(),
        )
        .await?;
        assert!(!recorder.live_audio());
        let route = controls.live_audio().unwrap();
        let part = Part::Microphone(Microphone::new(
            route.task(),
            route.model.base_url.clone(),
            wav(&[1]),
            None,
        ));
        assert!(
            Part::validate(&[part], &Config::read(home.path())?.models["local/voice"]).is_err()
        );
        assert!(
            timeout(Duration::from_millis(60), other.accept())
                .await
                .is_err()
        );
        Ok(())
    }

    /// Export a take after the peer has heard one whole packet. The final
    /// sample can only arrive when the agent accepts the complete recording.
    async fn capture(server: &TcpListener, recorder: &mut Recorder) -> Result<(Peer, Spoken)> {
        let mut take = listen(recorder, None)?;
        take.append(None, PACKET);
        let mut peer = accept(server).await?;
        assert_eq!(event(&mut peer).await?["type"], "input_audio_buffer.append");
        take.append(Some(&[0x1234]), 1);
        let spoken = recorder.submit()?;
        let Request::Export(_, tx) = recorder.inbox.as_ref().unwrap().receive() else {
            panic!()
        };
        tx.send(wav(&take.pcm)).unwrap();
        recorder.discard();
        Ok((peer, spoken))
    }

    async fn committed(peer: &mut Peer, earlier: usize) -> Result<()> {
        let mut events = Vec::new();
        let mut history = 0;
        loop {
            let e = event(peer).await?;
            if e["type"] == "response.create" {
                break;
            }
            if e["type"] == "input_audio_buffer.append" {
                assert_eq!(e["audio"], "NBI=");
            }
            if e["type"] == "conversation.item.create" {
                history += usize::from(e["item"]["content"][0]["type"] == "input_audio");
            } else {
                events.push(e["type"].clone())
            }
        }
        assert_eq!(history, earlier);
        assert_eq!(
            events,
            ["input_audio_buffer.append", "input_audio_buffer.commit"]
        );
        peer.send(Message::text(
            r#"{"type":"response.created","response":{"id":"r"}}"#,
        ))
        .await?;
        Ok(())
    }

    async fn call(peer: &mut Peer, name: &str, arguments: Value) -> Result<()> {
        let done = json!({"type":"response.done","response":{"id":"r","status":"completed","output":[{
            "type":"function_call","name":name,"status":"completed","call_id":format!("c_{name}"),
            "arguments":arguments.to_string()
        }]}});
        peer.send(Message::text(done.to_string())).await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn microphone_handover_keeps_one_socket_across_agent_runtimes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let (server, mut controls, mut recorder) = fixture(home.path()).await?;
        let (mut first, spoken) = capture(&server, &mut recorder).await?;
        let part = tokio::task::spawn_blocking(|| spoken.part()).await??;
        let (tx, mut events) = mpsc::unbounded_channel();
        let (control, ui) = Interaction::new(false, move |event| {
            tx.send(event).ok().context("editor closed")?;
            Ok(())
        });
        let mut config = Config::read(home.path())?;
        config.agent.model = "local/voice".into();
        let run = agent::run_interactive(
            home.path().into(),
            config,
            Default::default(),
            agent::Message {
                voice: true,
                content: vec![part],
            },
            ui.with_harness_skill(),
        );
        let serve = async {
            let Some(Event::Ready { session, accept }) = events.recv().await else {
                panic!()
            };
            controls.pin(home.path(), Some(session))?;
            recorder.configure(&controls, false);
            accept.send(Ok(())).unwrap();
            committed(&mut first, 0).await?;
            call(
                &mut first,
                "show",
                json!({"title":"Which?", "wait_for_reply":true}),
            )
            .await?;
            let Some(Event::Present(question)) = events.recv().await else {
                panic!()
            };
            let (mut second, spoken) = capture(&server, &mut recorder).await?;
            let answer = tokio::task::spawn_blocking(|| spoken.answer()).await??;
            assert!(question.reply.send(Ok(answer)).is_ok());
            committed(&mut second, 1).await?;
            let (mut third, spoken) = capture(&server, &mut recorder).await?;
            let guidance = tokio::task::spawn_blocking(|| spoken.part()).await??;
            control.steer(agent::Message {
                voice: true,
                content: vec![guidance],
            })?;
            call(&mut second, "wait", json!({})).await?;
            committed(&mut third, 2).await?;
            call(&mut third, "handoff", json!({"completed":true,"text":"OK"})).await?;
            anyhow::Ok(())
        };
        let (report, ()) = timeout(Duration::from_secs(8), async {
            tokio::try_join!(run, serve)
        })
        .await??;
        assert_eq!(report["completed"], true);
        let path = home
            .path()
            .join("agent/sessions")
            .join(format!("{}.jsonl", report["session"].as_str().unwrap()));
        let journal = fs::read_to_string(path)?;
        assert_eq!(journal.matches(r#""live_audio":true"#).count(), 3);
        Ok(())
    }
}
