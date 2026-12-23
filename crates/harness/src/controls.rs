//! The tray and slash picker expose the same typed actions. Keep only
//! public catalog metadata here. Changing a selection neither opens auth
//! files nor rewrites a shared (possibly commented) configuration file.
use crate::{
    input::{Action, Task, Voice},
    settings::Setting,
    transcription::Transcription,
    wake::{Chord, Shortcut, Wake},
};
use anyhow::{Result, ensure};
use cyberhand_config::{Config, Modality};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

// Only the desktop application reads this file. Credentials are resolved
// by the worker at request time, never by the tray or command picker.
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub model: Option<String>,
    // A call has its own destination even when no main model is selected.
    pub skydive: Option<String>,
    pub skydive_settings: cyberhand::agent::skydive::Settings,
    // Absence inherits the shared setting for this profile. An explicit
    // null requests the model default even if the CLI sets an override.
    pub efforts: BTreeMap<String, Option<String>>,
    pub idle_compact: Option<crate::context::IdleCompact>,
    pub wake: Option<Wake>,
    pub attach: Option<Wake>,
    pub quote: Option<Wake>,
    pub snip: Option<Wake>,
    pub focus: Option<Wake>,
    pub dismiss: Option<Wake>,
    pub hide_all: Option<Wake>,
    pub force_stop: Option<Wake>,
    pub toggle_input: Option<Wake>,
    pub voice_once: Option<Wake>,
    pub pause_recording: Option<Wake>,
    pub resume_recording: Option<Wake>,
    pub retake_recording: Option<Wake>,
    pub glass_cursor: bool,
    pub smooth_pointer: bool,
    // Keeping an editor visible never grants permission to start a take.
    // Only a completed native voice turn can arm the next recording.
    pub keep_open_after_send: bool,
    pub auto_record_next_turn: bool,
    // An explicit main journal is independent of the CLI's caller and directory.
    pub pinned_session: Option<String>,
    // A missing ID follows the default input at the start of each
    // recording interval. Never freeze today's default into the file.
    pub microphone: Option<String>,
    pub transcription: Option<Transcription>,
    pub speech: Option<Speech>,
    pub voice_wake: Option<crate::voice::Service>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            model: None,
            skydive: None,
            skydive_settings: Default::default(),
            efforts: BTreeMap::new(),
            idle_compact: None,
            wake: Some(Wake::default()),
            attach: Some(Shortcut::Attach.preset()),
            quote: None,
            snip: None,
            focus: Some(Shortcut::Focus.preset()),
            dismiss: Some(Shortcut::Dismiss.preset()),
            hide_all: Some(Shortcut::HideAll.preset()),
            force_stop: Some(Shortcut::ForceStop.preset()),
            toggle_input: Some(Shortcut::ToggleInput.preset()),
            voice_once: Some(Shortcut::VoiceOnce.preset()),
            pause_recording: Some(Shortcut::Pause.preset()),
            resume_recording: Some(Shortcut::Resume.preset()),
            retake_recording: Some(Shortcut::Retake.preset()),
            glass_cursor: true,
            smooth_pointer: true,
            keep_open_after_send: false,
            auto_record_next_turn: false,
            pinned_session: None,
            microphone: None,
            transcription: None,
            speech: None,
            voice_wake: None,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
    pub model: String,
    pub voice: String,
}

impl AppSettings {
    pub fn shortcut(&self, kind: Shortcut) -> Option<&Wake> {
        match kind {
            Shortcut::Wake => &self.wake,
            Shortcut::Attach => &self.attach,
            Shortcut::Quote => &self.quote,
            Shortcut::Snip => &self.snip,
            Shortcut::Focus => &self.focus,
            Shortcut::Dismiss => &self.dismiss,
            Shortcut::HideAll => &self.hide_all,
            Shortcut::ForceStop => &self.force_stop,
            Shortcut::ToggleInput => &self.toggle_input,
            Shortcut::VoiceOnce => &self.voice_once,
            Shortcut::Pause => &self.pause_recording,
            Shortcut::Resume => &self.resume_recording,
            Shortcut::Retake => &self.retake_recording,
        }
        .as_ref()
    }

    pub fn set_shortcut(&mut self, kind: Shortcut, new: Option<Wake>) {
        let binding = match kind {
            Shortcut::Wake => &mut self.wake,
            Shortcut::Attach => &mut self.attach,
            Shortcut::Quote => &mut self.quote,
            Shortcut::Snip => &mut self.snip,
            Shortcut::Focus => &mut self.focus,
            Shortcut::Dismiss => &mut self.dismiss,
            Shortcut::HideAll => &mut self.hide_all,
            Shortcut::ForceStop => &mut self.force_stop,
            Shortcut::ToggleInput => &mut self.toggle_input,
            Shortcut::VoiceOnce => &mut self.voice_once,
            Shortcut::Pause => &mut self.pause_recording,
            Shortcut::Resume => &mut self.resume_recording,
            Shortcut::Retake => &mut self.retake_recording,
        };
        *binding = new;
    }

    // Permanent registrations are independent of voice capability and
    // must survive a busy recording shortcut or a model change.
    pub fn bindings(&self) -> Result<Vec<Chord>> {
        Wake::bindings(self.wake.as_ref(), self.attach.as_ref())
    }

    pub fn validate(&self) -> Result<()> {
        self.skydive_settings.validate()?;
        if let Some(settings) = self.idle_compact {
            settings.validate()?;
        }
        let mut used = Vec::new();
        for kind in Shortcut::ALL {
            if let Some(gesture) = self.shortcut(kind) {
                gesture.validate()?;
                ensure!(
                    !gesture.keys.iter().any(|k| used.contains(k)),
                    "conflicting shortcut for {}",
                    kind.field()
                );
                used.extend_from_slice(&gesture.keys);
            }
        }
        if let Some(service) = &self.voice_wake {
            service.validate()?;
        }
        if let Some(id) = &self.pinned_session {
            ensure!(
                cyberhand_computer_use::session::valid(id),
                "expected a canonical pinned_session UUID"
            );
        }
        if let Some(id) = &self.microphone {
            // Endpoint IDs are opaque. Do not trim or look them up here:
            // a headset can be disconnected while the app is launched.
            ensure!(
                !id.trim().is_empty() && !id.contains('\0'),
                "expected a microphone device ID or null"
            );
        }
        if let Some(service) = &self.transcription {
            service.validate()?;
        }
        Ok(())
    }
}

