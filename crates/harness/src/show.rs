//! A local question about an embedded landscape. The answer lives only in
//! this window. Closing it never edits the task draft or runs a command.
use crate::{
    Preview,
    input::{Action, Line, Reply},
    placement::usable,
    render::{Canvas, Frame},
    tooltip::Popup,
};
use anyhow::{Context, Result};
use std::{sync::Arc, time::Instant};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Window},
};

pub const WIDTH: f32 = 456.;
pub const FIRST_ROW: f32 = 266.;
pub const ROW_STEP: f32 = 42.;
pub const REPLY_Y: f32 = FIRST_ROW + ROW_STEP * 2.;
pub const REPLY_X: f32 = 56.;
// The footer shares the rows' right inset. The entire capsule is one
// target, including the label and the return symbol.
pub const SUBMIT_X: f32 = WIDTH - 70.;
pub const SUBMIT_Y: f32 = REPLY_Y + 51.;
pub const HEIGHT: f32 = SUBMIT_Y + 39.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
enum Hit {
    #[default]
    None,
    Sunset,
    BlueHour,
    Other,
    Close,
    Photo,
    Submit,
}

impl Hit {
    // The editor may still contain a draft while a preset is selected.
    // Only the active row determines the button state and the answer.
    fn submission(self, reply: &Reply) -> Self {
        match self {
            Self::Sunset | Self::BlueHour => self,
            Self::Other if reply.answer().is_some() => self,
            _ => Self::None,
        }
    }

    fn step(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Sunset, true) | (Self::Other, false) => Self::BlueHour,
            (Self::BlueHour, true) | (Self::Sunset, false) => Self::Other,
            _ => Self::Sunset,
        }
    }
}

fn hit([x, y]: [f32; 2], can_send: bool, lights: bool) -> Hit {
    let close = if lights {
        crate::render::traffic::PREVIEW.hit([x, y]).is_some()
    } else {
        (x - 410.).hypot(y - 46.) <= 15.
    };
    if close {
        return Hit::Close;
    }
    // Match the rounded image and button silhouettes in the material.
    if (x - x.clamp(38., 418.)).hypot(y - y.clamp(38., 158.)) <= 18. {
        return Hit::Photo;
    }
    let dx = x - SUBMIT_X;
    if can_send && (dx - dx.clamp(-33., 33.)).hypot(y - SUBMIT_Y) <= 17. {
        return Hit::Submit;
    }
    for (index, choice) in [Hit::Sunset, Hit::BlueHour, Hit::Other]
        .into_iter()
        .enumerate()
    {
        let dy = y - FIRST_ROW - index as f32 * ROW_STEP;
        if (x - x.clamp(35., WIDTH - 35.)).hypot(dy - dy.clamp(-4., 4.)) <= 15. {
            return choice;
        }
    }
    Hit::None
}

pub fn landscape() -> Result<image::RgbaImage> {
    Ok(image::load_from_memory_with_format(
        include_bytes!("../assets/afterglow.webp"),
        image::ImageFormat::WebP,
    )?
    .into_rgba8())
}

pub struct Showcase {
    pub window: Arc<Window>,
    canvas: Canvas,
    frame: Frame,
    glass: bool,
    hover: Hit,
    pressed: Hit,
    selected: Hit,
    reply: Reply,
    changed: Instant,
    // Crossfade from the displayed color, including when the user
    // reverses direction before the previous transition has finished.
    palette: Option<(Instant, f32, f32)>,
    modifiers: ModifiersState,
    clicked: Option<Instant>,
}

