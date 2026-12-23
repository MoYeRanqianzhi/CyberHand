//! The floating editor remains the local boundary for one RTC call.
//! Keep controls out of command completion, ordinary agent submissions,
//! dictation and IPC. Only typed text travels to the remote peer.
use super::{App, Command, Item, Panel, Preview, clipboard, controls::CallMode};
use anyhow::Result;
use cyberhand::agent::{
    interaction::{Card, Presentation},
    skydive::{Annotation, AnnotationKind, Command as Request, Event},
};
use cyberhand_computer_use::{
    cursor::annotations::LayerId,
    desktop::{Display, displays},
};
use winit::{
    event::KeyEvent,
    event_loop::ActiveEventLoop,
    keyboard::{Key, NamedKey},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Menu,
    Send,
    Microphone(bool),
    SystemAudio(bool),
    Pause(bool),
    Annotations,
    Remove(LayerId),
    Clear,
    Displays,
    Display(Display),
}

// Keep the selection stable while new ink arrives. Item text contains
// only local categories and display pixels, never untrusted peer strings.
fn annotation_menu(c: &crate::controls::Controls, layers: Vec<Annotation>) -> Panel {
    if layers.is_empty() {
        return Panel::notice(c.tr("没有可移除的标注", "No visible annotations"));
    }
    let rows = layers
        .into_iter()
        .enumerate()
        .map(|(index, layer)| {
            let name = match layer.kind {
                AnnotationKind::Text => c.tr("文字", "Text"),
                AnnotationKind::Stroke => c.tr("笔画", "Stroke"),
                AnnotationKind::Shape => c.tr("图形", "Shape"),
                AnnotationKind::Selection => c.tr("选区", "Selection"),
                AnnotationKind::Background => c.tr("背景", "Background"),
            };
            let [x, y] = layer.region.at;
            let [w, h] = layer.region.size;
            Item::new(
                format!("{}    {name}    ({x}, {y})    {w} × {h}", index + 1),
                Command::Skydive(Action::Remove(layer.id)),
            )
        })
        .collect();
    let mut panel = Panel::choices(
        c.tr(
            "移除单条标注（上层优先）",
            "Remove one annotation (top first)",
        ),
        rows,
    );
    panel.settings = true;
    panel
}

// Mirrored only on the window thread. Capture indicators follow device
// acknowledgements, including when a muted call has never opened a mic.
#[derive(Default, Clone, Copy, serde::Serialize)]
pub struct State {
    pub connected: bool,
    pub microphone: bool,
    pub system_audio: bool,
    pub system_audio_granted: bool,
    pub mixed_audio: bool,
    pub paused: bool,
    pub reviewing: bool,
    pub sending: bool,
}

impl State {
    pub fn hint(self, zh: bool) -> &'static str {
        // Never hide an active output capture behind the mic-off or
        // paused marker. Those controls leave screen and output live.
        if self.system_audio {
            return match (self.reviewing || self.paused, self.microphone, zh) {
                (true, true, true) => "操作暂停    共享屏幕、系统声音和麦克风    F1 菜单",
                (true, true, false) => "Paused    Screen + system audio + mic    F1 menu",
                (true, false, true) => "操作暂停    共享屏幕和系统声音    麦克风关闭    F1 菜单",
                (true, false, false) => "Paused    Screen + system audio    Mic off    F1 menu",
                (false, true, true) => "共享屏幕、系统声音和麦克风    F1 菜单    Esc 退出",
                (false, true, false) => "Screen + system audio + mic    F1 menu    Esc end",
                (false, false, true) => "共享屏幕和系统声音    麦克风关闭    F1 菜单    Esc 退出",
                (false, false, false) => "Screen + system audio    Mic off    F1 menu    Esc end",
            };
        }
        match (
            self.connected,
            self.reviewing,
            self.paused,
            self.microphone,
            zh,
        ) {
            (false, _, _, _, true) => "正在连接 Skydive    Esc 退出",
            (false, _, _, _, false) => "Connecting to Skydive    Esc to end",
            (_, true, _, true, true) => "安全检查中    正共享麦克风和屏幕    F1 菜单",
            (_, true, _, true, false) => "Checking safety    Mic + screen    F1 menu",
            (_, true, _, false, true) => "安全检查中    仅共享屏幕    F1 菜单",
            (_, true, _, false, false) => "Checking safety    Mic off    F1 menu",
            (_, _, true, true, true) => "操作已暂停    麦克风和屏幕共享中    F3 恢复",
            (_, _, true, true, false) => "Paused    Mic + screen    F3 resume",
            (_, _, true, false, true) => "操作已暂停    麦克风关闭，仍共享屏幕    F3 恢复",
            (_, _, true, false, false) => "Paused    Screen live    Mic off    F3 resume",
            (_, _, _, true, true) => "Skydive 麦克风与屏幕共享中    F1 菜单    Esc 退出",
            (_, _, _, true, false) => "Skydive    Mic + screen    F1 menu    Esc end",
            (_, _, _, false, true) => "Skydive 屏幕共享中，麦克风关闭    F1 菜单    Esc 退出",
            (_, _, _, false, false) => "Skydive    Screen live    Mic off    F1 menu    Esc end",
        }
    }
}

