//! The tray and slash picker expose the same typed actions. Only public
//! metadata goes into menu items. Keep the resolved destinations private
//! and leave credentials in their store until a worker sends a request.
use crate::{
    input::{Action, Task, Voice},
    settings::Setting,
    transcription::Transcription,
    wake::{Chord, Shortcut, Wake},
};
use anyhow::{Context, Result, ensure};
use cyberhand_config::{Config, EFFORT_NONE, Exec, Modality, Model};
use serde::Deserialize;
use std::{borrow::Cow, collections::BTreeMap, path::Path, sync::Arc};

// Only the desktop application reads this file. Credentials are resolved
// by the worker at request time, never by the tray or command picker.
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub model: Option<String>,
    // Absence inherits the shared setting for this profile. An explicit
    // null requests the model default even if the CLI sets an override.
    pub efforts: BTreeMap<String, Option<String>>,
    pub speeds: BTreeMap<String, Option<String>>,
    // An omitted override follows the CLI. A temporary choice only
    // changes this in-memory copy, never another profile's effort.
    pub ultrahand: Option<bool>,
    // The preference may outlive the selected provider. Only advertise
    // it and activate it when the current profile declares support.
    pub persistent: Option<bool>,
    pub idle_compact: Option<crate::context::IdleCompact>,
    pub wake: Option<Wake>,
    pub attach: Option<Wake>,
    pub quote: Option<Wake>,
    pub snip: Option<Wake>,
    pub focus: Option<Wake>,
    pub dismiss: Option<Wake>,
    pub dismiss_all: Option<Wake>,
    pub hide_all: Option<Wake>,
    pub force_stop: Option<Wake>,
    pub toggle_input: Option<Wake>,
    pub voice_once: Option<Wake>,
    pub pause_recording: Option<Wake>,
    pub resume_recording: Option<Wake>,
    pub retake_recording: Option<Wake>,
    pub glass_cursor: bool,
    pub glass_annotations: bool,
    // Caption placement, glyph contrast and the backing material are
    // independent. A reader can opt into any one without changing the
    // default optics or the pointer and annotation preferences.
    pub traffic_lights: bool,
    pub uniform_text: bool,
    pub frosted_glass: bool,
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
            efforts: BTreeMap::new(),
            speeds: BTreeMap::new(),
            ultrahand: None,
            persistent: None,
            idle_compact: None,
            wake: Some(Wake::default()),
            attach: Some(Shortcut::Attach.preset()),
            quote: None,
            snip: None,
            focus: Some(Shortcut::Focus.preset()),
            dismiss: Some(Shortcut::Dismiss.preset()),
            dismiss_all: Some(Shortcut::DismissAll.preset()),
            hide_all: Some(Shortcut::HideAll.preset()),
            force_stop: Some(Shortcut::ForceStop.preset()),
            toggle_input: Some(Shortcut::ToggleInput.preset()),
            voice_once: Some(Shortcut::VoiceOnce.preset()),
            pause_recording: Some(Shortcut::Pause.preset()),
            resume_recording: Some(Shortcut::Resume.preset()),
            retake_recording: Some(Shortcut::Retake.preset()),
            glass_cursor: true,
            glass_annotations: true,
            traffic_lights: cfg!(target_os = "macos"),
            uniform_text: false,
            frosted_glass: false,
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
            Shortcut::DismissAll => &self.dismiss_all,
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
            Shortcut::DismissAll => &mut self.dismiss_all,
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
        if let Some(service) = &self.speech {
            ensure!(!service.model.trim().is_empty(), "empty speech model");
            cyberhand::model_api::Speech::validate_voice(&service.voice)?;
        }
        Ok(())
    }
}

// Use the same token for completion, the sharing notice and the exact
// command match that authorizes streaming the primary screen.
pub const LIVE_COMMAND: &str = "live";
pub const CALL: &str = "duplex";
pub const SCREEN_CALL: &str = "duplex --live-screen";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Show,
    Send,
    Live(String),
    Duplex(bool),
    Attach,
    Move,
    Path(std::path::PathBuf, bool),
    History(bool),
    Unsent,
    UnsentSessions,
    Messages(crate::messages::View),
    Shows,
    HideShows,
    Annotations(crate::annotations::Action),
    Recall(String),
    Key(Shortcut),
    Voice(bool),
    // The microphone is shared with Show. Have the application arbitrate
    // recording gestures from the editor just as it does global shortcuts.
    EditorVoiceOnce,
    EditorSegment(crate::input::Segment),
    Submit(Action),
    Hide,
    Help,
    Settings,
    Shortcuts,
    SettingsBack,
    Microphones,
    UserVoice,
    Showcase,
    Capture(Shortcut, Option<Chord>),
    Apply(Setting, bool),
    Status,
    Context,
    Usage,
    Compact(Option<String>),
    CancelCompaction(u64),
    CancelInput(u64),
    Models,
    Providers,
    Efforts,
    Speeds,
    Reload,
    Stop,
    Tasks,
    StopTask(String),
    ReviewBrowser {
        id: String,
        open: bool,
    },
    ResumeBrowser {
        id: String,
        pause: String,
        step: bool,
    },
    Continue,
    New,
    Sessions,
    Rename(String),
    Pin(String),
    Quit,
    ConfirmExit,
    Cancel,
}

// A tray heading has no executable command. Its label includes live
// values and other rows may appear above it during a task, so neither
// the label nor the row number identifies an open submenu.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayGroup {
    Models,
    Efforts,
    Speeds,
    Conversations,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub checked: Option<bool>,
    pub command: Option<Command>,
    pub children: Vec<Item>,
    pub group: Option<TrayGroup>,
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

/// Borrow public metadata while a model query is being ranked. Copy the
/// real routing identifier into an owned action only after a match. The
/// displayed label can be shortened or sanitized independently of it.
pub(super) struct ModelChoice<'a> {
    pub label: Cow<'a, str>,
    pub hint: &'a str,
    id: &'a str,
    checked: bool,
}

impl ModelChoice<'_> {
    pub fn into_item(self) -> Item {
        Item::choice(
            self.label.into_owned(),
            self.hint.into(),
            Command::Apply(Setting::Model(self.id.into()), true),
            self.checked,
        )
    }
}

#[derive(Clone)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Item>,
    pub task: Task,
    pub waiting: bool,
}

/// Public model IDs can survive a complete replacement of a deployment.
/// Compare resolved definitions, including inherited connection fields
/// omitted by serialization. The snapshot contains no resolved secrets.
#[derive(Default)]
pub(super) struct LoadedModels {
    models: BTreeMap<String, Arc<Model>>,
    agent_model: String,
    agent_effort: Option<String>,
    agent_speed: Option<String>,
    ultrahand: bool,
    persistent: bool,
    exec: Exec,
}

#[derive(Debug)]
pub(super) struct ReloadRequired;

impl std::fmt::Display for ReloadRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("model settings changed, use /reload")
    }
}

impl std::error::Error for ReloadRequired {}

impl LoadedModels {
    /// Saving a provider republishes the entire resolved catalog, including
    /// currently inactive profiles that a child agent can select. Opening the
    /// editor on newer files must not approve those changes for the resident.
    pub(super) fn matches_catalog(&self, config: &Config) -> bool {
        self.agent_model == config.agent.model
            && self.agent_effort == config.agent.effort
            && self.agent_speed == config.agent.speed
            && self.ultrahand == config.agent.ultrahand
            && self.persistent == config.agent.persistent
            && self.exec == config.exec
            && self.models.len() == config.models.len()
            && self.models.keys().all(|id| self.check(config, id).is_ok())
    }

