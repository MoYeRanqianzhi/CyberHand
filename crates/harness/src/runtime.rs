//! The window thread owns drafts and session selection. A request owns its
//! runtime, native handles and task control. The only path back to a window
//! carries a monotonically increasing request number.
use crate::{
    audio::Recording,
    controls::{AppSettings, Controls, Transcription},
    tray::Event,
};
use anyhow::{Context, Result, anyhow, ensure};
use cyberhand::agent::{
    self, Message, Part,
    interaction::{self, Control, Interaction},
};
use cyberhand_config::{Config, Stop};
use std::{path::PathBuf, thread, time::Duration};
use tokio::sync::oneshot;
use winit::event_loop::EventLoopProxy;

pub enum Fragment {
    Text(String),
    File(PathBuf),
    Image(std::sync::Arc<[u8]>),
}

pub struct Draft {
    pub parts: Vec<Fragment>,
    pub recording: Option<Recording>,
}

impl Draft {
    // Read only after an explicit submission. A missing attachment must
    // fail the whole request, never silently turn into text-only input.
    fn load(self) -> Result<Message> {
        let mut content = Vec::new();
        let mut remaining = 32usize << 20;
        let voice = self.recording.is_some();
        if let Some(take) = self.recording {
            let data = take.blocking_recv().context("recording unavailable")?;
            remaining = remaining
                .checked_sub(data.len())
                .context("recording too large")?;
            content.push(Part::Audio {
                mime: "audio/wav".into(),
                data,
            });
        }
        ensure!(
            (1..=64).contains(&(content.len() + self.parts.len())),
            "expected 1 to 64 parts"
        );
        for item in self.parts {
            let part = match item {
                Fragment::Text(text) => Part::Text { text },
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
            let size = match &part {
                Part::Text { text } | Part::Document { text } => text.len(),
                Part::Image { data, .. } | Part::Audio { data, .. } | Part::Video { data, .. } => {
                    data.len()
                }
            };
            remaining = remaining
                .checked_sub(size)
                .context("message exceeds 32 MiB")?;
            content.push(part);
        }
        Ok(Message { content, voice })
    }
}

pub enum Signal {
    Interaction(interaction::Event),
    Guidance(Result<Message>),
    Finished(Result<bool>),
}

pub struct Run {
    pub id: u64,
    pub control: Control,
    pub admitted: bool,
    pub stopping: bool,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.control.stop();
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
    pub run: Option<Run>,
    pub preparing: bool,
    pub(super) preserve_draft: bool,
    pub dictation: Option<Dictation>,
    pub playback: Option<crate::speech::Playback>,
    pub(crate) sequence: u64,
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

impl Engine {
    fn proxy(&self) -> Result<EventLoopProxy<Event>> {
        self.proxy.clone().context("missing desktop event loop")
    }