impl Preview {
    pub(super) fn skydive_key(&mut self, key: KeyEvent, clipboard: &clipboard::Clipboard) {
        let sky = self.input.sky.unwrap();
        let logical = key.logical_key.as_ref();
        if logical == Key::Named(NamedKey::Escape) && !key.repeat {
            self.request = Some(Command::Stop);
            return;
        }
        if !self.input.pending.is_empty() {
            return;
        }
        let action = match logical {
            Key::Named(NamedKey::F1) => Action::Menu,
            Key::Named(NamedKey::F2) => Action::Microphone(!sky.microphone),
            Key::Named(NamedKey::F3) => Action::Pause(!sky.paused),
            Key::Named(NamedKey::F4) => Action::Clear,
            Key::Named(NamedKey::F5) => Action::Displays,
            Key::Named(NamedKey::F6) if sky.system_audio_granted => {
                Action::SystemAudio(!sky.system_audio)
            }
            Key::Named(NamedKey::F7) => Action::Annotations,
            _ if sky.sending => return,
            Key::Named(NamedKey::Enter) => {
                if !key.repeat {
                    self.activate(true);
                }
                return;
            }
            Key::Character("c" | "C" | "x" | "X") if self.modifiers.control_key() => {
                if !key.repeat
                    && self.input.copy_selection(
                        clipboard,
                        &self.window,
                        matches!(logical, Key::Character("x" | "X")),
                    )
                {
                    self.update();
                }
                return;
            }
            _ => {
                if self.input.edit_key(&key, self.modifiers) {
                    self.update();
                }
                return;
            }
        };
        if !key.repeat {
            self.request = Some(Command::Skydive(action));
        }
    }
}