    pub(super) fn check<'a>(&self, config: &'a Config, id: &str) -> Result<&'a Model> {
        config
            .models
            .get(id)
            .filter(|m| {
                self.models
                    .get(id)
                    .is_some_and(|saved| saved.as_ref() == *m)
            })
            .context(ReloadRequired)
    }

    /// Re-read policies and resolve credentials only on the worker. Never
    /// combine a new provider key with an old destination, or implicitly
    /// give child agents access to new deployments before a reload.
    pub(super) fn for_turn(&self, home: &Path, id: &str) -> Result<Config> {
        let mut config = Config::read(home).context(ReloadRequired)?;
        self.check(&config, id)?;
        config.models.retain(|name, m| {
            self.models
                .get(name)
                .is_some_and(|saved| saved.as_ref() == m)
        });
        if self.exec != config.exec {
            config.exec = Exec::default();
        }
        Ok(config)
    }
}

struct Profile {
    // Cache once per catalog load. Idle scheduling can run after every
    // desktop event and should never serialize deployment settings there.
    destination_id: String,
    audio: bool,
    user_voice_destination: Option<crate::user_voice::Destination>,
    duplex: bool,
    live_audio: Option<crate::audio::Route>,
    ttl: Option<u32>,
    window: Option<u64>,
    name: String,
    levels: Vec<String>,
    default: Option<String>,
    level: Option<String>,
    // An explicit temporary "default" also overrides a saved level.
    // Comparing the effective strings cannot distinguish these choices.
    temporary: bool,
    speed: Option<String>,
    temporary_speed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionIssue {
    Missing,
    Effort,
    Speed,
}

/// The selected profile belongs to the picker. A microphone, a pending
/// answer and its ongoing transcription still belong to the route that
/// admitted them. Keep that route until the last input owner releases it.
#[derive(Clone)]
pub(super) struct InputProfile {
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub loaded: Arc<LoadedModels>,
    pub user_voice: Option<crate::user_voice::Destination>,
    pub ultrahand: bool,
    pub persistent: bool,
    voice: Voice,
    // Keep the recognizer and its catalog inseparable. Reusing the same
    // ASR alias after a provider edit must not redirect buffered speech.
    transcription: Option<Transcription>,
    live_audio: Option<crate::audio::Route>,
}

impl InputProfile {
    /// A compatible HTTP continuation can change the model ID without
    /// changing the speech capability or the account. Resolve its identity
    /// in the admitted catalog, never through a later provider edit.
    pub(super) fn follow(
        &self,
        active: &cyberhand::agent::interaction::ActiveProfile,
    ) -> Option<Self> {
        if active.model == self.model {
            // A same-model effort change is still a real inference
            // change. An accepted summary follows the last request.
            return Some(Self {
                effort: active.effort.clone(),
                speed: active.speed.clone(),
                ..self.clone()
            });
        }
        let model = self.loaded.models.get(&active.model)?;
        if self.live_audio.is_some() || model.supports_input(Modality::LiveAudio) {
            return None;
        }
        Some(Self {
            model: active.model.clone(),
            effort: active.effort.clone(),
            speed: active.speed.clone(),
            user_voice: crate::user_voice::Destination::for_model(model),
            ..self.clone()
        })
    }
}

#[derive(Default)]
pub struct Controls {
    profiles: BTreeMap<String, Profile>,
    pub(super) loaded: Arc<LoadedModels>,
    speech: bool,
    transcription: bool,
    pub(super) issue: Option<SelectionIssue>,
    pub selected: String,
    pub level: Option<String>,
    pub(super) bound_input: Option<InputProfile>,
    pub stop: cyberhand_config::Stop,
    pub app: AppSettings,
    // A summary between turns leaves both the draft and the agent's
    // continue button usable. Its menu action targets that worker alone.
    pub summary_job: Option<u64>,
    // A physical stop releases input before the report releases the
    // journal. The editor can already offer Continue during this gap,
    // but the tray and slash picker must still keep the pin unchanged.
    pub finishing_session: bool,
    pub wake_failed: bool,
    pub chinese: bool,
    // The event loop owns the current system theme. Do not persist it
    // or replace it when a provider catalog is reloaded.
    pub dark_theme: bool,
    pub available: bool,
    pub failed: bool,
}

impl Controls {
    pub(super) fn chosen_input(&self) -> InputProfile {
        let profile = self.profiles.get(&self.selected);
        InputProfile {
            model: self.selected.clone(),
            effort: self.level.clone(),
            speed: profile.and_then(|p| p.speed.clone()),
            loaded: self.loaded.clone(),
            user_voice: self.user_voice_destination(),
            ultrahand: self.ultrahand(),
            persistent: self.persistent(),
            voice: self.selected_voice(),
            transcription: self.selected_transcription().cloned(),
            live_audio: profile.and_then(|p| p.live_audio.clone()),
        }
    }

    /// Keep the recorder's media destination, but read the most recent
    /// inference choices for that deployment. Switching A -> B -> A must
    /// not resurrect the effort or premium tier in use when capture began.
    pub(super) fn submission_profile(&self, voice: bool) -> InputProfile {
        let Some(bound) = self.bound_input.as_ref().filter(|_| voice) else {
            return self.chosen_input();
        };
        let mut input = bound.clone();
        if let Some(profile) = self.profiles.get(&bound.model)
            && bound.loaded.models.get(&bound.model) == self.loaded.models.get(&bound.model)
        {
            input.effort.clone_from(&profile.level);
            input.speed.clone_from(&profile.speed);
            if bound.model == self.selected && bound.live_audio.is_none() {
                // An already connected live microphone owns its original
                // instructions. HTTP modes only become fixed on admission.
                input.ultrahand = self.ultrahand();
                input.persistent = self.persistent();
            }
        }
        input
    }

    /// Names can stay identical across a channel edit. Never put the
    /// address or the credential source in an IPC receipt or menu label.
    pub(super) fn replaced_channel(&self, origin: &InputProfile, id: &str) -> bool {
        id == self.selected
            && origin
                .loaded
                .models
                .get(id)
                .zip(self.loaded.models.get(id))
                .is_some_and(|(old, new)| !old.same_destination(new))
    }

    // Comparing a display ID alone could redirect an old voice recording
    // to a replacement deployment after a reload or provider edit.
    pub(super) fn same_recording_destination(&self, previous: &InputProfile) -> bool {
        let current = self
            .bound_input
            .clone()
            .unwrap_or_else(|| self.chosen_input());
        // Names, prices, cache duration and effort presets do not redirect
        // audio. Compare the actual route and authentication selection so
        // a harmless catalog edit cannot strand an otherwise usable take.
        let same_deployment = |id: &str| {
            current
                .loaded
                .models
                .get(id)
                .zip(previous.loaded.models.get(id))
                .is_some_and(|(now, then)| now.same_destination(then))
        };
        if current.model != previous.model
            || current.voice != previous.voice
            || !same_deployment(&current.model)
        {
            return false;
        }
        match current.voice {
            Voice::Native => {
                current.user_voice.is_some() && current.user_voice == previous.user_voice
            }
            // A parked dictation has a second destination. A recognizer
            // alias can stay unchanged across an edit to its provider URL
            // or credential source, so also check its resolved deployment.
            Voice::Dictation if current.transcription == previous.transcription => {
                match &current.transcription {
                    Some(Transcription::Endpoint { .. }) => true,
                    Some(Transcription::Model { model }) => same_deployment(model),
                    None => false,
                }
            }
            _ => false,
        }
    }

    pub(super) fn differs_from(
        &self,
        active: &cyberhand::agent::interaction::ActiveProfile,
    ) -> bool {
        active.model != self.selected
            || active.effort.as_deref() != self.effective_effort()
            || active.speed.as_deref() != self.effective_speed()
    }

