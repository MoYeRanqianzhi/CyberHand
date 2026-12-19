//! Slash commands are a local UI. A highlighted suggestion does not turn
//! a misspelled argument into an action: Enter needs an exact match or an
//! explicit selection. The original input window retains keyboard focus.
use crate::{
    Preview,
    controls::{Command, Controls, Item},
    input::{Line, Task},
    tooltip::{Contents, Popup},
};
use anyhow::Result;
use std::time::{Duration, Instant};
use winit::{
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    window::CursorIcon,
};

pub const ROW: f32 = 34.;
pub const TOP: f32 = 44.;
// Keep the entire root menu visible, including Quit during a task.
const PAGE: usize = 11;
pub const MAX_HEIGHT: f32 = TOP + PAGE as f32 * ROW + 14.;

#[derive(Default)]
pub struct Panel {
    title: String,
    rows: Vec<Item>,
    selected: usize,
    offset: usize,
    navigated: bool,
    pub source: Option<String>,
    pub popup: Option<Popup>,
    pub expires: Option<Instant>,
    pointed: Option<usize>,
    last_pointer: Option<[i32; 2]>,
    pressed: Option<usize>,
    pub dirty: bool,
    pub settings: bool,
    pub capture: Option<crate::wake::Shortcut>,
    pub loading_inputs: bool,
}