impl App {
    // A call can be the only configured model. Keep the user on its
    // settings path and never render an endpoint's raw error or URL.
    pub(super) fn skydive_problem(
        &mut self,
        events: &ActiveEventLoop,
        error: anyhow::Error,
    ) -> Result<()> {
        let c = &self.controls;
        let detail = error.to_string();
        let message = match detail.as_str() {
            "Skydive safety review timed out" => c.tr(
                "安全检查超时，已结束 Skydive 通话",
                "Safety review timed out. Skydive call ended",
            ),
            "Skydive microphone unavailable" | "microphone disconnected" => c.tr(
                "请检查麦克风或使用 /skydive --muted",
                "Check mic or use /skydive --muted",
            ),
            "Skydive system audio unavailable" | "system audio disconnected" => c.tr(
                "请检查系统声音设备或移除 --system-audio",
                "Check system audio or omit --system-audio",
            ),
            "Skydive sign-in required" | "Skydive account changed" => c.tr(
                "请用 /skydive account 登录并核对账号",
                "Sign in and check the profile in /skydive account",
            ),
            "Skydive sign-in busy" => c.tr(
                "请先完成或取消正在进行的登录",
                "Finish or cancel the other sign-in first",
            ),
            "Skydive sign-in declined" => c.tr(
                "登录未获批准，原账号未更改",
                "Sign-in declined. The previous login was kept",
            ),
            "Skydive sign-in expired" => c.tr(
                "登录已超时，请用 /skydive account 重试",
                "Sign-in timed out. Retry in /skydive account",
            ),
            "Skydive callback unavailable" => c.tr(
                "无法监听本机回调，请检查 redirect_port 设置",
                "Cannot listen for sign-in. Check redirect_port",
            ),
            "Skydive browser unavailable" => c.tr(
                "无法打开浏览器，请用 chh skydive login --manual",
                "Browser sign-in unavailable. Try chh skydive login --manual",
            ),
            "Skydive device login unavailable" | "Skydive device login refused" => c.tr(
                "授权服务未提供设备码，请尝试浏览器登录",
                "No device code available. Try browser sign-in",
            ),
            "Skydive OAuth origin changed"
            | "Skydive OAuth issuer mismatch"
            | "Skydive service origin changed" => c.tr(
                "登录或信令地址不符，已停止连接",
                "Sign-in or signaling origin mismatch. Connection stopped",
            ),
            "Skydive issuer unavailable" | "Skydive backend unavailable" => c.tr(
                "无法连接账号服务，请检查网络和服务地址",
                "Cannot reach the account service. Check network and URL",
            ),
            "Skydive service not assigned" => c.tr(
                "此账号未分配 Skydive 服务",
                "No Skydive service assigned to this account",
            ),
            "Invalid Skydive login file"
            | "Skydive login file must be private"
            | "Skydive login directory must be private" => c.tr(
                "本机登录文件异常，请检查 skydive 目录及权限",
                "Check the local skydive directory and permissions",
            ),
            "Skydive authentication failed" | "Skydive authorization failed" => c.tr(
                "Skydive 身份验证失败，请更新登录或检查密钥",
                "Skydive authentication failed. Sign in again or check the key",
            ),
            "Skydive access denied" => c.tr(
                "当前账号或工作区没有 Skydive 使用权限",
                "This account or workspace does not have Skydive access",
            ),
            "Skydive endpoint unavailable" => c.tr(
                "找不到 Skydive 服务，请核对信令地址",
                "Skydive service unavailable. Check the signaling URL",
            ),
            "Skydive rate limit reached" | "Skydive quota exhausted" => c.tr(
                "已达到 Skydive 用量或频率限制，请检查额度",
                "Skydive rate or usage limit reached. Check the allowance",
            ),
            "Skydive model unavailable" | "Skydive refused the session parameters" => c.tr(
                "Skydive 不接受当前模型或通话参数",
                "Skydive rejected the model or call settings",
            ),
            "Skydive refused bidirectional audio" | "Skydive refused screen sharing" => c.tr(
                "Skydive 对端未接受屏幕或双向音频",
                "Skydive requires screen and bidirectional audio",
            ),
            _ if detail.contains("reload") => c.tr(
                "Skydive 配置已变更，请用 /reload 重读",
                "Skydive settings changed. Use /reload",
            ),
            _ if detail.contains("API key") || detail.contains("provider key") => c.tr(
                "请检查 Skydive 模型的 api_key_env 环境变量",
                "Check the Skydive model's api_key_env variable",
            ),
            _ if c.session_format_notice(&error).is_some() => {
                return self.request_problem(events, error);
            }
            _ => c.tr(
                "Skydive 通话失败，请检查配置、网络和设备",
                "Skydive call failed. Check settings, network and devices",
            ),
        };
        self.panel(events, Panel::notice(message))
    }

    pub(super) fn skydive_displays(
        &mut self,
        events: &ActiveEventLoop,
        start: Option<CallMode>,
    ) -> Result<()> {
        let mut outputs = displays()?;
        anyhow::ensure!(!outputs.is_empty(), "no shared displays");
        if let Some(mode) = start
            && outputs.len() == 1
        {
            return self.call(mode, outputs.pop());
        }
        let current = self.engine.run.as_ref().and_then(|r| r.display.as_ref());
        let c = &self.controls;
        let rows = outputs
            .into_iter()
            .map(|d| {
                let selected = current == Some(&d);
                let label = format!(
                    "{}    {} × {}    ({}, {})",
                    d.id, d.width, d.height, d.origin[0], d.origin[1]
                );
                let hint = if d.primary {
                    c.tr("主屏", "Primary")
                } else {
                    ""
                };
                let command = match start {
                    Some(mode) => Command::CallOn(mode, d),
                    None => Command::Skydive(Action::Display(d)),
                };
                Item::choice(label, hint.into(), command, selected)
            })
            .collect();
        let mut panel = Panel::choices(
            c.tr(
                "选择要共享和操作的屏幕",
                "Select a screen to share and control",
            ),
            rows,
        );
        panel.settings = true;
        self.panel(events, panel)
    }

