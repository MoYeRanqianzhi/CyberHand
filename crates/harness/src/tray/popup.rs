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
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::ActiveEventLoop,
    keyboard::{Key, NamedKey},
    window::{CursorIcon, WindowId},
};

const WIDTH: f32 = 338.;

pub struct TrayMenu {
    panel: Panel,
    parent: Option<Panel>,
    line: Line,
    back: &'static str,
    focused: bool,
    anchor: [i32; 2],
    area: [i32; 4],
    scale: f32,
}

impl TrayMenu {
    pub fn open(
        events: &ActiveEventLoop,
        mut menu: Menu,
        anchor: [i32; 2],
        controls: &Controls,
        canvas: Option<&Canvas>,
        cached: Option<&Graphics>,
    ) -> Result<Self> {
        let screen = monitor_at(events, Some(anchor)).context("no screen for tray")?;
        let area = usable(&screen);
        let scale = (screen.scale_factor() as f32)
            .min((area[2] - area[0]) as f32 / WIDTH)
            .min((area[3] - area[1]) as f32 / 398.);
        for item in &mut menu.items {
            if !item.children.is_empty() {
                item.hint = "›".into();
            } else if item.command.is_none() {
                item.hint = "—".into();
            }
        }
        let mut view = Self {
            panel: Panel::choices("CyberHand Harness", menu.items),
            parent: None,
            line: Line::new((WIDTH * scale).round() as u32, scale),
            focused: false,
            back: controls.tr("←  返回", "←  Back"),
            anchor,
            area,
            scale,
        };
        view.show(events, canvas, cached)?;
        Ok(view)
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
            info: contents.info,
            ..Default::default()
        };
        let canvas = if let Some(parent) = canvas {
            parent.detail(window.clone(), &contents.mask, None, &mut frame)?
        } else {
            // A hidden editor still owns a compiled pipeline, but no
            // backdrop or glyph mask suitable for use by the tray.
            let bg = crate::glass::Backdrop::behind(&window, self.scale)?;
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
        popup.window.set_cursor(CursorIcon::Pointer);
        self.focused = false;
        #[cfg(windows)]
        popup.window.focus_window();
        #[cfg(target_os = "linux")]
        {
            // Override-redirect menus are outside the window manager's
            // activation policy. Focus only this explicitly invoked menu.
            use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
            let id = crate::placement::x11_id(&popup.window)?;
            let (conn, _) = x11rb::connect(None)?;
            conn.set_input_focus(InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME)?
                .check()?;
        }
        self.panel.popup = Some(popup);
        Ok(())
    }

    // A page can have a different height. Reuse the device, but give each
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
            WindowEvent::RedrawRequested => {
                self.panel.popup.as_mut().unwrap().redraw()?;
                false
            }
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
                let mut rows = vec![Item::new(self.back, Command::Cancel)];
                rows.extend_from_slice(&item.children);
                let next = Panel::choices(&item.label, rows);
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
        } else if self.panel.dirty {
            self.page(events, |_| {})?;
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
    fn a_panel_on_any_edge_opens_inside_the_tray_screen() {
        let area = [-1920, 10, 0, 1050];
        let pos = |x, y| position(area, [x, y], PhysicalSize::new(400, 360));
        assert_eq!(pos(-39, 1070), PhysicalPosition::new(-400, 690));
        assert_eq!(pos(-1650, 0), PhysicalPosition::new(-1850, 10));
        assert_eq!(pos(-1913, 560), PhysicalPosition::new(-1920, 200));
        assert_eq!(pos(i32::MIN, i32::MIN), PhysicalPosition::new(-1920, 10));
    }
}