// Use the same token for completion, the sharing notice and the exact
// command match that authorizes streaming the primary screen.
pub const LIVE_COMMAND: &str = "live";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallMode {
    Duplex(bool),
    Skydive {
        microphone: bool,
        system_audio: bool,
    },
}

impl CallMode {
    pub fn command(self) -> &'static str {
        match self {
            Self::Duplex(false) => "duplex",
            Self::Duplex(true) => "duplex --live-screen",
            Self::Skydive {
                microphone: true,
                system_audio: false,
            } => "skydive",
            Self::Skydive {
                microphone: false,
                system_audio: false,
            } => "skydive --muted",
            Self::Skydive {
                microphone: true,
                system_audio: true,
            } => "skydive --system-audio",
            Self::Skydive {
                microphone: false,
                system_audio: true,
            } => "skydive --muted --system-audio",
        }
    }

    pub fn screen(self) -> bool {
        !matches!(self, Self::Duplex(false))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Show,
    Send,
    Live(String),
    Call(CallMode),
    CallOn(CallMode, cyberhand_computer_use::desktop::Display),
    Skydive(crate::skydive::Action),
    Account(crate::account::Action),
    Attach,
    Move,
    Path(std::path::PathBuf, bool),
    History(bool),
    Messages(crate::messages::View),
    Recall(String),
    Key(Shortcut),
    Voice(bool),
    Submit(Action),
    Hide,
    Help,
    Settings,
    Microphones,
    Showcase,
    Capture(Shortcut, Option<Chord>),
    Apply(Setting, bool),
    Status,
    Context,
    Usage,
    Compact(Option<String>),
    CancelCompaction(u64),
    Models,
    Efforts,
    Reload,
    Stop,
    Tasks,
    StopTask(String),
    Continue,
    New,
    Sessions,
    Pin(String),
    Quit,
    ConfirmExit,
    Cancel,
}

#[derive(Clone, Default)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub checked: Option<bool>,
    pub command: Option<Command>,
    pub children: Vec<Item>,
}

impl Item {
    pub fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            command: Some(command),
            ..Self::default()
        }
    }

    pub fn choice(label: String, hint: String, command: Command, checked: bool) -> Self {
        Self {
            hint,
            checked: Some(checked),
            ..Self::new(label, command)
        }
    }
}

#[derive(Clone)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Item>,
    pub task: Task,
    pub waiting: bool,
}

struct Profile {
    audio: bool,
    duplex: bool,
    // Keep the exact route seen at selection time private. A config edit
    // between selection and admission must not redirect a live display.
    live_screen_endpoint: Option<String>,
    live_audio: Option<crate::audio::Route>,
    ttl: Option<u32>,
    window: Option<u64>,
    name: String,
    levels: Vec<String>,
    default: Option<String>,
    level: Option<String>,
}

/// Snapshot the authorization destination with the displayed choice.
/// A fixed signaling URL and an account backend at the same address
/// grant different operations. Changing either requires a local reload.
#[derive(Clone, Eq, PartialEq)]
pub struct SkydiveProfile {
    pub route: crate::audio::Route,
    pub discovery: bool,
    pub oauth: Option<cyberhand_config::SkydiveOAuth>,
    key_env: Option<String>,
    session_header: Option<String>,
}

impl SkydiveProfile {
    pub fn selected(home: &Path, app: &AppSettings, config: &Config) -> Result<Option<Self>> {
        let Some(id) = &app.skydive else {
            return Ok(None);
        };
        let invalid = || anyhow::anyhow!("invalid Skydive profile");
        let model = config.models.get(id).ok_or_else(invalid)?;
        if let Some(Some(effort)) = app.efforts.get(id) {
            ensure!(model.efforts.contains(effort), "unsupported Skydive effort");
        }
        Self::for_model(home, id, model)
            .map(Some)
            .ok_or_else(invalid)
    }

    pub(crate) fn for_model(
        home: &Path,
        id: &str,
        model: &cyberhand_config::Model,
    ) -> Option<Self> {
        Some(Self {
            route: crate::audio::Route {
                home: home.to_owned(),
                profile: id.to_owned(),
                endpoint: model.skydive_call_endpoint()?.to_owned(),
                session: None,
                speech: false,
            },
            discovery: !model.skydive_backend_url.is_empty(),
            oauth: model.skydive_oauth.clone(),
            key_env: model.api_key_env.clone(),
            session_header: model.session_header.clone(),
        })
    }
}

#[derive(Default)]
pub struct Controls {
    profiles: BTreeMap<String, Profile>,
    pub skydive_profiles: BTreeMap<String, SkydiveProfile>,
    transcription: bool,
    pub selected: String,
    pub level: Option<String>,
    pub stop: cyberhand_config::Stop,
    pub app: AppSettings,
    // A summary between turns leaves both the draft and the agent's
    // continue button usable. Its menu action targets that worker alone.
    pub summary_job: Option<u64>,
    pub wake_failed: bool,
    pub chinese: bool,
    pub available: bool,
    pub failed: bool,
}