    pub(super) fn request_profile(&self, control: &cyberhand::agent::interaction::Control) {
        if self.valid()
            && let Some(model) = self.loaded.models.get(&self.selected)
        {
            control.select_profile(
                cyberhand::agent::interaction::ActiveProfile {
                    model: self.selected.clone(),
                    effort: self.effective_effort().map(str::to_owned),
                    speed: self.effective_speed().map(str::to_owned),
                },
                model.clone(),
            );
        } else {
            // A model whose saved effort disappeared is still the latest
            // selection. Never fall through to the last valid menu click.
            control.clear_pending_profile();
        }
    }

    pub fn appearance(&self) -> crate::render::Appearance {
        crate::render::Appearance {
            traffic_lights: self.app.traffic_lights,
            uniform_text: self.app.uniform_text,
            frosted_glass: self.app.frosted_glass,
            dark: self.dark_theme,
        }
    }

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

    // A malformed document has no trustworthy candidates. Retain the
    // registered shortcuts but revoke stale choices and media routes.
    // A well-formed catalog with a dangling selection is repairable in
    // the picker and is handled separately in profiles_for.
    pub fn reload(&mut self, bind: impl FnMut(&[Chord]) -> Result<()>) -> Result<()> {
        let result = cyberhand_config::home().and_then(|home| self.load_with(&home, bind));
        self.failed = result.is_err();
        if self.failed {
            self.adopt_profiles(Self::default());
        }
        result
    }

    pub fn valid(&self) -> bool {
        !self.failed && self.issue.is_none()
    }

