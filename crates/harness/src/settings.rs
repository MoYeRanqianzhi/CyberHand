//! Persist one desktop setting at a time. Temporary overrides and
//! credentials never get serialized here.
use crate::{
    audio::Inputs,
    controls::{AppSettings, Command, Controls, Item, clean},
    palette::{Caption, Panel},
    wake::{Chord, Shortcut, Wake},
};
use anyhow::{Context, Result, ensure};
use serde::de::IgnoredAny;
use std::path::Path;
use winit::keyboard::{Key, ModifiersState, NamedKey};

pub(super) mod document;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    Model(String),
    Effort(String, Option<String>),
    Speed(String, Option<String>),
    Ultrahand(bool),
    // A popup may outlive a remote model change. Carry the profile
    // the user actually saw so a stale click cannot affect another one.
    Persistent(String, bool),
    Glass(bool),
    GlassAnnotations(bool),
    TrafficLights(bool),
    UniformText(bool),
    FrostedGlass(bool),
    SmoothPointer(bool),
    KeepOpenAfterSend(bool),
    AutoRecordNextTurn(bool),
    VoiceWake(bool),
    Shortcut(Shortcut, Option<Wake>),
    Microphone(Option<String>),
    Session {
        previous: Option<String>,
        id: String,
    },
}

/// A reload may have to wait for speech or a journal writer. Only clear
/// overrides made *before* the request. Saving an option meanwhile cancels
/// any pending temporary override of that field. Bound storage by settings
/// and models, even if a slider/menu is used repeatedly during a long run.
#[derive(Default)]
pub(super) struct PendingReload {
    pub overrides: Vec<Setting>,
}

impl PendingReload {
    /// A temporary opt-in only covers the service shown when the user
    /// clicked. A queued file reload can replace its endpoint, credential
    /// source, keyword list or turn detector while a take is in progress.
    /// Replaying "on" in that case would start sending audio elsewhere.
    pub fn reconcile_wake(
        &mut self,
        previous: Option<&crate::voice::Service>,
        loaded: Option<&crate::voice::Service>,
    ) -> bool {
        if !self.overrides.contains(&Setting::VoiceWake(true)) {
            return true;
        }
        if let (Some(previous), Some(loaded)) = (previous, loaded)
            && loaded.same_service(previous)
        {
            return true;
        }
        self.remember(&Setting::VoiceWake(false), false);
        false
    }

    pub fn remember(&mut self, next: &Setting, saved: bool) {
        self.overrides.retain(|old| match (old, next) {
            (Setting::Shortcut(left, _), Setting::Shortcut(right, _)) => left != right,
            (Setting::Effort(left, _), Setting::Effort(right, _))
            | (Setting::Speed(left, _), Setting::Speed(right, _)) => left != right,
            _ => std::mem::discriminant(old) != std::mem::discriminant(next),
        });
        if !saved {
            self.overrides.push(next.clone());
        }
    }
}

