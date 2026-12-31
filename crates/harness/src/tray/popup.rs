//! A tray menu can be the only visible surface. Keep it independent of
//! the editor so selecting an effort does not unpark or modify a draft.
use crate::{
    controls::{Command, Controls, Item, Menu},
    input::Line,
    palette::Panel,
    placement::{monitor_at, usable},
    render::{Canvas, Frame, Graphics},
    tooltip::Popup,
};
use anyhow::{Context, Result};
use std::time::Instant;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::WindowId,
};

const WIDTH: f32 = 338.;
const ROOT: &str = "CyberHand Harness";

pub struct TrayMenu {
    panel: Panel,
    parent: Option<Panel>,
    line: Line,
    back: &'static str,
    focused: bool,
    modifiers: ModifiersState,
    dirty: bool,
    anchor: [i32; 2],
    area: [i32; 4],
    scale: f32,
    appearance: crate::render::Appearance,
}

impl TrayMenu {
    fn rows(mut menu: Menu) -> Vec<Item> {
        for item in &mut menu.items {
            if !item.children.is_empty() {
                item.hint = "›".into();
            } else if item.command.is_none() {
                item.hint = "—".into();
            }
        }
        menu.items
    }

    fn submenu(back: &str, item: &Item) -> Vec<Item> {
        let mut rows = vec![Item::new(back, Command::Cancel)];
        rows.extend_from_slice(&item.children);
        rows
    }

    pub fn open(
        events: &ActiveEventLoop,
        menu: Menu,
        anchor: [i32; 2],
        controls: &Controls,
        canvas: Option<&Canvas>,
        cached: Option<&Graphics>,
    ) -> Result<Self> {
        let screen = monitor_at(events, Some(anchor)).context("no screen for tray")?;
        let area = usable(&screen);
        let scale = (screen.scale_factor() as f32)
            .min((area[2] - area[0]) as f32 / WIDTH)
            .min((area[3] - area[1]) as f32 / crate::palette::MAX_HEIGHT);
        let mut view = Self {
            panel: Panel::choices(ROOT, Self::rows(menu)),
            parent: None,
            line: Line::new((WIDTH * scale).round() as u32, scale),
            focused: false,
            modifiers: ModifiersState::empty(),
            dirty: false,
            back: controls.tr("←  返回", "←  Back"),
            anchor,
            area,
            scale,
            appearance: controls.appearance(),
        };
        view.show(events, canvas, cached)?;
        Ok(view)
    }

    // A background task can finish or an IPC client can select a model
    // while the tray owns focus. Refresh the parent even when the current
    // submenu is unchanged, so Back never revives the old Stop or effort.
    pub fn sync(&mut self, menu: Menu, controls: &Controls) {
        self.back = controls.tr("←  返回", "←  Back");
        let rows = Self::rows(menu);
        let changed = if let Some(root) = &mut self.parent {
            if !root.refresh_choices(ROOT, rows) {
                return;
            }
            let item = root.selected_item().expect("tray always has input");
            if item.children.is_empty() {
                // A model without levels has no actionable submenu.
                // Return to its disabled heading, never a random row.
                let mut root = self.parent.take().unwrap();
                root.popup = self.panel.popup.take();
                self.panel = root;
                true
            } else {
                self.panel
                    .refresh_choices(&item.label, Self::submenu(self.back, item))
            }
        } else {
            self.panel.refresh_choices(ROOT, rows)
        };
        if changed {
            self.dirty = true;
            if let Some(popup) = &self.panel.popup {
                popup.window.request_redraw();
            }
        }
    }

    fn refresh(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.dirty = false;
        let contents = self.panel.contents(&mut self.line, self.scale, WIDTH);
        let size = PhysicalSize::new(contents.width, contents.height);
        let mut popup = self.panel.popup.take().expect("mapped tray");
        if popup.canvas.panel_size() != size {
            // Reuse the device and the original screen anchor. Rows with
            // a different geometry get a fresh window ID like navigation.
            popup.window.set_visible(false);
            return self.show(events, Some(&popup.canvas), None);
        }
        // A check mark or model label often changes without resizing.
        // Keep focus and the backdrop, invalidate the entire label mask.
        popup
            .canvas
            .renderer
            .update_ink([0, 0], size.width, size.height, &contents.mask);
        popup.frame.info = contents.info;
        popup.submitted = false;
        self.panel.present(popup);
        self.panel.redraw(&mut self.line)
    }