    pub fn selection_notice(&self) -> Option<&'static str> {
        match self.issue? {
            SelectionIssue::Missing => Some(self.tr(
                "主模型不可用，请用 /model 重新选择",
                "Main model unavailable. Choose one with /model",
            )),
            SelectionIssue::Speed => Some(self.tr(
                "速度已失效，请用 /speed 选择或 /speed default 重置",
                "Unsupported speed. Choose /speed or reset with /speed default",
            )),
            SelectionIssue::Effort => Some(self.tr(
                "强度已失效，请用 /effort 选择或 /effort default 重置",
                "Unsupported level. Choose /effort or reset with /effort default",
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn load(&mut self, home: &Path) -> Result<()> {
        self.load_with(home, |_| Ok(()))
    }

    // A speech service cannot run the main tool loop. The catalog editor
    // and the quick picker must agree on which models can be activated.
    pub(super) fn main_model(m: &cyberhand_config::Model) -> bool {
        m.tools
            && m.input.contains(&Modality::Text)
            && m.output.contains(&Modality::Text)
            && cyberhand::model_api::Client::validate_route(
                m,
                cyberhand_config::Route::Single,
                m.default_effort.as_deref(),
            )
            .is_ok()
    }

    pub(super) fn profiles_for(home: &Path, config: &Config, app: &AppSettings) -> Result<Self> {
        app.validate()?;
        // The optional services have independent lifetimes. Preserve their
        // original references for repair, but never advertise a missing or
        // incompatible deployment to the recorder or the agent.
        let transcription = app
            .transcription
            .as_ref()
            .is_some_and(|s| s.validate_profile(config).is_ok());
        let speech = app.speech.as_ref().is_some_and(|s| {
            config
                .models
                .get(&s.model)
                .is_some_and(|m| cyberhand::model_api::Speech::validate(m, &s.voice).is_ok())
        });
        let loaded = Arc::new(LoadedModels {
            models: config
                .models
                .iter()
                .map(|(id, m)| (id.clone(), Arc::new(m.clone())))
                .collect(),
            agent_model: config.agent.model.clone(),
            agent_effort: config.agent.effort.clone(),
            agent_speed: config.agent.speed.clone(),
            ultrahand: config.agent.ultrahand,
            persistent: config.agent.persistent,
            exec: config.exec.clone(),
        });
        let profiles = config
            .models
            .iter()
            .filter(|(_, m)| Self::main_model(m))
            .map(|(id, m)| {
                let level = app.efforts.get(id).cloned().unwrap_or_else(|| {
                    if id == &config.agent.model {
                        config.agent.effort.clone()
                    } else {
                        None
                    }
                });
                (
                    id.clone(),
                    Profile {
                        destination_id: m.destination_id(),
                        audio: m.supports_input(Modality::Audio),
                        user_voice_destination: crate::user_voice::Destination::for_model(m),
                        duplex: m.supports_input(Modality::LiveAudio)
                            && m.output.contains(&Modality::LiveAudio)
                            && !m.web_search,
                        live_audio: m.supports_input(Modality::LiveAudio).then(|| {
                            crate::audio::Route {
                                home: home.to_owned(),
                                model: loaded.models[id].clone(),
                                profile: id.clone(),
                                speech,
                                ultrahand: app.ultrahand.unwrap_or(config.agent.ultrahand),
                                session: None,
                            }
                        }),
                        ttl: m.cache_ttl_minutes,
                        window: m.context_window,
                        // Profile names are display-only. Sanitize once
                        // per load, before any picker or tray queries.
                        name: clean(&m.name),
                        levels: m.efforts.clone(),
                        default: m.default_effort.clone(),
                        level,
                        temporary: false,
                        speed: app.speeds.get(id).cloned().unwrap_or_else(|| {
                            config
                                .agent
                                .speed
                                .clone()
                                .filter(|_| id == &config.agent.model)
                        }),
                        temporary_speed: false,
                    },
                )
            })
            .collect();
        let mut next = Self {
            profiles,
            loaded,
            speech,
            transcription,
            app: app.clone(),
            ..Default::default()
        };
        let id = app.model.as_deref().unwrap_or(&config.agent.model);
        if !id.is_empty() && !next.profiles.contains_key(id) {
            next.issue = Some(SelectionIssue::Missing);
        } else if !id.is_empty() {
            next.select(&Setting::Model(id.to_owned()), None)?;
        }
        Ok(next)
    }

    // A catalog refresh (F5 or save) is narrower than /reload. Keep all
    // temporary choices that still apply, including those for inactive
    // models. Drop removed profiles, and make an incompatible active
    // override visible so a changed price is never accepted implicitly.
    pub(super) fn refreshed(&self, home: &Path, config: &Config) -> Result<Self> {
        let mut app = self.app.clone();
        if !self.selected.is_empty() {
            app.model = Some(self.selected.clone());
        }
        let mut next = Self::profiles_for(home, config, &app)?;
        for (id, profile) in &mut next.profiles {
            if let Some(old) = self.profiles.get(id)
                && old.temporary
                && (id == &self.selected
                    || old
                        .level
                        .as_ref()
                        .is_none_or(|l| profile.levels.contains(l)))
            {
                profile.level.clone_from(&old.level);
                profile.temporary = true;
            }
            if let Some(old) = self.profiles.get(id)
                && old.temporary_speed
                && (id == &self.selected
                    || old
                        .speed
                        .as_ref()
                        .is_none_or(|s| next.loaded.models[id].speeds.contains(s)))
            {
                profile.speed.clone_from(&old.speed);
                profile.temporary_speed = true;
            }
        }
        if !next.selected.is_empty() {
            next.select(&Setting::Model(next.selected.clone()), None)?;
        }
        Ok(next)
    }

    // A catalog edit must not re-enable a temporarily disabled microphone
    // or discard an unsaved shortcut. Replace just the selection metadata.
    pub(super) fn adopt_profiles(&mut self, next: Self) {
        self.loaded = next.loaded;
        self.issue = next.issue;
        self.speech = next.speech;
        self.transcription = next.transcription;
        self.profiles = next.profiles;
        self.selected = next.selected;
        self.level = next.level;
    }

    fn load_with(
        &mut self,
        home: &Path,
        mut bind: impl FnMut(&[Chord]) -> Result<()>,
    ) -> Result<()> {
        let config = Config::read(home)?;
        let app: AppSettings = cyberhand_config::read_jsonc(home, "app")?;
        let next = Self::profiles_for(home, &config, &app)?;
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
        self.app = app;
        self.adopt_profiles(next);
        Ok(())
    }

    pub fn speech(&self) -> Option<&Speech> {
        self.app.speech.as_ref().filter(|_| self.speech)
    }

    fn selected_transcription(&self) -> Option<&Transcription> {
        self.app
            .transcription
            .as_ref()
            .filter(|_| self.transcription)
    }

    pub fn transcription(&self) -> Option<(&Transcription, &Arc<LoadedModels>)> {
        // A missing service stays absent until the old take is released.
        // Falling through to the new settings here could upload a private
        // recording that was made before that service was configured.
        if let Some(bound) = &self.bound_input {
            return Some((bound.transcription.as_ref()?, &bound.loaded));
        }
        Some((self.selected_transcription()?, &self.loaded))
    }

    // Expose only settings names, never a service URL or credential source.
    pub fn unavailable_services(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.app.speech.is_some() && !self.speech {
            missing.push("speech.model");
        }
        if self.app.transcription.is_some() && !self.transcription {
            missing.push("transcription.model");
        }
        missing
    }

    pub fn service_notice(&self) -> Option<String> {
        let fields = self.unavailable_services();
        (!fields.is_empty()).then(|| {
            format!(
                "{}  {}",
                self.tr("服务不可用", "Unavailable"),
                fields.join(", ")
            )
        })
    }

    // The recording is a spoken instruction only when the main model can
    // consume it directly. A transcription never grants attachment support.
    pub fn voice(&self) -> Voice {
        self.bound_input
            .as_ref()
            .map_or_else(|| self.selected_voice(), |p| p.voice)
    }

    fn selected_voice(&self) -> Voice {
        if !self.valid() {
            return Voice::Unavailable;
        }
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

    pub fn user_voice_destination(&self) -> Option<crate::user_voice::Destination> {
        self.profiles
            .get(&self.selected)?
            .user_voice_destination
            .clone()
    }

    /// Pin changes take effect independently of model selection. Snapshot
    /// both together when binding the recorder to the current editor.
    pub fn live_audio(&self) -> Option<crate::audio::Route> {
        if let Some(profile) = &self.bound_input {
            let mut route = profile.live_audio.clone()?;
            route.ultrahand = profile.ultrahand;
            route.session.clone_from(&self.app.pinned_session);
            return Some(route);
        }
        if !self.valid() {
            return None;
        }
        let mut route = self.profiles.get(&self.selected)?.live_audio.clone()?;
        route.ultrahand = self.ultrahand();
        route.session.clone_from(&self.app.pinned_session);
        Some(route)
    }

    /// One socket must support both directions. A separately selected TTS
    /// service cannot be substituted for the main model's speaking voice.
    pub fn duplex(&self) -> Option<(&Speech, crate::audio::Route)> {
        let speech = self.speech()?;
        if speech.model != self.selected || !self.profiles.get(&self.selected)?.duplex {
            return None;
        }
        Some((speech, self.live_audio()?))
    }

    /// Resolve the fallback only for text dictation. A native audio
    /// request must never be mirrored to a recognition endpoint.
    pub fn streaming_asr(&self) -> Option<crate::transcription::Online> {
        if self.voice() != Voice::Dictation {
            return None;
        }
        self.transcription()?.0.online()
    }

    /// A menu choice is validated against the currently loaded catalog.
    /// Persist just that choice, so saving an effort never pins a temporary
    /// model or a different profile's temporary reasoning level.
    pub fn select(&mut self, setting: &Setting, save_to: Option<&Path>) -> Result<()> {
        ensure!(!self.failed, ReloadRequired);
        // A native menu can outlive a reload or a switch from the keyboard.
        let id = match setting {
            Setting::Model(id) => id,
            Setting::Effort(id, _) | Setting::Speed(id, _) if self.selected == *id => id,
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
                ensure!(
                    !profile.levels.is_empty()
                        || (level.is_none() && self.issue == Some(SelectionIssue::Effort)),
                    "unsupported effort"
                );
                level.clone()
            }
            _ => profile.level.clone(),
        };
        let unsupported = level.as_ref().is_some_and(|l| !profile.levels.contains(l));
        // An obsolete saved level must be repairable even when this
        // deployment no longer offers any levels. Never accept a new
        // unsupported level or dispatch with a guessed replacement.
        ensure!(
            !unsupported || !matches!(setting, Setting::Effort(..)),
            "unsupported effort"
        );
        // Validate only the axis being edited. A removed reasoning level
        // and a removed speed must be independently repairable in either order.
        let speeds = &self.loaded.models[id].speeds;
        let speed = match setting {
            Setting::Speed(_, value) => {
                ensure!(
                    value
                        .as_ref()
                        .map_or(!speeds.is_empty() || profile.speed.is_some(), |s| speeds
                            .contains(s)),
                    "unsupported speed"
                );
                value.clone()
            }
            _ => profile.speed.clone(),
        };
        let invalid_speed = speed.as_ref().is_some_and(|s| !speeds.contains(s));
        if let Some(home) = save_to {
            self.loaded
                .check(&Config::read(home).context(ReloadRequired)?, id)?;
            setting.save(home)?;
            if matches!(setting, Setting::Model(_)) {
                self.app.model = Some(id.clone());
            } else if matches!(setting, Setting::Speed(..)) {
                self.app.speeds.insert(id.clone(), speed.clone());
            } else {
                self.app.efforts.insert(id.clone(), level.clone());
            }
        }
        if matches!(setting, Setting::Effort(..)) {
            profile.temporary = save_to.is_none();
        }
        if matches!(setting, Setting::Speed(..)) {
            profile.temporary_speed = save_to.is_none();
        }
        profile.speed = speed;
        self.issue = unsupported
            .then_some(SelectionIssue::Effort)
            .or(invalid_speed.then_some(SelectionIssue::Speed));
        self.selected.clone_from(id);
        profile.level.clone_from(&level);
        self.level = level;
        Ok(())
    }

    /// Restoring a per-model preference must neither select that model
    /// nor change the active effort if the user has since moved elsewhere.
    pub(super) fn restore_level(&mut self, id: &str, level: Option<String>) -> Result<()> {
        if id == self.selected {
            return self.select(&Setting::Effort(id.into(), level), None);
        }
        if let Some(profile) = self.profiles.get_mut(id)
            && level.as_ref().is_none_or(|l| profile.levels.contains(l))
        {
            profile.level = level;
            profile.temporary = true;
        }
        Ok(())
    }

    pub(super) fn restore_speed(&mut self, id: &str, speed: Option<String>) -> Result<()> {
        if id == self.selected {
            return self.select(&Setting::Speed(id.into(), speed), None);
        }
        if let Some(profile) = self.profiles.get_mut(id)
            && speed
                .as_ref()
                .is_none_or(|s| self.loaded.models[id].speeds.contains(s))
        {
            profile.speed = speed;
            profile.temporary_speed = true;
        }
        Ok(())
    }

    pub(super) fn current(&self) -> &str {
        if self.selected.is_empty() {
            self.tr("未选择", "Not selected")
        } else {
            &self.selected
        }
    }

    pub fn ultrahand(&self) -> bool {
        self.app.ultrahand.unwrap_or(self.loaded.ultrahand)
    }

    pub fn supports_persistent(&self) -> bool {
        self.valid()
            && self
                .loaded
                .models
                .get(&self.selected)
                .is_some_and(|m| m.supports_persistent)
    }

    pub fn persistent(&self) -> bool {
        self.supports_persistent() && self.app.persistent.unwrap_or(self.loaded.persistent)
    }

    // Report each setting independently. A retired speed must not make
    // a valid effort look like a switch back to the provider default.
    // Admission still requires valid() for the complete selection.
    pub fn effective_effort(&self) -> Option<&str> {
        if matches!(
            self.issue,
            Some(SelectionIssue::Missing | SelectionIssue::Effort)
        ) {
            return None;
        }
        self.level.as_deref().or_else(|| self.default_effort())
    }

    pub fn speed_levels(&self) -> &[String] {
        self.loaded
            .models
            .get(&self.selected)
            .map_or(&[], |m| &m.speeds)
    }

    pub fn default_speed(&self) -> Option<&str> {
        self.loaded
            .models
            .get(&self.selected)?
            .default_speed
            .as_deref()
    }

    pub(super) fn speed_needs_reset(&self) -> bool {
        // The first error shown by IPC may be the effort. Both overrides
        // can disappear in one catalog edit, so allow either repair first.
        self.issue.is_some()
            && self
                .profiles
                .get(&self.selected)
                .and_then(|p| p.speed.as_ref())
                .is_some_and(|speed| !self.speed_levels().contains(speed))
    }

    pub fn effective_speed(&self) -> Option<&str> {
        if self.speed_needs_reset() {
            return None;
        }
        self.profiles
            .get(&self.selected)?
            .speed
            .as_deref()
            .or_else(|| self.default_speed())
    }

    pub fn has_speeds(&self) -> bool {
        !self.speed_levels().is_empty()
            || self
                .profiles
                .get(&self.selected)
                .is_some_and(|p| p.speed.is_some())
    }

    pub fn default_effort(&self) -> Option<&str> {
        self.profiles.get(&self.selected)?.default.as_deref()
    }

    pub fn supports_live_screen(&self) -> bool {
        self.valid()
            && self
                .loaded
                .models
                .get(&self.selected)
                .is_some_and(|m| m.supports_input(Modality::LiveVideo))
    }

    pub fn cache_ttl_minutes(&self) -> Option<u32> {
        self.profiles.get(&self.selected)?.ttl
    }

    pub(super) fn destination_id(&self) -> Option<&str> {
        Some(&self.profiles.get(&self.selected)?.destination_id)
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
        if self.issue == Some(SelectionIssue::Effort) {
            return self.tr("已失效", "Unavailable");
        }
        if self.persistent() {
            return self.tr("持续模式", "Persistent");
        }
        self.describe_effort(self.effective_effort())
    }

    pub(super) fn describe_effort<'a>(&self, level: Option<&'a str>) -> &'a str {
        level.map_or(self.tr("服务商默认", "Provider default"), |id| {
            effort_label(id, self.chinese)
        })
    }

    pub(super) fn task(&self, task: Task) -> &str {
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
            self.selection_notice().unwrap_or_else(|| self.level()),
            self.app
                .pinned_session
                .as_deref()
                .map_or_else(String::new, |id| format!("    {}", &id[..8]))
        )
    }

