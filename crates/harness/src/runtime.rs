//! The window thread owns drafts and session selection. A request owns its
//! runtime, native handles and task control. The only path back to a window
//! carries a monotonically increasing request number.
use crate::{
    audio::{Recording, Spoken},
    controls::{AppSettings, CallMode, Controls},
    transcription::Transcription,
    tray::Event,
};
use anyhow::{Context, Result, anyhow, ensure};
use cyberhand::agent::{
    self, Message, Part, compaction,
    interaction::{self, CompactionState, Control, Interaction},
};
use cyberhand_config::{Config, Modality, Stop};
use std::{path::PathBuf, thread};
use tokio::sync::oneshot;
use winit::event_loop::EventLoopProxy;

pub const CONTINUE: &str = "Continue the stopped task. Verify any partial effects before resuming.";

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
    // Read only after an explicit submission. A missing attachment must
    // fail the whole request, never silently turn into text-only input.
    fn load(self) -> Result<Message> {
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

pub enum Signal {
    Duplex(crate::audio::duplex::State),
    Skydive(agent::skydive::Event),
    Interaction(interaction::Event),
    Guidance(Result<Message>),
    Finished(Result<serde_json::Value>),
}

pub struct Run {
    pub id: u64,
    pub live_screen: bool,
    pub call: Option<CallMode>,
    pub skydive: Option<agent::skydive::Control>,
    pub display: Option<cyberhand_computer_use::desktop::Display>,
    pub duplex: Option<crate::audio::duplex::State>,
    // External guidance can outlive the process that assigned a local
    // event sequence number. An opaque ID avoids reuse across restarts.
    pub request_id: String,
    pub control: Control,
    pub admitted: bool,
    pub stopping: bool,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.control.force_stop();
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
    pub conversation: interaction::Conversation,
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
    pub(super) submitting_voice: bool,
    pub(super) remote_submission: Option<oneshot::Sender<serde_json::Value>>,
    // A request ID is valid for one admitted turn. Keep just its final
    // report so a command-line caller can poll after the worker exits.
    // A rejected attachment must not evict the preceding result.
    pub(super) last_result: Option<(String, serde_json::Value)>,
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
#[derive(PartialEq, Eq)]
pub enum Submission {
    Start,
    Steer,
    LiveScreen,
    Call(CallMode, Option<cyberhand_computer_use::desktop::Display>),
}

impl Engine {
    pub fn skydive(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.skydive.is_some())
    }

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

    pub fn submit(&mut self, controls: &Controls, draft: Draft, mode: Submission) -> Result<()> {
        ensure!(!self.preparing, "submission already pending");
        ensure!(self.duplex().is_none(), "voice call active");
        let proxy = self.proxy()?;
        let voice = draft.recording.is_some();
        if mode == Submission::Steer {
            let run = self.run.as_ref().context("request ended")?;
            ensure!(run.admitted && !run.stopping, "request is stopping");
            let id = run.id;
            thread::Builder::new()
                .name("guidance".into())
                .spawn(move || {
                    let _ = proxy.send_event(Event::Agent(id, Signal::Guidance(draft.load())));
                })?;
        } else {
            ensure!(self.run.is_none(), "wait for the current request to finish");
            ensure!(!controls.failed, "check settings and /reload");
            let live = mode == Submission::LiveScreen;
            let (call, display) = match mode {
                Submission::Call(call, display) => (Some(call), display),
                _ => (None, None),
            };
            let skydive = matches!(call, Some(CallMode::Skydive { .. }));
            let duplex = match call {
                Some(CallMode::Skydive { .. }) => {
                    let route = controls.skydive().context("missing Skydive profile")?;
                    Some((None, route.clone(), controls.app.microphone.clone()))
                }
                Some(CallMode::Duplex(_)) => {
                    let (speech, route) = controls.duplex().context("invalid duplex profile")?;
                    Some((
                        Some(speech.voice.clone()),
                        route,
                        controls.app.microphone.clone(),
                    ))
                }
                None => None,
            };
            let model = duplex
                .as_ref()
                .map_or(&controls.selected, |(_, r, _)| &r.profile)
                .clone();
            ensure!(!model.is_empty(), "choose a model with /model");
            let phase = duplex
                .as_ref()
                .map(|_| crate::audio::duplex::State::Connecting);
            let live_screen = live || call.is_some_and(CallMode::screen);
            let endpoint = (live_screen && !skydive)
                .then(|| {
                    controls
                        .live_screen_endpoint()
                        .context("model does not support live screen sharing")
                        .map(str::to_owned)
                })
                .transpose()?;
            let effort = if skydive {
                controls.app.efforts.get(&model).cloned().flatten()
            } else {
                controls.level.clone()
            };
            let smooth = controls.app.smooth_pointer;
            let session = controls.app.pinned_session.clone();
            self.sequence += 1;
            let id = self.sequence;
            let ui_proxy = proxy.clone();
            let (control, ui) = Interaction::new(controls.app.speech.is_some(), move |message| {
                ui_proxy
                    .send_event(Event::Agent(id, Signal::Interaction(message)))
                    .map_err(|_| anyhow!("desktop event loop closed"))
            });
            let ui = ui
                .with_harness_skill()
                .with_conversation(self.conversation.clone());
            let preferences = skydive.then(|| controls.app.skydive_settings.clone());
            let (sky, ui) = if let Some(CallMode::Skydive {
                microphone,
                system_audio,
            }) = call
            {
                let signal = proxy.clone();
                let (sky, interface) = agent::skydive::Interface::new(microphone, move |message| {
                    signal
                        .send_event(Event::Agent(id, Signal::Skydive(message)))
                        .map_err(|_| anyhow!("desktop event loop closed"))
                });
                let mut interface = interface
                    .with_settings(preferences.clone().unwrap())?
                    .with_display(display.context("select a display before sharing")?);
                if system_audio {
                    interface = interface
                        .with_system_audio(Box::new(crate::audio::duplex::SystemAudio::default()));
                }
                (Some(sky), ui.with_skydive(interface))
            } else {
                (None, ui)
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
            let worker = thread::Builder::new()
                .name("cyberhand-agent".into())
                .stack_size(8 << 20)
                .spawn(move || {
                    let start = || -> Result<serde_json::Value> {
                        let home = cyberhand_config::home()?;
                        let app: AppSettings = cyberhand_config::read_jsonc(&home, "app")?;
                        ensure!(
                            app.pinned_session == session,
                            "pinned session changed, use /reload"
                        );
                        let mut config = Config::read(&home)?;
                        let ui = if let Some(endpoint) = endpoint {
                            ensure!(
                                config
                                    .models
                                    .get(&model)
                                    .is_some_and(|m| m.supports_input(Modality::LiveVideo)
                                        && m.base_url == endpoint),
                                "screen sharing destination changed, use /reload"
                            );
                            ui.with_live_screen()
                        } else if skydive {
                            ui.with_live_screen()
                        } else {
                            ui
                        };
                        // The same task policy applies to direct input,
                        // delegated screen work and child agents.
                        config.cursor.smooth = smooth;
                        config.agent.model = model;
                        config.agent.effort = effort;
                        let options = agent::Options {
                            session,
                            ..Default::default()
                        };
                        if let Some((voice, route, mic)) = duplex {
                            let signal = proxy.clone();
                            let mut audio =
                                crate::audio::duplex::Audio::new(mic.clone(), move |state| {
                                    let _ =
                                        signal.send_event(Event::Agent(id, Signal::Duplex(state)));
                                });
                            let Some(voice) = voice else {
                                // The RTC destination is independent of the provider's
                                // language endpoint and of any configured TTS service.
                                ensure!(
                                    home == route.home
                                        && app.skydive.as_ref() == Some(&route.profile)
                                        && preferences.as_ref() == Some(&app.skydive_settings)
                                        && app.microphone == mic
                                        && config
                                            .models
                                            .get(&route.profile)
                                            .and_then(|m| m.skydive_call_endpoint())
                                            == Some(route.endpoint.as_str()),
                                    "Skydive destination changed, use /reload"
                                );
                                audio.use_rtp();
                                return runtime()?
                                    .block_on(agent::duplex::skydive(
                                        home,
                                        config,
                                        options,
                                        ui,
                                        Box::new(audio),
                                    ))
                                    .map(super::remote::public_result);
                            };
                            ensure!(
                                home == route.home
                                    && config.agent.model == route.profile
                                    && config.models.get(&route.profile).is_some_and(|m| m
                                        .base_url
                                        == route.endpoint
                                        && m.supports_input(Modality::LiveAudio)
                                        && m.output.contains(&Modality::LiveAudio))
                                    && app.speech.as_ref().is_some_and(|v| v.model
                                        == route.profile
                                        && v.voice == voice),
                                "voice destination changed, use /reload"
                            );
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
                        let input = draft.load()?;
                        runtime()?
                            .block_on(agent::run_interactive(home, config, options, input, ui))
                            .map(super::remote::public_result)
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(start))
                        .unwrap_or_else(|_| Err(anyhow!("agent worker stopped unexpectedly")));
                    let _ = proxy.send_event(Event::Agent(id, Signal::Finished(result)));
                })?;
            self.run = Some(Run {
                id,
                call,
                skydive: sky,
                display: None,
                live_screen,
                duplex: phase,
                request_id: uuid::Uuid::new_v4().to_string(),
                control,
                admitted: false,
                stopping: false,
                worker: Some(worker),
            });
        }
        self.submitting_voice = voice;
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
        }
        self.playback = None;
        self.dictation = None;
    }

    pub fn transcribe(
        &mut self,
        service: Transcription,
        take: Recording,
        live: Option<crate::transcription::Live>,
        stop: Stop,
    ) -> Result<u64> {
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
                            result = async { service.transcribe(take.await?, live).await } => result,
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
    palette::Panel,
    settings::Setting,
};
use winit::event_loop::ActiveEventLoop;

impl App {
    pub(super) fn call(
        &mut self,
        mode: CallMode,
        display: Option<cyberhand_computer_use::desktop::Display>,
    ) -> Result<()> {
        ensure!(
            self.preview.is_some()
                && self.input().empty()
                && !self.input().native()
                && self.input().device_state() == crate::audio::State::Off
                && !self.context.busy()
                && !self.pending_question()
                && !self.replaying()
                && self.engine.dictation.is_none()
                && !self.selecting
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
            Submission::Call(mode, display),
        )?;
        self.engine.preserve_draft = true;
        let v = self.preview.as_mut().unwrap();
        if matches!(mode, CallMode::Skydive { .. }) {
            v.input.begin_skydive();
        }
        v.input.duplex = Some((crate::audio::duplex::State::Connecting, mode));
        v.update();
        Ok(())
    }

    pub fn submit(&mut self, events: &ActiveEventLoop, action: Option<Action>) -> Result<()> {
        if let Err(error) = self.enqueue(action) {
            self.request_problem(events, error)?;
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
            let service = self
                .controls
                .app
                .transcription
                .clone()
                .context("no transcription service")?;
            let take = view.recorder.export()?;
            let live = view.recorder.live.take();
            view.input.pause_recording();
            view.update();
            self.engine
                .transcribe(service, take, live, self.controls.stop.clone())?;
            view.notice("正在转写…", "Transcribing…");
            return Ok(());
        }
        let mut parts = Vec::new();
        let mut recording = None;
        if action.is_some() {
            let view = self.preview.as_mut().context("missing input")?;
            if view.input.voice_seconds().is_some() {
                recording = Some(view.recorder.submit()?);
                view.input.pause_recording();
                view.update();
            }
            if !view.input.native() || recording.is_some() {
                parts = view.input.fragments();
            }
        }
        let resume = recording.is_none() && parts.is_empty();
        if resume {
            ensure!(self.input().task == Task::Stopped, "nothing to send");
            parts.push(Fragment::Text(CONTINUE.into()));
        }
        self.engine.submit(
            &self.controls,
            Draft { parts, recording },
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
        v.update();
        if let Ok(text) = result {
            if v.input.insert_literal(&text) {
                v.input.cancel_voice();
                v.update();
            } else {
                v.notice(
                    "无法插入转写，请检查光标或长度",
                    "Cannot insert transcript. Check the selection",
                );
            }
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
        }
        if self.engine.run.as_ref().is_some_and(|r| r.stopping) {
            return;
        }
        self.listener = None;
        self.engine.stop();
        self.close_delivery();
        if let Some(view) = &mut self.preview {
            view.input.pause_recording();
        }
        if self.engine.run.as_ref().is_some_and(|r| r.admitted) {
            self.set_task(Task::Stopping);
        } else if let Some(view) = &mut self.preview {
            view.update();
        }
    }

    pub fn emergency_stop(&mut self) {
        // Even a pending closing report or approval must be interruptible.
        // Suspend live keyword detection for this run so it cannot start
        // another task until the person explicitly re-enables listening.
        if self.engine.resume_after_stop.take().is_some() {
            self.engine.preparing = false;
        }
        if let Some(run) = &self.engine.run {
            run.control.force_stop();
        }
        self.set_voice_wake(false);
        self.engine.playback = None;
        self.engine.dictation = None;
        self.stop_request();
        if let Some(view) = &mut self.preview {
            view.input.pause_recording();
            view.update();
        }
        self.sync_tray();
    }

    fn set_task(&mut self, task: Task) {
        if let Some(v) = self.preview.as_mut() {
            v.input.task = task;
            v.recorder
                .configure(&self.controls, self.engine.sharing_desktop());
            v.update();
            // A command typed while the worker was closing can become
            // available now. Refresh its menu without submitting it.
            if v.input.command().is_some() || v.picker.line.is_some() {
                v.panel.source = None;
                v.refresh_picker(&self.controls);
            }
        } else {
            self.parked.task = task;
        }
        self.sync_tray();
    }

    pub(super) fn request_problem(
        &mut self,
        events: &ActiveEventLoop,
        error: anyhow::Error,
    ) -> Result<()> {
        let c = &self.controls;
        let message = if let Some(notice) = c.session_format_notice(&error) {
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
        } else if c.selected.is_empty() {
            c.tr("请用 /model 选择主模型", "Choose a model with /model")
                .to_owned()
        } else {
            // Model endpoints and authentication errors may include
            // private URLs. Show only a short local diagnostic.
            let detail = error.to_string();
            if detail.starts_with("cannot attach ") {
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
            } else if detail.contains("guidance")
                || detail.contains("request") && self.engine.run.is_some()
            {
                c.tr(
                    "上一条仍在处理，请稍后重试",
                    "Request pending. Try again shortly",
                )
                .to_owned()
            } else {
                c.tr(
                    "请求未完成，请检查模型、配置和输入",
                    "Request failed. Check model, settings and input",
                )
                .to_owned()
            }
        };
        self.panel(events, Panel::notice(message))
    }

    fn admitted(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.engine.preparing = false;
        let keep_open = self.engine.duplex().is_some()
            || self.controls.app.keep_open_after_send
            || (self.engine.remote_submission.is_some() && self.engine.preserve_draft);
        if !self.engine.preserve_draft {
            self.input_mut().activate(false);
        }
        if let Some(v) = &mut self.preview {
            v.recall = Default::default();
        }
        if self.controls.available && !keep_open {
            self.execute(events, Command::Hide)?;
        }
        // Arm after automatic dismissal. A later explicit hide, mode
        // switch, stop or new take must permanently cancel this return.
        if self.engine.submitting_voice && self.controls.app.auto_record_next_turn {
            self.input_mut().arm_next_take();
        }
        self.set_task(Task::Running);
        self.acknowledge_submission(true);
        Ok(())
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
            || self.selecting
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
            return Ok(());
        };
        match signal {
            Signal::Skydive(message) => {
                if !run.stopping && run.skydive.is_some() {
                    self.skydive_event(events, message)?;
                }
            }
            Signal::Duplex(state) => {
                if run.stopping || run.duplex.is_none() {
                    return Ok(());
                }
                run.duplex = Some(state);
                if let Some(v) = &mut self.preview {
                    v.input.duplex = run.call.map(|mode| (state, mode));
                    v.update();
                }
            }
            Signal::Interaction(interaction::Event::Ready { session, accept }) => {
                if run.stopping || accept.is_closed() {
                    return Ok(());
                }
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
                run.admitted = true;
                self.engine.last_result = None;
                self.admitted(events)?;
            }
            Signal::Interaction(interaction::Event::Present(presentation)) => {
                if !run.stopping && !presentation.reply.is_closed() {
                    self.present(events, *presentation)?;
                }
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
            Signal::Guidance(message) => {
                // A late file read from the cancelled turn must not unlock
                // an editor already committed to the next submission.
                if self.engine.resume_after_stop.is_none() {
                    self.engine.preparing = false;
                }
                if !run.stopping {
                    match message.and_then(|m| run.control.steer(m)) {
                        Ok(()) => self.admitted(events)?,
                        Err(_) if self.engine.remote_submission.is_some() => {
                            self.acknowledge_submission(false)
                        }
                        Err(error) => self.request_problem(events, error)?,
                    }
                } else {
                    self.acknowledge_submission(false);
                }
            }
            Signal::Finished(result) => {
                let admitted = run.admitted;
                let duplex = run.duplex.is_some();
                let skydive = run.skydive.is_some();
                let mut unconfirmed = false;
                if duplex {
                    self.parked.duplex = None;
                    self.parked.sky = None;
                    if let Some(v) = &mut self.preview {
                        v.input.duplex = None;
                        if let Some(call) = v.input.sky.take() {
                            unconfirmed = call.sending;
                            v.panel = Panel::default();
                            v.window.set_ime_allowed(true);
                        }
                        v.update();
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
                let compact = run.control.pending_compaction();
                let result = result.map(|report| {
                    let stopped = report["reason"] == "user_stop";
                    if admitted {
                        self.engine.last_result = Some((run.request_id.clone(), report));
                    }
                    stopped
                });
                if admitted && result.is_err() {
                    // Errors can contain private endpoint or device details.
                    // Keep diagnostics on the normal local presentation path.
                    self.engine.last_result = Some((
                        run.request_id.clone(),
                        serde_json::json!({"status":"error","completed":false}),
                    ));
                }
                self.engine.run = None;
                let next_take = self.input_mut().disarm_next_take() && can_record;
                self.context.invalidate();
                self.context.last = state.map(|state| match state {
                    s if s.active() && result.is_err() => CompactionState::Failed,
                    s if s.active() => CompactionState::Cancelled,
                    s => s,
                });
                self.engine.playback = None;
                self.engine.preparing = false;
                let rejected_remote = !admitted && self.engine.remote_submission.is_some();
                self.acknowledge_submission(false);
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
                        self.close_delivery();
                    }
                    self.set_task(if stopped && !duplex {
                        Task::Stopped
                    } else {
                        Task::Idle
                    });
                }
                if unconfirmed {
                    // The text is still a literal draft. A disconnect
                    // cannot establish whether the peer received it.
                    self.engine.resume_after_stop = None;
                    self.panel(
                        events,
                        Panel::notice(self.controls.tr(
                            "通话已结束，文字未获回执。重发前请先核对",
                            "Call ended without a receipt. Check before resending",
                        )),
                    )?;
                } else if let Err(error) = result {
                    self.engine.resume_after_stop = None;
                    if skydive {
                        self.skydive_problem(events, error)?;
                    } else if !rejected_remote {
                        self.request_problem(events, error)?;
                    }
                } else if let Some(command) = self.engine.resume_after_stop.take() {
                    return self.execute(events, command);
                } else if let Some(request) = compact
                    && matches!(result, Ok(false))
                {
                    // The final response can beat the next tool boundary.
                    // Complete the accepted request without stealing focus
                    // from another app or overwriting an open picker.
                    if self
                        .start_compaction(compaction::Request::Manual(request.focus), None, false)
                        .is_err()
                    {
                        self.context.last = Some(CompactionState::Failed);
                    }
                }
                if next_take {
                    self.record_next_turn(events)?;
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