impl Controls {
    // An explicit selection and a submission to a pinned conversation
    // must give the same recovery choices. Neither changes the pin.
    pub(super) fn session_format_notice(&self, error: &anyhow::Error) -> Option<&'static str> {
        if error.is::<crate::drafts::Full>() {
            return Some(self.tr(
                "草稿已满，请先处理现有草稿",
                "Finish an existing draft before switching",
            ));
        }
        error
            .is::<cyberhand_computer_use::session::HeaderError>()
            .then(|| {
                self.tr(
                    "无法读取此会话格式，请用 /new 新建或 /resume 切换",
                    "Unreadable session format. Use /new or /resume",
                )
            })
    }

    // The pinned UUID, not the last modified log or launch directory,
    // determines the next conversation. A failed save leaves the old
    // destination active. Explicit new conversations are the only empty
    // journals created by opening a picker or waking the application.
    pub fn pin(&mut self, home: &Path, target: Option<String>) -> Result<()> {
        use cyberhand_computer_use::session::Session;
        let store = home.join("agent");
        let id = match target {
            Some(id) => Session::summary(&store, &id)?.id,
            None => {
                // Do not create an empty journal for an already stale
                // selection. The save still checks for a concurrent edit.
                let app: AppSettings = cyberhand_config::read_jsonc(home, "app")?;
                ensure!(
                    app.pinned_session == self.app.pinned_session,
                    "pinned session changed, reload settings"
                );
                Session::open(&store, None, false, String::new(), String::new())?.id
            }
        };
        Setting::Session {
            previous: self.app.pinned_session.clone(),
            id: id.clone(),
        }
        .save(home)?;
        self.app.pinned_session = Some(id);
        Ok(())
    }

    pub fn session_rows(
        &self,
        recent: Vec<cyberhand_computer_use::session::Summary>,
        drafts: &crate::drafts::Drafts,
        unsent: &std::collections::BTreeMap<&str, usize>,
    ) -> Vec<Item> {
        recent
            .into_iter()
            .map(|s| {
                let checked = Some(&s.id) == self.app.pinned_session.as_ref();
                // A recording placeholder or a private request is not a
                // useful subject. Distinguish these from an unused /new.
                let label = s.title.unwrap_or_else(|| {
                    match s.first_request.as_deref() {
                        None if !s.has_records => self.tr("新会话", "New conversation"),
                        Some(t) if t.starts_with("[Spoken user instruction]") => {
                            self.tr("语音会话", "Voice conversation")
                        }
                        _ => self.tr("未命名会话", "Untitled conversation"),
                    }
                    .into()
                });
                let mut hint = s.id[..8].to_owned();
                if drafts.sessions().any(|id| id == s.id) {
                    hint = format!("{}  {hint}", self.tr("草稿", "Draft"));
                }
                if let Some(count) = unsent.get(s.id.as_str()) {
                    hint = format!("{} {count}  {hint}", self.tr("未发", "Unsent"));
                }
                Item::choice(label, hint, Command::Pin(s.id), checked)
            })
            .collect()
    }

    pub fn settings(&self, wayland: bool) -> Panel {
        let tr = |zh, en| self.tr(zh, en);
        let mut rows = Vec::new();
        // The compositor owns both the shared cursor and global bindings
        // on Wayland. Do not offer a submenu with no usable actions.
        if !wayland {
            let toggle = if self.app.glass_cursor {
                tr("关闭流光光标", "Turn off glass cursor")
            } else {
                tr("开启流光光标", "Turn on glass cursor")
            };
            rows.push(Item::new(
                toggle,
                Command::Apply(Setting::Glass(!self.app.glass_cursor), true),
            ));
            rows.push(Item {
                hint: "›".into(),
                ..Item::new(tr("快捷键", "Keyboard shortcuts"), Command::Shortcuts)
            });
        }
        rows.push(Item {
            hint: if self.app.microphone.is_none() {
                tr("跟随系统", "System default")
            } else {
                tr("指定设备", "Custom device")
            }
            .into(),
            ..Item::new(tr("选择麦克风", "Choose microphone"), Command::Microphones)
        });
        rows.push(Item {
            hint: tr("声音样本", "Voice sample").into(),
            ..Item::new(tr("认主", "User voice"), Command::UserVoice)
        });
        for (label, enabled, setting) in [
            (
                tr("流光批注", "Glass annotations"),
                self.app.glass_annotations,
                Setting::GlassAnnotations(!self.app.glass_annotations),
            ),
            (
                tr("发送后保留浮窗", "Keep open after sending"),
                self.app.keep_open_after_send,
                Setting::KeepOpenAfterSend(!self.app.keep_open_after_send),
            ),
            (
                tr("回复后自动开始录音", "Record after each reply"),
                self.app.auto_record_next_turn,
                Setting::AutoRecordNextTurn(!self.app.auto_record_next_turn),
            ),
            (
                tr("平滑移动鼠标", "Smooth pointer movement"),
                self.app.smooth_pointer,
                Setting::SmoothPointer(!self.app.smooth_pointer),
            ),
            (
                tr("红绿灯窗口按钮", "Traffic light window buttons"),
                self.app.traffic_lights,
                Setting::TrafficLights(!self.app.traffic_lights),
            ),
            (
                tr("统一文字颜色", "Uniform text color"),
                self.app.uniform_text,
                Setting::UniformText(!self.app.uniform_text),
            ),
            (
                tr("磨砂背板", "Frosted glass"),
                self.app.frosted_glass,
                Setting::FrostedGlass(!self.app.frosted_glass),
            ),
            (
                tr("Ultrahand 并行协作", "Ultrahand parallel work"),
                self.ultrahand(),
                Setting::Ultrahand(!self.ultrahand()),
            ),
        ] {
            rows.push(Item {
                hint: match enabled {
                    true => tr("开启", "On"),
                    false => tr("关闭", "Off"),
                }
                .into(),
                ..Item::new(label, Command::Apply(setting, true))
            });
        }
        if self.supports_persistent() {
            let enabled = self.persistent();
            rows.push(Item {
                hint: if enabled {
                    tr("开启", "On")
                } else {
                    tr("关闭", "Off")
                }
                .into(),
                ..Item::new(
                    tr("持续模式", "Persistent reasoning"),
                    Command::Apply(Setting::Persistent(self.selected.clone(), !enabled), true),
                )
            });
        }
        rows.push(Item {
            hint: "›".into(),
            ..Item::new(tr("渠道与模型", "Providers and models"), Command::Providers)
        });
        if let Some(service) = &self.app.voice_wake {
            let label = if service.enabled {
                tr("关闭语音唤醒", "Turn off voice wake")
            } else {
                tr("开启语音唤醒", "Turn on voice wake")
            };
            rows.push(Item {
                hint: tr("持续发送麦克风音频", "Streams mic audio").into(),
                ..Item::new(
                    label,
                    Command::Apply(Setting::VoiceWake(!service.enabled), true),
                )
            });
        }
        let mut panel = Panel::choices(
            tr(
                "设置     Enter 保存     S 仅本次",
                "Settings     Enter Save     S This session",
            ),
            rows,
        );
        panel.settings = true;
        panel.catalog = Some(crate::palette::Catalog::Settings);
        panel
    }

    pub fn microphones(&self, inputs: Result<Inputs>) -> Panel {
        let tr = |zh, en| self.tr(zh, en);
        let mut inputs = inputs.unwrap_or_else(|error| {
            eprintln!("Cannot list microphones: {error:#}");
            Inputs::default()
        });
        // The system may enumerate identical USB devices in a different
        // order after a reconnect. Disambiguate equal labels in ID order,
        // keeping the identifier and any control characters out of the UI.
        for device in &mut inputs.devices {
            device.name = clean(&device.name).trim().to_owned();
            if device.name.is_empty() {
                device.name = tr("麦克风", "Microphone").into();
            }
        }
        inputs
            .devices
            .sort_unstable_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        for group in inputs.devices.chunk_by_mut(|a, b| a.name == b.name) {
            if group.len() > 1 {
                for (i, device) in group.iter_mut().enumerate() {
                    device.name = format!("{}   {}", i + 1, device.name);
                }
            }
        }
        let selected = self.app.microphone.as_deref();
        let apply = |id| Command::Apply(Setting::Microphone(id), true);
        let default = inputs
            .devices
            .iter()
            .find(|d| Some(&d.id) == inputs.default.as_ref());
        let mut rows = vec![Item::choice(
            tr("跟随系统默认", "System default").into(),
            default.map_or_else(|| tr("不可用", "Unavailable").into(), |d| d.name.clone()),
            apply(None),
            selected.is_none(),
        )];
        if selected.is_some_and(|id| !inputs.devices.iter().any(|d| d.id == id)) {
            // Do not imply that an unplugged microphone was reset to
            // default. The unavailable row has no action, including Enter.
            rows.push(Item {
                label: tr("所选麦克风不可用", "Selected microphone unavailable").into(),
                checked: Some(true),
                ..Default::default()
            });
        }
        for device in inputs.devices {
            let checked = selected == Some(&device.id);
            rows.push(Item::choice(
                device.name,
                String::new(),
                apply(Some(device.id)),
                checked,
            ));
        }
        rows.push(Item::new(
            tr("刷新设备列表", "Refresh devices"),
            Command::Microphones,
        ));
        let mut panel = Panel::choices(
            tr(
                "麦克风    Enter 保存    S 仅本次",
                "Microphone    Enter Save    S This session",
            ),
            rows,
        );
        panel.settings = true;
        panel
    }

    pub fn shortcuts(&self) -> Panel {
        let tr = |zh, en| self.tr(zh, en);
        // Include disabled and contextual bindings even when their action
        // is unavailable. A user can configure recording keys before a take.
        let rows = Shortcut::ALL
            .into_iter()
            .map(|kind| {
                let label = match kind {
                    Shortcut::Wake => tr("唤醒或发送", "Wake or send"),
                    Shortcut::Attach => {
                        tr("附加所选文件或历史消息", "Attach files or past messages")
                    }
                    Shortcut::Focus => tr("聚焦输入框", "Focus the editor"),
                    Shortcut::Dismiss => tr("关闭当前卡片", "Dismiss current card"),
                    Shortcut::DismissAll => tr("关闭全部通知", "Dismiss all notices"),
                    Shortcut::HideAll => tr("收起窗口或恢复卡片", "Hide windows or restore cards"),
                    Shortcut::ForceStop => tr("强制停止任务", "Emergency stop"),
                    Shortcut::ToggleInput => tr("切换输入方式", "Switch input mode"),
                    Shortcut::VoiceOnce => tr("单次语音输入", "Voice once"),
                    Shortcut::Pause => tr("暂停录音", "Pause recording"),
                    Shortcut::Resume => tr("继续录音", "Resume recording"),
                    Shortcut::Retake => tr("重录", "Record again"),
                    Shortcut::Quote => tr("引用所选文字", "Quote selected text"),
                    Shortcut::Snip => tr("截取屏幕选区", "Attach a screen region"),
                };
                Item {
                    hint: self
                        .app
                        .shortcut(kind)
                        .map_or_else(|| tr("关闭", "Off").into(), Wake::label),
                    ..Item::new(label, Command::Capture(kind, None))
                }
            })
            .collect();
        let mut panel = Panel::choices(
            tr(
                "快捷键     Enter 修改",
                "Keyboard shortcuts     Enter to edit",
            ),
            rows,
        );
        panel.settings = true;
        panel.caption = Caption::Submenu;
        panel
    }

    pub fn shortcut_editor(&self, shortcut: Shortcut, candidate: Option<Chord>) -> Panel {
        let mut rows = Vec::new();
        let apply = |wake| Command::Apply(Setting::Shortcut(shortcut, wake), true);
        let interval = self.app.shortcut(shortcut).map_or(400, |w| w.interval_ms);
        if let Some(chord) = candidate {
            for count in 1..=2 {
                let w = Wake {
                    keys: vec![chord; count],
                    interval_ms: interval,
                };
                rows.push(Item::new(w.label(), apply(Some(w))));
            }
        }
        rows.push(Item::new(
            format!(
                "{} {}",
                if matches!(shortcut, Shortcut::Quote | Shortcut::Snip) {
                    self.tr("使用", "Use")
                } else {
                    self.tr("恢复", "Restore")
                },
                shortcut.preset().label()
            ),
            apply(Some(shortcut.preset())),
        ));
        rows.push(Item::new(
            self.tr("关闭快捷键", "Disable shortcut"),
            apply(None),
        ));
        let mut panel = Panel::choices(
            self.tr(
                "按新组合键     Enter 保存     S 仅本次",
                "Press shortcut     Enter Save     S This session",
            ),
            rows,
        );
        panel.settings = true;
        panel.caption = Caption::Submenu;
        panel.capture = Some(shortcut);
        panel
    }
}

