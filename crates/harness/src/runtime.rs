//! The window thread owns drafts and session selection. A request owns its
//! runtime, native handles and task control. The only path back to a window
//! carries a monotonically increasing request number.
use crate::{
    audio::{Recording, Spoken},
    controls::{AppSettings, Controls, InputProfile, ReloadRequired},
    tray::Event,
};
use anyhow::{Context, Result, anyhow, ensure};
use cyberhand::agent::{
    self, Message, Part, compaction,
    interaction::{self, CompactionState, Control, Interaction},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tokio::sync::oneshot;
use winit::event_loop::EventLoopProxy;

mod outbox;
pub(super) use outbox::Outbox;

pub const CONTINUE: &str = "Continue the stopped task. Verify any partial effects before resuming.";

// The ordinary result may include model-authored text, paths and even a
// field called "reason". Only our own typed errors can populate status.
// Store both under one request so admission and pin changes retire them
// together, even when a later file fails before admission.
pub(super) struct TurnResult {
    pub request_id: String,
    pub report: serde_json::Value,
    pub failure: Option<RequestFailure>,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Cause {
    ModelAccess,
    ModelNotFound,
    ModelRateLimit,
    ContextLimit,
    OutputLimit,
    ModelUnavailable,
    ModelRejected,
    RequestFailed,
}

#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct RequestFailure {
    reason: Cause,
    pub http_status: Option<u16>,
    pub unconfirmed_attachments: Option<usize>,
}

impl RequestFailure {
    fn classify(error: &anyhow::Error) -> Self {
        use cyberhand::model_api::{
            ContextOverflow, OutputLimit, Transient, request_diagnostic, request_http_status,
        };
        let http_status = request_http_status(error);
        let reason = match http_status {
            Some(401 | 403) => Cause::ModelAccess,
            Some(404) => Cause::ModelNotFound,
            Some(429) => Cause::ModelRateLimit,
            _ if error.is::<ContextOverflow>() => Cause::ContextLimit,
            _ if error.is::<OutputLimit>() => Cause::OutputLimit,
            _ if error.is::<Transient>() => Cause::ModelUnavailable,
            _ if request_diagnostic(error).is_some() => Cause::ModelRejected,
            _ => Cause::RequestFailed,
        };
        Self {
            reason,
            http_status,
            unconfirmed_attachments: error
                .downcast_ref::<agent::UnconfirmedAttachments>()
                .map(|a| a.0),
        }
    }

    // A later change of language can refresh a visible panel without
    // retaining the original error chain or ever parsing a server message.
    pub fn advice(self, c: &Controls) -> &'static str {
        match self.reason {
            Cause::ModelAccess => c.tr(
                "请检查模型密钥及访问权限，或用 /model 切换",
                "Check the model key and access, or switch with /model",
            ),
            Cause::ModelNotFound => c.tr(
                "请检查模型名称和接口地址，或用 /model 切换",
                "Check the model ID and endpoint, or switch with /model",
            ),
            Cause::ModelRateLimit => c.tr(
                "请检查额度或稍后使用 /retry 继续",
                "Check quota or continue later with /retry",
            ),
            Cause::ContextLimit => c.tr(
                "上下文过长，可用 /compact 压缩后继续",
                "Context limit reached. Try /compact before continuing",
            ),
            Cause::OutputLimit => c.tr(
                "模型输出已达上限，可用 /retry 继续",
                "Output limit reached. Continue with /retry",
            ),
            Cause::ModelUnavailable => c.tr(
                "模型连接中断或服务繁忙，稍后用 /retry 继续",
                "Model connection interrupted or busy. Try /retry later",
            ),
            Cause::ModelRejected => c.tr(
                "模型拒绝请求，请检查协议、输入和模型设置",
                "Model rejected request. Check protocol, inputs and model settings",
            ),
            Cause::RequestFailed => c.tr(
                "请求未完成，请检查模型、配置和输入",
                "Request failed. Check model, settings and input",
            ),
        }
    }

    fn report(self, c: &Controls) -> serde_json::Value {
        let detail = self.advice(c);
        let mut message = self.http_status.map_or_else(
            || detail.to_owned(),
            |code| format!("HTTP {code}   {detail}"),
        );
        if self.unconfirmed_attachments.is_some() {
            message.push_str(c.tr("   请按需重新添加附件", "   Reattach files if needed"));
        }
        let mut result = serde_json::json!({"status":"error","completed":false,"reason":self.reason,"message":message});
        if let Some(count) = self.unconfirmed_attachments {
            result["unconfirmed_attachments"] = count.into();
        }
        if let Some(code) = self.http_status {
            result["http_status"] = code.into();
        }
        result
    }
}

pub enum Fragment {
    Text(String),
    Document(std::sync::Arc<str>),
    File(PathBuf),
    Image(std::sync::Arc<[u8]>),
}

pub struct Draft {
    pub parts: Vec<Fragment>,
    pub recording: Option<Spoken>,
}

impl Draft {
    pub(super) fn requires_reader(&self) -> bool {
        self.recording.is_some() || self.parts.iter().any(|p| !matches!(p, Fragment::Text(_)))
    }

    // Read only after an explicit submission. A missing attachment must
    // fail the whole request, never silently turn into text-only input.
    pub(super) fn load(self) -> Result<Message> {
        self.load_while(|| true)
    }

    fn load_while(self, active: impl Fn() -> bool) -> Result<Message> {
        ensure!(active(), "input cancelled");
        let mut content = Vec::new();
        let mut remaining = 32usize << 20;
        let voice = self.recording.is_some();
        if let Some(take) = self.recording {
            let part = take.part()?;
            remaining = remaining
                .checked_sub(part.byte_len())
                .context("recording too large")?;
            content.push(part);
        }
        ensure!(
            (1..=64).contains(&(content.len() + self.parts.len())),
            "expected 1 to 64 parts"
        );
        for item in self.parts {
            // A blocked OS read may finish after cancellation. Do not open
            // any of the remaining paths in this abandoned snapshot.
            ensure!(active(), "input cancelled");
            let part = match item {
                Fragment::Text(text) => Part::Text { text },
                Fragment::Document(text) => Part::Document {
                    text: text.to_string(),
                },
                Fragment::File(path) => agent::read_attachment(&path, None, None, remaining)
                    .with_context(|| {
                        format!(
                            "cannot attach {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        )
                    })?,
                Fragment::Image(bytes) => {
                    ensure!(bytes.len() <= remaining, "message exceeds 32 MiB");
                    Part::Image {
                        mime: "image/png".into(),
                        data: bytes.to_vec(),
                    }
                }
            };
            remaining = remaining
                .checked_sub(part.byte_len())
                .context("message exceeds 32 MiB")?;
            content.push(part);
        }
        Ok(Message { content, voice })
    }
}

// First turns can block on an offline share before the agent starts
// listening for cancellation. Only a bounded reader owns the draft. It has
// no model, journal, desktop lease or admission channel. Dropping the wait
// can therefore release the UI immediately, including during app shutdown.
async fn read_initial<T: Send + 'static>(
    cancelled: oneshot::Receiver<()>,
    read: impl FnOnce(&oneshot::Sender<Result<T>>) -> Result<T> + Send + 'static,
) -> Result<T> {
    static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let load = async move {
        let permit = READERS.acquire().await?;
        let (tx, rx) = oneshot::channel();
        thread::Builder::new()
            .name("initial-attachments".into())
            .spawn(move || {
                // Hold capacity until the actual I/O returns, even if the UI
                // has already moved on to another task or retried this one.
                let _permit = permit;
                let result = read(&tx);
                let _ = tx.send(result);
            })?;
        rx.await.context("attachment reader closed")?
    };
    tokio::select! {
        biased;
        _ = cancelled => Err(anyhow!("input cancelled")),
        result = tokio::time::timeout(std::time::Duration::from_secs(60), load) =>
            result.context("attachment read timed out")?,
    }
}