impl Showcase {
    pub fn open(events: &ActiveEventLoop, parent: &mut Preview, glass: bool) -> Result<Self> {
        let monitor = parent
            .window
            .current_monitor()
            .context("missing result monitor")?;
        let [left, top, right, bottom] = usable(&monitor);
        let origin = if crate::wayland() {
            PhysicalPosition::default()
        } else {
            parent.window.inner_position()?
        };
        let dpi = parent.frame.scale;
        let scale = dpi
            .min((right - left) as f32 / WIDTH)
            .min((bottom - top) as f32 / HEIGHT);
        let contents = parent.line.show_text(scale);
        let size = PhysicalSize::new(contents.width, contents.height);
        let x = origin.x + (parent.window.inner_size().width as i32 - size.width as i32) / 2;
        let above = origin.y + (23. * dpi).round() as i32 - size.height as i32;
        let below = origin.y + (117. * dpi).round() as i32;
        let y = if above >= top || below + size.height as i32 > bottom {
            above
        } else {
            below
        };
        let at = PhysicalPosition::new(
            x.clamp(left, (right - size.width as i32).max(left)),
            y.clamp(top, (bottom - size.height as i32).max(top)),
        );
        let window = Popup::window(events, at, size, true, false)?;
        window.set_title("CyberHand show");
        let mut frame = Frame {
            scale,
            info: contents.info,
            appearance: parent.frame.appearance,
            lights: parent
                .frame
                .appearance
                .traffic_lights
                .then_some(crate::render::traffic::PREVIEW),
            exhibit: [Hit::Sunset as u8 as f32, 0., 0., 0.],
            ..Frame::default()
        };
        let canvas = parent.canvas.detail(
            window.clone(),
            &contents.mask,
            Some(&landscape()?),
            &mut frame,
        )?;
        let mut view = Self {
            window,
            canvas,
            frame,
            glass,
            hover: Hit::None,
            pressed: Hit::None,
            selected: Hit::Sunset,
            reply: Reply::new(&mut parent.line, scale),
            changed: Instant::now(),
            palette: None,
            modifiers: ModifiersState::empty(),
            clicked: None,
        };
        view.window.set_ime_allowed(true);
        view.layout(&mut parent.line, view.selected);
        view.canvas.draw(&view.frame)?;
        Ok(view)
    }

    pub fn appearance(&mut self, style: crate::render::Appearance) {
        self.frame.appearance = style;
        if self.frame.lights.is_some() != style.traffic_lights {
            // The old close target becomes part of the photo. Recheck a
            // stationary pointer so the system cursor is restored when
            // the new close target appears under a glass pointer.
            self.pressed = Hit::None;
            self.frame.lights = style
                .traffic_lights
                .then_some(crate::render::traffic::PREVIEW);
            self.point([self.frame.exhibit[2], self.frame.exhibit[3]]);
        }
        self.window.request_redraw();
    }