// Capture only while the user is in the shortcut picker. Use the same
// parser as the configuration file so the two cannot create divergent keys.
pub fn capture(key: &Key, mods: ModifiersState) -> Option<Chord> {
    let mut text = String::new();
    for (enabled, name) in [
        (mods.control_key(), "ctrl+"),
        (mods.alt_key(), "alt+"),
        (mods.shift_key(), "shift+"),
        (mods.super_key(), "super+"),
    ] {
        if enabled {
            text.push_str(name);
        }
    }
    match key {
        Key::Character(ch) => text.push_str(ch),
        Key::Named(NamedKey::Space) => text.push_str("space"),
        Key::Named(n) => text.push_str(&format!("{n:?}")),
        _ => return None,
    }
    text.parse().ok()
}

impl Setting {
    pub fn save(&self, home: &Path) -> Result<()> {
        self.save_with_voice(home, None)
    }

    pub fn save_with_voice(
        &self,
        home: &Path,
        service: Option<&crate::voice::Service>,
    ) -> Result<()> {
        let file = document::File::open(home, "app")?;
        let mut updated = file.source("{}\n").to_owned();
        let (name, value) = match self {
            Self::Model(id) => ("model", serde_json::to_string(id)?),
            Self::Effort(_, level) => ("efforts", serde_json::to_string(level)?),
            Self::Speed(_, speed) => ("speeds", serde_json::to_string(speed)?),
            Self::Session { previous, id } => {
                // An external edit while the application was running wins.
                // Never silently point a draft at a different conversation.
                ensure!(
                    &parse(&updated)?.1.pinned_session == previous,
                    "pinned session changed, reload settings"
                );
                ("pinned_session", serde_json::to_string(id)?)
            }
            Self::Glass(value) => ("glass_cursor", value.to_string()),
            Self::GlassAnnotations(value) => ("glass_annotations", value.to_string()),
            Self::TrafficLights(value) => ("traffic_lights", value.to_string()),
            Self::UniformText(value) => ("uniform_text", value.to_string()),
            Self::FrostedGlass(value) => ("frosted_glass", value.to_string()),
            Self::SmoothPointer(value) => ("smooth_pointer", value.to_string()),
            Self::Ultrahand(value) => ("ultrahand", value.to_string()),
            Self::Persistent(_, value) => ("persistent", value.to_string()),
            Self::KeepOpenAfterSend(value) => ("keep_open_after_send", value.to_string()),
            Self::AutoRecordNextTurn(value) => ("auto_record_next_turn", value.to_string()),
            Self::VoiceWake(enabled) => {
                // Consent applies only to the endpoints the user selected.
                // Never enable a replacement service edited on disk while
                // this menu was open. Switching off always remains safe.
                if *enabled {
                    let current = parse(&updated)?
                        .1
                        .voice_wake
                        .context("missing voice service")?;
                    let expected = service.context("voice service changed")?;
                    ensure!(
                        current.same_service(expected),
                        "voice service changed, reload settings"
                    );
                }
                ("voice_wake", enabled.to_string())
            }
            Self::Microphone(id) => ("microphone", serde_json::to_string(id)?),
            Self::Shortcut(shortcut, None) => (shortcut.field(), "null".into()),
            Self::Shortcut(shortcut, Some(w)) => {
                let keys = w
                    .keys
                    .iter()
                    .map(|key| key.to_string().to_ascii_lowercase())
                    .collect::<Vec<_>>();
                (
                    shortcut.field(),
                    format!(
                        r#"{{"keys":{},"interval_ms":{}}}"#,
                        serde_json::to_string(&keys)?,
                        w.interval_ms
                    ),
                )
            }
        };
        let child = match self {
            Self::Effort(profile, _) | Self::Speed(profile, _) => Some(profile.as_str()),
            Self::VoiceWake(_) => Some("enabled"),
            _ => None,
        };
        let (data, _) = parse(&updated)?;
        edit_object(&mut updated, &data, name, child, &value)?;
        parse(&updated)?.1.validate()?;

        file.replace(&updated)
    }
}