    pub fn models(&self) -> impl ExactSizeIterator<Item = ModelChoice<'_>> {
        self.profiles.iter().map(|(id, p)| ModelChoice {
            label: menu_label(id),
            hint: &p.name,
            id,
            checked: *id == self.selected,
        })
    }

    pub fn efforts(&self) -> Vec<Item> {
        let Some(m) = self
            .profiles
            .get(&self.selected)
            .filter(|m| !m.levels.is_empty() || self.issue == Some(SelectionIssue::Effort))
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
            m.default
                .as_deref()
                .map(|id| clean(effort_label(id, self.chinese)))
                .unwrap_or_default(),
            Command::Apply(Setting::Effort(self.selected.clone(), None), true),
            self.level.is_none(),
        )];
        items.extend(m.levels.iter().map(|level| {
            Item::choice(
                clean(effort_label(level, self.chinese)),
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

    pub(super) fn describe_speed<'a>(&self, tier: Option<&'a str>) -> &'a str {
        tier.map_or(self.tr("服务商默认", "Provider default"), |s| {
            speed_label(s, self.chinese)
        })
    }

    pub fn speeds(&self) -> Vec<Item> {
        let Some(profile) = self
            .profiles
            .get(&self.selected)
            .filter(|_| self.has_speeds())
        else {
            return Vec::new();
        };
        let mut items = vec![Item::choice(
            self.tr("默认", "Default").into(),
            self.describe_speed(self.default_speed()).into(),
            Command::Apply(Setting::Speed(self.selected.clone(), None), true),
            profile.speed.is_none(),
        )];
        items.extend(self.speed_levels().iter().map(|speed| {
            let label = self.describe_speed(Some(speed));
            Item::choice(
                label.into(),
                if label == speed {
                    String::new()
                } else {
                    speed.clone()
                },
                Command::Apply(
                    Setting::Speed(self.selected.clone(), Some(speed.clone())),
                    true,
                ),
                profile.speed.as_ref() == Some(speed),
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

    pub fn can_switch_session(&self, task: Task) -> bool {
        !task.active() && !self.finishing_session
    }

    // The catalog is rebuilt from current capabilities on every query.
    // Hand out static names and hints so the tray and slash picker only
    // allocate strings for the rows they actually include.
    pub fn commands(
        &self,
        task: Task,
    ) -> impl Iterator<Item = (&'static str, &'static str, Command)> {
        use Command::*;
        // Leave room for the task-, profile- and desktop-specific tail.
        let mut items = Vec::with_capacity(48);
        items.extend([
            ("model", self.tr("切换主模型", "Main model"), Models),
            ("effort", self.tr("思考强度", "Reasoning effort"), Efforts),
            (
                "ultrahand",
                if self.ultrahand() {
                    self.tr("关闭 Ultrahand 模式", "Turn off Ultrahand")
                } else {
                    self.tr(
                        "开启 Ultrahand 并行协作",
                        "Turn on Ultrahand for parallel work",
                    )
                },
                Apply(Setting::Ultrahand(!self.ultrahand()), true),
            ),
        ]);
        if self.has_speeds() {
            items.push(("speed", self.tr("推理速度", "Inference speed"), Speeds));
        }
        if self.supports_persistent() {
            items.push((
                "persistent",
                if self.persistent() {
                    self.tr("关闭持续模式", "Turn off persistent reasoning")
                } else {
                    self.tr("开启持续模式", "Turn on persistent reasoning")
                },
                Apply(
                    Setting::Persistent(self.selected.clone(), !self.persistent()),
                    true,
                ),
            ));
        }
        items.extend([
            (
                "providers",
                self.tr("配置渠道与模型", "Manage providers and models"),
                Providers,
            ),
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
                "unsent",
                self.tr("取回未发送的输入", "Recover unsent input"),
                Unsent,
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
                "annotations",
                self.tr(
                    "管理屏幕批注、图层和暂存",
                    "Screen annotations, layers and recovery",
                ),
                Annotations(crate::annotations::Action::Overview),
            ),
            (
                "focus",
                self.tr("聚焦输入框", "Focus the editor"),
                Key(Shortcut::Focus),
            ),
            (
                "dismiss",
                self.tr("关闭当前卡片", "Dismiss current card"),
                Key(Shortcut::Dismiss),
            ),
            (
                "dismiss-all",
                self.tr(
                    "关闭全部通知，保留待答问题",
                    "Dismiss all notices, keep questions",
                ),
                Key(Shortcut::DismissAll),
            ),
            (
                "shows",
                self.tr("恢复未关闭的卡片", "Restore open cards"),
                Shows,
            ),
            (
                "hide-shows",
                self.tr("暂时收起展示卡片", "Hide open cards"),
                HideShows,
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
                Shortcuts,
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
                "user-voice",
                self.tr(
                    "认主，录制或管理声音样本",
                    "Record or manage your voice sample",
                ),
                UserVoice,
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
        ]);
        if self.voice() != crate::input::Voice::Unavailable {
            items.extend([
                ("voice", self.tr("语音输入", "Voice input"), Voice(true)),
                (
                    "voice-once",
                    self.tr("单次语音", "Voice once"),
                    EditorVoiceOnce,
                ),
                (
                    "pause",
                    self.tr("暂停录音", "Pause recording"),
                    EditorSegment(crate::input::Segment::Pause),
                ),
                (
                    "resume-recording",
                    self.tr("继续录音", "Resume recording"),
                    EditorSegment(crate::input::Segment::Resume),
                ),
                (
                    "retake",
                    self.tr("重录", "Record again"),
                    EditorSegment(crate::input::Segment::Retake),
                ),
            ]);
        }
        // Browser sessions outlive individual model requests. Keep them
        // reachable even when the conversation has stopped or is idle.
        items.push((
            "tasks",
            self.tr("查看运行中的任务", "List running tasks"),
            Tasks,
        ));
        match task {
            Task::Running => items.push((
                "stop",
                self.tr("停止任务或指定 ID", "Stop all or specify an ID"),
                Stop,
            )),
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
            if self.duplex().is_some() {
                items.push((
                    CALL,
                    self.tr(
                        "全双工语音通话，持续上传麦克风",
                        "Voice call with continuous microphone upload",
                    ),
                    Duplex(false),
                ));
                if self.supports_live_screen() {
                    items.push((
                        SCREEN_CALL,
                        self.tr(
                            "全双工通话，持续上传麦克风和主屏",
                            "Voice call with live mic and primary screen",
                        ),
                        Duplex(true),
                    ));
                }
            }
            if self.supports_live_screen() {
                items.push((
                    LIVE_COMMAND,
                    self.tr("本次任务实时共享主屏", "Stream primary screen for one task"),
                    Live(String::new()),
                ));
            }
        }
        // Renaming only writes presentation metadata. It is safe even
        // while this session's journal is open in the agent worker.
        if self.app.pinned_session.is_some() {
            items.push((
                "rename",
                self.tr("重命名当前会话", "Rename conversation"),
                Rename(String::new()),
            ));
        }
        if self.can_switch_session(task) {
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
            // The compositor owns global bindings on Wayland. Keep the
            // direct command in sync with the settings menu there.
            .filter(|(_, _, command)| *command != Shortcuts || !crate::wayland())
    }

    pub fn menu(&self, task: Task, visible: bool) -> Menu {
        use Command::*;
        let title = format!("CyberHand    {}", clean(&self.status(task)));
        // Give a fresh installation an actionable model menu without
        // pushing stop or quit below the tray's first visible screen.
        let mut models = Vec::with_capacity(self.profiles.len() + 1);
        models.extend(self.models().map(ModelChoice::into_item));
        models.push(Item::new(
            self.tr("配置渠道与模型", "Manage providers and models"),
            Providers,
        ));
        let mut items = vec![
            Item::new(self.tr("打开输入框", "Show input"), Show),
            Item {
                group: Some(TrayGroup::Models),
                label: format!(
                    "{}    {}",
                    self.tr("主模型", "Model"),
                    clean(self.current())
                ),
                children: models,
                ..Item::default()
            },
            Item {
                group: Some(TrayGroup::Efforts),
                label: format!(
                    "{}    {}",
                    self.tr("思考强度", "Effort"),
                    clean(self.level())
                ),
                children: self.efforts(),
                ..Item::default()
            },
        ];
        if self.has_speeds() {
            items.push(Item {
                group: Some(TrayGroup::Speeds),
                label: format!(
                    "{}    {}",
                    self.tr("速度", "Speed"),
                    if self.speed_needs_reset() {
                        self.tr("已失效", "Unavailable")
                    } else {
                        self.describe_speed(self.effective_speed())
                    }
                ),
                children: self.speeds(),
                ..Item::default()
            });
        }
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
        if self.can_switch_session(task) {
            conversations.extend([
                Item::new(self.tr("新建并固定", "New conversation"), New),
                Item::new(self.tr("恢复并固定", "Resume and pin"), Sessions),
            ]);
        }
        conversations.push(Item::new(self.tr("查看当前状态", "Show status"), Status));
        items.push(Item {
            group: Some(TrayGroup::Conversations),
            label: self.tr("会话", "Conversations").into(),
            children: conversations,
            ..Item::default()
        });
        if visible {
            items.push(Item::new(self.tr("收起输入框", "Hide input"), Hide));
        }
        for (name, hint, command) in self.commands(task) {
            if name == "retry" {
                continue;
            }
            if matches!(
                command,
                Settings
                    | Microphones
                    | Reload
                    | Help
                    | Stop
                    | CancelCompaction(_)
                    | Continue
                    | Quit
            ) {
                let label = if command == Settings {
                    self.tr("设置", "Settings")
                } else {
                    hint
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

// Only the display name is localized. Keep the case-sensitive ID in the
// action so slash completion, saved settings and IPC work in either locale.
pub(super) fn speed_label(id: &str, chinese: bool) -> &str {
    match (id, chinese) {
        ("standard", true) => "标准",
        ("standard", false) => "Standard",
        ("fast", true) => "快速",
        ("fast", false) => "Fast",
        ("ultrafast", true) => "极速",
        ("ultrafast", false) => "Ultrafast",
        ("flex", true) => "弹性",
        ("flex", false) => "Flex",
        _ => id,
    }
}

pub(super) fn effort_label(id: &str, chinese: bool) -> &str {
    match (id, chinese) {
        (EFFORT_NONE, true) => "关闭",
        (EFFORT_NONE, false) => "Off",
        _ => id,
    }
}

// Menu labels cross UTF-16 and D-Bus boundaries. Only the displayed string
// is sanitized, never the actual profile id sent back by a selection.
pub fn clean(value: &str) -> String {
    menu_label(value).into_owned()
}

fn menu_label(value: &str) -> Cow<'_, str> {
    const LIMIT: usize = 200;
    // Short printable ASCII identifiers already have their exact menu
    // representation. Most can be searched without allocating a label.
    if value.len() <= LIMIT && value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return Cow::Borrowed(value);
    }
    Cow::Owned(
        value
            .chars()
            .take(LIMIT)
            .map(|c| {
                if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                {
                    ' '
                } else {
                    c
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loaded_deployments_guard_private_routes_and_isolate_unrelated_edits() -> Result<()> {
        let home = tempfile::tempdir()?;
        let file = home.path().join("models.json");
        let catalog = serde_json::json!({"providers":{
            "a":{"api":"openai-completions","base_url":"http://127.0.0.1:9",
                "models":[{"id":"main","efforts":["low","high"],"default_effort":"low"}]},
            "b":{"base_url":"http://127.0.0.1:10","models":[{"id":"other"}]}
        }});
        fs::write(&file, catalog.to_string())?;
        fs::write(
            home.path().join("config.json"),
            r#"{"exec":{"model":"b/other"}}"#,
        )?;
        let mut c = Controls::default();
        c.load(home.path())?;
        let read = || c.loaded.for_turn(home.path(), "a/main");
        assert_eq!(read()?.models.len(), 2);
        for (key, value) in [
            ("base_url", "http://127.0.0.1:11"),
            ("api", "anthropic-messages"),
            ("api_key_env", "NEW_KEY"),
            ("session_header", "X-New-Session"),
            ("default_effort", "high"),
        ] {
            let mut changed = catalog.clone();
            let provider = &mut changed["providers"]["a"];
            if key == "default_effort" {
                provider["models"][0][key] = value.into();
            } else {
                provider[key] = value.into();
            }
            fs::write(&file, changed.to_string())?;
            assert!(read().is_err_and(|err| err.is::<ReloadRequired>()), "{key}");
        }
        let mut changed = catalog.clone();
        changed["providers"]["b"]["base_url"] = "http://127.0.0.1:12".into();
        fs::write(&file, changed.to_string())?;
        let turn = read()?;
        assert!(!turn.models.contains_key("b/other"));
        assert!(turn.select(None, None).is_err());
        fs::write(&file, catalog.to_string())?;
        fs::write(
            home.path().join("config.json"),
            r#"{"exec":{"model":"a/main"}}"#,
        )?;
        assert!(read()?.exec.model.is_empty());
        Ok(())
    }

    #[test]
    fn recovery_checks_the_audio_route_but_allows_catalog_metadata_edits() -> Result<()> {
        let home = tempfile::tempdir()?;
        let file = home.path().join("models.json");
        let catalog = serde_json::json!({"providers":{"local":{"api":"openai-completions",
            "base_url":"http://127.0.0.1:9/v1","models":[{"id":"voice","input":["text","audio"]}]}}});
        std::fs::write(&file, catalog.to_string())?;
        std::fs::write(home.path().join("app.json"), r#"{"model":"local/voice"}"#)?;
        let mut controls = Controls::default();
        controls.load(home.path())?;
        let original = controls.chosen_input();
        for (key, value, allowed) in [
            ("name", serde_json::json!("New label"), true),
            ("cache_ttl_minutes", serde_json::json!(60), true),
            (
                "base_url",
                serde_json::json!("http://127.0.0.1:10/v1"),
                false,
            ),
            ("api_key_env", serde_json::json!("NEW_KEY"), false),
            ("input", serde_json::json!(["text"]), false),
        ] {
            let mut edit = catalog.clone();
            edit["providers"]["local"]["models"][0][key] = value;
            std::fs::write(&file, edit.to_string())?;
            controls.load(home.path())?;
            assert_eq!(
                controls.same_recording_destination(&original),
                allowed,
                "{key}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_deleted_selection_cannot_be_saved_and_the_new_catalog_can_repair_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let catalog = home.join("models.json");
        let app = home.join("app.jsonc");
        fs::write(
            &catalog,
            r#"{"providers":{"p":{"base_url":"http://localhost:9","models":[{"id":"old"}]}}}"#,
        )?;
        let saved = r#"{/* preserve */"model":"p/old","efforts":{"p/new":"retired"}}"#;
        fs::write(&app, saved)?;
        let mut c = Controls::default();
        c.load(home)?;
        fs::write(
            &catalog,
            r#"{"providers":{"p":{"base_url":"http://localhost:9","models":[{"id":"new"}]}}}"#,
        )?;
        let old = Setting::Model("p/old".into());
        assert!(c.select(&old, Some(home)).is_err());
        c.load(home)?;
        assert_eq!(c.profile_ids(), ["p/new"]);
        assert!(!c.valid() && c.selected.is_empty());
        assert!(c.select(&old, Some(home)).is_err());
        assert_eq!(fs::read_to_string(&app)?, saved);
        c.select(&Setting::Model("p/new".into()), Some(home))?;
        assert!(!c.valid() && c.effort_levels().is_empty());
        assert_eq!(c.efforts().len(), 1);
        c.select(&Setting::Effort("p/new".into(), None), Some(home))?;
        c.load(home)?;
        assert!(c.valid() && c.selected == "p/new");
        assert!(fs::read_to_string(app)?.contains("/* preserve */"));
        Ok(())
    }

    #[test]
    fn model_picker_uses_only_declared_deployments() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut controls = Controls::default();
        controls.load(home.path())?;
        assert!(controls.profile_ids().is_empty());
        fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"local":{"models":[
                {"id":"chat","base_url":"http://127.0.0.1:9/v1"},
                {"id":"draft"},
                {"id":"bad","base_url":"http://example.org"},
                {"id":"bad-header","base_url":"https://example.org","session_header":"Authorization"}
            ]}}}"#,
        )?;
        controls.load(home.path())?;
        assert_eq!(controls.profile_ids(), ["local/chat"]);
        for id in ["draft", "bad", "bad-header"] {
            assert!(
                controls
                    .select(&Setting::Model(format!("local/{id}")), Some(home.path()))
                    .is_err()
            );
        }
        assert!(!home.path().join("app.json").exists());
        assert_eq!(controls.models().len(), 1);
        assert_eq!(
            controls.menu(Task::Idle, false).items[1].children[0].label,
            "local/chat"
        );
        Ok(())
    }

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
            "models":[{"id":"chat"},{"id":"tts","type":"tts","api":"openai-tts","output":["audio"]},
                      {"id":"speech","type":"tts","api":"deepseek-tts","output":["audio"]}]}}}"#,
        )?;
        let mut controls = Controls::default();
        controls.load(root)?;
        assert!(controls.app.speech.is_none());
        for (model, valid) in [("chat", false), ("absent", false), ("tts", true)] {
            let app =
                serde_json::json!({"speech":{"model":format!("local/{model}"),"voice":"test"}});
            fs::write(root.join("app.json"), app.to_string())?;
            controls.load(root)?;
            assert_eq!(controls.speech().is_some(), valid);
            assert_eq!(
                controls.unavailable_services().contains(&"speech.model"),
                !valid
            );
            assert!(controls.profiles.contains_key("local/chat"));
        }
        assert!(controls.app.speech.is_some());
        assert!(!controls.profiles.contains_key("local/tts"));
        // Protocol support alone does not add deployments to the picker.
        // Speech remains opt-in even if the gateway also hosts a chat model.
        for (voice, valid) in [("stella", true), ("tide", true), ("  ", false)] {
            let app = serde_json::json!({"speech":{"model":"local/speech","voice":voice}});
            fs::write(root.join("app.json"), app.to_string())?;
            assert_eq!(controls.load(root).is_ok(), valid);
        }
        assert_eq!(controls.app.speech.as_ref().unwrap().voice, "tide");
        assert!(!controls.profiles.contains_key("local/speech"));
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
        assert_eq!(load("main", "hear", "listen")?, Voice::Dictation);
        assert_eq!(load("main", "talk", "talk")?, Voice::Unavailable);
        assert_eq!(load("both", "read", "listen")?, Voice::Native);
        for (main, say, hear) in [("read", "read", "listen"), ("listen", "read", "listen")] {
            assert_eq!(load(main, say, hear)?, Voice::Unavailable);
        }
        assert!(!controls.valid() && controls.selected.is_empty());
        assert!(controls.profile_ids().contains(&"gateway/both"));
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
    fn a_bound_take_cannot_follow_a_replaced_transcription_alias() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let install = |port| {
            fs::write(root.join("models.json"), serde_json::json!({
            "providers":{"local":{"base_url":format!("http://127.0.0.1:{port}/v1"), "models":[
                {"id":"text"},
                {"id":"asr","type":"asr","api":"openai-asr","input":["audio"]}
            ]}}
        }).to_string())
        };
        install(11111)?;
        fs::write(
            root.join("app.json"),
            r#"{"model":"local/text","transcription":{"model":"local/asr"}}"#,
        )?;
        let mut controls = Controls::default();
        controls.load(root)?;
        let original = controls.chosen_input();
        assert!(controls.same_recording_destination(&original));
        install(22222)?;
        controls.load(root)?;
        assert!(!controls.same_recording_destination(&original));
        controls.bound_input = Some(original);
        let now = Config::read(root)?;
        let (Transcription::Model { model }, bound) = controls.transcription().unwrap() else {
            panic!("missing recorded service");
        };
        assert!(bound.check(&now, model).is_err());
        assert!(controls.loaded.check(&now, model).is_ok());
        // A replacement WebSocket URL must not become a live destination
        // for a take originally made under an offline recognition profile.
        controls.app.transcription = Some(Transcription::Endpoint {
            url: "ws://127.0.0.1:33333".into(),
            api_key_env: "TEST_ASR".into(),
        });
        assert!(controls.streaming_asr().is_none());
        controls.bound_input = None;
        assert!(controls.streaming_asr().is_some());
        Ok(())
    }

    #[test]
    fn asr_is_optional_and_cannot_override_native_audio_or_accept_mixed_credentials() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        let root = home.path();
        fs::write(
            root.join("models.json"),
            r#"{"providers":{"local":{"models":[
            {"id":"text","base_url":"http://127.0.0.1:9/v1"},
            {"id":"native","input":["text","audio"],"base_url":"http://127.0.0.1:9/v1"},
            {"id":"dictation","type":"asr","api":"deepseek-asr","input":["audio"],"base_url":"http://127.0.0.1:9/v1"},
            {"id":"speech","type":"tts","api":"deepseek-tts","output":["audio"],"base_url":"http://127.0.0.1:9/v1"},
            {"id":"unconfigured","type":"asr","api":"openai-asr","input":["audio"]}
        ]}}}"#,
        )?;
        // Loading the picker and switching models must remain offline.
        fs::write(
            root.join("auth.json"),
            "credentials never read during selection",
        )?;
        let app = root.join("app.json");
        fs::write(&app, r#"{"transcription":{"model":"local/dictation"}}"#)?;
        let mut controls = Controls::default();
        controls.load(root)?;
        assert!(!controls.profiles.contains_key("local/dictation"));
        controls.select(&Setting::Model("local/text".into()), None)?;
        assert_eq!(controls.voice(), Voice::Dictation);
        controls.select(&Setting::Model("local/native".into()), None)?;
        assert_eq!(controls.voice(), Voice::Native);
        for bad in [
            r#"{"model":"local/speech"}"#,
            r#"{"model":"local/text"}"#,
            r#"{"model":"local/unconfigured"}"#,
            r#"{"model":"missing"}"#,
        ] {
            fs::write(
                &app,
                format!(r#"{{"model":"local/native","transcription":{bad}}}"#),
            )?;
            controls.load(root)?;
            assert_eq!(controls.voice(), Voice::Native);
            assert!(controls.transcription().is_none());
            assert_eq!(controls.unavailable_services(), ["transcription.model"]);
            controls.select(&Setting::Model("local/text".into()), None)?;
            assert_eq!(controls.voice(), Voice::Unavailable);
            controls.select(&Setting::Model("local/native".into()), None)?;
        }
        for bad in [
            r#"{"model":"local/dictation","url":"https://wrong.test"}"#,
            r#"{"model":"local/dictation","api_key_env":"WRONG"}"#,
            r#"{"model":"local/dictation","url":"https://wrong.test","api_key_env":"WRONG"}"#,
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
            r#"{"providers":{"local":{"base_url":"http://127.0.0.1:9/v1","models":[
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
    fn reasoning_off_keeps_its_id_across_locales_completion_and_reload() -> Result<()> {
        use crate::palette::Panel;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"lab":{"base_url":"http://127.0.0.1:9/v1","models":[
                {"id":"a","efforts":["none","high","Off"],"default_effort":"high"},
                {"id":"b","efforts":["none"],"default_effort":"none"}
            ]}}}"#,
        )?;
        fs::write(home.join("app.json"), r#"{"model":"lab/a"}"#)?;
        let mut c = Controls::default();
        c.load(home)?;
        let off = Setting::Effort("lab/a".into(), Some("none".into()));
        for (chinese, label) in [(true, "关闭"), (false, "Off")] {
            c.chinese = chinese;
            let query = |arg| Panel::query(&c, Task::Idle, arg);
            let partial = query("effort non");
            assert_eq!(partial.selected_item().unwrap().label, label);
            assert_eq!(partial.completion().as_deref(), Some("/effort none"));
            assert_eq!(partial.accept(), None);
            assert_eq!(
                query("effort none").accept(),
                Some(Command::Apply(off.clone(), true))
            );
            assert_eq!(
                query("effort Off").accept(),
                Some(Command::Apply(
                    Setting::Effort("lab/a".into(), Some("Off".into())),
                    true
                ))
            );
            if chinese {
                assert_eq!(
                    query("effort 关闭").completion().as_deref(),
                    Some("/effort none")
                );
            }
            c.select(&off, Some(home))?;
            c.load(home)?;
            assert_eq!(c.app.efforts["lab/a"].as_deref(), Some("none"));
            assert_eq!(c.effective_effort(), Some("none"));
            assert_eq!(c.level(), label);
            let reset = Setting::Effort("lab/a".into(), None);
            assert_eq!(
                Panel::query(&c, Task::Idle, "effort default").accept(),
                Some(Command::Apply(reset.clone(), true))
            );
            c.select(&reset, Some(home))?;
            c.load(home)?;
            assert_eq!(c.app.efforts["lab/a"], None);
            assert_eq!(c.effective_effort(), Some("high"));
            c.select(&Setting::Model("lab/b".into()), None)?;
            assert_eq!(c.efforts()[0].hint, label);
            assert_eq!(c.level(), label);
            c.select(&Setting::Model("lab/a".into()), None)?;
        }
        Ok(())
    }

    #[test]
    fn speeds_are_per_deployment_and_temporary_choices_do_not_change_effort() -> Result<()> {
        use crate::palette::Panel;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"p":{"base_url":"http://127.0.0.1:9/v1","models":[
            {"id":"a","efforts":["low","high"],"speeds":["standard","fast","ultrafast"],"default_speed":"standard"},
            {"id":"b"}
        ]}}}"#,
        )?;
        fs::write(
            home.join("config.json"),
            r#"{"agent":{"model":"p/a","effort":"high","speed":"fast"}}"#,
        )?;
        let path = home.join("app.jsonc");
        fs::write(&path, "{ // keep\n \"glass_cursor\": false\n}")?;
        let mut c = Controls::default();
        c.load(home)?;
        assert_eq!(c.effective_speed(), Some("fast"));
        let turbo = Setting::Speed("p/a".into(), Some("ultrafast".into()));
        for chinese in [false, true] {
            c.chinese = chinese;
            assert_eq!(
                Panel::query(&c, Task::Running, "speed").accept(),
                Some(Command::Speeds)
            );
            assert_eq!(
                Panel::query(&c, Task::Running, "speed ultr")
                    .completion()
                    .as_deref(),
                Some("/speed ultrafast")
            );
            assert_eq!(
                Panel::query(&c, Task::Running, "speed ultrafast").accept(),
                Some(Command::Apply(turbo.clone(), true))
            );
            assert_eq!(Panel::query(&c, Task::Running, "speed flex").accept(), None);
        }
        c.select(&turbo, None)?;
        assert_eq!(c.effective_speed(), Some("ultrafast"));
        assert_eq!(c.effective_effort(), Some("high"));
        assert!(!fs::read_to_string(&path)?.contains("speeds"));
        c.select(&Setting::Model("p/b".into()), None)?;
        assert!(!c.commands(Task::Idle).any(|(key, _, _)| key == "speed"));
        assert!(c.select(&turbo, Some(home)).is_err());
        assert!(c.effective_speed().is_none());
        c.select(&Setting::Model("p/a".into()), None)?;
        assert_eq!(c.effective_speed(), Some("ultrafast"));
        c.select(&Setting::Speed("p/a".into(), None), Some(home))?;
        c.load(home)?;
        assert_eq!(c.app.speeds["p/a"], None);
        assert_eq!(c.effective_speed(), Some("standard"));
        assert_eq!(c.effective_effort(), Some("high"));
        assert!(fs::read_to_string(&path)?.contains("// keep"));
        Ok(())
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
            r#"{"providers":{"test":{"base_url":"http://127.0.0.1:9/v1","models":[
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
            r#"{"providers":{"test":{"base_url":"http://127.0.0.1:9/v1","models":[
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
        c.load(home).unwrap();
        assert_eq!(c.selected, "test/b");
        assert!(!c.valid() && c.effective_effort().is_none());
        assert!(c.selection_notice().unwrap().contains("/effort"));
        c.select(&Setting::Effort("test/b".into(), None), Some(home))
            .unwrap();
        assert!(c.valid());
        c.load(home).unwrap();
        assert!(c.valid() && c.effective_effort().is_none());
    }
}