    pub(super) fn skydive_action(
        &mut self,
        events: &ActiveEventLoop,
        action: Action,
    ) -> Result<()> {
        let Some(sky) = self.input().sky else {
            return Ok(());
        };
        let Some(control) = self
            .engine
            .run
            .as_ref()
            .filter(|r| !r.stopping)
            .and_then(|r| r.skydive.as_ref())
        else {
            return Ok(());
        };
        let c = &self.controls;
        let sending = action == Action::Send;
        let request = match action {
            Action::Menu => {
                let mic = if sky.microphone {
                    c.tr("F2    关闭麦克风", "F2    Mute mic")
                } else {
                    c.tr("F2    打开麦克风", "F2    Enable mic")
                };
                let pause = if sky.paused {
                    c.tr("F3    恢复操作", "F3    Resume control")
                } else {
                    c.tr(
                        "F3    停止操作，继续通话",
                        "F3    Pause control, stay connected",
                    )
                };
                let mut rows = vec![
                    Item::new(mic, Command::Skydive(Action::Microphone(!sky.microphone))),
                    Item::new(pause, Command::Skydive(Action::Pause(!sky.paused))),
                    Item::new(
                        c.tr("F4    清除全部标注", "F4    Clear all annotations"),
                        Command::Skydive(Action::Clear),
                    ),
                    Item::new(c.tr("Esc    结束通话", "Esc    End call"), Command::Stop),
                    Item::new(
                        c.tr("F5    切换共享屏幕", "F5    Switch screen"),
                        Command::Skydive(Action::Displays),
                    ),
                ];
                if sky.system_audio_granted {
                    let name = match (sky.system_audio, sky.mixed_audio) {
                        (true, true) => c.tr(
                            "F6    停止共享系统声音（混音）",
                            "F6    Stop system audio (mixed)",
                        ),
                        (true, false) => c.tr("F6    停止共享系统声音", "F6    Stop system audio"),
                        (false, _) => c.tr("F6    恢复共享系统声音", "F6    Resume system audio"),
                    };
                    rows.push(Item::new(
                        name,
                        Command::Skydive(Action::SystemAudio(!sky.system_audio)),
                    ));
                }
                rows.push(Item::new(
                    c.tr("F7    移除单条标注", "F7    Remove one annotation"),
                    Command::Skydive(Action::Annotations),
                ));
                let mut panel = Panel::choices(c.tr("Skydive 通话", "Skydive call"), rows);
                panel.settings = true;
                return self.panel(events, panel);
            }
            Action::Send
                if !sky.sending && self.input().pending.is_empty() && !self.pending_question() =>
            {
                Request::Text(self.input().value().to_owned())
            }
            Action::Send => return Ok(()),
            // A keyboard-capable peer must never be able to turn a muted
            // call into a microphone upload. Suspend its input lease first
            // and require a second local gesture with no remote input.
            Action::Microphone(true) if !sky.paused => {
                if control.send(Request::Interrupt).is_ok() {
                    return self.panel(
                        events,
                        Panel::notice(c.tr(
                            "先暂停操作，再按 F2 打开麦克风",
                            "Pausing control. Press F2 again to enable mic",
                        )),
                    );
                }
                return Ok(());
            }
            Action::Microphone(on) => Request::Microphone(on),
            Action::SystemAudio(_) if !sky.system_audio_granted => return Ok(()),
            Action::SystemAudio(true) if !sky.paused => {
                if control.send(Request::Interrupt).is_ok() {
                    return self.panel(
                        events,
                        Panel::notice(c.tr(
                            "先暂停操作，再按 F6 恢复系统声音",
                            "Pausing control. Press F6 again to share system audio",
                        )),
                    );
                }
                return Ok(());
            }
            Action::SystemAudio(on) => Request::SystemAudio(on),
            Action::Pause(true) => Request::Interrupt,
            Action::Pause(false) if !sky.reviewing => Request::Resume,
            Action::Pause(false) => return Ok(()),
            Action::Annotations => {
                return self.panel(events, annotation_menu(c, control.annotations()));
            }
            Action::Remove(id) => {
                if !control.annotations().iter().any(|layer| layer.id == id) {
                    return self.panel(
                        events,
                        Panel::notice(c.tr(
                            "标注已变化，按 F7 重新选择",
                            "Annotation changed. Press F7 to select again",
                        )),
                    );
                }
                Request::Remove(id)
            }
            Action::Clear => Request::Clear,
            Action::Displays => {
                if !sky.paused && control.send(Request::Interrupt).is_err() {
                    return Ok(());
                }
                if self.skydive_displays(events, None).is_err() {
                    return self.panel(
                        events,
                        Panel::notice(self.controls.tr("无法列出屏幕", "Cannot list screens")),
                    );
                }
                return Ok(());
            }
            Action::Display(display) if sky.paused => Request::Display(display),
            Action::Display(_) => return Ok(()),
        };
        if control.send(request).is_err() {
            return self.panel(
                events,
                Panel::notice(c.tr(
                    "无法发送，请检查通话或文字长度",
                    "Check the call or shorten the text",
                )),
            );
        }
        if sending {
            self.input_mut().sky.as_mut().unwrap().sending = true;
            if let Some(view) = &mut self.preview {
                view.update();
            }
        }
        Ok(())
    }

