#![cfg_attr(windows, windows_subsystem = "windows")]

//! Standalone visual preview. This process has no model, microphone or
//! persistent input history. Closing it drops the draft and GPU resources.
mod glass;
mod input;
mod placement;
mod render;
mod thumbnail;
mod tooltip;

use anyhow::{Context, Result};
use glass::Backdrop;
use input::{Action, Input, Line};
use placement::{Placement, Target, text_origin};
use render::{Canvas, Frame};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, Ime, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Window, WindowId, WindowLevel},
};

struct Preview {
    window: Arc<Window>,
    canvas: Canvas,
    input: Input,
    line: Line,
    frame: Frame,
    opened: Instant,
    changed: Instant,
    next: Instant,
    mouse: [f32; 2],
    hover: bool,
    pressed: Option<(Target, Action)>,
    dragging: bool,
    modifiers: ModifiersState,
    wave: Option<Instant>,
    dropped: Option<Instant>,
    files_changed: bool,
    thumbnails: thumbnail::Thumbnails,
    tooltip: tooltip::Tooltip,
    occluded: bool,
}

impl Preview {
    fn open(events: &ActiveEventLoop) -> Result<Self> {
        // Position in physical desktop space, including negative monitor
        // origins. Don't mix a pointer monitor's scale with the primary DPI.
        let pointer = cyberhand_computer_use::desktop::pointer().ok().map(|p| p.0);
        let monitor = events
            .available_monitors()
            .find(|m| {
                let origin = m.position();
                let size = m.size();
                pointer.is_some_and(|[x, y]| {
                    (0..size.width as i32).contains(&(x - origin.x))
                        && (0..size.height as i32).contains(&(y - origin.y))
                })
            })
            .or_else(|| events.primary_monitor())
            .context("no desktop display")?;
        let Placement {
            position,
            size,
            scale,
        } = Placement::on(&monitor, monitor.scale_factor());
        let attrs = Window::default_attributes()
            .with_title("CyberHand Harness")
            .with_visible(false)
            .with_position(position)
            .with_inner_size(size)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs
                .with_skip_taskbar(true)
                .with_no_redirection_bitmap(true)
                .with_undecorated_shadow(false)
        };
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::x11::{WindowAttributesExtX11, WindowType};
            attrs.with_x11_window_type(vec![WindowType::Utility])
        };
        let window = Arc::new(events.create_window(attrs)?);
        #[cfg(target_os = "linux")]
        placement::skip_taskbar(&window)?;
        // Windows sizes a new HWND before moving it to its destination.
        // The move can rescale it once more when the monitors use different
        // DPIs. Restore the requested physical extent before sampling pixels.
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
            window.set_outer_position(position);
        }
        let mut frame = Frame {
            scale,
            ..Frame::default()
        };
        let input = Input::default();
        let mut line = Line::new(window.inner_size().width, scale);
        line.layout(&input, &mut frame);
        let bg = Backdrop::behind(&window, scale)?;
        let canvas = pollster::block_on(Canvas::new(window.clone(), &line, &bg, &mut frame))?;
        let now = Instant::now();
        let mut preview = Self {
            window,
            canvas,
            input,
            line,
            frame,
            opened: now,
            next: now,
            changed: now,
            mouse: [0.; 2],
            hover: false,
            pressed: None,
            dragging: false,
            modifiers: ModifiersState::empty(),
            wave: None,
            dropped: None,
            files_changed: false,
            thumbnails: thumbnail::Thumbnails::default(),
            tooltip: tooltip::Tooltip::default(),
            occluded: false,
        };
        preview.ime_location();
        preview.window.set_ime_allowed(true);
        preview.draw()?;
        preview.window.set_visible(true);
        preview.window.focus_window();
        Ok(preview)
    }

    fn ime_location(&self) {
        let [x, y] = text_origin(
            self.window.inner_size().height,
            self.frame.scale,
            self.line.height,
        );
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(
                (x + self.frame.caret) as i32,
                (y - self.frame.rise * self.frame.scale).round() as i32,
            ),
            PhysicalSize::new(1, self.line.height),
        );
    }

    fn update(&mut self) {
        self.files_changed = false;
        self.tooltip.aim(None);
        self.frame.hovered = None;
        self.changed = Instant::now();
        self.wave = None;
        self.line.layout(&self.input, &mut self.frame);
        self.thumbnails.sync(&mut self.frame.cards);
        self.canvas.renderer.update_text(&self.line);
        self.ime_location();
        self.window.request_redraw();
    }

    fn draw(&mut self) -> Result<()> {
        if self.files_changed {
            self.update();
        }
        let now = Instant::now();
        self.frame.seconds = (now - self.opened).as_secs_f32();
        self.thumbnails
            .refresh(&mut self.frame.cards, &self.input.files, |slot, pixels| {
                self.canvas.renderer.upload_photo(slot, pixels)
            });
        for card in &mut self.frame.cards {
            let raised = card.selected || Some(card.id) == self.frame.hovered;
            card.lift += (u8::from(raised) as f32 - card.lift) * 0.42;
        }
        self.frame.blink = if self.input.overflow
            || self.input.hovering_files
            || self.input.selected()
            || !self.window.has_focus()
        {
            0.
        } else {
            let t = (now - self.changed).as_secs_f32();
            (0.5 + 1.6 * (5.5 * (t - 0.3).max(0.)).cos()).clamp(0., 1.)
        };
        self.frame.hover += (u8::from(self.hover) as f32 - self.frame.hover) * 0.32;
        self.frame.file_hover +=
            (u8::from(self.input.hovering_files) as f32 - self.frame.file_hover) * 0.36;
        self.frame.ripple = self.dropped.map_or(0., |start| {
            (1. - (now - start).as_secs_f32() / 0.65).max(0.)
        });
        self.frame.voice = self.wave.map_or(0., |start| {
            let t = (now - start).as_secs_f32();
            (t * 9.).min((2.4 - t) * 4.).clamp(0., 1.)
        });
        self.canvas.draw(&self.frame)?;
        // Keep the material moving when focus belongs to another app.
        // Slow reflections need fewer frames without the text caret.
        // Editing and pointer feedback still request an immediate redraw.
        self.next = now + Duration::from_millis(if self.window.has_focus() { 33 } else { 50 });
        Ok(())
    }

    fn place(&mut self, extend: bool) {
        if self.input.pending.is_empty() && !self.input.empty() {
            let x = self.mouse[0] - (placement::TEXT_INSET * self.frame.scale).round();
            self.input.place(self.line.hit(x), extend);
            self.update();
        }
    }

    fn target(&self) -> Target {
        placement::hit(
            self.mouse,
            self.window.inner_size(),
            self.frame.scale,
            &self.frame.cards,
            self.frame.hovered,
        )
    }

    fn activate(&mut self, enter: bool) {
        match self.input.activate(enter) {
            Some(Action::Voice) => {
                self.wave = Some(Instant::now());
                self.window.request_redraw();
            }
            Some(_) => self.update(),
            None => {}
        }
    }

    fn handle(&mut self, event: WindowEvent, events: &ActiveEventLoop) -> Result<()> {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                if let Some(monitor) = self.window.current_monitor() {
                    // Always derive the new size from logical coordinates.
                    // Native drag loops can deliver a size that was already
                    // rescaled once. Applying the DPI ratio again drifts.
                    let placement = Placement::on(&monitor, scale_factor);
                    let size = placement.size;
                    inner_size_writer.request_inner_size(size)?;
                    if self.frame.scale != placement.scale || self.window.inner_size() != size {
                        self.frame.scale = placement.scale;
                        self.line.resize(size.width, placement.scale);
                        self.line.layout(&self.input, &mut self.frame);
                        self.thumbnails.sync(&mut self.frame.cards);
                        self.canvas.resize(size, &self.line, &self.frame)?;
                        self.pressed = None;
                        self.hover = false;
                        self.window.request_redraw();
                    }
                }
            }
            WindowEvent::Resized(_) => self.ime_location(),
            WindowEvent::Occluded(value) => self.occluded = value,
            WindowEvent::RedrawRequested if !self.occluded => {
                self.draw()?;
                if let Err(error) = self.show_details(events) {
                    eprintln!("Cannot open attachment details: {error}");
                    self.tooltip.aim(None);
                }
            }
            WindowEvent::Moved(_) => self.tooltip.aim(None),
            // Enter and leave affect only visual feedback. A drop can
            // deliver a batch of paths, so shape the final line once
            // at the next paint instead of once for every file.
            WindowEvent::HoveredFile(_) if !self.input.hovering_files => {
                self.input.hovering_files = true;
                self.frame.hovered = None;
                self.pressed = None;
                self.dragging = false;
                self.update();
            }
            WindowEvent::HoveredFileCancelled => {
                self.input.hovering_files = false;
                self.update();
            }
            WindowEvent::DroppedFile(path) => {
                if self.input.attach(path) {
                    self.dropped = Some(Instant::now());
                }
                self.files_changed = true;
                self.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(false) => {
                self.tooltip.aim(None);
                self.dragging = false;
                self.pressed = None;
                self.modifiers = ModifiersState::empty();
                self.window.request_redraw();
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => {
                self.input.pending_cursor = cursor.map_or(text.len(), |c| c.0);
                self.input.pending = text;
                self.update();
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.input.replace(&text);
                self.update();
            }
            WindowEvent::Ime(Ime::Disabled) => {
                self.input.pending.clear();
                self.update();
            }
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() && self.input.pending.is_empty() => {
                let shift = self.modifiers.shift_key();
                match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => {
                        events.exit();
                        return Ok(());
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.activate(true);
                        return Ok(());
                    }
                    Key::Character("z" | "Z") if self.modifiers.control_key() => self.input.undo(),
                    Key::Named(NamedKey::ArrowLeft) => self.input.step(false, shift),
                    Key::Named(NamedKey::ArrowRight) => self.input.step(true, shift),
                    Key::Named(NamedKey::Home) => self.input.place(0, shift),
                    Key::Named(NamedKey::End) => self.input.place(usize::MAX, shift),
                    Key::Named(NamedKey::Backspace) => self.input.delete(false),
                    Key::Named(NamedKey::Delete) => self.input.delete(true),
                    Key::Character("a" | "A") if self.modifiers.control_key() => {
                        self.input.place(0, false);
                        self.input.place(usize::MAX, true);
                    }
                    _ if !self.modifiers.control_key() && !self.modifiers.super_key() => {
                        if let Some(s) = key.text {
                            self.input.replace(&s);
                        }
                    }
                    _ => return Ok(()),
                }
                self.update();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = [position.x as f32, position.y as f32];
                let target = self.target();
                let hover = target == Target::Button;
                let card = match target {
                    Target::Card(id) | Target::Remove(id) => Some(id),
                    Target::Text if !self.dragging => {
                        let x = (self.mouse[0]
                            - (placement::TEXT_INSET * self.frame.scale).round())
                            / self.frame.scale;
                        let y = (self.mouse[1]
                            - placement::center_y(
                                self.window.inner_size().height,
                                self.frame.scale,
                            ))
                            / self.frame.scale;
                        self.frame
                            .chips
                            .iter()
                            .find(|c| {
                                (y + self.frame.rise).abs() <= 11.
                                    && x >= c.left
                                    && x < c.left + c.width
                            })
                            .map(|c| c.id)
                    }
                    _ => None,
                };
                if self.hover != hover || self.dragging || self.frame.hovered != card {
                    self.window.request_redraw();
                }
                self.hover = hover;
                self.frame.hovered = card;
                // With many short names, a partially visible chip can
                // lead the card strip. Bring it into the decoding window
                // without moving the caret or restarting the hover timer.
                if let Some(id) = card
                    && !self.frame.cards.iter().any(|c| c.id == id)
                {
                    self.line.layout(&self.input, &mut self.frame);
                    self.thumbnails.sync(&mut self.frame.cards);
                }
                self.tooltip
                    .aim(card.filter(|_| target == Target::Text && !self.input.hovering_files));
                self.window.set_cursor(
                    if hover || matches!(target, Target::Remove(_) | Target::Card(_)) {
                        CursorIcon::Pointer
                    } else if target == Target::Handle && !self.dragging {
                        CursorIcon::Grab
                    } else {
                        CursorIcon::Text
                    },
                );
                if self.dragging {
                    self.place(true);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.hover = false;
                self.frame.hovered = None;
                self.tooltip.aim(None);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state == ElementState::Pressed {
                    self.tooltip.aim(None);
                    let target = self.target();
                    if target == Target::Handle {
                        self.window.drag_window()?;
                        return Ok(());
                    }
                    if self.input.overflow && target == Target::Text {
                        self.input.overflow = false;
                        self.update();
                        return Ok(());
                    }
                    self.dragging = target == Target::Text;
                    self.pressed = (!self.dragging).then(|| (target, self.input.action()));
                    if self.dragging {
                        self.place(self.modifiers.shift_key());
                    }
                } else {
                    self.dragging = false;
                    // A press begun on Send must not become a Stop if the
                    // draft was submitted by keyboard before release.
                    let target = self.target();
                    if self.pressed.take() == Some((target, self.input.action())) {
                        match target {
                            Target::Remove(id) => {
                                self.input.remove_file(id);
                                self.frame.hovered = None;
                                self.update();
                            }
                            Target::Card(id) => {
                                self.input.select_file(id);
                                self.update();
                            }
                            Target::Button => self.activate(false),
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
struct App {
    preview: Option<Preview>,
    error: Option<anyhow::Error>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.preview.is_none() {
            match Preview::open(events) {
                Ok(view) => self.preview = Some(view),
                Err(error) => {
                    self.error = Some(error);
                    events.exit();
                }
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(view) = &mut self.preview
            && view.window.id() != id
        {
            if matches!(event, WindowEvent::RedrawRequested) {
                view.tooltip.redraw(id);
            }
            return;
        }
        if let Some(view) = &mut self.preview
            && let Err(error) = view.handle(event, events)
        {
            self.error = Some(error);
            events.exit();
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if let Some(view) = &self.preview
            && !view.occluded
        {
            if Instant::now() >= view.next {
                view.window.request_redraw();
            }
            events.set_control_flow(ControlFlow::WaitUntil(view.next));
        } else {
            events.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn main() -> Result<()> {
    let mut app = App::default();
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