impl Controls {
    pub fn tr<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.chinese { zh } else { en }
    }

    // The first visible editor can be opened long after a background
    // launch. Describe only registered shortcuts and never select a model
    // or inspect credentials just to display the getting-started hint.
    pub fn welcome(&self) -> String {
        let start = self.tr(
            "选模型 /model    指令 /help",
            "/model  Choose model    /help  Commands",
        );
        let Some(wake) = &self.app.wake else {
            return start.into();
        };
        let keys = wake.label();
        if keys.len() > 15 {
            return format!("{start}    /settings");
        }
        format!("{start}    {keys} {}", self.tr("唤出", "to wake"))
    }

    // Resolve everything before committing a reload. An invalid edit on
    // disk must not partially replace a valid model/effort pair in memory.
    pub fn reload(&mut self, bind: impl FnMut(&[Chord]) -> Result<()>) -> Result<()> {
        let result = cyberhand_config::home().and_then(|home| self.load_with(&home, bind));
        self.failed = result.is_err();
        result
    }

    #[cfg(test)]
    pub(crate) fn load(&mut self, home: &Path) -> Result<()> {
        self.load_with(home, |_| Ok(()))
    }

    fn load_with(
        &mut self,
        home: &Path,
        mut bind: impl FnMut(&[Chord]) -> Result<()>,
    ) -> Result<()> {
        let config = Config::read(home)?;
        let app: AppSettings = cyberhand_config::read_jsonc(home, "app")?;
        app.validate()?;
        if let Some(service) = &app.transcription {
            service.validate_profile(&config)?;
        }
        if let Some(speech) = &app.speech {
            let model = config
                .models
                .get(&speech.model)
                .ok_or_else(|| anyhow::anyhow!("unknown speech model"))?;
            cyberhand::model_api::Speech::validate(model, &speech.voice)?;
        }
        SkydiveProfile::selected(home, &app, &config)?;
        let skydive_profiles = config
            .models
            .iter()
            .filter_map(|(id, m)| {
                SkydiveProfile::for_model(home, id, m).map(|profile| (id.clone(), profile))
            })
            .collect();
        let profiles = config
            .models
            .into_iter()
            .filter(|(_, m)| {
                // An audio service cannot run a tool loop, even if a
                // shared catalog gives it extra modalities and tools.
                m.language_api().is_ok()
                    && m.tools
                    && m.input.contains(&Modality::Text)
                    && m.output.contains(&Modality::Text)
            })
            .map(|(id, m)| {
                let level = app.efforts.get(&id).cloned().unwrap_or_else(|| {
                    if id == config.agent.model {
                        config.agent.effort.clone()
                    } else {
                        None
                    }
                });
                (
                    id,
                    Profile {
                        audio: m.supports_input(Modality::Audio),
                        duplex: m.supports_input(Modality::LiveAudio)
                            && m.output.contains(&Modality::LiveAudio)
                            && !m.web_search,
                        live_audio: m.supports_input(Modality::LiveAudio).then(|| {
                            crate::audio::Route {
                                home: home.to_owned(),
                                endpoint: m.base_url.clone(),
                                profile: format!("{}/{}", m.provider, m.id),
                                speech: app.speech.is_some(),
                                session: None,
                            }
                        }),
                        live_screen_endpoint: m
                            .supports_input(Modality::LiveVideo)
                            .then_some(m.base_url),
                        ttl: m.cache_ttl_minutes,
                        window: m.context_window,
                        name: m.name,
                        levels: m.efforts,
                        default: m.default_effort,
                        level,
                    },
                )
            })
            .collect();
        let mut next = Self {
            profiles,
            app: app.clone(),
            ..Default::default()
        };
        let id = app.model.as_deref().unwrap_or(&config.agent.model);
        if !id.is_empty() {
            next.select(&Setting::Model(id.to_owned()), None)?;
        }
        // A busy shortcut should not prevent loading the rest of the
        // catalog on first launch. Keep the actual active shortcut visible.
        let mut app = app;
        self.wake_failed = bind(&app.bindings()?).is_err();
        if self.wake_failed {
            // On first launch a busy secondary shortcut must not prevent
            // the primary one from working. Reload keeps the previous pair.
            if self.app.wake.is_none()
                && self.app.attach.is_none()
                && bind(&Wake::bindings(app.wake.as_ref(), None)?).is_ok()
            {
                app.attach = None;
            } else {
                for kind in Shortcut::ALL {
                    app.set_shortcut(kind, self.app.shortcut(kind).cloned());
                }
            }
        }
        self.stop = config.stop;
        self.transcription = app.transcription.is_some();
        self.app = app;
        self.skydive_profiles = skydive_profiles;
        self.profiles = next.profiles;
        self.selected = next.selected;
        self.level = next.level;
        Ok(())
    }

    // The recording is a spoken instruction only when the main model can
    // consume it directly. A transcription never grants attachment support.
    pub fn voice(&self) -> Voice {
        if self
            .profiles
            .get(&self.selected)
            .is_some_and(|m| m.audio || m.live_audio.is_some())
        {
            Voice::Native
        } else if self.transcription {
            Voice::Dictation
        } else {
            Voice::Unavailable
        }
    }

    /// Pin changes take effect independently of model selection. Snapshot
    /// both together when binding the recorder to the current editor.
    pub fn live_audio(&self) -> Option<crate::audio::Route> {
        let mut route = self.profiles.get(&self.selected)?.live_audio.clone()?;
        route.session.clone_from(&self.app.pinned_session);
        Some(route)
    }

    /// One socket must support both directions. A separately selected TTS
    /// service cannot be substituted for the main model's speaking voice.
    pub fn duplex(&self) -> Option<(&Speech, crate::audio::Route)> {
        let speech = self.app.speech.as_ref()?;
        if speech.model != self.selected || !self.profiles.get(&self.selected)?.duplex {
            return None;
        }
        Some((speech, self.live_audio()?))
    }

    /// A screen call is the only editor command that can open the RTC
    /// microphone. Neither manual dictation nor /live sees this endpoint.
    pub fn skydive(&self) -> Option<&SkydiveProfile> {
        self.skydive_profiles.get(self.app.skydive.as_ref()?)
    }

    /// Resolve the fallback only for text dictation. A native audio
    /// request must never be mirrored to a recognition endpoint.
    pub fn streaming_asr(&self) -> Option<crate::transcription::Online> {
        if self.voice() != Voice::Dictation {
            return None;
        }
        self.app.transcription.as_ref()?.online()
    }

    /// A menu choice is validated against the currently loaded catalog.
    /// Persist just that choice, so saving an effort never pins a temporary
    /// model or a different profile's temporary reasoning level.
    pub fn select(&mut self, setting: &Setting, save_to: Option<&Path>) -> Result<()> {
        // A native menu can outlive a reload or a switch from the keyboard.
        let id = match setting {
            Setting::Model(id) => id,
            Setting::Effort(id, _) if self.selected == *id => id,
            _ => anyhow::bail!("selection changed"),
        };
        let profile = self
            .profiles
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("unknown or incompatible main model"))?;
        if let Some(settings) = self.app.idle_compact {
            settings.validate_lead(profile.ttl)?;
        }
        let level = match setting {
            Setting::Effort(_, level) => {
                ensure!(!profile.levels.is_empty(), "unsupported effort");
                level.clone()
            }
            _ => profile.level.clone(),
        };
        ensure!(
            level.as_ref().is_none_or(|l| profile.levels.contains(l)),
            "unsupported effort"
        );
        if let Some(home) = save_to {
            setting.save(home)?;
            if matches!(setting, Setting::Model(_)) {
                self.app.model = Some(id.clone());
            } else {
                self.app.efforts.insert(id.clone(), level.clone());
            }
        }
        self.selected.clone_from(id);
        profile.level.clone_from(&level);
        self.level = level;
        Ok(())
    }

    fn current(&self) -> &str {
        if self.selected.is_empty() {
            self.tr("未选择", "Not selected")
        } else {
            &self.selected
        }
    }

    pub fn effective_effort(&self) -> Option<&str> {
        self.level.as_deref().or_else(|| self.default_effort())
    }

    pub fn default_effort(&self) -> Option<&str> {
        self.profiles.get(&self.selected)?.default.as_deref()
    }

    pub fn live_screen_endpoint(&self) -> Option<&str> {
        self.profiles
            .get(&self.selected)?
            .live_screen_endpoint
            .as_deref()
    }

    pub fn cache_ttl_minutes(&self) -> Option<u32> {
        self.profiles.get(&self.selected)?.ttl
    }

    pub fn context_window(&self) -> Option<u64> {
        self.profiles.get(&self.selected)?.window
    }

    /// Only public profile IDs and the selected profile's levels cross
    /// the control channel. The endpoint and auth source stay private.
    pub fn profile_ids(&self) -> Vec<&str> {
        self.profiles.keys().map(String::as_str).collect()
    }

    pub fn effort_levels(&self) -> &[String] {
        self.profiles.get(&self.selected).map_or(&[], |m| &m.levels)
    }

    fn level(&self) -> &str {
        self.effective_effort()
            .unwrap_or(self.tr("服务商默认", "Provider default"))
    }

    fn task(&self, task: Task) -> &str {
        match task {
            Task::Idle => self.tr("空闲", "Idle"),
            Task::Running => self.tr("执行中", "Running"),
            Task::Stopping => self.tr("正在停止", "Stopping"),
            Task::Stopped => self.tr("已停止", "Stopped"),
        }
    }

    pub fn status(&self, task: Task) -> String {
        // Leave space between fields even in native tray hosts, which
        // render the whole status as one unstyled line.
        format!(
            "{}    {}    {}{}",
            self.task(task),
            self.current(),
            self.level(),
            self.app
                .pinned_session
                .as_deref()
                .map_or_else(String::new, |id| format!("    {}", &id[..8]))
        )
    }

    pub fn models(&self) -> Vec<Item> {
        self.profiles
            .iter()
            .map(|(id, p)| {
                Item::choice(
                    clean(id),
                    clean(&p.name),
                    Command::Apply(Setting::Model(id.clone()), true),
                    *id == self.selected,
                )
            })
            .collect()
    }

    pub fn efforts(&self) -> Vec<Item> {
        let Some(m) = self
            .profiles
            .get(&self.selected)
            .filter(|m| !m.levels.is_empty())
        else {
            return vec![];
        };
        let mut items = vec![Item::choice(
            if m.default.is_some() {
                self.tr("使用模型默认值", "Model default")
            } else {
                self.tr("服务商默认", "Provider default")
            }
            .into(),
            m.default.clone().unwrap_or_default(),
            Command::Apply(Setting::Effort(self.selected.clone(), None), true),
            self.level.is_none(),
        )];
        items.extend(m.levels.iter().map(|level| {
            Item::choice(
                clean(level),
                String::new(),
                Command::Apply(
                    Setting::Effort(self.selected.clone(), Some(level.clone())),
                    true,
                ),
                self.level.as_ref() == Some(level),
            )
        }));
        items
    }

    pub fn no_effort(&self) -> &str {
        if self.selected.is_empty() {
            self.tr(
                "请先用 /model 选择主模型",
                "Select a model with /model first",
            )
        } else {
            self.tr(
                "该模型不支持调整思考强度",
                "This model has no effort levels",
            )
        }
    }

    pub fn commands(&self, task: Task) -> Vec<Item> {
        use Command::*;
        let mut items = vec![
            ("model", self.tr("切换主模型", "Main model"), Models),
            ("effort", self.tr("思考强度", "Reasoning effort"), Efforts),
            ("attach", self.tr("选择文件", "Choose a file"), Attach),
            (
                "snip",
                self.tr("截取屏幕选区", "Attach a screen region"),
                Key(Shortcut::Snip),
            ),
            (
                "selected",
                self.tr("附加所选文件", "Attach selected files"),
                Key(Shortcut::Attach),
            ),
            (
                "quote",
                self.tr("引用所选文字", "Quote selected text"),
                Key(Shortcut::Quote),
            ),
            (
                "move",
                self.tr("用方向键移动输入框", "Move editor with arrows"),
                Move,
            ),
            (
                "history",
                self.tr("复用历史输入", "Reuse an earlier input"),
                History(true),
            ),
            (
                "messages",
                self.tr("查看历史展示和播报", "Browse past cards and speech"),
                Messages(crate::messages::View::LATEST),
            ),
            (
                "timeline",
                self.tr("消息时间线", "Message timeline"),
                Messages(crate::messages::View::TIMELINE),
            ),
            ("send", self.tr("发送当前输入", "Send draft"), Send),
            (
                "focus",
                self.tr("恢复焦点", "Restore focus"),
                Key(Shortcut::Focus),
            ),
            (
                "dismiss",
                self.tr("关闭展示窗口", "Dismiss the result"),
                Key(Shortcut::Dismiss),
            ),
            (
                "force-stop",
                self.tr("强制停止所有任务", "Stop all tasks immediately"),
                Key(Shortcut::ForceStop),
            ),
            (
                "text",
                self.tr("切换到文字", "Switch to text"),
                Voice(false),
            ),
            (
                "shortcuts",
                self.tr("设置快捷键", "Keyboard shortcuts"),
                Settings,
            ),
            (
                "settings",
                self.tr(
                    "输入、外观、麦克风和快捷键",
                    "Input, appearance and shortcuts",
                ),
                Settings,
            ),
            (
                "mic",
                self.tr("选择麦克风", "Choose microphone"),
                Microphones,
            ),
            (
                "show",
                self.tr("预览展示浮窗", "Preview a result"),
                Showcase,
            ),
            ("status", self.tr("查看当前状态", "Show status"), Status),
            (
                "context",
                self.tr("上下文与压缩", "Context and compaction"),
                Context,
            ),
            (
                "usage",
                self.tr("用量与缓存命中", "Usage and cache hits"),
                Usage,
            ),
            (
                "compact",
                self.tr(
                    "压缩当前会话，可附加重点",
                    "Compact session with optional focus",
                ),
                Compact(None),
            ),
            (
                "reload",
                self.tr("重新读取配置", "Reload configuration"),
                Reload,
            ),
        ];
        if self.voice() != crate::input::Voice::Unavailable {
            items.extend([
                ("voice", self.tr("语音输入", "Voice input"), Voice(true)),
                (
                    "voice-once",
                    self.tr("单次语音", "Voice once"),
                    Key(Shortcut::VoiceOnce),
                ),
                (
                    "pause",
                    self.tr("暂停录音", "Pause recording"),
                    Key(Shortcut::Pause),
                ),
                (
                    "resume-recording",
                    self.tr("继续录音", "Resume recording"),
                    Key(Shortcut::Resume),
                ),
                (
                    "retake",
                    self.tr("重录", "Record again"),
                    Key(Shortcut::Retake),
                ),
            ]);
        }
        match task {
            Task::Running => items.extend([
                (
                    "stop",
                    self.tr("停止任务或指定 ID", "Stop all or specify an ID"),
                    Stop,
                ),
                (
                    "tasks",
                    self.tr("查看运行中的任务", "List running tasks"),
                    Tasks,
                ),
            ]),
            Task::Stopped => items.extend([
                (
                    "continue",
                    self.tr("继续当前任务", "Continue task"),
                    Continue,
                ),
                ("retry", self.tr("继续当前任务", "Continue task"), Continue),
            ]),
            Task::Idle | Task::Stopping => {}
        }
        if !task.active()
            && let Some(id) = self.summary_job
        {
            items.push((
                "stop",
                self.tr("停止会话压缩", "Cancel compaction"),
                CancelCompaction(id),
            ));
        }
        if !task.active() {
            if !self.skydive_profiles.is_empty() {
                items.push((
                    "skydive account",
                    self.tr(
                        "Skydive 账号、登录与额度",
                        "Skydive profiles, sign-in and usage",
                    ),
                    Account(crate::account::Action::Menu),
                ));
            }
            if self.skydive().is_some() {
                for (microphone, system_audio) in
                    [(true, false), (false, false), (true, true), (false, true)]
                {
                    let mode = CallMode::Skydive {
                        microphone,
                        system_audio,
                    };
                    let notice = match (microphone, system_audio) {
                        (true, false) => self.tr(
                            "Skydive 通话，持续上传麦克风和所选屏幕，允许操作电脑",
                            "Skydive call with live mic, screen sharing and computer control",
                        ),
                        (false, false) => self.tr(
                            "Skydive 文字通话，共享所选屏幕并允许操作，麦克风关闭",
                            "Skydive with typing, screen sharing and control, mic off",
                        ),
                        (true, true) => self.tr(
                            "Skydive 共享麦克风、系统声音和所选屏幕，允许操作电脑",
                            "Skydive with mic, system audio, shared screen and control",
                        ),
                        (false, true) => self.tr(
                            "Skydive 共享系统声音和所选屏幕，允许操作，麦克风关闭",
                            "Skydive with system audio, shared screen and control, mic off",
                        ),
                    };
                    items.push((mode.command(), notice, Call(mode)));
                }
            }
            if self.duplex().is_some() {
                items.push((
                    CallMode::Duplex(false).command(),
                    self.tr(
                        "全双工语音通话，持续上传麦克风",
                        "Voice call with continuous microphone upload",
                    ),
                    Call(CallMode::Duplex(false)),
                ));
                if self.live_screen_endpoint().is_some() {
                    items.push((
                        CallMode::Duplex(true).command(),
                        self.tr(
                            "全双工通话，持续上传麦克风和主屏",
                            "Voice call with live mic and primary screen",
                        ),
                        Call(CallMode::Duplex(true)),
                    ));
                }
            }
            if self.live_screen_endpoint().is_some() {
                items.push((
                    LIVE_COMMAND,
                    self.tr("本次任务实时共享主屏", "Stream primary screen for one task"),
                    Live(String::new()),
                ));
            }
            items.extend([
                ("new", self.tr("新建并固定会话", "New conversation"), New),
                (
                    "resume",
                    self.tr("恢复并固定会话", "Resume conversation"),
                    Sessions,
                ),
                ("pin", self.tr("固定会话", "Pin conversation"), Sessions),
            ]);
        }
        if self.available {
            items.push(("hide", self.tr("收起输入框", "Hide input"), Hide));
            items.push((
                "hide-all",
                self.tr("收起所有窗口", "Hide all windows"),
                Key(Shortcut::HideAll),
            ));
        }
        items.extend([
            ("help", self.tr("查看指令", "List commands"), Help),
            ("quit", self.tr("退出程序", "Quit Harness"), Quit),
        ]);
        items
            .into_iter()
            .map(|(name, hint, command)| Item {
                hint: hint.into(),
                ..Item::new(format!("/{name}"), command)
            })
            .collect()
    }

    pub fn menu(&self, task: Task, visible: bool) -> Menu {
        use Command::*;
        let title = format!("CyberHand    {}", clean(&self.status(task)));
        let mut items = vec![
            Item::new(self.tr("打开输入框", "Show input"), Show),
            Item {
                label: format!(
                    "{}    {}",
                    self.tr("主模型", "Model"),
                    clean(self.current())
                ),
                children: self.models(),
                ..Item::default()
            },
            Item {
                label: format!(
                    "{}    {}",
                    self.tr("思考强度", "Effort"),
                    clean(self.level())
                ),
                children: self.efforts(),
                ..Item::default()
            },
        ];
        // Reading a conversation remains useful during a task. Only
        // changing the pin requires waiting for the active run to finish.
        let mut conversations = vec![
            Item::new(
                self.tr("查看历史展示和播报", "Browse past cards and speech"),
                Messages(crate::messages::View::LATEST),
            ),
            Item::new(
                self.tr("消息时间线", "Message timeline"),
                Messages(crate::messages::View::TIMELINE),
            ),
        ];
        if !task.active() {
            conversations.extend([
                Item::new(self.tr("新建并固定", "New conversation"), New),
                Item::new(self.tr("恢复并固定", "Resume and pin"), Sessions),
            ]);
        }
        conversations.push(Item::new(self.tr("查看当前状态", "Show status"), Status));
        items.push(Item {
            label: self.tr("会话", "Conversations").into(),
            children: conversations,
            ..Item::default()
        });
        if visible {
            items.push(Item::new(self.tr("收起输入框", "Hide input"), Hide));
        }
        for item in self.commands(task) {
            if matches!(item.label.as_str(), "/retry" | "/shortcuts") {
                continue;
            }
            if let Some(
                command @ (Settings | Account(_) | Microphones | Reload | Help | Stop
                | CancelCompaction(_) | Continue | Quit),
            ) = item.command
            {
                let label = if command == Settings {
                    self.tr("设置", "Settings").to_owned()
                } else {
                    item.hint
                };
                items.push(Item::new(label, command));
            }
        }
        Menu {
            title,
            items,
            task,
            waiting: false,
        }
    }
}