    pub fn appearance(&mut self, appearance: crate::render::Appearance) {
        self.appearance = appearance;
        if let Some(popup) = &mut self.panel.popup {
            popup.appearance(appearance);
        }
    }

    pub fn id(&self) -> WindowId {
        self.panel.popup.as_ref().unwrap().window.id()
    }

    fn show(
        &mut self,
        events: &ActiveEventLoop,
        canvas: Option<&Canvas>,
        cached: Option<&Graphics>,
    ) -> Result<()> {
        let contents = self.panel.contents(&mut self.line, self.scale, WIDTH);
        let size = PhysicalSize::new(contents.width, contents.height);
        let at = position(self.area, self.anchor, size);
        let window = Popup::window(events, at, size, true, false)?;
        let mut frame = Frame {
            scale: self.scale,
            appearance: self.appearance,
            info: contents.info,
            ..Default::default()
        };
        let canvas = if let Some(parent) = canvas {
            parent.detail(window.clone(), &contents.mask, None, &mut frame)?
        } else {
            // A hidden editor still owns a compiled pipeline, but no
            // backdrop or glyph mask suitable for use by the tray.
            let bg = crate::glass::Backdrop::behind(&window, self.scale);
            self.line.width = contents.width;
            self.line.height = contents.height;
            self.line.mask = contents.mask;
            pollster::block_on(Canvas::new(
                window.clone(),
                &self.line,
                &bg,
                &mut frame,
                cached,
            ))?
        };
        let popup = Popup::present(window, canvas, frame)?;
        self.focused = false;
        Popup::focus(&popup.window)?;
        self.panel.present(popup);
        Ok(())
    }

    pub fn tick(&self, now: Instant) -> Option<Instant> {
        self.panel.tick(now)
    }

    // A submenu can have a different height. Reuse the device, but give each
    // surface its own ID so a late focus or mouse release from the previous
    // page cannot dismiss or activate the new one.
    fn page(&mut self, events: &ActiveEventLoop, navigate: impl FnOnce(&mut Self)) -> Result<()> {
        let old = self.panel.popup.take().unwrap();
        old.window.set_visible(false);
        navigate(self);
        self.show(events, Some(&old.canvas), None)
    }

    pub fn handle(
        &mut self,
        events: &ActiveEventLoop,
        event: WindowEvent,
    ) -> Result<Option<Command>> {
        let mut back = false;
        let mut right = false;
        let choose = match event {
            WindowEvent::CloseRequested => return Ok(Some(Command::Cancel)),
            // X11 can report the initial unfocused state while mapping.
            WindowEvent::Focused(focus) => {
                if self.focused && !focus {
                    return Ok(Some(Command::Cancel));
                }
                self.focused = focus;
                false
            }
            WindowEvent::ModifiersChanged(state) => {
                self.modifiers = state.state();
                false
            }
            WindowEvent::RedrawRequested if self.dirty => {
                self.refresh(events)?;
                false
            }
            WindowEvent::RedrawRequested => {
                self.panel.redraw(&mut self.line)?;
                false
            }
            // Events already queued for old pixels cannot acknowledge
            // the newly selected model, even via the keyboard.
            _ if self.dirty => false,
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() => match key.logical_key {
                Key::Named(direction @ (NamedKey::ArrowDown | NamedKey::ArrowUp)) => {
                    self.panel.step(direction == NamedKey::ArrowDown);
                    false
                }
                Key::Named(NamedKey::Enter) => !key.repeat,
                Key::Character(s)
                    if !key.repeat
                        && self.modifiers.is_empty()
                        && s.eq_ignore_ascii_case("s")
                        && self.panel.temporary_choice() =>
                {
                    if let Some(Command::Apply(setting, _)) = self.panel.accept() {
                        return Ok(Some(Command::Apply(setting, false)));
                    }
                    false
                }
                Key::Named(NamedKey::ArrowRight) => {
                    right = true;
                    !key.repeat
                }
                Key::Named(NamedKey::Escape | NamedKey::ArrowLeft) => {
                    back = !key.repeat;
                    false
                }
                _ => false,
            },
            event => self.panel.pointer(event, self.scale),
        };
        if choose && let Some(item) = self.panel.selected_item() {
            if !item.children.is_empty() {
                let next = Panel::choices(&item.label, Self::submenu(self.back, item));
                self.page(events, |view| {
                    view.parent = Some(std::mem::replace(&mut view.panel, next));
                })?;
            } else if !right && let Some(cmd) = &item.command {
                if *cmd != Command::Cancel {
                    return Ok(Some(cmd.clone()));
                }
                back = true;
            }
        }
        if back {
            let Some(parent) = self.parent.take() else {
                return Ok(Some(Command::Cancel));
            };
            self.page(events, |view| view.panel = parent)?;
        }
        Ok(None)
    }
}