pub enum Signal {
    Activity(Arc<AtomicBool>),
    Duplex(crate::audio::duplex::State),
    Interaction(interaction::Event),
    // A local draft has a recovery snapshot on the UI thread. Its
    // receipt must not clear the next draft or hide the editor again.
    EditorLoaded(u64, Result<Message>, Option<crate::remote::Receipt>),
    Finished(Result<serde_json::Value>),
}

pub struct Run {
    pub id: u64,
    // The picker can change during file admission. Never infer the route
    // that received the request from the selected model at reply time.
    pub(super) input: InputProfile,
    // These switches determine the task deadline and prompt. Unlike the
    // ordinary effort, changing them halfway through one run would reset
    // its budget or silently change instructions for existing children.
    pub ultrahand: bool,
    pub persistent: bool,
    pub live_screen: bool,
    // Only a local /live command can consume its exact editor query.
    // Keep ownership on the run so cancellation cannot leak to a retry.
    pub(super) live_query: Option<String>,
    pub duplex: Option<crate::audio::duplex::State>,
    // External guidance can outlive the process that assigned a local
    // event sequence number. An opaque ID avoids reuse across restarts.
    pub request_id: String,
    pub control: Control,
    pub admitted: bool,
    pub stopping: bool,
    cancel_read: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Run {
    fn guidance_input(&self) -> Option<InputProfile> {
        self.input.follow(&self.control.active_profile()?)
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.control.force_stop();
        self.cancel_read.take();
        // Native input and shell guards must finish dropping before the
        // desktop process exits. The UI does not join during normal work.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub struct Dictation {
    pub id: u64,
    cancel: Option<oneshot::Sender<()>>,
}

#[cfg(all(test, windows))]
impl Dictation {
    // Deliver a deterministic final packet between menu navigation and
    // Enter in the native UI test, without starting capture or a service.
    pub(super) fn pending_for_test(id: u64) -> Self {
        Self { id, cancel: None }
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

#[derive(Default)]
pub struct Engine {
    pub proxy: Option<EventLoopProxy<Event>>,
    pub background: Option<tokio::runtime::Handle>,
    pub conversation: interaction::Conversation,
    pub browsers: interaction::Browsers,
    // A published explanation remains visible after the request and when
    // the editor is hidden. Each participant still owns a separate journal.
    pub annotations: cyberhand_computer_use::annotation::Board,
    // Remote drawing also works on a fresh install with no model or pin.
    // Keep that temporary namespace independent of the first conversation.
    pub unpinned_drawing: std::sync::OnceLock<String>,
    pub run: Option<Run>,
    // Owned by the primary instance, independent of conversation pins,
    // editor visibility, settings reloads and per-request runtimes.
    #[cfg(target_os = "linux")]
    pub wayland_access: Option<cyberhand_computer_use::desktop::WaylandAccess>,
    pub preparing: bool,
    // The old worker may still hold the journal for a text-only closing
    // report. A single explicit Continue can interrupt that report, but
    // no replacement worker starts until its predecessor has released it.
    resume_after_stop: Option<Command>,
    pub(super) preserve_draft: bool,
    // A hidden editor may still be in voice mode while an independent
    // text request arrives over IPC. Track the actual submitted medium.
    // The admission receipt still consumes the submitted audio after
    // Alt+H. Hiding only revokes permission to arm the next take.
    submitted_voice: bool,
    allow_next_take: bool,
    pub(super) remote_submission: Option<crate::remote::Receipt>,
    // A request ID is valid for one admitted turn. Keep just its final
    // report so a command-line caller can poll after the worker exits.
    // A rejected attachment must not evict the preceding result.
    pub(super) last_result: Option<TurnResult>,
    pub dictation: Option<Dictation>,
    pub playback: Option<crate::speech::Playback>,
    pub(crate) sequence: u64,
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

// Live screen sharing is an attribute of one submission. Neither continued
// tasks nor spoken wake-ups inherit it from the conversation or model.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Start,
    Steer,
    LiveScreen,
    Duplex(bool),
}

impl Engine {
    pub fn duplex(&self) -> Option<crate::audio::duplex::State> {
        self.run.as_ref()?.duplex
    }

    pub fn sharing_desktop(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.live_screen && run.admitted && !run.stopping)
    }

    fn proxy(&self) -> Result<EventLoopProxy<Event>> {
        self.proxy.clone().context("missing desktop event loop")
    }

    pub(super) fn submitted_medium(&mut self, voice: bool) {
        self.submitted_voice = voice;
        self.allow_next_take = voice;
    }

    // A queued Continue also sets preparing while a previous worker
    // drains or a compaction yields. Neither is the new editor request.
    // Never treat a duplex connection as an attachment cancellation.
    pub(super) fn admission_target(&self) -> Option<u64> {
        let run = self.run.as_ref()?;
        (self.preparing && !run.admitted && !run.stopping && run.duplex.is_none()).then_some(run.id)
    }

    pub(super) fn suppress_next_take(&mut self) {
        self.allow_next_take = false;
    }

    pub fn submit(&mut self, controls: &Controls, draft: Draft, mode: Submission) -> Result<()> {
        ensure!(!self.preparing, "submission already pending");
        ensure!(self.duplex().is_none(), "voice call active");
        let voice = draft.recording.is_some();
        if mode == Submission::Steer {
            let run = self.run.as_ref().context("request ended")?;
            ensure!(run.admitted && !run.stopping, "request is stopping");
            // Only bounded text can bypass the recovery queue. Every
            // attachment and recording, including a keyword correction,
            // must first own a recoverable snapshot on the event thread.
            ensure!(!draft.requires_reader(), "missing guidance snapshot");
            run.control.prepare_guidance()?.submit(draft.load()?)?;
            self.submitted_medium(false);
            return Ok(());
        } else {
            let proxy = self.proxy()?;
            ensure!(self.run.is_none(), "wait for the current request to finish");
            ensure!(controls.valid(), "check settings and /reload");
            ensure!(!controls.selected.is_empty(), "choose a model with /model");
            // An existing recording was started under a particular media
            // destination. Sending it must never redirect its bytes because
            // a tray or IPC selection happened halfway through the take.
            let profile = controls.submission_profile(voice);
            let input = profile.clone();
            let model = profile.model;
            let loaded = profile.loaded;
            let user_voice_destination = profile.user_voice;
            let duplex = if matches!(mode, Submission::Duplex(_)) {
                let (speech, route) = controls.duplex().context("invalid duplex profile")?;
                Some((speech.voice.clone(), route, controls.app.microphone.clone()))
            } else {
                None
            };
            let phase = duplex
                .as_ref()
                .map(|_| crate::audio::duplex::State::Connecting);
            let live_screen = matches!(mode, Submission::LiveScreen | Submission::Duplex(true));
            ensure!(
                !live_screen || controls.supports_live_screen(),
                "model does not support live screen sharing"
            );
            let effort = profile.effort;
            let speed = profile.speed;
            let ultrahand = profile.ultrahand;
            // Freeze both independent modes at admission. Toggling a
            // setting while a tool runs affects the next user request.
            let persistent = profile.persistent;
            let smooth = controls.app.smooth_pointer;
            let session = controls.app.pinned_session.clone();
            self.sequence += 1;
            let id = self.sequence;
            let ui_proxy = proxy.clone();
            let (control, ui) = Interaction::new(controls.speech().is_some(), move |message| {
                ui_proxy
                    .send_event(Event::Agent(id, Signal::Interaction(message)))
                    .map_err(|_| anyhow!("desktop event loop closed"))
            });
            // A selection made during capture predates this worker.
            // Queue it just like a picker change during inference. The
            // agent holds the microphone route through its first answer.
            if voice && model != controls.selected {
                controls.request_profile(&control);
            }
            let activity = proxy.clone();
            let titles = proxy.clone();
            let posted = Arc::new(AtomicBool::new(false));
            let ui = ui
                .with_image_decoder(crate::thumbnail::picture)
                .with_chinese_activity(controls.chinese)
                .with_title_listener(move |session, title| {
                    let _ = titles.send_event(Event::TitleSaved(session, title));
                })
                .with_activity_listener(move || {
                    // Rapid task transitions need just one outstanding UI
                    // event. Status and the cursor always read the latest value.
                    if !posted.swap(true, Ordering::AcqRel) {
                        let _ =
                            activity.send_event(Event::Agent(id, Signal::Activity(posted.clone())));
                    }
                })
                .with_harness_skill()
                .with_browsers(self.browsers.clone())
                .with_annotations(self.annotations.clone())
                .with_conversation(self.conversation.clone());
            let ui = match &self.background {
                Some(handle) => ui.with_title_runtime(handle.clone()),
                None => ui,
            };
            #[cfg(target_os = "linux")]
            let ui = match &self.wayland_access {
                Some(access) => ui.with_wayland_access(access.clone()),
                None => ui,
            };
            let ui = if controls.app.glass_cursor {
                ui.with_pointer_painter(crate::pointer::paint)
            } else {
                ui
            };
            let (cancel_read, cancelled) = oneshot::channel();
            let worker = thread::Builder::new()
                .name("cyberhand-agent".into())
                .stack_size(8 << 20)
                .spawn(move || {
                    let start = || -> Result<serde_json::Value> {
                        let home = cyberhand_config::home()?;
                        let app: AppSettings = cyberhand_config::read_jsonc(&home, "app")?;
                        ensure!(app.pinned_session == session, ReloadRequired);
                        let mut config = loaded.for_turn(&home, &model)?;
                        let ui = match user_voice_destination {
                            Some(destination) => destination.attach(
                                &home,
                                config.models.get(&model).context("unknown main model")?,
                                ui,
                            )?,
                            None => ui,
                        };
                        let ui = if live_screen {
                            ui.with_live_screen()
                        } else {
                            ui
                        };
                        // The same task policy applies to direct input,
                        // delegated screen work and child agents.
                        config.cursor.smooth = smooth;
                        config.agent.model = model;
                        config.agent.effort = effort;
                        config.agent.speed = speed;
                        config.agent.ultrahand = ultrahand;
                        config.agent.persistent = persistent;
                        let options = agent::Options {
                            session,
                            ..Default::default()
                        };
                        if let Some((voice, route, mic)) = duplex {
                            ensure!(
                                home == route.home
                                    && config.agent.model == route.profile
                                    && app.speech.as_ref().is_some_and(|v| v.model
                                        == route.profile
                                        && v.voice == voice),
                                ReloadRequired
                            );
                            let signal = proxy.clone();
                            let audio = crate::audio::duplex::Audio::new(mic, move |state| {
                                let _ = signal.send_event(Event::Agent(id, Signal::Duplex(state)));
                            });
                            return runtime()?
                                .block_on(agent::duplex::run(
                                    home,
                                    config,
                                    options,
                                    ui,
                                    voice,
                                    Box::new(audio),
                                ))
                                .map(super::remote::public_result);
                        }
                        let rt = runtime()?;
                        let input = if draft.requires_reader() {
                            rt.block_on(read_initial(cancelled, move |tx| {
                                draft.load_while(|| !tx.is_closed())
                            }))?
                        } else {
                            draft.load()?
                        };
                        rt.block_on(agent::run_interactive(home, config, options, input, ui))
                            .map(super::remote::public_result)
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(start))
                        .unwrap_or_else(|_| Err(anyhow!("agent worker stopped unexpectedly")));
                    let _ = proxy.send_event(Event::Agent(id, Signal::Finished(result)));
                })?;
            self.run = Some(Run {
                id,
                input,
                ultrahand,
                persistent,
                live_screen,
                live_query: None,
                duplex: phase,
                request_id: uuid::Uuid::new_v4().to_string(),
                control,
                admitted: false,
                stopping: false,
                cancel_read: Some(cancel_read),
                worker: Some(worker),
            });
        }
        self.submitted_medium(voice);
        self.preparing = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        // Publish cancellation before dropping any presentation sender.
        // A closed receipt alone wakes the model as an ordinary tool error
        // and can let it start another turn before the stop is observed.
        if let Some(run) = &mut self.run {
            run.stopping = true;
            run.control.stop();
            run.cancel_read.take();
        }
        self.playback = None;
        self.dictation = None;
    }

    pub fn transcribe(
        &mut self,
        controls: &Controls,
        take: Recording,
        live: Option<crate::transcription::Live>,
    ) -> Result<u64> {
        let (service, loaded) = controls
            .transcription()
            .context("no transcription service")?;
        let service = service.clone();
        let loaded = loaded.clone();
        let stop = controls.stop.clone();
        self.sequence += 1;
        let id = self.sequence;
        let proxy = self.proxy()?;
        let (cancel, rx) = oneshot::channel();
        thread::Builder::new()
            .name("dictation".into())
            .spawn(move || {
                let result = runtime().and_then(|rt| {
                    rt.block_on(async {
                        let token = cyberhand::desktop::StopToken::default();
                        tokio::select! {
                            biased;
                            _ = rx => Err(anyhow!("cancelled")),
                            result = cyberhand::operator::Operator::listen(&stop,token) => {
                                result?;
                                Err(anyhow!("stop listener ended"))
                            },
                            result = async { service.transcribe(&loaded, take.await?, live).await } => result,
                        }
                    })
                });
                let _ = proxy.send_event(Event::Transcript(id, result));
            })?;
        self.dictation = Some(Dictation {
            id,
            cancel: Some(cancel),
        });
        Ok(id)
    }
}

use crate::{
    App,
    controls::Command,
    input::{Action, Task},
    settings::Setting,
};
use winit::event_loop::ActiveEventLoop;

impl App {
    pub(super) fn call(&mut self, screen: bool) -> Result<()> {
        ensure!(
            self.preview.is_some()
                && self.input().empty()
                && !self.input().native()
                && self.input().device_state() == crate::audio::State::Off
                && !self.context.busy()
                && !self.pending_question()
                && !self.replaying()
                && self.engine.dictation.is_none()
                && !self.insertion_pending()
                && self.pasting.is_none()
                && !self.encoding_snip,
            "editor busy"
        );
        self.clear_listener();
        self.engine.submit(
            &self.controls,
            Draft {
                parts: vec![],
                recording: None,
            },
            Submission::Duplex(screen),
        )?;
        self.engine.preserve_draft = true;
        let v = self.preview.as_mut().unwrap();
        v.input.duplex = Some((crate::audio::duplex::State::Connecting, screen));
        v.update();
        Ok(())
    }

    pub fn submit(&mut self, events: &ActiveEventLoop, action: Option<Action>) -> Result<()> {
        // Double-tapping Send while ASR is in flight is idempotent. A
        // second export could otherwise invalidate the first recording.
        if action == Some(Action::Transcribe) && self.engine.dictation.is_some() {
            return Ok(());
        }
        if self
            .engine
            .remote_submission
            .as_ref()
            .is_some_and(crate::remote::Receipt::expired)
        {
            self.acknowledge_submission(Err("timeout"));
            return Ok(());
        }
        if let Err(error) = self.enqueue(action) {
            if self.engine.remote_submission.is_some() {
                self.acknowledge_submission(Err("input_rejected"));
            } else {
                self.request_problem(error);
            }
        } else if action == Some(Action::Steer) && !self.engine.preparing {
            self.admitted(events)?;
        }
        Ok(())
    }

    // A remote continuation must get an error receipt without opening
    // the editor. Both entry points preserve any unsubmitted draft.
    pub(super) fn enqueue(&mut self, action: Option<Action>) -> Result<()> {
        if self.context.busy()
            && action != Some(Action::Transcribe)
            && self
                .context
                .preempt(action.map_or(Command::Continue, Command::Submit))
        {
            self.engine.preparing = true;
            return Ok(());
        }
        if self.input().task == Task::Stopped
            && let Some(run) = self.engine.run.as_ref().filter(|run| run.stopping)
            && matches!(action, None | Some(Action::Start))
        {
            self.engine.resume_after_stop = Some(action.map_or(Command::Continue, Command::Submit));
            self.engine.preparing = true;
            run.control.force_stop();
            return Ok(());
        }
        self.prepare(action)
    }

    fn prepare(&mut self, action: Option<Action>) -> Result<()> {
        ensure!(
            self.engine.dictation.is_none(),
            "wait for dictation or press Esc"
        );
        if action == Some(Action::Transcribe) {
            let view = self.preview.as_mut().context("missing editor")?;
            let take = view.recorder.export()?;
            let live = view.recorder.live.take();
            view.input.pause_recording();
            view.refresh_state();
            self.engine.transcribe(&self.controls, take, live)?;
            view.notice("正在转写…", "Transcribing…");
            return Ok(());
        }
        let mut parts = Vec::new();
        let mut recording = None;
        if action.is_some()
            && let Some(view) = self.preview.as_mut()
        {
            if view.input.voice_seconds().is_some() {
                recording = Some(view.recorder.submit()?);
                view.input.pause_recording();
                view.update();
            }
            if !view.input.native() || recording.is_some() {
                parts = view.input.fragments();
            }
        } else if action.is_some() {
            // Hiding while the preceding writer retires parks the same
            // frozen draft and recorder. Do not reopen a window or turn
            // the user's Send into an empty Continue.
            if self.parked.voice_seconds().is_some() {
                recording = Some(
                    self.resources
                        .as_mut()
                        .context("missing recording")?
                        .recorder
                        .submit()?,
                );
            }
            if !self.parked.native() || recording.is_some() {
                parts = self.parked.fragments();
            }
        }
        let resume = recording.is_none() && parts.is_empty();
        if resume {
            ensure!(self.input().task == Task::Stopped, "nothing to send");
            parts.push(Fragment::Text(CONTINUE.into()));
        }
        let draft = Draft { parts, recording };
        if action == Some(Action::Steer) && draft.requires_reader() {
            return self.stage_guidance(draft, &mut None);
        }
        self.engine.submit(
            &self.controls,
            draft,
            if action == Some(Action::Steer) {
                Submission::Steer
            } else {
                Submission::Start
            },
        )?;
        self.engine.preserve_draft = resume;
        Ok(())
    }

    pub fn transcript(&mut self, id: u64, result: Result<String>) {
        if self
            .engine
            .dictation
            .as_ref()
            .is_none_or(|job| job.id != id)
        {
            return;
        }
        self.engine.dictation = None;
        if let Some(view) = &mut self.delivery
            && view.transcription == Some(id)
        {
            view.transcript(id, result);
            return;
        }
        let Some(v) = self.preview.as_mut() else {
            return;
        };
        v.input.interim(String::new());
        v.refresh_state();
        if let Ok(text) = result {
            if v.input.insert_transcript(&text) {
                // A switch back to text may have parked this same take.
                // Only a successful insertion retires its PCM and marker.
                v.input.discard_recording();
                v.draft_changed();
                v.refresh_state();
            } else {
                v.notice(
                    "无法插入转写，请检查指令、光标或长度",
                    "Check command, selection or transcript length",
                );
            }
        } else if result.is_err_and(|e| e.is::<ReloadRequired>()) {
            v.notice(
                "转写设置已变更，请用 /reload 重读",
                "Dictation settings changed. Use /reload",
            );
        } else {
            v.notice(
                "转写未完成，录音和草稿已保留",
                "Dictation failed. Audio and draft kept",
            );
        }
    }

    pub fn stop_request(&mut self) {
        self.input_mut().disarm_next_take();
        if self.context.stop() {
            self.engine.preparing = false;
            self.acknowledge_submission(Err("cancelled"));
        }
        if self.engine.run.as_ref().is_some_and(|r| r.stopping) {
            return;
        }
        self.listener = None;
        self.engine.stop();
        // A slow read cannot enter the stopped inbox. Retire its editor
        // snapshot and receipt now, before the closing report or Continue.
        self.retire_guidance();
        self.delivery = None;
        if let Some(view) = &mut self.preview {
            view.input.pause_recording();
        }
        if self.engine.run.as_ref().is_some_and(|r| r.admitted) {
            self.set_task(Task::Stopping);
        } else if let Some(view) = &mut self.preview {
            view.refresh_state();
        }
    }

    pub fn emergency_stop(&mut self) {
        self.engine.annotations.safety_stop();
        // Even a pending closing report or approval must be interruptible.
        // Suspend live keyword detection for this run so it cannot start
        // another task until the person explicitly re-enables listening.
        if self.engine.resume_after_stop.take().is_some() {
            self.engine.preparing = false;
            self.acknowledge_submission(Err("cancelled"));
        }
        if let Some(run) = &self.engine.run {
            run.control.force_stop();
        }
        self.set_voice_wake(false);
        // A deferred reload predating the emergency stop must not turn
        // keyword detection back on behind the user's back.
        if let Some(pending) = &mut self.reload_later {
            pending.remember(&crate::Setting::VoiceWake(false), false);
        }
        self.engine.playback = None;
        self.engine.dictation = None;
        self.stop_request();
        if let Some(view) = &mut self.preview {
            view.input.pause_recording();
            view.refresh_state();
        }
        self.sync_tray();
    }

    fn set_task(&mut self, task: Task) {
        // Both the input-release signal and the final report can say
        // Stopped. Only the latter retires the session writer.
        self.controls.finishing_session = task == Task::Stopped && self.engine.run.is_some();
        if let Some(v) = self.preview.as_mut() {
            v.input.task = task;
            v.recorder
                .configure(&self.controls, self.engine.sharing_desktop());
            v.refresh_state();
            // A command typed while the worker was closing can become
            // available now. Refresh its menu without submitting it.
            if !v.panel.standalone() && (v.input.command().is_some() || v.picker.line.is_some()) {
                v.panel.source = None;
                v.refresh_picker(&self.controls);
            }
        } else {
            self.parked.task = task;
        }
        self.sync_tray();
    }

    pub(super) fn request_problem(&mut self, error: anyhow::Error) {
        let c = &self.controls;
        let message = if let Some(notice) = c.selection_notice() {
            notice.to_owned()
        } else if let Some(notice) = c.session_format_notice(&error) {
            notice.to_owned()
        } else if let Some(history) = error.downcast_ref::<agent::SpeechHistoryError>() {
            match history {
                agent::SpeechHistoryError::Incompatible => c.tr(
                    "会话含原声，请用 /model 切换兼容模型或 /new 新建会话",
                    "Voice history requires a compatible model. Use /model or /new",
                ),
                agent::SpeechHistoryError::Unavailable => c.tr(
                    "会话录音缺失或损坏，请恢复 JSONL 或用 /new 新建会话",
                    "Audio unavailable. Restore the JSONL or use /new",
                ),
            }
            .to_owned()
        } else if let Some(e) = error.downcast_ref::<agent::UnsupportedModality>() {
            format!(
                "{}   {:?}",
                c.tr("模型不支持此输入", "Unsupported input"),
                e.modality
            )
        } else if cyberhand::model_api::request_diagnostic(&error).is_some()
            || error.is::<agent::UnconfirmedAttachments>()
        {
            RequestFailure::classify(&error).report(c)["message"]
                .as_str()
                .unwrap()
                .to_owned()
        } else if c.selected.is_empty() {
            c.tr("请用 /model 选择主模型", "Choose a model with /model")
                .to_owned()
        } else {
            // Model endpoints and authentication errors may include
            // private URLs. Show only a short local diagnostic.
            let detail = error.to_string();
            if detail == "attachment read timed out" {
                c.tr(
                    "附件读取超时，草稿已保留",
                    "File read timed out. Draft kept",
                )
                .to_owned()
            } else if detail.starts_with("cannot attach ") {
                format!(
                    "{}  {}",
                    c.tr("无法添加附件", "Cannot attach"),
                    crate::controls::clean(detail.trim_start_matches("cannot attach "))
                )
            } else if detail.starts_with("missing API key for ")
                || detail.contains("API key environment variable")
                || detail.contains("provider key in auth.json")
            {
                c.tr(
                    "请检查模型密钥环境变量或 auth.json",
                    "Check the model key environment variable or auth.json",
                )
                .to_owned()
            } else if detail.contains("reload") {
                c.tr(
                    "配置已变更，请用 /reload 重读",
                    "Settings changed. Use /reload",
                )
                .to_owned()
            } else if detail.contains("task is busy") {
                c.tr("会话正被使用", "Conversation is busy").to_owned()
            } else if detail.contains("cannot open task") {
                c.tr(
                    "固定会话不可用，请用 /resume 切换",
                    "Pinned session unavailable. Use /resume",
                )
                .to_owned()
            } else if detail.contains("32 MiB") || detail.contains("64 parts") {
                c.tr("输入上限为 64 段、32 MiB", "Limit of 64 parts and 32 MiB")
                    .to_owned()
            } else if detail == "recording model changed" {
                c.tr(
                    "录音已保留，请切回原录音模型",
                    "Recording kept. Return to the original model",
                )
                .to_owned()
            } else if detail == "too many pending drafts" {
                c.tr(
                    "待发内容较多，草稿已保留。用 /unsent 取回未发输入",
                    "Draft kept. Use /unsent to recover earlier input",
                )
                .to_owned()
            } else if detail.contains("128 MiB") {
                c.tr(
                    "待发送附件超过 128 MiB，草稿已保留",
                    "Queued input exceeds 128 MiB. Draft kept",
                )
                .to_owned()
            } else if matches!(detail.as_str(), "request ended" | "request is stopping") {
                c.tr("任务已结束，草稿已保留", "Task ended. Draft kept")
                    .to_owned()
            } else {
                c.tr(
                    "请求未完成，请检查模型、配置和输入",
                    "Request failed. Check model, settings and input",
                )
                .to_owned()
            }
        };
        self.queue_problem(message);
    }

    pub(super) fn admitted(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.engine.preparing = false;
        let keep_open = self.engine.duplex().is_some()
            || self.controls.app.keep_open_after_send
            || (self.engine.remote_submission.is_some() && self.engine.preserve_draft);
        if self.engine.preserve_draft && self.engine.submitted_voice {
            // Only an automatic instruction owns a recording without
            // owning the editor. Keep it paused until Ready, so closing
            // the model or losing a pin leaves a retryable take. Consume
            // the accepted audio alone, including after a manual hide.
            self.finish_keyword_take();
        } else if !self.engine.preserve_draft {
            self.input_mut().activate(false);
            if let Some(v) = &mut self.preview {
                v.invalidate_edit();
            }
        }
        if let Some(v) = &mut self.preview {
            v.clear_recall();
        }
        if self.controls.available && !keep_open {
            self.execute(events, Command::Hide)?;
        }
        // Arm after automatic dismissal. A later explicit hide, mode
        // switch, stop or new take must permanently cancel this return.
        if self.engine.allow_next_take && self.controls.app.auto_record_next_turn {
            self.input_mut().arm_next_take();
        }
        self.input_mut().reattach = false;
        self.set_task(Task::Running);
        self.acknowledge_submission(Ok(()));
        Ok(())
    }

    /// A queued Continue or a typed turn can start immediately after an
    /// old writer exits. In that path there is no idle frame to release
    /// the previous binding. Adopt the worker's *admitted* route, even
    /// if the picker has already advanced again during file loading.
    fn bind_admitted_input(&mut self, destination: InputProfile) {
        if self.controls.bound_input.is_none()
            || self.input().device_state() != crate::audio::State::Off
        {
            // A real recording owns its service until it is submitted,
            // discarded or moved to /unsent. Merely being busy does not.
            return;
        }
        self.controls.bound_input = Some(destination);
        let voice = self.controls.voice();
        self.input_mut().set_voice(voice);
        // set_task configures an open editor. A hidden editor may be
        // restored before the event loop reaches its next idle callback.
        if let Some(resources) = &mut self.resources {
            resources
                .recorder
                .configure(&self.controls, self.engine.sharing_desktop());
        }
    }

    fn may_rearm(&self, pin: Option<&str>, origin: &InputProfile) -> bool {
        pin.is_some()
            && self.controls.app.pinned_session.as_deref() == pin
            && self.controls.same_recording_destination(origin)
    }

    // Use ordinary recording controls, including explicit submission.
    // Reveal a hidden editor before opening the microphone. An existing
    // editor can start a take without reclaiming keyboard focus.
    fn record_next_turn(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if !self.controls.app.auto_record_next_turn
            || self.controls.voice() != crate::input::Voice::Native
            || self.input().task != Task::Idle
            || self.engine.dictation.is_some()
            || self.pending_question()
            || self.snip.is_some()
            || self.encoding_snip
            || self.insertion_pending()
            || self.pasting.is_some()
            || self.menu.is_some()
        {
            return Ok(());
        }
        if self.preview.is_none() {
            self.show(events)?;
        }
        if let Some(view) = &mut self.preview
            && view.picker.line.is_none()
            && view.showcase.is_none()
            && (!view.panel.active() || view.panel.expires.is_some())
        {
            view.segment(crate::input::Segment::Begin);
        }
        Ok(())
    }

    pub fn agent_event(&mut self, events: &ActiveEventLoop, id: u64, signal: Signal) -> Result<()> {
        let Some(run) = self.engine.run.as_mut().filter(|r| r.id == id) else {
            if let Signal::EditorLoaded(_, _, Some(reply)) = signal {
                reply.reject("cancelled");
            }
            return Ok(());
        };
        match signal {
            Signal::Activity(posted) => {
                posted.store(false, Ordering::Release);
                // The admitted profile remains the grant for automatic
                // capture. New manual guidance follows the model that
                // actually became active, including a deferred switch.
                if run.admitted
                    && !run.stopping
                    && let Some(bound) = &self.controls.bound_input
                    && let Some(active) = run.control.active_profile()
                    && bound.model != active.model
                    && let Some(destination) = run.input.follow(&active)
                {
                    self.bind_admitted_input(destination);
                }
                self.sync_tray();
            }
            Signal::Duplex(state) => {
                if run.stopping || run.duplex.is_none() {
                    return Ok(());
                }
                run.duplex = Some(state);
                if let Some(v) = &mut self.preview {
                    v.input.duplex = Some((state, run.live_screen));
                    v.refresh_state();
                }
            }
            Signal::Interaction(interaction::Event::Ready { session, accept }) => {
                if run.stopping || accept.is_closed() {
                    return Ok(());
                }
                if self
                    .engine
                    .remote_submission
                    .as_ref()
                    .is_some_and(crate::remote::Receipt::expired)
                {
                    let _ = accept.send(Err(anyhow!("submission expired")));
                    return Ok(());
                }
                let destination = run.input.clone();
                // Isolate any unsubmitted recording first. Keep its samples
                // in the editor until the worker has actually accepted the pin.
                let parked = match self.suspended_voice_for(&destination) {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = accept.send(Err(error));
                        return Ok(());
                    }
                };
                let current = &self.controls.app.pinned_session;
                if current.is_none() {
                    let save = cyberhand_config::home().and_then(|home| {
                        Setting::Session {
                            previous: None,
                            id: session.clone(),
                        }
                        .save(&home)
                    });
                    if let Err(error) = save {
                        let _ = accept.send(Err(error));
                        return Ok(());
                    }
                    self.controls.app.pinned_session = Some(session);
                } else if current.as_ref() != Some(&session) {
                    let _ = accept.send(Err(anyhow!("conversation changed, reload settings")));
                    return Ok(());
                }
                // A concurrent stop can close admission while the session
                // pin is saved. Only clear input that reached the agent.
                if accept.send(Ok(())).is_err() {
                    return Ok(());
                }
                self.delivery = None;
                let run = self.engine.run.as_mut().unwrap();
                run.admitted = true;
                if let Some(query) = run.live_query.take() {
                    self.consume_live_query(&query);
                }
                self.engine.last_result = None;
                self.pending_problem = None;
                if let Some(parked) = parked {
                    self.shelve_recording(parked, destination);
                } else {
                    self.bind_admitted_input(destination);
                }
                self.admitted(events)?;
            }
            Signal::Interaction(interaction::Event::Present(presentation)) => {
                if !run.stopping && !presentation.reply.is_closed() {
                    self.present(events, *presentation)?;
                }
            }
            Signal::Interaction(interaction::Event::PresentationCancelled) => {
                self.cancel_presentation()?;
            }
            Signal::Interaction(interaction::Event::Stopped) => {
                let admitted = run.admitted;
                if !admitted {
                    return Ok(());
                }
                self.stop_request();
                // Native input is released before this event. Do not leave
                // the editor showing Stop while a private report is pending.
                self.engine.preparing = false;
                self.set_task(Task::Stopped);
                if self.preview.is_none() {
                    self.show(events)?;
                }
            }
            Signal::EditorLoaded(key, message, reply) => self.editor_loaded(key, message, reply),
            Signal::Finished(result) => {
                let admitted = run.admitted;
                let duplex = run.duplex.is_some();
                let cancelled_input = !run.admitted && run.stopping;
                if duplex {
                    self.parked.duplex = None;
                    if let Some(v) = &mut self.preview {
                        v.input.duplex = None;
                        v.refresh_state();
                    }
                }
                // The agent waits for speak's playback receipt. A
                // cancelled receipt, an in-flight edit or a stop racing
                // the final handoff must never open the microphone.
                let can_record = !duplex
                    && admitted
                    && !run.stopping
                    && !self.engine.preparing
                    && self.engine.playback.is_none()
                    && result.as_ref().is_ok_and(|report| {
                        report["status"] == "done" && report["completed"] == true
                    });
                let state = run.control.compaction_state();
                let compact = run.control.pending_compaction().map(|request| {
                    // Read the active route before retiring the worker.
                    // Duplex has one fixed route and no HTTP selection.
                    let origin = if duplex {
                        Some(run.input.clone())
                    } else {
                        run.guidance_input()
                    };
                    (request, origin)
                });
                let result = result.map(|report| {
                    let stopped = report["reason"] == "user_stop";
                    if admitted {
                        self.engine.last_result = Some(TurnResult {
                            request_id: run.request_id.clone(),
                            report,
                            failure: None,
                        });
                    }
                    stopped
                });
                if admitted && let Err(error) = &result {
                    let failure = RequestFailure::classify(error);
                    self.engine.last_result = Some(TurnResult {
                        request_id: run.request_id.clone(),
                        report: failure.report(&self.controls),
                        failure: Some(failure),
                    });
                }
                let recording_grant = can_record
                    .then(|| (self.controls.app.pinned_session.clone(), run.input.clone()));
                self.engine.run = None;
                // Stopping does not wait for cloud files. Detach all
                // unaccepted snapshots now so late jobs cannot send to
                // another turn, reopen it or clear its editor.
                self.retire_guidance();
                let next_take = self.input_mut().disarm_next_take()
                    && can_record
                    && self
                        .outbox
                        .count_for(self.controls.app.pinned_session.as_deref())
                        == 0;
                self.context.invalidate();
                self.context.last = state.map(|state| match state {
                    s if s.active() && result.is_err() => CompactionState::Failed,
                    s if s.active() => CompactionState::Cancelled,
                    s => s,
                });
                self.engine.playback = None;
                self.engine.preparing = false;
                let rejected_remote = !admitted && self.engine.remote_submission.is_some();
                // A queued Continue belongs to the replacement request,
                // never to the closing report that just released the pin.
                if self.engine.resume_after_stop.is_none() || result.is_err() {
                    self.acknowledge_submission(Err(if cancelled_input {
                        "cancelled"
                    } else if result.as_ref().is_err_and(|e| e.is::<ReloadRequired>()) {
                        "reload_required"
                    } else {
                        "input_rejected"
                    }));
                }
                if admitted {
                    let stopped = !matches!(result, Ok(false));
                    if stopped {
                        if self
                            .delivery
                            .as_ref()
                            .is_some_and(|view| view.transcription.is_some())
                        {
                            self.engine.dictation = None;
                        }
                        self.delivery = None;
                    }
                    self.input_mut().reattach = stopped
                        && self.engine.last_result.as_ref().is_some_and(|turn| {
                            turn.report["unconfirmed_attachments"]
                                .as_u64()
                                .is_some_and(|n| n > 0)
                        });
                    self.set_task(if stopped && !duplex {
                        Task::Stopped
                    } else {
                        Task::Idle
                    });
                }
                if let Err(error) = result {
                    self.engine.resume_after_stop = None;
                    if !rejected_remote && !cancelled_input {
                        self.request_problem(error);
                    }
                } else if let Some(command) = self.engine.resume_after_stop.take() {
                    return self.execute(events, command);
                } else if let Some((request, origin)) = compact
                    && matches!(result, Ok(false))
                {
                    // The final response can beat the next tool boundary.
                    // Complete the accepted request without stealing focus
                    // from another app or overwriting an open picker.
                    if origin
                        .context("missing compaction origin")
                        .and_then(|profile| {
                            self.start_compaction_for(
                                compaction::Request::Manual(request.focus),
                                None,
                                false,
                                profile,
                            )
                        })
                        .is_err()
                    {
                        self.context.last = Some(CompactionState::Failed);
                    }
                }
                if next_take && let Some((pin, origin)) = recording_grant {
                    self.release_profile();
                    // A deferred reload may have repinned or replaced a
                    // deployment. The old turn cannot authorize capture in
                    // that conversation or a live upload to the new service.
                    if self.may_rearm(pin.as_deref(), &origin) {
                        self.record_next_turn(events)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_keeps_its_channel_but_tracks_its_own_latest_settings() -> Result<()> {
        let home = tempfile::tempdir()?;
        let configure = |port| {
            let catalog = serde_json::json!({"providers":{"p":{
                "api":"openai-responses","base_url":format!("http://127.0.0.1:{port}/v1"),
                "models":[
                    {"id":"a","input":["text","audio"],"efforts":["low","high"],"speeds":["fast","standard"],"supports_persistent":true},
                    {"id":"b","input":["text","audio"],"efforts":["max"],"speeds":["ultrafast"]}
                ]
            }}});
            std::fs::write(home.path().join("models.json"), catalog.to_string())
        };
        configure(11111)?;
        std::fs::write(
            home.path().join("app.json"),
            r#"{"model":"p/a","efforts":{"p/a":"high"},"speeds":{"p/a":"fast"}}"#,
        )?;
        let mut app = App::default();
        app.controls.load(home.path())?;
        app.input_mut().set_voice(crate::input::Voice::Native);
        assert!(app.input_mut().begin_speech());
        app.input_mut().pause_recording();
        let select = |id: &str| Command::Apply(Setting::Model(id.into()), false);
        app.change_profile(select("p/b"))?;
        app.change_profile(Command::Apply(
            Setting::Speed("p/b".into(), Some("ultrafast".into())),
            false,
        ))?;
        let original = app.controls.submission_profile(true);
        assert_eq!(original.model, "p/a");
        assert_eq!(original.effort.as_deref(), Some("high"));
        assert_eq!(original.speed.as_deref(), Some("fast"));
        assert_eq!(app.controls.submission_profile(false).model, "p/b");
        app.change_profile(select("p/a"))?;
        app.change_profile(Command::Apply(
            Setting::Effort("p/a".into(), Some("low".into())),
            false,
        ))?;
        app.change_profile(Command::Apply(
            Setting::Speed("p/a".into(), Some("standard".into())),
            false,
        ))?;
        app.controls.app.ultrahand = Some(true);
        app.controls.app.persistent = Some(true);
        let active = app.controls.submission_profile(true);
        assert_eq!(active.effort.as_deref(), Some("low"));
        assert_eq!(active.speed.as_deref(), Some("standard"));
        assert!(active.ultrahand && active.persistent);
        assert!(!app.channel_pending(None));
        configure(22222)?;
        let next = app
            .controls
            .refreshed(home.path(), &cyberhand_config::Config::read(home.path())?)?;
        app.controls.adopt_profiles(next);
        assert!(app.channel_pending(None));
        assert!(
            app.controls
                .submission_profile(true)
                .loaded
                .for_turn(home.path(), "p/a")
                .is_err()
        );
        let notice = app.pending_profile_label().unwrap();
        assert!(!notice.contains("127.0.0.1"));
        Ok(())
    }

    #[test]
    fn queued_text_or_continue_releases_a_retired_live_microphone_route() -> Result<()> {
        let home = tempfile::tempdir()?;
        std::fs::write(
            home.path().join("models.json"),
            r#"{
            "providers":{
              "live":{"api":"qwen-realtime","base_url":"ws://127.0.0.1:9/live",
                "models":[{"id":"a","input":["text","live_audio","live_video"]}]},
              "http":{"base_url":"http://127.0.0.1:9/v1",
                "models":[{"id":"b","input":["text","audio"]},{"id":"c"}]}
            }}"#,
        )?;
        let mut app = App::default();
        app.controls.load(home.path())?;
        let select = |id: &str| Command::Apply(Setting::Model(id.into()), false);
        app.change_profile(select("live/a"))?;
        assert!(app.controls.live_audio().is_some());
        // No idle callback occurs between preemption and admission.
        app.engine.preparing = true;
        app.change_profile(select("http/b"))?;
        let admitted = app.controls.chosen_input();
        app.change_profile(select("http/c"))?;
        assert!(app.controls.live_audio().is_some());
        app.bind_admitted_input(admitted);
        assert!(app.controls.live_audio().is_none());
        assert_eq!(app.controls.bound_input.as_ref().unwrap().model, "http/b");
        assert_eq!(app.controls.selected, "http/c");
        assert_eq!(app.controls.voice(), crate::input::Voice::Native);
        assert!(app.input_mut().begin_speech());
        app.bind_admitted_input(app.controls.chosen_input());
        assert_eq!(app.controls.bound_input.as_ref().unwrap().model, "http/b");
        app.input_mut().discard_recording();
        app.engine.preparing = false;
        app.release_profile();
        assert_eq!(app.controls.voice(), crate::input::Voice::Unavailable);
        Ok(())
    }

    #[test]
    fn result_hints_use_typed_facts_without_exposing_the_prompt_or_url() {
        let c = Controls::default();
        let private = "401 https://private.invalid/secret";
        let unknown = RequestFailure::classify(&anyhow!(private)).report(&c);
        assert_eq!(unknown["reason"], "request_failed");
        assert!(unknown.get("http_status").is_none());
        assert!(!unknown.to_string().contains(private));
        let limit = anyhow::Error::new(cyberhand::model_api::ContextOverflow).context(private);
        let failure = RequestFailure::classify(&limit);
        let report = crate::remote::public_result(failure.report(&c));
        assert_eq!(report["reason"], "context_limit");
        assert!(report["message"].as_str().unwrap().contains("/compact"));
        assert!(!report.to_string().contains(private));
        let mut app = App::default();
        app.engine.last_result = Some(TurnResult {
            request_id: "failed".into(),
            report,
            failure: Some(failure),
        });
        let status = app.last_failure().unwrap();
        assert!(status.advice(&app.controls).contains("/compact"));
        assert!(!serde_json::to_string(&status).unwrap().contains(private));
        app.switched_pin(Some("previous".to_owned()), true);
        assert!(app.last_failure().is_none());
    }

    #[test]
    fn automatic_capture_expires_on_pin_or_destination_change_but_not_effort() -> Result<()> {
        let home = tempfile::tempdir()?;
        let pin = "6b3ebc54-6a91-4d28-98df-ee938d3d122e";
        let install = |port| {
            std::fs::write(home.path().join("models.json"), serde_json::json!({
            "providers":{"local":{"base_url":format!("http://127.0.0.1:{port}/v1"), "models":[
                {"id":"voice","input":["text","audio"],"efforts":["low","high"]}
            ]}}
        }).to_string())
        };
        install(11111)?;
        std::fs::write(home.path().join("app.json"), r#"{"model":"local/voice"}"#)?;
        let mut app = App::default();
        app.controls.load(home.path())?;
        app.controls.app.pinned_session = Some(pin.into());
        let grant = app.controls.chosen_input();
        app.controls.select(
            &Setting::Effort("local/voice".into(), Some("high".into())),
            None,
        )?;
        assert!(app.may_rearm(Some(pin), &grant));
        assert!(!app.may_rearm(None, &grant));
        assert!(!app.may_rearm(Some("another"), &grant));
        install(22222)?;
        app.controls.load(home.path())?;
        app.controls.app.pinned_session = Some(pin.into());
        assert!(!app.may_rearm(Some(pin), &grant));
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_admission_releases_the_turn_before_a_native_read_returns() -> Result<()> {
        use std::time::Duration;
        let (cancel, cancelled) = oneshot::channel();
        let (started, ready) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let (late, dropped) = oneshot::channel();
        let job = tokio::spawn(read_initial(cancelled, move |tx| {
            let _ = started.send(());
            let _ = resume.blocking_recv();
            let _ = late.send(tx.is_closed());
            Ok("late content")
        }));
        ready.await?;
        drop(cancel);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), job)
                .await??
                .is_err()
        );
        release.send(()).unwrap();
        assert!(dropped.await?);
        let (_keep, pending) = oneshot::channel();
        assert_eq!(read_initial(pending, |_| Ok("next")).await?, "next");
        Ok(())
    }

    #[test]
    fn spoken_instruction_and_attachments_keep_distinct_roles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("music.mp3");
        std::fs::write(&path, b"mp3")?;
        let (tx, recording) = oneshot::channel();
        tx.send(b"speech".to_vec()).unwrap();
        let message = Draft {
            recording: Some(Spoken::recorded(recording, None)),
            parts: vec![
                Fragment::File(path),
                Fragment::Image(b"image".as_slice().into()),
            ],
        }
        .load()?;
        assert!(message.voice);
        assert!(matches!(&message.content[..],
            [Part::Audio{mime, data}, Part::Audio{data: music, ..}, Part::Image{data: image, ..}]
            if mime=="audio/wav" && data == b"speech" && music == b"mp3" && image == b"image"
        ));
        Ok(())
    }

    #[test]
    fn failed_capture_or_missing_file_cannot_send_part_of_a_draft() {
        let (tx, rx) = oneshot::channel();
        drop(tx);
        assert!(
            Draft {
                recording: Some(Spoken::recorded(rx, None)),
                parts: vec![Fragment::Text("test".into())],
            }
            .load()
            .is_err()
        );
        assert!(
            Draft {
                recording: None,
                parts: vec![
                    Fragment::Text("test".into()),
                    Fragment::File(PathBuf::new())
                ],
            }
            .load()
            .is_err()
        );
    }

    #[test]
    fn exit_protects_voice_only_drafts_and_parked_recordings() {
        for voice in [crate::input::Voice::Native, crate::input::Voice::Dictation] {
            let mut app = App::default();
            app.parked.set_voice(voice);
            assert!(!app.confirm_exit());
            assert!(app.parked.begin_speech());
            assert!(app.confirm_exit());
            app.parked.pause_recording();
            assert!(app.confirm_exit());
            assert!(app.parked.toggle_voice());
            assert!(app.parked.empty() && app.confirm_exit());
            app.parked.discard_recording();
            assert!(!app.confirm_exit());
        }
    }

    #[test]
    fn late_failures_stay_hidden_and_do_not_cross_conversations() {
        let mut app = App::default();
        app.request_problem(anyhow!("background error"));
        app.flush_problem();
        assert!(app.preview.is_none() && app.pending_problem.is_some());
        app.controls.app.pinned_session = Some(uuid::Uuid::new_v4().to_string());
        app.switched_pin(None, true);
        assert!(app.pending_problem.is_none());
    }

    #[test]
    fn pending_dictation_cancels_on_drop_and_ignores_late_replies() {
        let mut app = App::default();
        let (tx, mut rx) = oneshot::channel();
        app.engine.dictation = Some(Dictation {
            id: 42,
            cancel: Some(tx),
        });
        app.transcript(41, Ok("stale".into()));
        assert_eq!(app.engine.dictation.as_ref().unwrap().id, 42);
        app.stop_request();
        assert_eq!(rx.try_recv(), Ok(()));
        app.transcript(42, Ok("stale".into()));
        assert!(app.input().empty());
    }
}