    fn layout(&mut self, line: &mut Line, selected: Hit) {
        let ink = self.reply.layout(line, &mut self.frame);
        self.canvas
            .renderer
            .update_ink(self.reply.origin, ink.width, ink.height, &ink.mask);
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(self.frame.caret.round() as i32, self.reply.origin[1] as i32),
            PhysicalSize::new(1, ink.height),
        );
        self.select(selected);
    }

    fn select(&mut self, hit: Hit) {
        self.changed = Instant::now();
        // Selection and submission take effect immediately. Only the
        // image blends, and typing leaves its last chosen palette intact.
        if self.selected != hit && hit != Hit::Other {
            let from = self.frame.exhibit[0];
            let to = hit as u8 as f32;
            self.palette = (from != to).then_some((self.changed, from, to));
        }
        self.selected = hit;
        self.frame.hover = hit as u8 as f32;
        // A key can change the answer or enable the button under a
        // stationary pointer. Never release a press onto a new answer.
        if self.pressed == Hit::Submit {
            self.pressed = Hit::None;
        }
        self.frame.action = if hit.submission(&self.reply) == Hit::None {
            Action::Disabled
        } else {
            Action::Send
        };
        self.point([self.frame.exhibit[2], self.frame.exhibit[3]]);
        self.window.request_redraw();
    }

    // The editor already has an animation clock. Redraw the second
    // surface only while its appearance changes.
    pub fn animate(&mut self, now: Instant, seconds: f32) {
        if let Some((start, from, to)) = self.palette {
            let t = (now.saturating_duration_since(start).as_secs_f32() / 0.18).min(1.);
            self.frame.exhibit[0] = from + (to - from) * (t * t * (3. - 2. * t));
            if t >= 1. {
                self.palette = None;
            }
            self.window.request_redraw();
        }
        let caret = self.selected == Hit::Other
            && self.window.has_focus()
            && !self.reply.input.selected()
            && now.saturating_duration_since(self.changed).as_millis() % 1060 < 560;
        if self.frame.blink != f32::from(caret) {
            self.frame.blink = f32::from(caret);
            self.window.request_redraw();
        }
        if self.frame.gesture[3] != 0. || self.clicked.is_some() {
            self.frame.seconds = seconds;
            if let Some(start) = self.clicked {
                let remaining = 1. - now.saturating_duration_since(start).as_secs_f32() / 0.55;
                self.frame.gesture[2] = remaining.max(0.);
                if remaining <= 0. {
                    self.clicked = None;
                }
            }
            self.window.request_redraw();
        }
    }

    fn point(&mut self, point: [f32; 2]) {
        let hover = hit(
            point,
            self.frame.action == Action::Send,
            self.frame.lights.is_some(),
        );
        self.frame.exhibit[2..].copy_from_slice(&point);
        if hover != self.hover {
            self.hover = hover;
            let glass = self.glass && hover == Hit::Photo;
            self.window.set_cursor_visible(!glass);
            self.window.set_cursor(match hover {
                Hit::None | Hit::Photo => CursorIcon::Default,
                Hit::Other => CursorIcon::Text,
                _ => CursorIcon::Pointer,
            });
            self.frame.gesture[3] = f32::from(glass);
            self.frame.exhibit[1] = hover as u8 as f32;
            self.window.request_redraw();
        }
        if self.frame.gesture[3] != 0. {
            self.window.request_redraw();
        }
    }

    // Return only a completed choice. A press followed by a drag outside
    // the original target cannot dismiss the window or select an answer.
    fn event(&mut self, event: WindowEvent, line: &mut Line) -> Result<Hit> {
        match event {
            WindowEvent::RedrawRequested => {
                if let Some(lights) = &mut self.frame.lights {
                    use crate::render::traffic::Light;
                    lights.hover = (self.hover == Hit::Close).then_some(Light::Close);
                    lights.pressed = (self.pressed == Hit::Close).then_some(Light::Close);
                }
                self.canvas.draw(&self.frame)?
            }
            WindowEvent::CloseRequested => return Ok(Hit::Close),
            WindowEvent::CursorMoved { position, .. } => {
                self.point([
                    position.x as f32 / self.frame.scale,
                    position.y as f32 / self.frame.scale,
                ]);
                if self.pressed == Hit::Other {
                    self.reply.place(position.x as f32, true);
                    self.layout(line, Hit::Other);
                }
            }
            WindowEvent::CursorLeft { .. } => self.leave(),
            WindowEvent::Focused(false) => {
                self.leave();
                self.modifiers = ModifiersState::empty();
                if !self.reply.input.pending.is_empty() {
                    self.reply.input.pending.clear();
                    self.layout(line, self.selected);
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Ime(event) => {
                if self.reply.input.ime(event) {
                    self.layout(line, Hit::Other);
                }
            }
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() && self.reply.input.pending.is_empty() => {
                let typed = key
                    .text
                    .as_ref()
                    .is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control));
                match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) if !key.repeat => return Ok(Hit::Close),
                    Key::Named(NamedKey::Enter) if !key.repeat => {
                        return Ok(self.selected.submission(&self.reply));
                    }
                    Key::Named(key @ (NamedKey::Tab | NamedKey::ArrowDown | NamedKey::ArrowUp)) => {
                        let forward = key == NamedKey::ArrowDown
                            || (key == NamedKey::Tab && !self.modifiers.shift_key());
                        self.select(self.selected.step(forward));
                    }
                    // Do not let a repeated Enter or a control key turn
                    // selection into a text edit. Ordinary typing jumps
                    // straight into the last row.
                    Key::Named(NamedKey::Enter | NamedKey::Escape) => {}
                    _ if (self.selected == Hit::Other || typed)
                        && self.reply.input.edit_key(&key, self.modifiers) =>
                    {
                        self.layout(line, Hit::Other);
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                if state.is_pressed() {
                    self.pressed = self.hover;
                    if self.frame.lights.is_some() && self.pressed == Hit::Close {
                        self.window.request_redraw();
                    }
                    if self.hover == Hit::Other {
                        self.reply.place(
                            self.frame.exhibit[2] * self.frame.scale,
                            self.modifiers.shift_key(),
                        );
                        self.layout(line, Hit::Other);
                    } else if self.glass && self.hover == Hit::Photo {
                        // A ripple stays at the press, even when the
                        // pointer immediately moves to another target.
                        self.clicked = Some(Instant::now());
                        self.frame.gesture[..2].copy_from_slice(&self.frame.exhibit[2..]);
                        self.frame.gesture[2] = 1.;
                        self.window.request_redraw();
                    }
                } else if std::mem::take(&mut self.pressed) == self.hover {
                    match self.hover {
                        Hit::Close => return Ok(Hit::Close),
                        Hit::Submit => return Ok(self.selected.submission(&self.reply)),
                        Hit::Sunset | Hit::BlueHour if self.reply.input.pending.is_empty() => {
                            self.select(self.hover);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        Ok(Hit::None)
    }

    fn leave(&mut self) {
        self.pressed = Hit::None;
        self.point([0.; 2]);
    }
}

impl Drop for Showcase {
    fn drop(&mut self) {
        // Winit may retain the cursor visibility flag until the window's
        // final native handle is dropped. Restore it before unmapping.
        self.window.set_cursor_visible(true);
    }
}

impl Preview {
    pub fn show_event(&mut self, event: WindowEvent) -> Result<()> {
        let card = self.showcase.as_mut().unwrap();
        let answer = card.event(event, &mut self.line)?;
        let zh = self.line.chinese;
        let text = match answer {
            Hit::Close => None,
            Hit::Sunset => Some(if zh { "暖霞" } else { "Sunset" }),
            Hit::BlueHour => Some(if zh { "蓝调" } else { "Blue hour" }),
            Hit::Other => card.reply.answer(),
            _ => return Ok(()),
        };
        if let Some(text) = text {
            let title = if zh { "你的回答" } else { "Your answer" };
            self.panel = crate::palette::Panel::notice(format!("{title}    {text}"));
            self.refresh = false;
        }
        self.showcase = None;
        self.focus();
        self.ime_location();
        self.window.request_redraw();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_and_choices_have_separate_hit_regions() -> Result<()> {
        assert_eq!(landscape()?.dimensions(), (1200, 450));
        assert_eq!(hit([40., 40.], false, true), Hit::Close);
        assert_eq!(hit([410., 46.], false, true), Hit::Photo);
        let hit = |point, can_send| hit(point, can_send, false);
        assert_eq!(hit([410., 46.], false), Hit::Close);
        assert_eq!(hit([20., 20.], false), Hit::None);
        assert_eq!(hit([228., 98.], false), Hit::Photo);
        for x in [32., 119., 210., 382., 420.] {
            assert_eq!(hit([x, FIRST_ROW], false), Hit::Sunset);
            assert_eq!(hit([x, FIRST_ROW + ROW_STEP * 0.5], false), Hit::None);
            assert_eq!(hit([x, FIRST_ROW + ROW_STEP], false), Hit::BlueHour);
            assert_eq!(hit([x, REPLY_Y], false), Hit::Other);
        }
        assert_eq!(hit([414., REPLY_Y], true), Hit::Other);
        for dx in [-49., -20., 0., 28., 49.] {
            assert_eq!(hit([SUBMIT_X + dx, SUBMIT_Y], true), Hit::Submit);
            assert_eq!(hit([SUBMIT_X + dx, SUBMIT_Y], false), Hit::None);
        }
        assert_eq!(hit([SUBMIT_X + 48., SUBMIT_Y - 16.], true), Hit::None);
        assert_eq!(hit([SUBMIT_X, SUBMIT_Y - 18.], true), Hit::None);
        assert_eq!(hit([SUBMIT_X, SUBMIT_Y + 18.], true), Hit::None);
        Ok(())
    }

    #[test]
    fn submit_follows_the_selected_row_and_waits_for_committed_text() {
        use winit::event::Ime;
        let mut line = Line::new(WIDTH as u32, 1.);
        let mut reply = Reply::new(&mut line, 1.);
        assert_eq!(Hit::Sunset.submission(&reply), Hit::Sunset);
        assert_eq!(Hit::BlueHour.submission(&reply), Hit::BlueHour);
        assert_eq!(Hit::Other.submission(&reply), Hit::None);
        reply.input.replace("  \u{3000}");
        assert_eq!(Hit::Other.submission(&reply), Hit::None);
        reply.input.replace("warmer");
        assert_eq!(Hit::Other.submission(&reply), Hit::Other);
        assert_eq!(Hit::BlueHour.submission(&reply), Hit::BlueHour);
        assert_eq!(Hit::Sunset.submission(&reply), Hit::Sunset);
        assert_eq!(reply.answer(), Some("warmer"));
        assert!(reply.input.ime(Ime::Preedit("lan".into(), None)));
        assert_eq!(Hit::Other.submission(&reply), Hit::None);
        assert!(reply.input.ime(Ime::Commit("蓝".into())));
        assert_eq!(Hit::Other.submission(&reply), Hit::Other);
        assert_eq!(reply.answer(), Some("warmer蓝"));
    }

    #[test]
    fn navigation_cycles_in_both_directions() {
        let mut row = Hit::Sunset;
        for expected in [Hit::BlueHour, Hit::Other, Hit::Sunset] {
            let previous = row;
            row = row.step(true);
            assert_eq!(row, expected);
            assert_eq!(row.step(false), previous);
        }
    }
}