fn position(
    [left, top, right, bottom]: [i32; 4],
    [x, y]: [i32; 2],
    size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let w = size.width as i32;
    let h = size.height as i32;
    let above = y.saturating_sub(h);
    PhysicalPosition::new(
        x.saturating_sub(w / 2).clamp(left, (right - w).max(left)),
        (if above < top { y } else { above }).clamp(top, (bottom - h).max(top)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_effort_menu_tracks_models_and_keeps_real_navigation() -> Result<()> {
        use crate::{controls::TrayGroup, input::Task, settings::Setting};
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"providers":{"test":{"base_url":"http://127.0.0.1:9/v1","models":[
                {"id":"a","efforts":["low","high"]},{"id":"b","efforts":["low","high"]},{"id":"c"}
            ]}}}"#,
        )?;
        let mut c = Controls::default();
        c.load(dir.path())?;
        c.select(&Setting::Model("test/a".into()), None)?;
        let mut root = Panel::choices(ROOT, TrayMenu::rows(c.menu(Task::Running, true)));
        root.step(true);
        root.step(true);
        let item = root.selected_item().unwrap();
        let mut popup = TrayMenu {
            panel: Panel::choices(&item.label, TrayMenu::submenu("←  Back", item)),
            parent: Some(root),
            line: Line::new(WIDTH as u32, 1.),
            back: "←  Back",
            focused: true,
            modifiers: ModifiersState::empty(),
            dirty: false,
            anchor: [0, 0],
            area: [0, 0, 1920, 1080],
            scale: 1.,
            appearance: c.appearance(),
        };
        popup.panel.step(true);
        let selected = popup.panel.accept();
        assert!(popup.panel.temporary_choice());
        let mut menu = c.menu(Task::Running, true);
        menu.title.push_str("    Reading a file");
        popup.sync(menu, &c);
        assert!(!popup.dirty);
        assert_eq!(popup.panel.accept(), selected);
        // Identically named levels cannot authorize a selection for
        // another profile. The menu follows the new model's check mark.
        c.select(&Setting::Model("test/b".into()), None)?;
        let mut menu = c.menu(Task::Idle, false);
        menu.items
            .insert(1, Item::new("Show cards", Command::Shows));
        popup.sync(menu, &c);
        assert!(popup.dirty);
        assert_eq!(
            popup.panel.accept(),
            Some(Command::Apply(Setting::Effort("test/b".into(), None), true))
        );
        c.select(&Setting::Model("test/c".into()), None)?;
        popup.sync(c.menu(Task::Idle, false), &c);
        assert!(popup.parent.is_none());
        assert!(popup.panel.selected_item().unwrap().group == Some(TrayGroup::Efforts));
        assert_eq!(popup.panel.accept(), None);
        Ok(())
    }

    #[test]
    fn a_panel_on_any_edge_opens_inside_the_tray_screen() {
        let area = [-1920, 10, 0, 1050];
        let pos = |x, y| position(area, [x, y], PhysicalSize::new(400, 360));
        assert_eq!(pos(-39, 1070), PhysicalPosition::new(-400, 690));
        assert_eq!(pos(-1650, 0), PhysicalPosition::new(-1850, 10));
        assert_eq!(pos(-1913, 560), PhysicalPosition::new(-1920, 200));
        assert_eq!(pos(i32::MIN, i32::MIN), PhysicalPosition::new(-1920, 10));
    }
}