// Menu labels cross UTF-16 and D-Bus boundaries. Only the displayed string
// is sanitized, never the actual profile id sent back by a selection.
pub fn clean(value: &str) -> String {
    value
        .chars()
        .take(200)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn startup_hint_uses_the_active_gesture_without_a_default_model() {
        let mut c = Controls::default();
        let hint = c.welcome();
        assert!(hint.contains("/model") && hint.contains("/help") && hint.contains("Alt+X"));
        c.chinese = true;
        c.app.wake = Some(serde_json::from_str(r#"{"keys":["f9","f9"]}"#).unwrap());
        assert!(c.welcome().contains("F9  →  F9 唤出"));
        c.app.wake = None;
        assert!(!c.welcome().contains("唤出"));
        assert!(c.selected.is_empty());
    }

    #[test]
    fn busy_shortcut_retains_previous_registration_and_invalid_edits_do_not_register() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.json");
        let mut c = Controls::default();
        fs::write(&path, r#"{"wake":{"keys":["alt+q"]},"glass_cursor":false}"#)?;
        c.load_with(home.path(), |wake| {
            assert_eq!(wake[0].to_string(), "Alt+Q");
            anyhow::bail!("busy")
        })?;
        assert!(c.wake_failed && !c.app.glass_cursor);
        assert_eq!(c.app.wake, Some(Wake::default()));
        for invalid in [
            r#"{"keys":[]}"#,
            r#"{"keys":["alt","x"]}"#,
            r#"{"interval_ms":0}"#,
        ] {
            fs::write(&path, format!(r#"{{"wake":{invalid}}}"#))?;
            assert!(
                c.load_with(home.path(), |_| panic!("invalid hotkey"))
                    .is_err()
            );
            assert_eq!(c.app.wake, Some(Wake::default()));
        }
        fs::write(path, r#"{"wake":null}"#)?;
        c.load(home.path())?;
        assert!(!c.wake_failed && c.app.wake.is_none() && c.app.glass_cursor);
        Ok(())
    }

    #[test]
    fn busy_attach_on_first_launch_does_not_disable_wake() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut c = Controls::default();
        c.app.wake = None;
        c.app.attach = None;
        let mut registrations = Vec::new();
        c.load_with(home.path(), |keys| {
            registrations.push(keys.len());
            ensure!(keys.len() < 2, "busy");
            Ok(())
        })?;
        assert_eq!(registrations, [2, 1]);
        assert_eq!(c.app.wake, Some(Wake::default()));
        assert!(c.app.attach.is_none() && c.wake_failed);
        Ok(())
    }

    #[test]
    fn speech_requires_an_explicit_synthesis_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        fs::write(
            root.join("models.json"),
            r#"{"providers":{"local":{"base_url":"http://127.0.0.1:9/v1",
            "models":[{"id":"chat"},{"id":"tts","type":"tts","api":"openai-tts","output":["audio"]}]}}}"#,
        )?;
        let mut controls = Controls::default();
        controls.load(root)?;
        assert!(controls.app.speech.is_none());
        for (model, valid) in [("chat", false), ("absent", false), ("tts", true)] {
            let app =
                serde_json::json!({"speech":{"model":format!("local/{model}"),"voice":"test"}});
            fs::write(root.join("app.json"), app.to_string())?;
            assert_eq!(controls.load(root).is_ok(), valid);
        }
        assert!(controls.app.speech.is_some());
        assert!(!controls.profiles.contains_key("local/tts"));
        // The built-in synthesis profile works without a local model entry
        // or credential lookup and never appears among conversational models.
        for (voice, valid) in [("stella", true), ("tide", true), ("  ", false)] {
            let app = serde_json::json!({"speech":{"model":"deepseek/tts","voice":voice}});
            fs::write(root.join("app.json"), app.to_string())?;
            assert_eq!(controls.load(root).is_ok(), valid);
        }
        assert_eq!(controls.app.speech.as_ref().unwrap().voice, "tide");
        assert!(!controls.profiles.contains_key("deepseek/tts"));
        Ok(())
    }

    #[test]
    fn gateway_speech_uses_each_direction_independently_of_the_main_model() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        fs::write(
            root.join("models.json"),
            r#"{"providers":{"gateway":{"base_url":"http://127.0.0.1:9/v1",
                "api":"openai-completions","models":[
                    {"id":"main","api":"anthropic-messages"},
                    {"id":"both","type":"omni","input":["text","audio"],"output":["text","audio"]},
                    {"id":"hear","input":["audio","text"]},
                    {"id":"talk","output":["text","audio"]},
                    {"id":"listen","type":"asr","api":"openai-asr","input":["audio","text"],"tools":true},
                    {"id":"read","type":"tts","api":"elevenlabs-tts","output":["audio","text"],"tools":true}
                ]}}}"#,
        )?;
        // All three roles can share one deployment. Resolution is offline
        // and must not inspect the key store or send the take twice.
        fs::write(root.join("auth.json"), "not a credential file")?;
        let mut controls = Controls::default();
        let mut load = |main: &str, say: &str, hear: &str| -> Result<Voice> {
            let app = serde_json::json!({
                "model":format!("gateway/{main}"),
                "speech":{"model":format!("gateway/{say}"),"voice":"demo"},
                "transcription":{"model":format!("gateway/{hear}")}
            });
            fs::write(root.join("app.json"), app.to_string())?;
            controls.load(root)?;
            Ok(controls.voice())
        };
        assert_eq!(load("both", "both", "both")?, Voice::Native);
        assert_eq!(load("main", "both", "both")?, Voice::Dictation);
        assert_eq!(load("main", "talk", "hear")?, Voice::Dictation);
        assert_eq!(load("both", "read", "listen")?, Voice::Native);
        for (main, say, hear) in [
            ("read", "read", "listen"),
            ("listen", "read", "listen"),
            ("main", "hear", "listen"),
            ("main", "talk", "talk"),
        ] {
            assert!(load(main, say, hear).is_err());
        }
        assert_eq!(controls.selected, "gateway/both");
        assert_eq!(controls.voice(), Voice::Native);
        assert_eq!(controls.app.speech.as_ref().unwrap().model, "gateway/read");
        Ok(())
    }

    #[test]
    fn reload_restores_the_saved_microphone_without_opening_a_device() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.json");
        let mut c = Controls::default();
        c.load(home.path())?;
        assert!(c.app.microphone.is_none());
        fs::write(&path, r#"{"microphone":"unplugged"}"#)?;
        c.app.microphone = Some("temporary".into());
        c.load(home.path())?;
        assert_eq!(c.app.microphone.as_deref(), Some("unplugged"));
        for invalid in [r#""""#, r#"" \t""#, r#""a\u0000b""#, "23", "false"] {
            fs::write(&path, format!(r#"{{"microphone":{invalid}}}"#))?;
            assert!(c.load(home.path()).is_err());
            assert_eq!(c.app.microphone.as_deref(), Some("unplugged"));
        }
        for default in [r#"{"microphone":null}"#, "{}"] {
            c.app.microphone = Some("temporary".into());
            fs::write(&path, default)?;
            c.load(home.path())?;
            assert!(c.app.microphone.is_none());
        }
        Ok(())
    }

    #[test]
    fn transcription_accepts_local_or_tls_audio_uploads_only() {
        for (address, valid) in [
            ("https://speech.example/upload", true),
            ("http://127.0.0.1:9999/upload", true),
            ("http://[::1]/upload", true),
            ("http://speech.example/upload", false),
            ("http://localhost.example/upload", false),
            ("https://user@speech.example/upload", false),
            ("https://speech.example/upload#secret", false),
            ("wss://speech.example/upload", true),
            ("ws://127.0.0.1/stream", true),
            ("ws://speech.example/stream", false),
            ("wss://user:secret@speech.example/stream", false),
            ("wss://speech.example/stream#secret", false),
        ] {
            let app = AppSettings {
                transcription: Some(Transcription::Endpoint {
                    url: address.into(),
                    api_key_env: "SPEECH_TEST_KEY".into(),
                }),
                ..Default::default()
            };
            assert_eq!(app.validate().is_ok(), valid, "{address}");
        }
    }

    #[test]
    fn asr_is_optional_and_cannot_override_native_audio_or_accept_mixed_credentials() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        let root = home.path();
        fs::write(
            root.join("models.json"),
            r#"{"providers":{"local":{"models":[
            {"id":"text"},{"id":"native","input":["text","audio"]},
            {"id":"unconfigured","type":"asr","api":"openai-asr","input":["audio"]}
        ]}}}"#,
        )?;
        // Loading the picker and switching models must remain offline.
        fs::write(
            root.join("auth.json"),
            "credentials never read during selection",
        )?;
        let app = root.join("app.json");
        fs::write(&app, r#"{"transcription":{"model":"deepseek/asr"}}"#)?;
        let mut controls = Controls::default();
        controls.load(root)?;
        assert!(!controls.profiles.contains_key("deepseek/asr"));
        controls.select(&Setting::Model("local/text".into()), None)?;
        assert_eq!(controls.voice(), Voice::Dictation);
        controls.select(&Setting::Model("local/native".into()), None)?;
        assert_eq!(controls.voice(), Voice::Native);
        for bad in [
            r#"{"model":"deepseek/tts"}"#,
            r#"{"model":"local/native"}"#,
            r#"{"model":"local/unconfigured"}"#,
            r#"{"model":"missing"}"#,
            r#"{"model":"deepseek/asr","url":"https://wrong.test"}"#,
            r#"{"model":"deepseek/asr","api_key_env":"WRONG"}"#,
            r#"{"model":"deepseek/asr","url":"https://wrong.test","api_key_env":"WRONG"}"#,
        ] {
            fs::write(&app, format!(r#"{{"transcription":{bad}}}"#))?;
            assert!(controls.load(root).is_err(), "{bad}");
            assert_eq!(controls.voice(), Voice::Native);
        }
        fs::write(&app, r#"{"transcription":null}"#)?;
        controls.load(root)?;
        controls.select(&Setting::Model("local/text".into()), None)?;
        assert_eq!(controls.voice(), Voice::Unavailable);
        Ok(())
    }

    #[test]
    fn speech_tracks_the_selected_protocol_and_the_optional_desktop_service() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"local":{"models":[
            {"id":"plain"},{"id":"voice","input":["text","audio"]},
            {"id":"other","api":"anthropic-messages","input":["text","audio"]},
            {"id":"output","output":["text","audio"]}
        ]}}}"#,
        )
        .unwrap();
        let mut c = Controls::default();
        c.load(home).unwrap();
        assert_eq!(c.voice(), Voice::Unavailable);
        for id in ["plain", "other", "output"] {
            c.select(&Setting::Model(format!("local/{id}")), None)
                .unwrap();
            assert_eq!(c.voice(), Voice::Unavailable);
        }
        c.select(&Setting::Model("local/voice".into()), None)
            .unwrap();
        assert_eq!(c.voice(), Voice::Native);
        let app = home.join("app.jsonc");
        fs::write(
            &app,
            r#"{/* optional */ "transcription":{
                "url":"https://speech.test/listen","api_key_env":"DEEPSEEK_API_KEY"
            },}"#,
        )
        .unwrap();
        c.load(home).unwrap();
        c.select(&Setting::Model("local/plain".into()), None)
            .unwrap();
        assert_eq!(c.voice(), Voice::Dictation);
        c.select(&Setting::Model("local/other".into()), None)
            .unwrap();
        assert_eq!(c.voice(), Voice::Dictation);
        c.select(&Setting::Model("local/voice".into()), None)
            .unwrap();
        assert_eq!(c.voice(), Voice::Native);
        fs::write(
            &app,
            r#"{"transcription":{"url":"file:///data","api_key_env":"KEY"}}"#,
        )
        .unwrap();
        assert!(c.load(home).is_err());
        assert_eq!(c.voice(), Voice::Native);
        fs::write(&app, "{}").unwrap();
        c.load(home).unwrap();
        assert_eq!(c.voice(), Voice::Unavailable);
        fs::write(home.join("app.json"), "{}").unwrap();
        assert!(c.load(home).is_err());
    }

    #[test]
    fn saved_efforts_are_profile_specific_and_session_changes_never_leak() -> Result<()> {
        use crate::palette::Panel;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let shared = r#"{"agent":{"model":"test/a","effort":"fast"}}"#;
        fs::write(home.join("config.json"), shared)?;
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"test":{"models":[
            {"id":"a","efforts":["fast","deep"]},
            {"id":"gpt-6.3","efforts":["low","high"],"default_effort":"low"}
        ]}}}"#,
        )?;
        let app = home.join("app.jsonc");
        fs::write(&app, "{ // retain\n  \"glass_cursor\": false\n}")?;
        let mut c = Controls::default();
        c.load(home)?;
        assert_eq!(c.effective_effort(), Some("fast"));
        let model = Setting::Model("test/gpt-6.3".into());
        let high = Setting::Effort("test/gpt-6.3".into(), Some("high".into()));
        c.select(&model, None)?;
        assert_eq!(c.effective_effort(), Some("low"));
        c.select(&high, Some(home))?;
        c.load(home)?;
        assert_eq!(c.selected, "test/a");
        assert_eq!(c.effective_effort(), Some("fast"));
        c.select(&Setting::Effort("test/a".into(), None), Some(home))?;
        assert!(c.status(Task::Idle).contains("Provider default"));
        c.select(&model, Some(home))?;
        assert_eq!(c.effective_effort(), Some("high"));
        let saved = fs::read_to_string(&app)?;
        assert!(saved.contains("// retain"));
        assert!(saved.contains(r#""test/gpt-6.3": "high""#));
        assert!(saved.contains(r#""test/a": null"#));
        c.select(
            &Setting::Effort("test/gpt-6.3".into(), Some("low".into())),
            None,
        )?;
        c.select(&Setting::Model("test/a".into()), None)?;
        assert!(c.effective_effort().is_none());
        assert!(c.select(&high, Some(home)).is_err());
        c.select(&model, None)?;
        assert_eq!(c.effective_effort(), Some("low"));
        assert_eq!(fs::read_to_string(&app)?, saved);
        c.load(home)?;
        assert_eq!(c.effective_effort(), Some("high"));
        assert_eq!(fs::read_to_string(home.join("config.json"))?, shared);
        let mut rows = Panel::query(&c, Task::Idle, "effort");
        assert!(!rows.temporary_choice());
        rows.step(false);
        assert!(rows.temporary_choice());
        assert!(Panel::models(&c).temporary_choice());
        assert_eq!(
            Panel::query(&c, Task::Idle, "effort high").accept(),
            Some(Command::Apply(high, true))
        );
        Ok(())
    }

    #[test]
    fn main_catalog_is_independent_of_exec_and_credentials() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.jsonc"),
            r#"{ // no main model
            "exec":{"model":"test/a","effort":"fast"},}"#,
        )
        .unwrap();
        fs::write(home.join("auth.json"), "unreadable credentials").unwrap();
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"test":{"models":[
            {"id":"a","efforts":["fast","slow"],"default_effort":"slow"},
            {"id":"b","efforts":["fast"]},
            {"id":"generator","output":["image"]},{"id":"none","tools":false}
        ]}}}"#,
        )
        .unwrap();
        let mut c = Controls::default();
        c.load(home).unwrap();
        assert!(c.selected.is_empty());
        assert!(!c.profiles.contains_key("test/generator"));
        assert!(!c.profiles.contains_key("test/none"));
        c.select(&Setting::Model("test/a".into()), None).unwrap();
        assert_eq!(c.level(), "slow");
        c.select(&Setting::Effort("test/a".into(), Some("fast".into())), None)
            .unwrap();
        assert_eq!(
            c.menu(Task::Idle, true).items[2].children[1].checked,
            Some(true)
        );
        c.select(&Setting::Model("test/b".into()), None).unwrap();
        assert!(c.level.is_none());
        assert!(
            c.select(&Setting::Effort("test/a".into(), Some("fast".into())), None)
                .is_err()
        );
        assert!(
            c.select(&Setting::Effort("test/b".into(), Some("slow".into())), None)
                .is_err()
        );
        fs::write(
            home.join("config.jsonc"),
            r#"{"agent":{"model":"test/a","effort":"fast"}}"#,
        )
        .unwrap();
        c.load(home).unwrap();
        assert_eq!(c.level(), "fast");
        fs::write(
            home.join("config.jsonc"),
            r#"{"agent":{"model":"test/b","effort":"bad"}}"#,
        )
        .unwrap();
        assert!(c.load(home).is_err());
        assert_eq!(c.selected, "test/a");
        assert_eq!(c.level(), "fast");
    }
}