impl Panel {
    pub fn notice(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            expires: Some(Instant::now() + Duration::from_secs(3)),
            ..Default::default()
        }
    }

    pub fn choices(title: &str, rows: Vec<Item>) -> Self {
        let selected = rows
            .iter()
            .position(|i| i.checked == Some(true))
            .unwrap_or(0);
        Self {
            title: title.into(),
            rows,
            selected,
            offset: (selected / PAGE) * PAGE,
            ..Default::default()
        }
    }

    pub fn help(c: &Controls, task: Task) -> Self {
        Self::choices(
            c.tr(
                "指令      ↑ ↓ 选择     Tab 补全     Enter 确认",
                "Commands     ↑ ↓ Select     Tab Complete     Enter Accept",
            ),
            c.commands(task),
        )
    }

    pub fn models(c: &Controls) -> Self {
        Self::choices(c.tr("主模型   /model", "Main model   /model"), c.models())
    }

    pub fn efforts(c: &Controls) -> Self {
        let items = c.efforts();
        Self::choices(
            if items.is_empty() {
                c.no_effort()
            } else {
                c.tr("思考强度   /effort", "Reasoning effort   /effort")
            },
            items,
        )
    }

    pub fn query(c: &Controls, task: Task, query: &str) -> Self {
        let (name, arg) = query
            .split_once(char::is_whitespace)
            .map_or((query, ""), |(name, arg)| (name, arg.trim()));
        // Do not enumerate journals on every key stroke. The bare command
        // opens the picker. A typed UUID must be complete, never a prefix.
        if task == Task::Stopping && matches!(name, "new" | "resume" | "pin" | "continue") {
            let mut panel = Self::choices(
                c.tr(
                    "正在收尾，选项出现后按 Enter 确认",
                    "Stopping… Press Enter when the option appears",
                ),
                vec![],
            );
            panel.source = Some(query.into());
            return panel;
        }
        if !task.active() && matches!(name, "resume" | "pin") && !arg.is_empty() {
            let rows = if cyberhand_computer_use::session::valid(arg) {
                vec![Item::new(format!("/{query}"), Command::Pin(arg.into()))]
            } else {
                vec![]
            };
            let mut panel = Self::choices(c.tr("输入完整会话 ID", "Enter a full session ID"), rows);
            panel.source = Some(query.into());
            return panel;
        }
        let mut panel = match name {
            "model" => Self::models(c),
            "effort" => Self::efforts(c),
            _ => Self::help(c, task),
        };
        let argument = matches!(name, "model" | "effort");
        let needle = if argument { arg } else { query.trim_end() };
        if !needle.is_empty() && !panel.rows.is_empty() {
            let lower = needle.to_lowercase();
            panel.rows.retain(|item| {
                if argument {
                    item.label.to_lowercase().contains(&lower)
                        || (name == "model" && item.hint.to_lowercase().contains(&lower))
                        || (name == "effort"
                            && item.checked.is_some()
                            && matches!(item.command, Some(Command::Effort(_, None)))
                            && "default".starts_with(&lower))
                } else {
                    item.label[1..].starts_with(&lower)
                }
            });
            panel.selected = panel
                .rows
                .iter()
                .position(|i| {
                    matches!(i.command, Some(Command::Effort(_, Some(_)))) && i.label == needle
                })
                .or_else(|| {
                    panel
                        .rows
                        .iter()
                        .position(|i| i.label.trim_start_matches('/') == needle)
                })
                .unwrap_or(0);
            panel.offset = (panel.selected / PAGE) * PAGE;
            if panel.rows.is_empty() {
                panel.title = c
                    .tr(
                        "没有匹配项，输入 / 查看指令",
                        "No matches. Type / to list commands",
                    )
                    .into();
            }
        }
        panel.source = Some(query.into());
        panel
    }

    pub fn active(&self) -> bool {
        !self.title.is_empty()
    }

    pub fn step(&mut self, down: bool) {
        let n = self.rows.len();
        if n != 0 {
            self.select(
                if down {
                    (self.selected + 1) % n
                } else {
                    (self.selected + n - 1) % n
                },
                true,
            );
        }
    }

    fn select(&mut self, index: usize, explicit: bool) {
        // A popup can appear under a stationary mouse. Only a deliberate
        // click or key press authorizes a partially typed command.
        self.navigated = explicit;
        self.selected = index;
        let offset = index / PAGE * PAGE;
        if self.offset != offset {
            self.offset = offset;
            self.dirty = true;
            self.pointed = None;
            self.pressed = None;
            return;
        }
        if let Some(p) = &mut self.popup {
            p.highlight(TOP + (index - offset) as f32 * ROW + ROW * 0.5);
        }
    }

    pub fn selected_item(&self) -> Option<&Item> {
        self.rows.get(self.selected)
    }

    // Mapping a new popup can synthesize motion at a stationary cursor.
    // Preserve the checked row or keyboard selection across page changes,
    // but still accept a click without first requiring a physical move.
    pub fn present(&mut self, popup: Popup) {
        if !self.rows.is_empty() {
            popup.window.set_cursor(CursorIcon::Pointer);
            if let Ok(origin) = popup.window.inner_position()
                && let Ok(([x, y], _)) = cyberhand_computer_use::desktop::pointer()
            {
                self.last_pointer = Some([x - origin.x, y - origin.y]);
            }
        }
        self.popup = Some(popup);
    }

    fn point(&mut self, at: [i32; 2], scale: f32) {
        self.pointed = self.hit(at[1] as f32 / scale);
        if self.last_pointer.replace(at) != Some(at)
            && let Some(i) = self.pointed
            && self.selected != i
        {
            self.select(i, false);
        }
    }

    // Keyboard focus can stay on the editor while its non-activating
    // picker receives mouse events. The tray uses the same hit regions.
    pub fn pointer(&mut self, event: WindowEvent, scale: f32) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.point([position.x as i32, position.y as i32], scale);
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointed = None;
                self.last_pointer = None;
                self.pressed = None;
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state.is_pressed() {
                    self.pressed = self.pointed;
                } else if let Some(i) = self.pressed.take()
                    && self.pointed == Some(i)
                {
                    self.select(i, true);
                    return true;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
                };
                if dy != 0. {
                    self.step(dy < 0.);
                }
            }
            _ => {}
        }
        false
    }

    fn hit(&self, y: f32) -> Option<usize> {
        let index = ((y - TOP) / ROW).floor();
        let i = self.offset + index as usize;
        (index >= 0. && index < PAGE as f32 && i < self.rows.len()).then_some(i)
    }

    pub fn completion(&self) -> Option<String> {
        let source = self.source.as_ref()?;
        let item = self.rows.get(self.selected)?;
        let text = match item.command.as_ref()? {
            Command::Model(id) => format!("/model {id}"),
            Command::Effort(_, value) => {
                format!("/effort {}", value.as_deref().unwrap_or("default"))
            }
            _ => format!(
                "{}{}",
                item.label,
                if matches!(item.command, Some(Command::Models | Command::Efforts)) {
                    " "
                } else {
                    ""
                }
            ),
        };
        (text != format!("/{source}")).then_some(text)
    }

    pub fn accept(&self) -> Option<Command> {
        let command = self.selected_item()?.command.clone()?;
        if let Some(s) = &self.source
            && !self.navigated
        {
            let (name, arg) = s
                .split_once(char::is_whitespace)
                .map_or((s.as_str(), ""), |(n, a)| (n, a.trim()));
            if arg.is_empty() && matches!(name, "model" | "effort") {
                return Some(if name == "model" {
                    Command::Models
                } else {
                    Command::Efforts
                });
            }
            if self
                .completion()
                .is_some_and(|text| text.trim_end() != format!("/{s}").trim_end())
            {
                return None;
            }
        }
        Some(command)
    }
    pub fn contents(&mut self, line: &mut Line, scale: f32, width: f32) -> Contents {
        self.dirty = false;
        self.pointed = None;
        self.last_pointer = None;
        self.pressed = None;
        let p = self;
        let end = (p.offset + PAGE).min(p.rows.len());
        let title = if p.rows.len() > PAGE {
            format!(
                "{}     {}–{} / {}",
                p.title,
                p.offset + 1,
                end,
                p.rows.len()
            )
        } else {
            p.title.clone()
        };
        line.command_list(
            scale,
            width,
            &title,
            &p.rows[p.offset..end],
            (!p.rows.is_empty()).then_some(p.selected - p.offset),
        )
    }
}