// Mask the BOM and comments without shifting byte offsets. Deserialize
// before indexing to reject duplicate fields and malformed objects.
fn parse(source: &str) -> Result<(Vec<u8>, AppSettings)> {
    let mut data = source.as_bytes().to_vec();
    if source.starts_with('\u{feff}') {
        data[..3].fill(b' ');
    }
    cyberhand_config::strip_jsonc(&mut data)?;
    let settings = serde_json::from_slice(&data)?;
    Ok((data, settings))
}

// Offsets refer to the masked copy of the very same JSONC object.
// Editing a nested switch cannot reserialize provider URLs or keywords.
// Model names often contain dots and slashes. A nested key is opaque and
// must go through the JSON serializer, never through dotted-path parsing.
fn edit_object(
    source: &mut String,
    data: &[u8],
    name: &str,
    child: Option<&str>,
    value: &str,
) -> Result<()> {
    let skip = |i: usize| {
        i + data[i..]
            .iter()
            .take_while(|c| c.is_ascii_whitespace())
            .count()
    };
    ensure!(data[skip(0)] == b'{', "settings must be an object");
    let start = skip(0) + 1;
    let mut i = skip(start);
    while data[i] != b'}' {
        let mut key = serde_json::Deserializer::from_slice(&data[i..]).into_iter::<String>();
        let field = key.next().context("missing key")??;
        i = skip(skip(i + key.byte_offset()) + 1);
        let mut current =
            serde_json::Deserializer::from_slice(&data[i..]).into_iter::<IgnoredAny>();
        current.next().context("missing value")??;
        let end = i + current.byte_offset();
        if let Some(child) = child
            && field == name
        {
            let mut nested = source[i..end].to_owned();
            edit_object(&mut nested, &data[i..end], child, None, value)?;
            source.replace_range(i..end, &nested);
            return Ok(());
        }
        if field == name {
            // A shortcut object may contain comments between keys. Keep
            // each comment near the replacement, including its newline.
            let mut replacement = value.to_owned();
            let mut pos = i;
            while pos < end {
                match source.as_bytes()[pos] {
                    b'"' => {
                        let mut s = serde_json::Deserializer::from_slice(&data[pos..])
                            .into_iter::<String>();
                        s.next().context("missing string")??;
                        pos += s.byte_offset();
                    }
                    b'/' => {
                        let tail = &source[pos..end];
                        let n = if tail.starts_with("//") {
                            tail.find(['\n', '\r']).unwrap_or(tail.len())
                        } else {
                            tail.find("*/").context("unfinished comment")? + 2
                        };
                        replacement.push(' ');
                        replacement.push_str(&tail[..n]);
                        if tail.starts_with("//") {
                            replacement.push_str(if tail[n..].starts_with("\r\n") {
                                "\r\n"
                            } else {
                                "\n"
                            });
                        }
                        pos += n;
                    }
                    _ => pos += 1,
                }
            }
            source.replace_range(i..end, &replacement);
            return Ok(());
        }
        i = skip(end);
        if data[i] == b',' {
            i = skip(i + 1);
        }
    }
    // Inserting at the front leaves trailing comments, commas and the
    // original indentation of every existing key untouched.
    let nested;
    let value = if let Some(key) = child {
        // Only per-model choices can create an entire map. A switch on
        // a service must never create a route without a destination.
        ensure!(
            matches!(name, "efforts" | "speeds"),
            "missing service configuration"
        );
        nested = format!("{{{}: {value}}}", serde_json::to_string(key)?);
        nested.as_str()
    } else {
        value
    };
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let empty = data[skip(start)] == b'}';
    let suffix = if empty {
        eol
    } else if data[start].is_ascii_whitespace() {
        ","
    } else if eol == "\n" {
        ",\n  "
    } else {
        ",\r\n  "
    };
    let key = serde_json::to_string(name)?;
    source.insert_str(start, &format!("{eol}  {key}: {value}{suffix}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn deferred_reload_keeps_the_persistent_preference_across_models() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"p":{
            "api":"openai-responses","base_url":"http://127.0.0.1:9/v1",
            "models":[{"id":"a","supports_persistent":true},{"id":"b","supports_persistent":true},{"id":"c"}]
        }}}"#,
        )?;
        fs::write(
            home.path().join("app.json"),
            r#"{"model":"p/a","persistent":true}"#,
        )?;
        for alternate in ["p/b", "p/c"] {
            let mut app = crate::App::default();
            app.controls.load(home.path())?;
            assert!(app.controls.persistent());
            app.reload_later = Some(PendingReload::default());
            assert!(
                app.apply(Setting::Persistent("p/a".into(), false), false)
                    .is_ok()
            );
            app.change_profile(Command::Apply(Setting::Model(alternate.into()), false))?;
            let pending = app.reload_later.take().unwrap();
            app.controls.load(home.path())?;
            assert!(app.restore_preferences(pending));
            assert_eq!(app.controls.selected, alternate);
            assert!(!app.controls.persistent());
            assert!(
                app.apply(Setting::Persistent("p/a".into(), true), false)
                    .is_err()
            );
            app.change_profile(Command::Apply(Setting::Model("p/a".into()), false))?;
            assert!(!app.controls.persistent());
        }
        Ok(())
    }

    #[test]
    fn deferred_reload_keeps_only_newer_temporary_fields() {
        let mut reload = PendingReload::default();
        for _ in 0..100 {
            reload.remember(&Setting::Model("p/one".into()), false);
            reload.remember(&Setting::Effort("p/one".into(), Some("low".into())), false);
            reload.remember(&Setting::Model("p/two".into()), false);
            reload.remember(&Setting::Effort("p/two".into(), None), false);
        }
        assert_eq!(reload.overrides.len(), 3);
        reload.remember(&Setting::Effort("p/one".into(), None), true);
        reload.remember(&Setting::VoiceWake(true), false);
        reload.remember(&Setting::VoiceWake(false), false);
        assert_eq!(
            reload.overrides,
            [
                Setting::Model("p/two".into()),
                Setting::Effort("p/two".into(), None),
                Setting::VoiceWake(false)
            ]
        );
    }

    #[test]
    fn deferred_voice_consent_does_not_follow_a_new_service() -> Result<()> {
        let original: crate::voice::Service = serde_json::from_str(
            r#"{"url":"ws://localhost/wake","keywords":"Wake up","enabled":true}"#,
        )?;
        let mut disk = original.clone();
        disk.enabled = false;
        let mut reload = PendingReload::default();
        reload.remember(&Setting::VoiceWake(true), false);
        assert!(reload.reconcile_wake(Some(&original), Some(&disk)));
        disk.turn_url = Some("http://localhost/other".into());
        assert!(!reload.reconcile_wake(Some(&original), Some(&disk)));
        assert_eq!(reload.overrides, [Setting::VoiceWake(false)]);
        // Revocation stays safe even when the old service disappeared.
        assert!(reload.reconcile_wake(Some(&original), None));
        Ok(())
    }

    #[test]
    fn unreadable_session_formats_leave_the_selection_intact() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let mut controls = Controls::default();
        controls.pin(home, None)?;
        let pinned = controls.app.pinned_session.clone();
        let other = "a1629aa1-8734-4d5c-9fa6-03139bdf7e4e";
        let path = home.join(format!("agent/sessions/{other}.jsonl"));
        let header = serde_json::json!({
            "version":99, "session":other, "timestamp_ms":0, "dir":"", "caller":""
        });
        fs::write(&path, header.to_string())?;
        let error = controls.pin(home, Some(other.into())).unwrap_err();
        for chinese in [false, true] {
            controls.chinese = chinese;
            let notice = controls.session_format_notice(&error).unwrap();
            assert!(notice.contains("/new") && notice.contains("/resume"));
        }
        assert_eq!(controls.app.pinned_session, pinned);
        controls.load(home)?;
        assert_eq!(controls.app.pinned_session, pinned);
        assert_eq!(fs::read_to_string(path)?, header.to_string());
        Ok(())
    }

    #[test]
    fn pins_survive_restart_without_stealing_the_cli_resume_index() -> Result<()> {
        use cyberhand_computer_use::session::Session;
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let agent = home.join("agent");
        let mut cli = Session::open(&agent, None, false, "external".into(), "project".into())?;
        cli.record("user", "CLI request")?;
        let cli_id = cli.id.clone();
        drop(cli);
        let path = home.join("app.jsonc");
        fs::write(&path, "{ // keep this\n \"glass_cursor\": false, }")?;
        let mut c = Controls::default();
        c.pin(home, None)?;
        let first = c.app.pinned_session.clone().unwrap();
        let mut log = Session::open(
            &agent,
            Some(first.clone()),
            false,
            String::new(),
            String::new(),
        )?;
        log.record("user", "Harness request")?;
        drop(log);
        let mut restarted = Controls::default();
        restarted.load(home)?;
        assert_eq!(
            restarted.app.pinned_session.as_deref(),
            Some(first.as_str())
        );
        assert!(!restarted.app.glass_cursor);
        assert_eq!(
            Panel::choices(
                "Sessions",
                restarted.session_rows(
                    Session::recent(&agent, 64)?,
                    &Default::default(),
                    &Default::default()
                )
            )
            .accept(),
            Some(Command::Pin(first.clone()))
        );
        assert_eq!(
            Session::open(&agent, None, true, String::new(), "project".into())?.id,
            cli_id
        );
        for bad in ["../child", "a1629aa1-8734-4d5c-9fa6-03139bdf7e4e"] {
            assert!(restarted.pin(home, Some(bad.into())).is_err());
            assert_eq!(restarted.app.pinned_session.as_ref(), Some(&first));
        }
        restarted.pin(home, None)?;
        assert_ne!(restarted.app.pinned_session.as_ref(), Some(&first));
        assert!(c.pin(home, Some(cli_id)).is_err());
        let count = Session::recent(&agent, 64)?.len();
        assert!(c.pin(home, None).is_err());
        assert_eq!(Session::recent(&agent, 64)?.len(), count);
        restarted.pin(home, Some(first.clone()))?;
        assert!(fs::read_to_string(&path)?.contains("// keep this"));
        c.load(home)?;
        assert_eq!(c.app.pinned_session, Some(first));
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn settings_replace_survives_brief_readers_but_keeps_a_locked_file() -> Result<()> {
        use std::{os::windows::fs::OpenOptionsExt, thread, time::Duration};
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        let original = "{ // keep this comment\n \"glass_cursor\": true }";
        fs::write(&path, original)?;
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&path)?;
        assert!(Setting::Glass(false).save(home.path()).is_err());
        assert_eq!(fs::read_to_string(&path)?, original);
        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(12));
                drop(reader);
            });
            Setting::Glass(false).save(home.path())
        })?;
        assert_eq!(
            fs::read_to_string(&path)?,
            original.replace("true", "false")
        );
        Ok(())
    }

    #[test]
    fn shortcut_capture_shares_the_file_syntax() {
        let mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let chord = capture(&Key::Character("s".into()), mods).unwrap();
        assert_eq!(chord.to_string(), "Ctrl+Shift+S");
        assert!(capture(&Key::Character("s".into()), ModifiersState::empty()).is_none());
        assert_eq!(
            capture(&Key::Named(NamedKey::F7), ModifiersState::empty())
                .unwrap()
                .to_string(),
            "F7"
        );
    }

    #[test]
    fn preserve_comments_bom_and_unrelated_fields_across_saves() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        let original = "\u{feff}{ // wake\r\n  \"transcription\":{\"url\":\"https://example.org/a//b\",\"api_key_env\":\"KEY\"},\r\n  \"wa\\u006be\": {\"keys\": [/* one */\"alt+q\"], // timing\r\n \"interval_ms\":275,},\r\n}\r\n";
        fs::write(&path, original)?;
        Setting::Glass(false).save(home.path())?;
        Setting::Shortcut(Shortcut::Wake, None).save(home.path())?;
        let result = fs::read_to_string(&path)?;
        assert!(result.starts_with('\u{feff}'));
        for kept in [
            "// wake",
            "/* one */",
            "// timing\r\n",
            "https://example.org/a//b",
            "wa\\u006be",
        ] {
            assert_eq!(result.matches(kept).count(), 1);
        }
        assert!(!home.path().join("app.json").exists());
        let app: AppSettings = cyberhand_config::read_jsonc(home.path(), "app")?;
        assert!(!app.glass_cursor && app.wake.is_none());
        assert!(app.glass_annotations);
        Setting::GlassAnnotations(false).save(home.path())?;
        Setting::Glass(true).save(home.path())?;
        let app: AppSettings = cyberhand_config::read_jsonc(home.path(), "app")?;
        assert!(app.glass_cursor && !app.glass_annotations);
        Setting::Shortcut(Shortcut::Wake, Some(Wake::default())).save(home.path())?;
        assert_eq!(
            parse(&fs::read_to_string(path)?)?.1.wake,
            Some(Wake::default())
        );
        Ok(())
    }

    #[test]
    fn appearance_defaults_and_independent_jsonc_updates() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        fs::write(&path, "{ // saved theme\n  \"glass_cursor\": false,\n}")?;
        let read = || cyberhand_config::read_jsonc::<AppSettings>(home.path(), "app");
        let original = read()?;
        assert_eq!(original.traffic_lights, cfg!(target_os = "macos"));
        assert!(!original.uniform_text && !original.frosted_glass);
        Setting::UniformText(true).save(home.path())?;
        let uniform = read()?;
        assert!(uniform.uniform_text && !uniform.frosted_glass);
        assert_eq!(uniform.traffic_lights, original.traffic_lights);
        Setting::FrostedGlass(true).save(home.path())?;
        Setting::TrafficLights(!original.traffic_lights).save(home.path())?;
        Setting::UniformText(false).save(home.path())?;
        let final_style = read()?;
        assert_ne!(final_style.traffic_lights, original.traffic_lights);
        assert!(final_style.frosted_glass && !final_style.uniform_text);
        assert!(!final_style.glass_cursor);
        assert!(fs::read_to_string(path)?.contains("// saved theme"));
        Ok(())
    }

    #[test]
    fn continuous_input_settings_are_independent_and_opt_in() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        fs::write(
            &path,
            "{ // retain this comment\n  \"glass_cursor\": false,\n}",
        )?;
        let read = || cyberhand_config::read_jsonc::<AppSettings>(home.path(), "app");
        let initial = read()?;
        assert!(!initial.keep_open_after_send && !initial.auto_record_next_turn);
        Setting::KeepOpenAfterSend(true).save(home.path())?;
        let open = read()?;
        assert!(open.keep_open_after_send && !open.auto_record_next_turn);
        Setting::AutoRecordNextTurn(true).save(home.path())?;
        Setting::KeepOpenAfterSend(false).save(home.path())?;
        let record = read()?;
        assert!(!record.keep_open_after_send && record.auto_record_next_turn);
        assert!(!record.glass_cursor);
        assert!(fs::read_to_string(path)?.contains("// retain this comment"));
        Ok(())
    }

    #[test]
    fn voice_wake_is_opt_in_and_toggling_keeps_the_service_object() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        let service = r#""url":"ws://localhost/wake", // detector
            "turn_url":"http://localhost/turn","keywords":["Good morning"]"#;
        fs::write(&path, format!(r#"{{"voice_wake":{{{service}}}}}"#))?;
        assert!(
            !parse(&fs::read_to_string(&path)?)?
                .1
                .voice_wake
                .unwrap()
                .enabled
        );
        let mut expected = parse(&fs::read_to_string(&path)?)?.1.voice_wake.unwrap();
        for enabled in [true, false] {
            Setting::VoiceWake(enabled).save_with_voice(home.path(), Some(&expected))?;
            let updated = fs::read_to_string(&path)?;
            assert!(updated.contains(service));
            assert_eq!(parse(&updated)?.1.voice_wake.unwrap().enabled, enabled);
        }
        expected.url = "wss://other.example/wake".to_owned();
        assert!(
            Setting::VoiceWake(true)
                .save_with_voice(home.path(), Some(&expected))
                .is_err()
        );
        assert!(
            !parse(&fs::read_to_string(&path)?)?
                .1
                .voice_wake
                .unwrap()
                .enabled
        );
        Ok(())
    }

    #[test]
    fn attachment_binding_preserves_wake_and_rejects_collisions() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        fs::write(&path, r#"{/* keep */"wake":{"keys":["ctrl+f4"]}}"#)?;
        let save = |binding| Setting::Shortcut(Shortcut::Attach, binding).save(home.path());
        let mut bind = Shortcut::Attach.preset();
        bind.keys.push(bind.keys[0]);
        save(Some(bind.clone()))?;
        let before = fs::read_to_string(&path)?;
        let (_, app) = parse(&before)?;
        assert_eq!(app.attach, Some(bind));
        assert!(before.contains("/* keep */"));
        assert!(save(app.wake).is_err());
        assert_eq!(fs::read_to_string(&path)?, before);
        save(None)?;
        let (_, changed) = parse(&fs::read_to_string(&path)?)?;
        assert!(changed.attach.is_none());
        assert_eq!(changed.wake.unwrap().label(), "Ctrl+F4");
        Ok(())
    }

    #[test]
    fn microphone_saves_only_the_endpoint_and_can_return_to_system_default() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.jsonc");
        let existing = "  // Keep my settings\r\n  \"glass_cursor\": false,\r\n";
        fs::write(&path, format!("{{\r\n{existing}}}\r\n"))?;
        let id = "USB\\input \"二\" // A";
        Setting::Microphone(Some(id.into())).save(home.path())?;
        let first = fs::read_to_string(&path)?;
        assert!(first.contains(existing));
        let app: AppSettings = cyberhand_config::read_jsonc(home.path(), "app")?;
        assert_eq!(app.microphone.as_deref(), Some(id));
        assert!(!app.glass_cursor);
        Setting::Microphone(None).save(home.path())?;
        let second = fs::read_to_string(&path)?;
        assert!(second.contains(existing));
        assert!(second.contains("\"microphone\": null"));
        assert!(!second.contains("USB"));
        assert!(!home.path().join("app.json").exists());
        assert!(parse(&second)?.1.microphone.is_none());
        Ok(())
    }

    #[test]
    fn fresh_settings_and_failed_edits_are_isolated() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("app.json");
        Setting::Glass(false).save(home.path())?;
        let app: AppSettings = cyberhand_config::read_jsonc(home.path(), "app")?;
        assert!(!app.glass_cursor);
        assert_eq!(app.wake, Some(Wake::default()));
        for bad in [
            r#"{"wake":{"keys":["x"]}}"#,
            r#"{"wake":null,"wake":null}"#,
            "{",
            "[]",
        ] {
            fs::write(&path, bad)?;
            assert!(Setting::Glass(true).save(home.path()).is_err());
            assert_eq!(fs::read_to_string(&path)?, bad);
        }
        Ok(())
    }
}