    pub fn submit(&mut self, controls: &Controls, draft: Draft, steer: bool) -> Result<()> {
        ensure!(!self.preparing, "submission already pending");
        let proxy = self.proxy()?;
        if steer {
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
            ensure!(!controls.selected.is_empty(), "choose a model with /model");
            let model = controls.selected.clone();
            let effort = controls.level.clone();
            let session = controls.app.pinned_session.clone();
            self.sequence += 1;
            let id = self.sequence;
            let ui_proxy = proxy.clone();
            let (control, ui) = Interaction::new(controls.app.speech.is_some(), move |message| {
                ui_proxy
                    .send_event(Event::Agent(id, Signal::Interaction(message)))
                    .map_err(|_| anyhow!("desktop event loop closed"))
            });
            let ui = if controls.app.glass_cursor {
                ui.with_pointer_painter(crate::pointer::paint)
            } else {
                ui
            };
            let worker = thread::Builder::new()
                .name("cyberhand-agent".into())
                .stack_size(8 << 20)
                .spawn(move || {
                    let start = || -> Result<bool> {
                        let home = cyberhand_config::home()?;
                        let app: AppSettings = cyberhand_config::read_jsonc(&home, "app")?;
                        ensure!(
                            app.pinned_session == session,
                            "pinned session changed, use /reload"
                        );
                        let mut config = Config::read(&home)?;
                        config.agent.model = model;
                        config.agent.effort = effort;
                        let options = agent::Options {
                            session,
                            ..Default::default()
                        };
                        let input = draft.load()?;
                        let result = runtime()?
                            .block_on(agent::run_interactive(home, config, options, input, ui))?;
                        Ok(result["reason"] == "user_stop")
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(start))
                        .unwrap_or_else(|_| Err(anyhow!("agent worker stopped unexpectedly")));
                    let _ = proxy.send_event(Event::Agent(id, Signal::Finished(result)));
                })?;
            self.run = Some(Run {
                id,
                control,
                admitted: false,
                stopping: false,
                worker: Some(worker),
            });
        }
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
                            result = async { transcribe(&service,take.await?).await } => result,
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

// Only completed microphone takes reach the recognition service. The body
// has one file field and no model, attachments, draft text or session ID.
async fn transcribe(service: &Transcription, mut wav: Vec<u8>) -> Result<String> {
    use zeroize::Zeroize;
    let (url, local) = crate::voice::endpoint(&service.url, false)?;
    let key = std::env::var(&service.api_key_env).context("missing transcription credential")?;
    ensure!(!key.trim().is_empty(), "empty transcription credential");
    let boundary = uuid::Uuid::new_v4().simple().to_string();
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes();
    body.reserve(wav.len() + 48);
    body.extend_from_slice(&wav);
    wav.as_mut_slice().zeroize();
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if local {
        client = client.no_proxy();
    }
    let mut response = client
        .build()?
        .post(url)
        .bearer_auth(key)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "transcription HTTP {}",
        response.status()
    );
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            data.len() + chunk.len() <= 128 << 10,
            "transcription response too large"
        );
        data.extend_from_slice(&chunk);
    }
    #[derive(serde::Deserialize)]
    struct Transcript {
        text: String,
    }
    let result: Transcript = serde_json::from_slice(&data)?;
    ensure!(!result.text.trim().is_empty(), "no speech recognized");
    Ok(result.text)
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
    pub fn submit(&mut self, events: &ActiveEventLoop, action: Option<Action>) -> Result<()> {
        let result = self.prepare(action);
        if let Err(error) = result {
            self.request_problem(events, error)?;
        }
        Ok(())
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
            view.input.cancel_voice();
            view.update();
            self.engine
                .transcribe(service, take, self.controls.stop.clone())?;
            view.notice("正在转写…", "Transcribing…");
            return Ok(());
        }
        let mut parts = Vec::new();
        let mut recording = None;
        if action.is_some() {
            let view = self.preview.as_mut().context("missing input")?;
            if view.input.voice_seconds().is_some() {
                recording = Some(view.recorder.export()?);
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
            parts.push(Fragment::Text(
                "Continue the stopped task. Verify any partial effects before resuming.".into(),
            ));
        }
        self.engine.submit(
            &self.controls,
            Draft { parts, recording },
            action == Some(Action::Steer),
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
        if let Ok(text) = result {
            if v.input.insert_plain(&text) {
                v.update();
            } else {
                v.notice(
                    "无法插入转写，请检查光标或长度",
                    "Cannot insert transcript. Check the selection",
                );
            }
        } else {
            v.notice("转写未完成，草稿已保留", "Dictation failed. Draft kept");
        }
    }

    pub fn stop_request(&mut self) {
        if self.engine.run.as_ref().is_some_and(|r| r.stopping) {
            return;
        }
        self.listener = None;
        self.engine.stop();
        self.delivery = None;
        if let Some(view) = &mut self.preview {
            view.input.cancel_voice();
        }
        if self.engine.run.as_ref().is_some_and(|r| r.admitted) {
            self.set_task(Task::Stopping);
        } else if let Some(view) = &mut self.preview {
            view.update();
        }
    }

    fn set_task(&mut self, task: Task) {
        if let Some(v) = self.preview.as_mut() {
            v.input.task = task;
            v.update();
            // A command typed while the worker was closing can become
            // available now. Refresh its menu without submitting it.
            if let Some(text) = v.input.command() {
                v.panel = Panel::query(&self.controls, task, text);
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
        let message = if let Some(e) = error.downcast_ref::<agent::UnsupportedModality>() {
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
        if !self.engine.preserve_draft {
            let input = self
                .preview
                .as_mut()
                .map_or(&mut self.parked, |v| &mut v.input);
            input.activate(false);
        }
        self.set_task(Task::Running);
        if self.controls.available {
            self.execute(events, Command::Hide)?;
        }
        Ok(())
    }

    pub fn agent_event(&mut self, events: &ActiveEventLoop, id: u64, signal: Signal) -> Result<()> {
        let Some(run) = self.engine.run.as_mut().filter(|r| r.id == id) else {
            return Ok(());
        };
        match signal {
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
                // Retain the previous result until admission succeeds.
                // A failed draft should never dismiss a deliverable.
                self.delivery = None;
                run.admitted = true;
                self.admitted(events)?;
                let _ = accept.send(Ok(()));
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
            }
            Signal::Guidance(message) => {
                self.engine.preparing = false;
                if !run.stopping {
                    match message.and_then(|m| run.control.steer(m)) {
                        Ok(()) => self.admitted(events)?,
                        Err(error) => self.request_problem(events, error)?,
                    }
                }
            }
            Signal::Finished(result) => {
                let admitted = run.admitted;
                self.engine.run = None;
                self.engine.playback = None;
                self.engine.preparing = false;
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
                    self.set_task(if stopped { Task::Stopped } else { Task::Idle });
                }
                if let Err(error) = result {
                    self.request_problem(events, error)?;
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
            recording: Some(recording),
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
                recording: Some(rx),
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