    pub(super) fn skydive_event(&mut self, events: &ActiveEventLoop, event: Event) -> Result<()> {
        let Some(sky) = &mut self.input_mut().sky else {
            return Ok(());
        };
        match event {
            Event::Sharing(display) => {
                self.engine.run.as_mut().unwrap().display = Some(display);
            }
            Event::Connected => {
                sky.connected = true;
                let run = self.engine.run.as_mut().unwrap();
                let phase = crate::audio::duplex::State::Listening;
                run.duplex = Some(phase);
                self.input_mut().duplex = Some((phase, run.call.unwrap()));
            }
            Event::Microphone(on) => sky.microphone = on,
            Event::SystemAudio { active, mixed } => {
                sky.system_audio_granted = true;
                sky.system_audio = active;
                sky.mixed_audio = mixed;
            }
            Event::Paused(paused) => sky.paused = paused,
            Event::Review(active) => sky.reviewing = active,
            Event::TextAccepted => {
                sky.sending = false;
                self.input_mut().accept_skydive();
            }
            Event::TextUnconfirmed => {
                sky.sending = false;
                if let Some(view) = &mut self.preview {
                    view.update();
                    view.notice(
                        "未收到回执，已暂停操作。重发前请先核对",
                        "No receipt. Control paused. Check before resending",
                    );
                }
                return Ok(());
            }
            Event::Inspecting => {
                if let Some(v) = self.preview.as_mut().filter(|v| !v.panel.active()) {
                    v.notice("Skydive 正在查看屏幕", "Skydive is inspecting the screen");
                }
                return Ok(());
            }
            Event::Confirm { text, reply } => {
                if reply.is_closed() {
                    return Ok(());
                }
                let c = &self.controls;
                let card = Card {
                    title: c
                        .tr("允许 Skydive 继续操作吗？", "Allow Skydive to proceed?")
                        .into(),
                    text,
                    options: vec![c.tr("拒绝", "Deny").into(), c.tr("允许", "Allow").into()],
                    wait_for_reply: true,
                    ..Default::default()
                };
                return self.present(
                    events,
                    Presentation {
                        card: Some(card),
                        speech: None,
                        wait_for_reply: true,
                        reply,
                        history: None,
                    },
                );
            }
            Event::DismissConfirmation => {
                self.close_delivery();
                self.sync_tray();
            }
        }
        if let Some(v) = &mut self.preview {
            v.update();
            // A device acknowledgement must not close a live menu.
            v.refresh = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::input::{Action, Input, Task};
    use winit::event::Ime;

    #[test]
    fn annotation_picker_uses_local_layer_ids_in_display_order() {
        use super::{Annotation, AnnotationKind, Command, annotation_menu};
        use cyberhand_computer_use::{cursor::annotations::Canvas, desktop::Region};
        let controls = crate::controls::Controls::default();
        assert!(!annotation_menu(&controls, vec![]).call_controls());
        let layer = || Annotation {
            id: Canvas::new([100, 100]).unwrap().id(),
            kind: AnnotationKind::Stroke,
            region: Region {
                at: [10, 20],
                size: [30, 40],
            },
        };
        let top = layer();
        let bottom = layer();
        let mut panel = annotation_menu(&controls, vec![top, bottom]);
        assert!(panel.call_controls());
        assert_eq!(
            panel.accept(),
            Some(Command::Skydive(super::Action::Remove(top.id)))
        );
        panel.step(true);
        assert_eq!(
            panel.accept(),
            Some(Command::Skydive(super::Action::Remove(bottom.id)))
        );
    }

    #[test]
    fn skydive_draft_is_literal_and_only_consumed_by_its_receipt() {
        let mut input = Input::default();
        input.begin_skydive();
        input.task = Task::Running;
        input.replace("/quit");
        assert_eq!(input.command(), None);
        assert_eq!(input.intent(true), Some(Action::Send));
        input.sky.as_mut().unwrap().sending = true;
        assert_ne!(input.intent(true), Some(Action::Send));
        assert_eq!(input.value(), "/quit");
        input.sky = None;
        assert_eq!(input.command(), None);
        input.begin_skydive();
        assert!(input.ime(Ime::Preedit("输入".into(), None)));
        assert_eq!(input.intent(true), None);
        assert!(input.ime(Ime::Commit("输入".into())));
        assert_eq!(input.intent(true), Some(Action::Send));
        input.accept_skydive();
        input.undo();
        assert!(input.empty());
        assert_eq!(input.intent(true), None);
        assert_eq!(input.intent(false), Some(Action::Stop));
    }
}