impl Preview {
    pub fn show_panel(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let p = &mut self.panel;
        if !p.active() || (p.popup.is_some() && !p.dirty) {
            return Ok(());
        }
        p.popup = None;
        // A voice strip has only a waveform between its controls. Use
        // the full window width for settings so input names and shortcut
        // hints are not squeezed into the much narrower waveform slot.
        let width = if p.settings && self.input.native() {
            self.window.inner_size().width as f32 / self.frame.scale
        } else {
            self.line.width as f32 / self.frame.scale + 30.
        }
        .min(470.);
        let contents = p.contents(&mut self.line, self.frame.scale, width);
        let popup = Popup::open(
            events,
            &self.window,
            &self.canvas,
            self.frame.scale,
            contents,
            None,
            None,
        )?;
        p.present(popup);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;

    #[test]
    fn incomplete_names_never_trigger_exit_or_task_changes() {
        let c = Controls::default();
        let p = |s| Panel::query(&c, Task::Running, s);
        assert_eq!(p("q").completion().as_deref(), Some("/quit"));
        assert_eq!(p("q").accept(), None);
        let mut hovered = p("q");
        hovered.select(0, false);
        assert_eq!(hovered.accept(), None);
        hovered.select(0, true);
        assert_eq!(hovered.accept(), Some(Command::Quit));
        assert_eq!(p("quit").accept(), Some(Command::Quit));
        assert_eq!(p("stop now").accept(), None);
        assert_eq!(p("stop").accept(), Some(Command::Stop));
        assert_eq!(p("unknown").accept(), None);
        assert_eq!(p("effort high").accept(), None);
    }

    #[test]
    fn session_commands_never_guess_ids_or_continue_a_stopped_task() {
        let c = Controls::default();
        let id = "606fe343-d040-4b2c-92d6-7d7601ae5cb1";
        for name in ["resume", "pin"] {
            let query = |s: &str| Panel::query(&c, Task::Stopped, s).accept();
            assert_eq!(query(name), Some(Command::Sessions));
            assert_eq!(
                query(&format!("{name} {id}")),
                Some(Command::Pin(id.into()))
            );
            assert_eq!(query(&format!("{name} ../bad")), None);
            assert_eq!(query(&format!("{name} {}", &id[..8])), None);
            assert_eq!(
                Panel::query(&c, Task::Running, &format!("{name} {id}")).accept(),
                None
            );
        }
        assert_eq!(
            Panel::query(&c, Task::Stopped, "continue").accept(),
            Some(Command::Continue)
        );
        assert_eq!(
            Panel::query(&c, Task::Idle, "new").accept(),
            Some(Command::New)
        );
        assert_eq!(Panel::query(&c, Task::Running, "new").accept(), None);
        for command in ["new", "stop", "continue", "resume", "pin"] {
            assert_eq!(Panel::query(&c, Task::Stopping, command).accept(), None);
        }
        assert_eq!(
            Panel::query(&c, Task::Stopping, &format!("pin {id}")).accept(),
            None
        );
    }

    #[test]
    fn mapping_under_the_pointer_keeps_the_keyboard_choice_until_motion() {
        let mut panel = Controls::default().settings();
        let at = [95, (TOP + 1.5 * ROW) as i32];
        panel.last_pointer = Some(at);
        panel.point(at, 1.);
        assert_eq!(panel.pointed, Some(1));
        assert_eq!(panel.selected, 0);
        panel.step(true);
        panel.step(true);
        panel.point(at, 1.);
        assert_eq!(panel.accept(), Some(Command::Microphones));
        panel.point([at[0] + 1, at[1]], 1.);
        assert_eq!(
            panel.accept(),
            Some(Command::Capture(crate::wake::Shortcut::Wake, None))
        );
    }

    #[test]
    fn microphone_picker_marks_exact_ids_across_pages_and_handles_disconnects() {
        use crate::audio::{Device, Inputs};
        use crate::settings::Setting;
        let saved = |id| Some(Command::Apply(Setting::Microphone(id), true));
        let mut c = Controls::default();
        let catalog = || Inputs {
            default: Some("02".into()),
            devices: (0..14)
                .rev()
                .map(|i| Device {
                    id: format!("{i:02}"),
                    name: "USB\nMic".into(),
                })
                .collect(),
        };
        let mut panel = c.microphones(Ok(catalog()));
        assert!(panel.settings && panel.capture.is_none());
        assert_eq!(panel.accept(), saved(None));
        assert_eq!(panel.selected_item().unwrap().hint, "3   USB Mic");
        panel.step(true);
        assert_eq!(panel.selected_item().unwrap().label, "1   USB Mic");
        assert_eq!(panel.accept(), saved(Some("00".into())));
        c.app.microphone = Some("13".into());
        let mut panel = c.microphones(Ok(catalog()));
        assert!(panel.offset > 0);
        assert_eq!(panel.accept(), saved(c.app.microphone.clone()));
        assert_eq!(
            panel
                .rows
                .iter()
                .filter(|item| item.checked == Some(true))
                .count(),
            1
        );
        panel.step(true);
        assert_eq!(panel.accept(), Some(Command::Microphones));
        c.chinese = true;
        let mut offline = c.microphones(Ok(Inputs::default()));
        assert_eq!(offline.accept(), None);
        assert!(offline.selected_item().unwrap().label.contains("不可用"));
        offline.step(false);
        assert_eq!(offline.accept(), saved(None));
        assert_eq!(c.app.microphone.as_deref(), Some("13"));
    }

    #[test]
    fn microphones_are_accessible_from_the_editor_and_tray_without_voice_support() {
        let mut c = Controls::default();
        c.available = true;
        for task in [Task::Idle, Task::Stopped, Task::Running] {
            assert_eq!(
                Panel::query(&c, task, "mic").accept(),
                Some(Command::Microphones)
            );
            assert_eq!(Panel::query(&c, task, "mi").accept(), None);
            let root = c.menu(task, true);
            assert!(root.items.len() <= PAGE);
            assert!(
                root.items
                    .iter()
                    .any(|item| item.command == Some(Command::Microphones))
            );
            let mut settings = c.settings();
            settings.step(false);
            assert_eq!(
                settings.accept(),
                Some(Command::Capture(crate::wake::Shortcut::Attach, None))
            );
            settings.step(false);
            assert_eq!(settings.accept(), Some(Command::Microphones));
        }
    }

    #[test]
    fn attachments_and_ime_never_become_commands() {
        let mut input = Input::default();
        input.replace("/quit");
        assert_eq!(input.command(), Some("quit"));
        input.pending = "中".into();
        assert!(input.command().is_none());
        input.pending.clear();
        input.attach("notice.pdf".into());
        assert!(input.command().is_none());
        input.set_command("");
        assert_eq!(input.files.len(), 1);
        input.undo();
        input.set_command("/model x\u{1a}y");
        assert_eq!(input.command(), Some("quit"));
        input.set_command("//home");
        assert!(input.command().is_none());
    }

    #[test]
    fn pasted_result_paths_remain_text_and_model_ids_remain_arguments() {
        let mut input = Input::default();
        input.insert_plain("/tmp/workspace/report 1.txt");
        assert!(input.command().is_none());
        input.undo();
        input.replace("/model provider/model");
        assert_eq!(input.command(), Some("model provider/model"));
    }
}
