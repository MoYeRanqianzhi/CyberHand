//! Desktop application. Hiding the editor releases surfaces and closes
//! manual input devices. A paused recording stays in the editor's memory.
mod annotations;
mod audio;
mod clipboard;
mod context;
mod controls;
mod delivery;
mod drafts;
mod focus;
mod glass;
mod input;
#[cfg(target_os = "macos")]
mod macos;
mod messages;
mod palette;
mod picker;
mod placement;
mod pointer;
mod providers;
mod remote;
mod render;
mod reports;
mod runtime;
mod selection;
mod sessions;
mod settings;
mod show;
mod snip;
mod speech;
mod thumbnail;
mod tooltip;
mod transcription;
mod tray;
mod user_voice;
mod voice;
mod wake;

use anyhow::{Context, Result};
use clap::Parser;
use controls::{Command, Controls, Item};
use cyberhand_computer_use::desktop::Region;
use glass::Lens;
use input::{Action, Input, Line, Segment, Task};
use palette::Panel;
use placement::{Placement, Target, text_origin};
use render::{Canvas, Frame, Graphics};
use settings::Setting;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tray::{Event, Tray};
use wake::{Chord, Scope, Shortcut};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Window, WindowId, WindowLevel},
};

// Use the same protocol as the desktop backend even when both display
// variables exist. A Wayland editor cannot use Xwayland's global focus,
// placement, shortcuts or selection owner.
fn wayland() -> bool {
    #[cfg(target_os = "linux")]
    {
        static WAYLAND: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(cyberhand_computer_use::desktop::is_wayland);
        *WAYLAND
    }
    #[cfg(not(target_os = "linux"))]
    false
}

// Command is the native editing modifier on macOS. Keep Ctrl available
// for existing bindings and use the original modifier bits for global
// shortcuts, where Ctrl and Command must remain distinguishable.
fn edit_modifier(modifiers: ModifiersState) -> bool {
    modifiers.control_key() || (cfg!(target_os = "macos") && modifiers.super_key())
}

/// A late clipboard, selection or history reply can span a task finish, a new request on the
/// same pin or a model change. Keep that text editable in all three cases
/// but never silently send it to a different recipient.
#[derive(PartialEq)]
struct DraftTarget {
    request: Option<u64>,
    task: input::Task,
    pin: Option<String>,
    model: String,
    question: bool,
}

// An unaccepted request is still a draft. Its cancel button must not
// borrow the editor's Send press, even across a fast cancel and retry.
struct PreparingInput {
    request: u64,
    since: Instant,
    pressed: bool,
}

struct Preview {
    previous: Option<focus::Previous>,
    window: Arc<Window>,
    canvas: Canvas,
    lens: Lens,
    input: Input,
    recorder: audio::Recorder,
    compact: bool,
    line: Line,
    // Hit testing and IME positioning need the newest layout immediately.
    // The GPU only needs the last edit in a batch of native events.
    uploaded: Vec<u8>,
    ink_dirty: bool,
    frame: Frame,
    opened: Instant,
    changed: Instant,
    // Every asynchronous insertion uses the same explicit send intent.
    // Only its reader may take this slot. Dropping the window cancels it.
    insertion: Option<clipboard::Pending<DraftTarget>>,
    next: Instant,
    mouse: [f32; 2],
    pointing: bool,
    hover: bool,
    pressed: Option<(Target, Action)>,
    preparing: Option<PreparingInput>,
    dragging: bool,
    modifiers: ModifiersState,
    dropped: Option<Instant>,
    files_changed: bool,
    thumbnails: thumbnail::Thumbnails,
    tooltip: tooltip::Tooltip,
    occluded: bool,
    panel: Panel,
    // Only a recently dismissed, non-activating live command window.
    // Its selection, input, cached labels and query never leave Panel.
    spare_panel: Option<(Instant, Box<tooltip::Popup>)>,
    picker: picker::Picker,
    recall: picker::Recall,
    showcase: Option<show::Showcase>,
    refresh: bool,
    request: Option<Command>,
}

struct Resources {
    gpu: Graphics,
    lens: Lens,
    fonts: cosmic_text::FontSystem,
    recorder: audio::Recorder,
    thumbnails: thumbnail::Thumbnails,
}

impl Preview {
    fn prepare(
        events: &ActiveEventLoop,
        mut input: Input,
        mut resources: Option<Resources>,
        controls: &Controls,
        wake: Option<audio::WakeTake>,
        keyword: bool,
        sharing: bool,
    ) -> Result<Self> {
        let microphone = controls.app.microphone.as_deref();
        // Bind the detector's live take before the first paint. Opening
        // another endpoint here would split the recording and its meter.
        let mut recorder = if let Some(take) = wake {
            audio::Recorder::from_wake(take, microphone)
        } else {
            resources
                .as_mut()
                .map(|r| std::mem::take(&mut r.recorder))
                .unwrap_or_default()
        };
        recorder.configure(controls, sharing);
        recorder.defer |= keyword;
        let audio_error = recorder.set(input.device_state()).err();
        if audio_error.is_some() {
            input.cancel_voice();
            recorder.discard();
        }
        // Position in physical desktop space, including negative monitor
        // origins. Don't mix a pointer monitor's scale with the primary DPI.
        let pointer = placement::pointer();
        let monitor = placement::monitor_at(events, pointer).context("no desktop display")?;
        let full = Placement::on(&monitor, monitor.scale_factor());
        let sample = Region {
            at: [full.position.x, full.position.y],
            size: [full.size.width as i32, full.size.height as i32],
        };
        let compact = input.native();
        let Placement {
            position,
            size,
            scale,
        } = full.for_mode(compact);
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
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs.with_accepts_first_mouse(true).with_has_shadow(false)
        };
        let window = Arc::new(events.create_window(attrs)?);
        #[cfg(target_os = "linux")]
        if !wayland() {
            placement::skip_taskbar(&window)?;
        }
        // Windows sizes a new HWND before moving it to its destination.
        // The move can rescale it once more when the monitors use different
        // DPIs. Restore the requested physical extent before sampling pixels.
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
            window.set_outer_position(position);
        }
        let mut frame = Frame {
            scale,
            appearance: controls.appearance(),
            ..Frame::default()
        };
        let (mut line, graphics, mut lens, mut thumbnails) = match resources {
            Some(r) => (
                Line::with_fonts(size.width, scale, r.fonts),
                Some(r.gpu),
                r.lens,
                r.thumbnails,
            ),
            None => (
                Line::new(size.width, scale),
                None,
                Lens::default(),
                thumbnail::Thumbnails::default(),
            ),
        };
        line.layout(&input, &mut frame);
        // A parked draft can already contain photos, including files
        // attached while hidden. Schedule them for the first paint.
        thumbnails.sync(&mut frame.cards);
        let bg = lens.prepare(position, sample, scale);
        let canvas = pollster::block_on(Canvas::new(
            window.clone(),
            &line,
            &bg,
            &mut frame,
            graphics.as_ref(),
        ))?;
        let now = Instant::now();
        let mut preview = Self {
            previous: focus::Previous::capture(),
            window,
            canvas,
            lens,
            input,
            recorder,
            compact,
            uploaded: line.mask.clone(),
            ink_dirty: false,
            line,
            frame,
            opened: now,
            next: now,
            changed: now,
            insertion: None,
            mouse: [0.; 2],
            pointing: false,
            hover: false,
            pressed: None,
            preparing: None,
            dragging: false,
            modifiers: ModifiersState::empty(),
            dropped: None,
            files_changed: false,
            thumbnails,
            tooltip: tooltip::Tooltip::default(),
            occluded: false,
            panel: Panel::default(),
            spare_panel: None,
            picker: Default::default(),
            recall: Default::default(),
            showcase: None,
            refresh: true,
            request: None,
        };
        preview.ime_location();
        if let Some(error) = audio_error {
            eprintln!("Cannot start microphone: {error:#}");
            preview.microphone_notice();
        }
        preview.window.set_ime_allowed(!preview.input.native());
        preview.draw(events)?;
        Ok(preview)
    }

    fn focus(&self) {
        focus::activate(&self.window);
    }

    // Inline choices extend the surface below the editor. Text, IME
    // and pointer hit testing retain the original editor coordinates.
    fn editor_size(&self) -> PhysicalSize<u32> {
        let mut size = self.window.inner_size();
        if wayland() {
            size.height = (placement::HEIGHT * self.frame.scale).round() as u32;
        }
        size
    }

    fn ime_location(&self) {
        let [x, y] = text_origin(
            self.editor_size().height,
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

    // Commands, file queries and independent menus all own the next
    // confirmation. Replacing any one of them with a toast redirects
    // Enter to the draft beneath it, sometimes in the same event batch.
    fn choosing(&self) -> bool {
        (self.panel.active() && self.panel.expires.is_none())
            || self.picker.line.is_some()
            || self.input.command().is_some()
    }

    fn notice(&mut self, zh: &'static str, en: &'static str) {
        let message = if self.line.chinese { zh } else { en };
        if self.choosing() {
            if self.panel.active() && self.panel.expires.is_none() {
                self.query_problem(message.into());
            }
            return;
        }
        self.panel = Panel::notice(message);
        self.refresh = false;
        self.window.request_redraw();
    }

    fn microphone_notice(&mut self) {
        if self.input.recording() == audio::State::Paused {
            self.notice("麦克风不可用，已保留录音", "Mic unavailable. Audio kept");
        } else {
            self.notice(
                "麦克风不可用，请检查设备和权限",
                "Check mic and permissions",
            );
        }
    }

    fn microphone_failed(&mut self) {
        if self.recorder.snapshot().ready {
            self.input.pause_recording();
        } else {
            self.input.cancel_voice();
        }
    }

    // Both input lines invalidate queued paste results, pointer previews
    // and the current command selection. Schedule the paint now. Winit
    // delivers it after this event, once the actions have been refreshed.
    fn invalidate_edit(&mut self) {
        self.panel.report = None;
        self.refresh = true;
        self.draft_changed();
    }

    // An ASR result is a real edit to the draft and invalidates a
    // deferred paste. It did not edit or confirm the active command.
    fn draft_changed(&mut self) {
        if let Some(paste) = &mut self.insertion {
            paste.edited();
        }
        self.tooltip.aim(None);
        self.frame.hovered = None;
        self.changed = Instant::now();
        self.window.request_redraw();
    }

    // A Ctrl+/ edit changes only the separate footer. Keep the parked
    // draft, attachments, recorder and platform caret untouched. A mode
    // change or an empty editor can transfer ownership of the command
    // back to the main line, which still needs a full update.
    fn update_edit(&mut self) {
        if self.picker.line.is_some()
            && (!self.input.inline_commands() || !self.input.empty())
            && self.input.native() == self.compact
            && !self.files_changed
            && self.frame.hovered.is_none()
        {
            self.invalidate_edit();
        } else {
            self.update();
        }
    }

    fn update(&mut self) {
        self.invalidate_edit();
        if self
            .picker
            .line
            .as_ref()
            .is_some_and(|line| self.input.adopt_command(line))
        {
            self.end_picker();
        }
        self.refresh_state();
    }

    // Changing task state is not a text edit. Do not dismiss an open
    // microphone menu, invalidate asynchronous paste or reset IME merely
    // because the model finished a turn while the user was typing.
    fn refresh_state(&mut self) {
        self.window.request_redraw();
        if let Err(error) = self.recorder.set(self.input.device_state()) {
            eprintln!("Cannot start microphone: {error:#}");
            self.microphone_failed();
            // Neither pausing nor discarding needs to open an endpoint.
            let _ = self.recorder.set(self.input.device_state());
            self.microphone_notice();
        }
        self.files_changed = false;
        // The next paint resizes the surface and shapes its new line
        // together. Never upload the wide draft to the compact surface.
        if self.input.native() == self.compact {
            self.ink_dirty |= self.line.layout(&self.input, &mut self.frame);
            self.thumbnails.sync(&mut self.frame.cards);
            self.ime_location();
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>, scale: f32) -> Result<()> {
        self.panel.popup = None;
        self.spare_panel = None;
        self.showcase = None;
        self.tooltip.aim(None);
        self.frame.scale = scale;
        self.line.resize(size.width, scale);
        self.line.layout(&self.input, &mut self.frame);
        self.thumbnails.sync(&mut self.frame.cards);
        self.canvas.resize(size, &self.line, &self.frame)?;
        self.uploaded.clone_from(&self.line.mask);
        self.ink_dirty = false;
        self.pressed = None;
        self.hover = false;
        self.ime_location();
        Ok(())
    }

    fn fit_mode(&mut self) -> Result<()> {
        self.compact = self.input.native();
        self.window.set_ime_allowed(!self.compact);
        let monitor = self
            .window
            .current_monitor()
            .context("no display for input")?;
        let bounds = placement::usable(&monitor);
        let full = Placement::within(bounds, self.frame.scale);
        let mut layout = full.for_mode(self.compact);
        if wayland() {
            let _ = self.window.request_inner_size(layout.size);
        } else {
            layout.recenter(
                self.window.outer_position()?,
                self.window.inner_size().width,
                bounds,
            );
            self.canvas.place_window(&self.window, &layout)?;
        }
        self.lens.moved(layout.position);
        self.resize(layout.size, layout.scale)
    }

    fn prepare_input(&mut self, target: Option<u64>) {
        if self.preparing.as_ref().map(|p| p.request) == target {
            return;
        }
        self.pressed = None;
        self.dragging = false;
        self.preparing = target.map(|request| PreparingInput {
            request,
            since: Instant::now(),
            pressed: false,
        });
        if self.panel.preparing_input {
            self.dismiss_panel();
        }
        self.window.request_redraw();
    }

    fn cancel_input_event(&mut self, event: &WindowEvent) -> bool {
        let over = self.pointing
            && matches!(event, WindowEvent::MouseInput { .. })
            && self.target() == Target::Button;
        let Some(pending) = &mut self.preparing else {
            return false;
        };
        match event {
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } => {
                key.state.is_pressed()
                    && !key.repeat
                    && key.logical_key == Key::Named(NamedKey::Escape)
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                let started_here =
                    std::mem::replace(&mut pending.pressed, state.is_pressed() && over);
                !state.is_pressed() && over && started_here
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                pending.pressed = false;
                false
            }
            _ => false,
        }
    }

    fn draw(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.picker.poll(&mut self.panel, self.line.chinese);
        if self.files_changed {
            self.update();
        }
        if self.input.recording() != audio::State::Off {
            let live = self.recorder.live_audio();
            if self.input.live_audio != live {
                self.input.live_audio = live;
                self.refresh_state();
            }
            if let Some(text) = self.recorder.live.as_mut().and_then(|s| s.partial()) {
                self.input.interim(text);
                self.refresh_state();
            }
            let snapshot = self.recorder.snapshot();
            self.frame.bars = snapshot.bars;
            self.input.set_voice_seconds(snapshot.seconds);
            if snapshot.failed {
                self.microphone_failed();
                self.refresh_state();
                self.microphone_notice();
            } else if snapshot.full && self.input.recording() == audio::State::Listening {
                if self.input.native() {
                    self.input.pause_recording();
                    self.refresh_state();
                    self.limit_notice();
                } else {
                    self.input.pause_recording();
                    self.finish_dictation();
                }
            }
        } else {
            self.frame.bars.fill(0.);
        }
        if self.input.native() != self.compact {
            self.fit_mode()?;
        } else if self.input.voice_seconds() != self.frame.voice_seconds {
            // The timer is the only changing glyph. Keep thumbnail slots,
            // focus and hover delays stable across a second boundary.
            self.line.voice_label(&self.input, &mut self.frame);
            self.ink_dirty = true;
        }
        if std::mem::take(&mut self.ink_dirty) {
            self.canvas
                .renderer
                .update_changed(&self.uploaded, &self.line.mask);
            self.uploaded.clone_from(&self.line.mask);
        }
        let now = Instant::now();
        // Build a filtered panel before sizing the surface. Presenting
        // just the editor for one frame would collapse and expand the
        // inline Wayland window on every keystroke.
        if self
            .spare_panel
            .as_ref()
            .is_some_and(|(until, _)| now >= *until)
        {
            self.spare_panel = None;
        }
        if self.panel.expires.is_some_and(|until| now >= until) {
            self.dismiss_panel();
            self.refresh = true;
        }
        // Keep small local attachments free of popup flashes. The
        // editor keeps its actual text, voice mode and task until Ready.
        // Never cover the separate /live confirmation or a tray menu.
        self.frame.action = self.input.action();
        if let Some(pending) = &self.preparing {
            self.frame.action = Action::Stop;
            if now.duration_since(pending.since) >= Duration::from_millis(250)
                && !self.panel.active()
                && !self.choosing()
                && self.showcase.is_none()
            {
                self.panel = Panel::choices(
                    if self.line.chinese {
                        "正在准备输入    Esc 取消"
                    } else {
                        "Preparing input    Esc to cancel"
                    },
                    vec![],
                );
                self.panel.preparing_input = true;
            }
        }
        if self.panel.active() {
            self.show_panel(events)?;
        }
        self.frame.seconds = (now - self.opened).as_secs_f32();
        if let Some(card) = &mut self.showcase {
            card.animate(now, self.frame.seconds);
        }
        self.thumbnails
            .refresh(&mut self.frame.cards, &self.input.files, |slot, pixels| {
                self.canvas.renderer.upload_photo(slot, pixels)
            });
        for card in &mut self.frame.cards {
            let raised = card.selected || Some(card.id) == self.frame.hovered;
            let target = u8::from(raised) as f32;
            card.lift += (target - card.lift) * 0.42;
            // Stop changing the native outline once the remaining travel
            // is a fraction of a pixel, including on high-DPI monitors.
            if (target - card.lift).abs() < 0.001 {
                card.lift = target;
            }
        }
        self.frame.blink = if self.input.native()
            || self.input.overflow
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
        // Ease the reflection in lens coordinates. Hit testing and text
        // selection keep using the exact physical position of the pointer.
        let size = self.editor_size();
        // The pre-map sample already covers the first paint. A warm
        // sampler could otherwise read before the editor is visible and
        // invalidate that sample before the next frame arrives.
        #[cfg(windows)]
        if self.window.is_visible() == Some(true)
            && let Some(bg) = self.lens.refresh(&self.window, size, self.frame.scale)
        {
            self.canvas.renderer.update_background(&bg);
        }
        let range = self.lens.fraction(size);
        self.frame.stale = range.is_none();
        self.frame.backdrop_fraction = range.unwrap_or(1.);
        let center = [
            size.width as f32 * 0.5,
            placement::center_y(size.height, self.frame.scale),
        ];
        let light = &mut self.frame.light;
        let follow = if light[2] < 0.01 { 1. } else { 0.42 };
        for axis in 0..2 {
            let offset = (self.mouse[axis] - center[axis]) / self.frame.scale;
            light[axis] += (offset - light[axis]) * follow;
        }
        light[2] += (f32::from(self.pointing) - light[2]) * 0.36;
        self.frame.file_hover +=
            (u8::from(self.input.hovering_files) as f32 - self.frame.file_hover) * 0.36;
        self.frame.ripple = self.dropped.map_or(0., |start| {
            (1. - (now - start).as_secs_f32() / 0.65).max(0.)
        });
        #[cfg(any(windows, target_os = "macos"))]
        self.canvas.draw(&self.frame)?;
        #[cfg(target_os = "linux")]
        if wayland() && self.panel.popup.is_some() {
            self.panel.redraw(&mut self.line)?;
        }
        #[cfg(target_os = "linux")]
        let submitted = self.canvas.draw_editor(
            &self.window,
            size,
            &self.frame,
            self.panel.popup.as_ref().or(self.tooltip.visible.as_ref()),
        )?;
        #[cfg(target_os = "linux")]
        if wayland()
            && let Some(popup) = self.panel.popup.as_mut().or(self.tooltip.visible.as_mut())
        {
            popup.submitted = submitted;
        }
        // Keep the material moving when focus belongs to another app.
        // Slow reflections need fewer frames without the text caret.
        // Editing and pointer feedback still request an immediate redraw.
        // A short sweep traverses the entire capsule, so give only this
        // transition a faster cadence. Idle reflections keep their budget.
        self.next = now
            + Duration::from_millis(if self.frame.activation > 0. {
                16
            } else if self.window.has_focus() {
                33
            } else {
                50
            });
        Ok(())
    }

    fn place(&mut self, extend: bool) {
        if !self.input.native() && self.input.pending.is_empty() && !self.input.empty() {
            let x = self.mouse[0] - (placement::TEXT_INSET * self.frame.scale).round();
            self.input.place_displayed(self.line.hit(x), extend);
            self.update();
        }
    }

    fn target(&self) -> Target {
        placement::hit(
            self.mouse,
            self.editor_size(),
            self.frame.scale,
            &self.frame.cards,
            self.frame.hovered,
            self.input.voice_ui(),
            self.frame.wave,
        )
    }

    fn choose(&mut self) {
        if let Some(cmd) = self.panel.accept() {
            if let Command::Path(path, folder) = cmd {
                self.pick_path(path, folder);
                return;
            }
            if matches!(&cmd, Command::Rename(title) if title.is_empty()) {
                self.set_query("/rename ");
                return;
            }
            // Keep the exact query (including caret and any draft behind
            // it) until a fallible write succeeds. Otherwise retrying Enter
            // after a missing session can submit the unrelated draft.
            if self.panel.owns_choice(&cmd) {
                self.request = Some(cmd);
                return;
            }
            if let Command::Live(text) = &cmd {
                // Keep the instruction editable until the worker accepts
                // it. A menu choice alone only fills in the command name.
                if text.is_empty() {
                    self.set_query(&format!("/{} ", controls::LIVE_COMMAND));
                } else {
                    self.request = Some(cmd);
                }
                return;
            } else if self.picker.line.is_some() {
                self.end_picker();
            } else if self.panel.source.is_some() {
                self.input.set_command("");
            }
            self.dismiss_panel();
            self.update();
            self.request = Some(cmd);
        } else if let Some(text) = self.panel.completion() {
            self.set_query(&text);
        }
    }

    fn click_choice(&mut self) {
        if let Some(action) = self.panel.take_header_click() {
            self.request = Some(action);
        } else {
            self.choose();
        }
    }

    fn limit_notice(&mut self) {
        self.notice(
            "本段已满 10 分钟，请发送或重录",
            "10 min limit. Send or retake",
        );
    }

    fn finish_dictation(&mut self) {
        // Export before changing the recorder to Off. The audio worker
        // serializes this against the final packet and a subsequent discard.
        self.request = Some(Command::Submit(Action::Transcribe));
    }

    fn segment(&mut self, action: Segment) {
        if action == Segment::Resume && self.recorder.snapshot().full {
            self.limit_notice();
        } else if self.input.segment(action) {
            if action == Segment::Retake {
                self.input.interim(String::new());
                self.recorder.discard();
            }
            self.update();
            if action == Segment::Pause && !self.input.native() {
                self.notice("录音已暂停", "Recording paused");
            }
        }
    }

    fn activate(&mut self, enter: bool) {
        if let Some(pending) = &mut self.insertion {
            pending.defer();
            return;
        }
        if self.picker.line.is_some()
            || self.input.command().is_some()
            || (self.panel.active() && self.panel.expires.is_none())
        {
            self.choose();
            return;
        }
        self.submit_draft(enter);
    }

    fn submit_draft(&mut self, enter: bool) {
        // An early click while the driver is negotiating a format must
        // not consume the parked attachments or start an empty task.
        if self.input.recording() != audio::State::Off {
            let snapshot = self.recorder.snapshot();
            if snapshot.failed || !snapshot.ready {
                self.notice("尚未收到录音，请稍候或重录", "No audio yet. Wait or retry");
                return;
            }
        }
        let Some(action) = self.input.intent(enter) else {
            return;
        };
        match action {
            Action::Voice => {
                self.request = Some(if self.input.native() {
                    Command::EditorSegment(Segment::Begin)
                } else {
                    Command::Voice(true)
                })
            }
            Action::Disabled => {}
            Action::Transcribe => self.finish_dictation(),
            Action::Stop => self.request = Some(Command::Stop),
            _ if self.input.unsupported_audio() => self.notice(
                "当前模型不支持音频附件",
                "This model cannot receive audio attachments",
            ),
            _ => self.request = Some(Command::Submit(action)),
        }
    }

    fn popup_event(&mut self, id: WindowId, event: WindowEvent) -> Result<()> {
        if self
            .showcase
            .as_ref()
            .is_some_and(|card| card.window.id() == id)
        {
            return self.show_event(event);
        }
        if !self.panel.mapped().is_some_and(|p| p.window.id() == id) {
            if matches!(event, WindowEvent::RedrawRequested) {
                if let Some(popup) = self.panel.popup.as_mut().filter(|p| p.window.id() == id) {
                    // An expose can fall between the edit and the editor
                    // paint. Invalidate the old presentation even if the
                    // next filter ends up with exactly the same labels.
                    // Never draw the new actions with the previous mask.
                    popup.submitted = false;
                } else {
                    self.tooltip.redraw(id);
                }
            }
            return Ok(());
        }
        match event {
            WindowEvent::RedrawRequested => self.panel.redraw(&mut self.line)?,
            event => {
                if self.panel.pointer(event, self.frame.scale) {
                    self.click_choice();
                    self.focus();
                }
            }
        }
        Ok(())
    }

    fn handle(
        &mut self,
        mut event: WindowEvent,
        events: &ActiveEventLoop,
        clipboard: &clipboard::Clipboard,
    ) -> Result<()> {
        // Some window managers deliver a key to the original owner while
        // the popup is taking focus. An answer must never edit the task.
        if self.showcase.is_some()
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Ime(_)
                    | WindowEvent::ModifiersChanged(_)
            )
        {
            return self.show_event(event);
        }
        if wayland() && self.panel.inline_event(&mut event, self.editor_size()) {
            self.window.set_cursor(CursorIcon::Pointer);
            self.hover = false;
            self.pointing = false;
            if self.panel.pointer(event, self.frame.scale) {
                self.click_choice();
            }
            return Ok(());
        }
        match event {
            WindowEvent::CloseRequested => self.request = Some(Command::Hide),
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if self.panel.move_origin.is_some() && key.state.is_pressed() => {
                if let Key::Named(n) = key.logical_key {
                    self.move_editor(events, n, key.repeat);
                }
            }
            WindowEvent::Ime(_) if self.panel.move_origin.is_some() => {}
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                if let Some(monitor) = self.window.current_monitor() {
                    // Always derive the new size from logical coordinates.
                    // Native drag loops can deliver a size that was already
                    // rescaled once. Applying the DPI ratio again drifts.
                    let full = Placement::on(&monitor, scale_factor);
                    let placement = full.for_mode(self.compact);
                    let size = placement.size;
                    inner_size_writer.request_inner_size(size)?;
                    if self.frame.scale != placement.scale || self.window.inner_size() != size {
                        self.resize(size, placement.scale)?;
                        self.window.request_redraw();
                    }
                }
            }
            WindowEvent::Resized(_) => self.ime_location(),
            WindowEvent::Occluded(value) => {
                self.occluded = value;
                #[cfg(windows)]
                if value {
                    self.spare_panel = None;
                    self.lens.suspend();
                }
            }
            WindowEvent::RedrawRequested if !self.occluded => {
                self.draw(events)?;
                if !self.panel.active()
                    && self.showcase.is_none()
                    && let Err(error) = self.show_details(events)
                {
                    eprintln!("Cannot open attachment details: {error}");
                    self.tooltip.aim(None);
                }
            }
            WindowEvent::Moved(position) => {
                self.lens.moved(position);
                self.window.request_redraw();
                self.showcase = None;
                self.tooltip.aim(None);
                self.panel.popup = None;
                self.spare_panel = None;
            }
            // Enter and leave affect only visual feedback. A drop can
            // deliver a batch of paths, so shape the final line once
            // at the next paint instead of once for every file.
            // A file is not a command argument. Inserting it into a
            // slash command would make Enter send private command text.
            WindowEvent::HoveredFile(_) | WindowEvent::DroppedFile(_)
                if self.input.editing_command() || self.picker.line.is_some() =>
            {
                self.input.hovering_files = false;
            }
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
                self.end_picker();
                if self.input.attach(path) {
                    self.dropped = Some(Instant::now());
                }
                self.files_changed = true;
                self.window.request_redraw();
            }
            // The picker consumes shortcuts locally. In particular, Ctrl+S
            // is a candidate, while bare S applies only for this session.
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if self.panel.settings && key.state.is_pressed() => {
                let plain = self.modifiers.is_empty();
                let logical = key.key_without_modifiers();
                match logical.as_ref() {
                    // Holding an arrow can traverse a long device catalog.
                    // A held key must never confirm or record a shortcut.
                    Key::Named(n @ (NamedKey::ArrowDown | NamedKey::ArrowUp)) => {
                        self.panel.step(n == NamedKey::ArrowDown);
                    }
                    _ if key.repeat => {}
                    Key::Named(NamedKey::Escape | NamedKey::ArrowLeft)
                        if plain && self.panel.is_submenu() =>
                    {
                        self.request = Some(self.panel.back());
                    }
                    Key::Named(NamedKey::Escape) => {
                        self.panel = Panel::default();
                        self.update();
                    }
                    Key::Named(NamedKey::Enter) if plain => self.choose(),
                    // Like the tray, Right only enters a child page. It
                    // must never toggle a setting or accept a candidate.
                    Key::Named(NamedKey::ArrowRight) if plain => {
                        if matches!(
                            self.panel.accept(),
                            Some(
                                Command::Shortcuts
                                    | Command::Capture(..)
                                    | Command::Microphones
                                    | Command::UserVoice
                                    | Command::Providers
                                    | Command::Annotations(
                                        annotations::Action::Open(_)
                                            | annotations::Action::Layer(..)
                                            | annotations::Action::Mark(..)
                                    )
                            )
                        ) {
                            self.choose();
                        }
                    }
                    Key::Named(NamedKey::Tab) if plain => {
                        self.request = self.panel.switch_scope();
                    }
                    Key::Character("s" | "S")
                        if plain && matches!(self.panel.accept(), Some(Command::Apply(..))) =>
                    {
                        self.choose();
                        if let Some(Command::Apply(_, save)) = &mut self.request {
                            *save = false;
                        }
                    }
                    _ => {
                        if let Some(kind) = self.panel.capture
                            && let Some(k) = settings::capture(&logical, self.modifiers)
                        {
                            self.request = Some(Command::Capture(kind, Some(k)));
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) if self.panel.settings => {}
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(false) => {
                self.tooltip.aim(None);
                self.spare_panel = None;
                self.dragging = false;
                self.pressed = None;
                self.modifiers = ModifiersState::empty();
                self.window.request_redraw();
            }
            // Disabling the IME does not retract events already queued
            // for the old editor. The voice strip has its own byte offsets.
            WindowEvent::Ime(event) if self.picker.line.is_some() => {
                if self.picker.line.as_mut().unwrap().ime(event) {
                    self.update_edit();
                }
            }
            WindowEvent::Ime(event) if !self.input.native() => {
                if self.input.ime(event) {
                    self.update();
                }
            }
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed()
                && self.input.pending.is_empty()
                && self
                    .picker
                    .line
                    .as_ref()
                    .is_none_or(|l| l.pending.is_empty()) =>
            {
                match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Tab)
                        if !self.panel.active() && !self.input.files.is_empty() =>
                    {
                        if self.input.cycle_file(!self.modifiers.shift_key()) {
                            self.update();
                            self.tooltip.aim(self.input.selected_file());
                        }
                        return Ok(());
                    }
                    Key::Named(NamedKey::Escape) => {
                        if key.repeat {
                            return Ok(());
                        }
                        if self.panel.standalone() {
                            // A tray list may sit over an unfinished @ or
                            // slash query. Esc returns to that exact edit.
                            self.dismiss_panel();
                            self.update();
                        } else if self.picker.line.is_some() {
                            self.end_picker();
                            self.update();
                        } else if self.panel.expires.is_some() && self.input.cancel_voice() {
                            // An informational toast never takes precedence
                            // over an explicit request to stop recording.
                            self.panel = Panel::default();
                            self.update();
                        } else if self.panel.active() {
                            if self.panel.source.is_some() {
                                self.input.set_command("");
                            }
                            self.dismiss_panel();
                            self.update();
                        } else if self.input.cancel_voice() {
                            self.update();
                        } else {
                            self.request = Some(Command::Hide);
                        }
                        return Ok(());
                    }
                    Key::Named(direction @ (NamedKey::ArrowDown | NamedKey::ArrowUp))
                        if self.panel.active() && self.panel.expires.is_none() =>
                    {
                        self.panel.step(direction == NamedKey::ArrowDown);
                        return Ok(());
                    }
                    Key::Named(NamedKey::Tab) if self.panel.active() => {
                        if self.picker.files() && !self.panel.standalone() {
                            self.choose();
                        } else if let Some(text) = self.panel.completion() {
                            self.set_query(&text);
                        }
                        return Ok(());
                    }
                    Key::Named(NamedKey::Enter) => {
                        if !key.repeat {
                            self.activate(true);
                        }
                        return Ok(());
                    }
                    Key::Character("s" | "S")
                        if self.modifiers.is_empty() && self.panel.temporary_choice() =>
                    {
                        if !key.repeat {
                            self.choose();
                            if let Some(Command::Apply(_, save)) = &mut self.request {
                                *save = false;
                            }
                        }
                        return Ok(());
                    }
                    Key::Character("c" | "C" | "x" | "X")
                        if crate::edit_modifier(self.modifiers) =>
                    {
                        let line = self.picker.line.as_mut().unwrap_or(&mut self.input);
                        if !key.repeat
                            && line.copy_selection(
                                clipboard,
                                &self.window,
                                matches!(key.logical_key.as_ref(), Key::Character("x" | "X")),
                            )
                        {
                            self.update_edit();
                        }
                        return Ok(());
                    }
                    _ if self.picker.line.is_some() => {
                        let line = self.picker.line.as_mut().unwrap();
                        if line.edit_key(&key, self.modifiers) {
                            self.update_edit();
                        }
                        return Ok(());
                    }
                    Key::Character("/")
                        if !key.repeat
                            && (!self.input.inline_commands()
                                || crate::edit_modifier(self.modifiers)) =>
                    {
                        self.start_picker("/");
                        return Ok(());
                    }
                    _ if !key.repeat
                        && (key.text.as_deref() == Some("@")
                            || key.logical_key == Key::Character("@".into()))
                        && self.input.can_pick_file() =>
                    {
                        self.start_picker("@");
                        return Ok(());
                    }
                    Key::Named(direction @ (NamedKey::ArrowDown | NamedKey::ArrowUp))
                        if !self.input.native() =>
                    {
                        let older = direction == NamedKey::ArrowUp;
                        if self.recall.step(&mut self.input, older) {
                            self.update();
                        } else if self.input.empty() {
                            self.request = Some(Command::History(false));
                        }
                        return Ok(());
                    }
                    // With no text, selection or file to move, Left can
                    // reach the most recent model output in one gesture.
                    Key::Named(NamedKey::ArrowLeft)
                        if self.modifiers.is_empty()
                            && !self.panel.active()
                            && self.input.empty()
                            && self.input.device_state() == audio::State::Off =>
                    {
                        if !key.repeat {
                            self.request = Some(Command::Messages(messages::View::LATEST));
                        }
                        return Ok(());
                    }
                    Key::Named(n @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
                        if self.input.native() || self.modifiers.alt_key() =>
                    {
                        if self
                            .input
                            .file_arrow(n == NamedKey::ArrowRight, self.modifiers.alt_key())
                        {
                            self.update();
                            self.tooltip.aim(self.input.selected_file());
                        }
                        return Ok(());
                    }
                    // Menus still get navigation keys above. No editor
                    // shortcut may change parked text, even under a notice.
                    Key::Named(NamedKey::Backspace | NamedKey::Delete)
                        if self.input.native() && !key.repeat && !self.panel.active() =>
                    {
                        self.input.delete_voice_file();
                    }
                    _ if self.input.native() => return Ok(()),
                    _ if self.input.edit_key(&key, self.modifiers) => {}
                    _ => return Ok(()),
                }
                self.update();
            }
            // The editor owns keyboard focus even with a picker above it.
            // Accept wheel gestures from either window, including systems
            // that route them to the focused window instead of the popup.
            event @ WindowEvent::MouseWheel { .. } if self.panel.active() => {
                self.panel.pointer(event, self.frame.scale);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = [position.x as f32, position.y as f32];
                let target = self.target();
                self.pointing = target != Target::Outside;
                let hover = target == Target::Button
                    && (self.preparing.is_some() || self.input.action() != Action::Disabled);
                let card = match target {
                    Target::Card(id) | Target::Remove(id) => Some(id),
                    Target::Text if !self.dragging => {
                        let x = (self.mouse[0]
                            - (placement::TEXT_INSET * self.frame.scale).round())
                            / self.frame.scale;
                        let y = (self.mouse[1]
                            - placement::center_y(self.editor_size().height, self.frame.scale))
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
                    self.ink_dirty |= self.line.layout(&self.input, &mut self.frame);
                    self.thumbnails.sync(&mut self.frame.cards);
                }
                self.tooltip.aim(card.filter(|_| {
                    !self.input.hovering_files
                        && (target == Target::Text
                            || (self.input.native() && matches!(target, Target::Card(_))))
                }));
                self.window.set_cursor(
                    if hover
                        || matches!(
                            target,
                            Target::Remove(_)
                                | Target::Card(_)
                                | Target::Speech
                                | Target::Segment(_)
                        )
                    {
                        CursorIcon::Pointer
                    } else if target == Target::Handle && !self.dragging {
                        CursorIcon::Grab
                    } else if self.input.native()
                        || matches!(target, Target::Button | Target::Outside)
                    {
                        CursorIcon::Default
                    } else {
                        CursorIcon::Text
                    },
                );
                if self.dragging {
                    self.place(true);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointing = false;
                self.hover = false;
                self.frame.hovered = None;
                self.tooltip.aim(None);
            }
            // Native voice hides the text editor. Keep device choice
            // reachable without switching to text and losing the take.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if self.pointing
                && !self.panel.settings
                && match self.target() {
                    Target::Speech | Target::Segment(_) => true,
                    Target::Text if self.input.voice_ui() == input::VoiceUi::Dictating => {
                        placement::on_meter(
                            self.mouse,
                            self.editor_size().height,
                            self.frame.scale,
                            self.frame.rise,
                            self.frame.wave,
                        )
                    }
                    Target::Button => self.input.action() == Action::Voice,
                    _ => false,
                } =>
            {
                self.pressed = None;
                self.request = Some(Command::Microphones);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                // Pointer capture can end with a release after CursorLeft
                // and no newer coordinates. Never submit at a stale point.
                let target = if self.pointing {
                    self.target()
                } else {
                    Target::Outside
                };
                if state == ElementState::Pressed {
                    if target == Target::Outside {
                        return Ok(());
                    }
                    // Only a row, Enter or S may apply a setting. A click
                    // back on the editor dismisses the picker, even over
                    // the primary voice button, without starting capture.
                    if self.panel.settings {
                        self.pressed = None;
                        self.panel = Panel::default();
                        self.window.request_redraw();
                        return Ok(());
                    }
                    if self.showcase.take().is_some() {
                        self.focus();
                        self.ime_location();
                    }
                    self.tooltip.aim(None);
                    if target == Target::Handle {
                        self.window.drag_window()?;
                        return Ok(());
                    }
                    if self.input.overflow && target == Target::Text {
                        self.input.overflow = false;
                        self.update();
                        return Ok(());
                    }
                    self.dragging = target == Target::Text && !self.input.native();
                    self.pressed = (!self.dragging).then(|| (target, self.input.action()));
                    if self.dragging {
                        self.place(self.modifiers.shift_key());
                    }
                } else {
                    self.dragging = false;
                    // A press begun on Send must not become a Stop if the
                    // draft was submitted by keyboard before release.
                    let pressed = self.pressed.take();
                    if let (Some((Target::Card(from), _)), Target::Card(to)) = (pressed, target)
                        && self.input.reorder(from, to)
                    {
                        self.update();
                        return Ok(());
                    }
                    if pressed == Some((target, self.input.action())) {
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
                            Target::Speech
                                if !self.panel.active() || self.panel.expires.is_some() =>
                            {
                                self.request = Some(Command::Voice(
                                    !self.input.native()
                                        && self.input.recording() == audio::State::Off,
                                ));
                            }
                            Target::Segment(action)
                                if !self.panel.active() || self.panel.expires.is_some() =>
                            {
                                self.request = Some(Command::EditorSegment(action));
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

#[derive(Debug)]
enum SettingsError {
    Register(anyhow::Error),
    PersistentUnavailable,
    Annotations(anyhow::Error),
    Save(anyhow::Error),
}

/// A shortcut respects the last editor mode. A keyword is an explicit
/// request for speech input, even if the last request was typed.
enum Activation {
    Focus,
    Shortcut,
    Keyword(Option<audio::WakeTake>),
}

impl Activation {
    fn begin(&self, input: &mut Input) -> bool {
        match self {
            Self::Focus => false,
            Self::Shortcut => input.segment(Segment::Begin),
            Self::Keyword(_) => input.begin_speech(),
        }
    }

    fn take(self) -> Option<audio::WakeTake> {
        match self {
            Self::Keyword(take) => take,
            _ => None,
        }
    }
}

#[derive(Default)]
struct App {
    preview: Option<Preview>,
    tray_admission: Option<u64>,
    activation: render::activation::ActivationLight,
    user_voice: Option<user_voice::Editor>,
    providers: Option<providers::Editor>,
    providers_only: bool,
    #[cfg(target_os = "linux")]
    unmapping: Option<Arc<Window>>,
    parked: Input,
    // Only the edit and selection survive a hide. Recreate suggestions
    // against the latest task and catalog instead of reviving old actions.
    parked_line: Option<Input>,
    drafts: drafts::Drafts,
    resources: Option<Resources>,
    controls: Controls,
    // A reload can change the pin, microphone destination and access
    // policies together. Defer the whole transaction until no owner
    // depends on those settings. Repeated /reload requests coalesce.
    reload_later: Option<settings::PendingReload>,
    tray: Option<Tray>,
    menu: Option<tray::TrayMenu>,
    error: Option<anyhow::Error>,
    started: bool,
    background: bool,
    listener: Option<voice::Listener>,
    voice_failed: bool,
    engine: runtime::Engine,
    outbox: runtime::Outbox,
    context: context::State,
    clipboard: clipboard::Clipboard,
    pasting: Option<(WindowId, clipboard::PasteInto)>,
    // A question keeps its reply channel even while an earlier notice
    // occupies the screen. History never takes ownership of that channel.
    delivery: Option<delivery::Window>,
    // Focus can move to another application while both takes are paused.
    // Keep Resume and Retake on the microphone the user just controlled.
    editor_was_recording: bool,
    shows: delivery::Stack,
    loading_messages: bool,
    shortcuts: wake::Shortcuts,
    selecting: Option<selection::Read>,
    snip: Option<snip::Selection>,
    encoding_snip: bool,
    inputs: Option<std::thread::JoinHandle<Result<audio::Inputs>>>,
    session_scan: Option<uuid::Uuid>,
    // Keep only the latest human-readable failure for this conversation.
    // Background work cannot take focus away from another application.
    pending_problem: Option<String>,
}

impl App {
    fn input(&self) -> &Input {
        self.preview.as_ref().map_or(&self.parked, |v| &v.input)
    }

    fn query_line(&self) -> Option<&Input> {
        self.preview
            .as_ref()
            .map_or(self.parked_line.as_ref(), |v| v.picker.line.as_ref())
    }

    fn input_mut(&mut self) -> &mut Input {
        self.preview
            .as_mut()
            .map_or(&mut self.parked, |v| &mut v.input)
    }

    fn set_auto_record(&mut self, enabled: bool) {
        self.controls.app.auto_record_next_turn = enabled;
        // Enabling never starts the device by itself. Disabling takes
        // effect immediately, including while a reply is still pending.
        if !enabled {
            self.engine.suppress_next_take();
        }
        if !enabled
            && self.input_mut().disarm_next_take()
            && let Some(view) = &mut self.preview
        {
            view.update();
        }
    }

    fn activity_summary(&self) -> Option<String> {
        let run = self.engine.run.as_ref()?;
        if run.stopping || self.pending_question() {
            return None;
        }
        let summary = run.control.activity().summary;
        (!summary.is_empty()).then_some(summary)
    }

    fn tray_menu(&self) -> controls::Menu {
        let mut menu = self
            .controls
            .menu(self.input().task, self.preview.is_some());
        // A pending question is still a running task. It shares the same
        // stop command and already has one designated answer destination.
        if self.pending_question() {
            menu.waiting = true;
            menu.title = format!(
                "CyberHand    {}    {}",
                self.controls.tr("等待回答", "Awaiting reply"),
                controls::clean(&self.controls.selected)
            );
            menu.items[0].label = self.controls.tr("回答问题", "Answer question").into();
        } else if self.engine.sharing_desktop() {
            menu.title.push_str(
                self.controls
                    .tr("    共享主屏", "    Sharing primary screen"),
            );
        }
        if let Some(summary) = self.activity_summary() {
            menu.title.push_str("    ");
            menu.title.push_str(&summary);
        }
        if let Some(request) = self.engine.admission_target() {
            menu.title = format!(
                "CyberHand    {}",
                self.controls.tr("正在准备输入", "Preparing input")
            );
            menu.items.insert(
                1,
                Item::new(
                    self.controls
                        .tr("取消准备，保留草稿", "Cancel and keep draft"),
                    Command::CancelInput(request),
                ),
            );
        } else {
            menu.items.splice(1..1, self.recovery_choices());
        }
        let pages = self.show_pages();
        if pages.count > 0 {
            let label = self.controls.tr("未关闭的卡片", "Open cards");
            menu.items.insert(
                1,
                Item::new(format!("{label}    {}", pages.count), Command::Shows),
            );
        }
        if let Some(status) = self.voice_status() {
            // The detector can stay connected while a request is running.
            // Keep both states visible, including a pending question.
            menu.title.push_str("    ");
            menu.title.push_str(status);
        }
        if let Some(label) = self.pending_profile_label() {
            menu.title.push_str("    ");
            menu.title.push_str(&label);
        }
        menu
    }

    fn sync_tray(&mut self) {
        // The tray and an open status page describe the same request.
        // Neither should depend on the other surface being installed.
        self.refresh_report();
        self.tray_admission = self.engine.admission_target();
        let menu = self.tray_menu();
        if let Some(tray) = &mut self.tray {
            tray.update(&menu);
        }
        if let Some(popup) = &mut self.menu {
            popup.sync(menu, &self.controls);
        }
    }

    fn show(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.reveal(events, Activation::Focus)
    }

    fn reveal(&mut self, events: &ActiveEventLoop, activation: Activation) -> Result<()> {
        self.refresh_theme(events);
        self.cancel_spoken_turn();
        // A hotkey can arrive during attachment I/O. It may refocus
        // the editor, but cannot start a second take before admission.
        let activation = if self.engine.preparing {
            Activation::Focus
        } else {
            activation
        };
        let microphone = self.controls.app.microphone.as_deref();
        let keyword = matches!(activation, Activation::Keyword(_));
        let sharing = self.engine.sharing_desktop();
        if let Some(v) = &mut self.preview {
            if matches!(activation, Activation::Keyword(_)) {
                // No stale picker, click release or preview can compete
                // with the first spoken syllable for the visible surface.
                v.panel = Panel::default();
                // Suspend the menu, not a partially typed command. Its
                // choices will be rebuilt after activation below.
                v.showcase = None;
                v.pressed = None;
                v.dragging = false;
                v.window.set_ime_allowed(!v.input.native());
            }
            if let Some(card) = &v.showcase {
                return tooltip::Popup::focus(&card.window);
            }
            if (!v.panel.active() || v.panel.expires.is_some()) && activation.begin(&mut v.input) {
                if let Some(take) = activation.take() {
                    v.recorder = audio::Recorder::from_wake(take, microphone);
                    v.recorder.configure(&self.controls, sharing);
                }
                v.recorder.defer |= keyword;
                v.window.set_ime_allowed(!v.input.native());
                v.update();
            }
            if !v.window.has_focus()
                && let Some(previous) = focus::Previous::capture()
            {
                v.previous = Some(previous);
            }
            v.focus();
        } else {
            self.parked.set_voice(self.controls.voice());
            let started =
                (keyword || self.parked_line.is_none()) && activation.begin(&mut self.parked);
            let first_editor = self.resources.is_none();
            let mut v = Preview::prepare(
                events,
                std::mem::take(&mut self.parked),
                self.resources.take(),
                &self.controls,
                if started { activation.take() } else { None },
                started && keyword,
                sharing,
            )?;
            self.controls.chinese = v.line.chinese;
            if let Some(line) = self.parked_line.take() {
                v.picker.line = Some(line);
                v.window.set_ime_allowed(true);
                v.refresh_picker(&self.controls);
                v.window.request_redraw();
            } else if self.controls.wake_failed {
                v.panel = Panel::notice(self.controls.tr(
                    "快捷键不可用，请用 /shortcuts 更改",
                    "Shortcut unavailable. Change it in /shortcuts",
                ));
                v.refresh = false;
            } else if self.controls.failed {
                v.panel = Panel::notice(self.controls.tr(
                    "配置无效，请检查后用 /reload 重读",
                    "Configuration invalid. Fix it and /reload",
                ));
                v.refresh = false;
            } else if let Some(notice) = self.controls.selection_notice() {
                v.panel = Panel::notice(notice);
                v.refresh = false;
            } else if first_editor
                && !v.panel.active()
                && let Some(notice) = self.controls.service_notice()
            {
                v.panel = Panel::notice(notice);
                v.refresh = false;
            } else if self
                .outbox
                .count_for(self.controls.app.pinned_session.as_deref())
                != 0
                && !v.panel.active()
            {
                v.notice(
                    "有未发出的输入，用 /unsent 取回",
                    "Unsent input. Use /unsent to recover",
                );
            } else if first_editor && self.controls.selected.is_empty() && !v.panel.active() {
                v.panel = Panel::notice(self.controls.welcome());
                v.refresh = false;
            }
            self.preview = Some(v);
            // The native keyboard can deliver a chord immediately on
            // activation. Register the editor's context before exposing
            // the first frame, just as for an interactive result.
            self.sync_shortcuts();
            let v = self.preview.as_ref().unwrap();
            v.window.set_visible(true);
            v.focus();
            self.sync_tray();
        }
        Ok(())
    }

    fn queue_problem(&mut self, message: String) {
        self.pending_problem = Some(message);
        self.flush_problem();
    }

    // If a menu is open, deliver feedback when the user returns to the
    // draft. A hidden Harness has no focus to reclaim. Its tray and IPC
    // still expose the result immediately.
    fn flush_problem(&mut self) {
        // A rejected /live stays editable. Put the error on the same
        // confirmation surface so Enter remains an explicit sharing action.
        if self.pending_problem.is_some()
            && let Some(v) = &mut self.preview
            && v.showcase.is_none()
            && matches!(v.panel.selected_item().and_then(|row| row.command.as_ref()), Some(Command::Live(text)) if !text.is_empty())
            && let Some(message) = self.pending_problem.take()
        {
            v.query_problem(format!(
                "{}    {message}",
                self.controls.tr(
                    "Enter 重试并共享主屏",
                    "Enter to retry sharing the primary screen"
                )
            ));
            return;
        }
        if self.pending_problem.is_some()
            && let Some(v) = &mut self.preview
            && !v.choosing()
            && v.showcase.is_none()
            && let Some(message) = self.pending_problem.take()
        {
            v.panel = Panel::notice(message);
            v.refresh = false;
            v.window.request_redraw();
        }
    }

    fn panel(&mut self, events: &ActiveEventLoop, mut panel: Panel) -> Result<()> {
        // A tray catalog can own keyboard navigation during a duplex
        // call. Give it the same non-editing input filter as /settings.
        if self.engine.duplex().is_some() && panel.catalog.is_some() {
            panel.settings = true;
        }
        if self.preview.is_none() {
            self.show(events)?;
        }
        let v = self.preview.as_mut().unwrap();
        if panel.expires.is_some() && v.choosing() {
            self.queue_problem(panel.title);
            return Ok(());
        }
        v.tooltip.aim(None);
        if v.showcase.take().is_some() {
            v.focus();
        }
        v.window
            .set_ime_allowed(!panel.settings && !v.input.native());
        v.panel = panel;
        v.refresh = false;
        v.window.request_redraw();
        Ok(())
    }

    fn bind(tray: &mut Option<Tray>, keys: &[Chord]) -> Result<()> {
        if tray.is_none() && keys.is_empty() {
            return Ok(());
        }
        tray.as_mut().context("no desktop listener")?.bind(keys)
    }

    // A question borrows the global gestures until the user explicitly
    // starts a new take in the main editor. Re-evaluate the live state on
    // dispatch as well as registration: an input event can arrive before
    // the next native hotkey update. Merely focusing a window never gives
    // it permission to submit or overwrite another surface's recording.
    fn editor_owns_recording(&self) -> bool {
        match self.input().recording() {
            audio::State::Listening => true,
            audio::State::Paused => {
                self.editor_was_recording
                    && !self
                        .delivery
                        .as_ref()
                        .is_some_and(|q| q.recording() == audio::State::Listening)
            }
            audio::State::Off => false,
        }
    }

    fn remember_recorder(&mut self) {
        if self.input().recording() == audio::State::Listening {
            self.editor_was_recording = true;
        } else if self.input().recording() == audio::State::Off
            || self
                .delivery
                .as_ref()
                .is_some_and(|q| q.recording() == audio::State::Listening)
        {
            self.editor_was_recording = false;
        }
    }

    fn shortcut_scope(&self) -> Scope {
        let (state, voice) = if let Some(editor) = &self.user_voice {
            (editor.recording().0, false)
        } else if self.engine.duplex().is_some() {
            (audio::State::Off, false)
        } else if let Some(question) = self
            .delivery
            .as_ref()
            .filter(|v| v.waiting() && !self.editor_owns_recording())
        {
            (question.recording(), question.supports_voice())
        } else {
            (
                self.input().recording(),
                self.controls.voice() != input::Voice::Unavailable,
            )
        };
        // Dismiss acts on a visible card. Dismiss-all needs at least one
        // notice it can clear, even if a question is in front. Keep the
        // hide gesture bound while the stack is parked so it can be
        // recovered without taking focus away just to open the tray.
        let dismiss = self.show_visible();
        Scope {
            recording: state,
            voice,
            dismiss,
            dismiss_all: self.shows.has_notices() && !self.shows_hidden(),
            hide: self.controls.available
                && (dismiss
                    || self.shows_hidden()
                    || self
                        .providers
                        .as_ref()
                        .is_some_and(|editor| editor.visible())
                    || self.preview.is_some()
                    || self.menu.is_some()
                    || self.input().next_take_pending()),
        }
    }

    fn show_visible(&self) -> bool {
        self.result_window().is_some_and(|view| view.visible())
            || self
                .preview
                .as_ref()
                .is_some_and(|view| view.showcase.is_some())
    }

    // Resolve native conflicts before reporting the effective bindings.
    // A scope change is the only reason to re-register between edits.
    fn hold_recording_profile(&self, run: &runtime::Run) {
        // A paused take and a question are just as sensitive to an in-run
        // model change as a live microphone. Submitted clips have their
        // own guard in the agent, lasting through the first good response.
        let recording = self.input().device_state() != audio::State::Off
            || self
                .delivery
                .as_ref()
                .is_some_and(|q| q.recording() != audio::State::Off)
            || self
                .listener
                .as_ref()
                .is_some_and(voice::Listener::taking_input);
        run.control.hold_recording(recording);
    }

    fn sync_shortcuts(&mut self) {
        self.remember_recorder();
        if let Some(run) = &self.engine.run {
            self.hold_recording_profile(run);
        }
        let scope = self.shortcut_scope();
        self.shortcuts.sync(&self.controls.app, scope, |keys| {
            Self::bind(&mut self.tray, keys)
        });
    }

    // The general focus command can recover a question or a parked
    // stack. The editor shortcut has a narrower target so a user can type
    // guidance while leaving those cards hidden. Neither action should
    // dismiss a question or submit a recording.
    fn focus_surface(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if let Some(editor) = &self.user_voice {
            return editor.focus();
        }
        self.reveal_spoken_question(events)?;
        if let Some(window) = &mut self.delivery
            && (!window.visible()
                || window.waiting()
                || self.preview.is_none()
                || !window.focused())
        {
            return self.focus_delivery(events);
        }
        if self.delivery.is_none() && self.shows.has_notices() {
            return self.restore_shows(events);
        }
        if let Some(view) = &self.preview {
            if let Some(card) = &view.showcase {
                return tooltip::Popup::focus(&card.window);
            }
            view.focus();
            return Ok(());
        }
        self.show(events)
    }

    fn send_input(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if self.engine.preparing || self.engine.dictation.is_some() {
            return Ok(());
        }
        if let Some(v) = &mut self.preview {
            if let Some(pending) = &mut v.insertion {
                pending.defer();
                return Ok(());
            }
            if v.input.command().is_some()
                || (v.picker.line.is_some() && v.input.recording() == audio::State::Off)
            {
                return Ok(());
            }
            // A voice send can coexist with a partially typed local
            // command. Leave the command for the next explicit Enter.
            // Enter semantics avoid starting an empty turn or stopping a
            // running one when a second global hotkey arrives late.
            v.submit_draft(true);
            if let Some(command) = v.request.take() {
                return self.execute(events, command);
            }
        }
        Ok(())
    }

    fn shortcut(&mut self, events: &ActiveEventLoop, shortcut: Shortcut) -> Result<()> {
        self.menu = None;
        match shortcut {
            Shortcut::ForceStop => {
                self.emergency_stop();
                return Ok(());
            }
            // This shortcut always addresses the editor. A question has
            // its own activation gesture and must not consume editor input.
            Shortcut::Focus => {
                if let Some(v) = &mut self.preview {
                    v.showcase = None;
                    // Refresh the source for /quote and /selected even
                    // if the existing editor only needs to regain focus.
                    // Do not cancel an ongoing voice take on focus alone.
                    if !v.window.has_focus()
                        && let Some(previous) = focus::Previous::capture()
                    {
                        v.previous = Some(previous);
                    }
                    v.focus();
                    return Ok(());
                }
                return self.show(events);
            }
            Shortcut::Dismiss => return self.dismiss(events),
            Shortcut::DismissAll => return self.dismiss_all(events),
            Shortcut::Snip => return self.begin_snip(events),
            // One configurable attachment gesture follows keyboard focus.
            // A background card must never steal a file-manager selection.
            Shortcut::Attach if self.attach_focused_message(events) => return Ok(()),
            Shortcut::Attach | Shortcut::Quote => {
                if let Err(error) = self.select_previous(shortcut == Shortcut::Quote) {
                    eprintln!("Cannot start file selection: {error}");
                }
                return Ok(());
            }
            _ if self.engine.preparing || self.engine.dictation.is_some() => return Ok(()),
            _ => {}
        }
        self.remember_recorder();
        if !self.editor_owns_recording() {
            self.reveal_spoken_question(events)?;
            if self.delivery.as_ref().is_some_and(|v| v.waiting()) {
                return self.answer_shortcut(events, shortcut);
            }
        }
        if shortcut == Shortcut::Wake {
            if self.preview.as_ref().is_some_and(|view| {
                view.insertion.is_some()
                    || view.input.recording() != audio::State::Off
                    || (!view.input.native()
                        && !view.input.empty()
                        && view.input.command().is_none()
                        && view.picker.line.is_none()
                        && (!view.panel.active() || view.panel.expires.is_some()))
            }) {
                return self.send_input(events);
            }
            return self.wake_editor(events, true);
        }
        if self.preview.is_none() {
            if !matches!(shortcut, Shortcut::ToggleInput | Shortcut::VoiceOnce)
                && !(matches!(shortcut, Shortcut::Resume | Shortcut::Retake)
                    && self.input().recording() == audio::State::Paused)
            {
                return Ok(());
            }
            self.show(events)?;
        }
        if matches!(
            shortcut,
            Shortcut::Resume | Shortcut::Retake | Shortcut::VoiceOnce | Shortcut::ToggleInput
        ) && !self.editor_can_record()
        {
            return Ok(());
        }
        let v = self.preview.as_mut().unwrap();
        match shortcut {
            Shortcut::ToggleInput | Shortcut::VoiceOnce => {
                let changed = if shortcut == Shortcut::VoiceOnce {
                    v.input.voice_once()
                } else {
                    v.input.toggle_voice()
                };
                if changed {
                    v.update();
                }
            }
            Shortcut::Pause => v.segment(Segment::Pause),
            Shortcut::Resume => v.segment(Segment::Resume),
            Shortcut::Retake => v.segment(Segment::Retake),
            _ => {}
        }
        Ok(())
    }

    // A resident process with no mapped windows can miss ThemeChanged
    // while the machine switches appearance. Sample again at reveal,
    // never on an animation tick, and retain a known theme if unavailable.
    fn refresh_theme(&mut self, events: &ActiveEventLoop) {
        if let Some(theme) = events.system_theme() {
            self.update_theme(theme);
        }
    }

    fn update_theme(&mut self, theme: winit::window::Theme) {
        let dark = theme == winit::window::Theme::Dark;
        if self.controls.dark_theme != dark {
            self.controls.dark_theme = dark;
            self.sync_appearance();
        }
    }

    // Settings can arrive over IPC while a recorder, an unsaved provider
    // form or a parked question still owns state. Repaint those surfaces
    // in place. Recreating them would discard edits or disturb focus.
    fn sync_appearance(&mut self) {
        let style = self.controls.appearance();
        if let Some(view) = &mut self.preview {
            view.frame.appearance = style;
            view.window.request_redraw();
            if let Some(popup) = &mut view.panel.popup {
                popup.appearance(style);
            }
            if let Some(popup) = &mut view.tooltip.visible {
                popup.appearance(style);
            }
            if let Some(show) = &mut view.showcase {
                show.appearance(style);
            }
        }
        if let Some(menu) = &mut self.menu {
            menu.appearance(style);
        }
        if let Some(editor) = &mut self.providers {
            editor.appearance(style);
        }
        if let Some(editor) = &mut self.user_voice {
            editor.appearance(style);
        }
        self.style_deliveries(style);
    }

    fn reload(&mut self) -> Result<()> {
        self.clear_listener();
        self.voice_failed = false;
        self.shortcuts = wake::Shortcuts::default();
        let result = if wayland() {
            // A compositor owns global shortcuts. Leave saved bindings
            // intact and keep every recording scope off the X11 listener.
            let result = self.controls.reload(|_| Ok(()));
            for kind in Shortcut::ALL {
                self.controls.app.set_shortcut(kind, None);
            }
            self.controls.app.glass_cursor = false;
            result
        } else {
            self.controls
                .reload(|keys| Self::bind(&mut self.tray, keys))
        };
        self.sync_appearance();
        annotations::material(
            &self.engine.annotations,
            self.controls.app.glass_annotations,
        )?;
        result
    }

    fn apply(&mut self, setting: Setting, save: bool) -> Result<(), SettingsError> {
        if let Setting::Persistent(id, _) = &setting
            && (id != &self.controls.selected || !self.controls.supports_persistent())
        {
            return Err(SettingsError::PersistentUnavailable);
        }
        // Withdrawing microphone consent takes effect before any disk I/O.
        // A failed write must never keep the current listener running.
        // Also record the local opt-out before attempting the write. A
        // successful save below removes it, but an older queued reload
        // must not undo it on error and restart capture in the background.
        if matches!(
            setting,
            Setting::VoiceWake(false) | Setting::AutoRecordNextTurn(false)
        ) && let Some(pending) = &mut self.reload_later
        {
            pending.remember(&setting, false);
        }
        match setting {
            Setting::VoiceWake(false) => self.set_voice_wake(false),
            Setting::AutoRecordNextTurn(false) => self.set_auto_record(false),
            _ => {}
        }
        let app = &self.controls.app;
        let mut requested = None;
        if let Setting::Shortcut(kind, next) = &setting {
            if wayland() {
                return Err(SettingsError::Register(anyhow::anyhow!(
                    "Wayland compositor owns global shortcuts"
                )));
            }
            let previous = app.bindings().map_err(SettingsError::Register)?;
            let mut candidate = app.clone();
            candidate.set_shortcut(*kind, next.clone());
            candidate.validate().map_err(SettingsError::Register)?;
            let keys = candidate.bindings().map_err(SettingsError::Register)?;
            // Probe the new chord even when its action is dormant. Keep
            // the old wake key reserved until persistence succeeds.
            let mut probe = previous.clone();
            if let Some(next) = next {
                probe.extend_from_slice(&next.keys);
            }
            Self::bind(&mut self.tray, &probe).map_err(SettingsError::Register)?;
            self.shortcuts = wake::Shortcuts::default();
            requested = Some((previous, keys));
        }
        // Retint existing layers as well as future ones. The old setting
        // remains authoritative if a busy renderer or a disk write fails.
        if let Setting::GlassAnnotations(enabled) = setting {
            annotations::material(&self.engine.annotations, enabled)
                .map_err(SettingsError::Annotations)?;
        }
        if save
            && let Err(error) = cyberhand_config::home()
                .and_then(|home| setting.save_with_voice(&home, app.voice_wake.as_ref()))
        {
            if let Some((previous, _)) = requested.as_ref() {
                Self::bind(&mut self.tray, previous).map_err(SettingsError::Register)?;
            }
            if matches!(setting, Setting::GlassAnnotations(_)) {
                annotations::material(&self.engine.annotations, app.glass_annotations)
                    .map_err(SettingsError::Annotations)?;
            }
            return Err(SettingsError::Save(error));
        }
        if let Some((_, keys)) = requested {
            Self::bind(&mut self.tray, &keys).map_err(SettingsError::Register)?;
            self.controls.wake_failed = false;
        }
        if let Some(pending) = &mut self.reload_later {
            pending.remember(&setting, save);
        }
        match setting {
            Setting::Model(_) | Setting::Effort(..) | Setting::Speed(..) => {
                unreachable!("catalog selection")
            }
            Setting::Session { id, .. } => self.controls.app.pinned_session = Some(id),
            Setting::Glass(enabled) => self.controls.app.glass_cursor = enabled,
            Setting::GlassAnnotations(enabled) => self.controls.app.glass_annotations = enabled,
            Setting::TrafficLights(enabled) => {
                self.controls.app.traffic_lights = enabled;
                self.sync_appearance();
            }
            Setting::UniformText(enabled) => {
                self.controls.app.uniform_text = enabled;
                self.sync_appearance();
            }
            Setting::FrostedGlass(enabled) => {
                self.controls.app.frosted_glass = enabled;
                self.sync_appearance();
            }
            Setting::SmoothPointer(enabled) => self.controls.app.smooth_pointer = enabled,
            Setting::Ultrahand(enabled) => self.controls.app.ultrahand = Some(enabled),
            Setting::Persistent(_, enabled) => self.controls.app.persistent = Some(enabled),
            Setting::KeepOpenAfterSend(enabled) => self.controls.app.keep_open_after_send = enabled,
            Setting::AutoRecordNextTurn(true) => self.set_auto_record(true),
            Setting::VoiceWake(true) => self.set_voice_wake(true),
            Setting::VoiceWake(false) | Setting::AutoRecordNextTurn(false) => {}
            Setting::Shortcut(kind, wake) => self.controls.app.set_shortcut(kind, wake),
            Setting::Microphone(device) => {
                // Change the active interval only after a requested save
                // succeeds. A write error leaves the current mic live.
                self.controls.app.microphone = device;
                // A device change cuts off a pending wake decision. Move
                // its existing samples to manual control before detaching.
                if let Some(v) = &mut self.preview
                    && v.recorder.automatic()
                {
                    v.input.pause_recording();
                    v.refresh_state();
                }
                if let Some(v) = &mut self.delivery
                    && v.automatic()
                {
                    v.pause_reply();
                }
                self.clear_listener();
                self.voice_failed = false;
                if let Some(v) = &mut self.preview {
                    v.recorder.select(self.controls.app.microphone.as_deref());
                    v.refresh_state();
                }
                if let Some(v) = &mut self.delivery {
                    v.select_microphone(self.controls.app.microphone.as_deref());
                }
            }
        }
        Ok(())
    }

    // Moving focus to the editor is allowed while a question is open.
    // Starting a second recorder would send the same speech to two tools.
    // An explicit text switch or Pause always remains available.
    fn editor_can_record(&mut self) -> bool {
        let answering = self.delivery.as_ref().is_some_and(|view| {
            view.recording() == audio::State::Listening || view.transcription.is_some()
        });
        if answering || self.engine.dictation.is_some() {
            if let Some(v) = &mut self.preview {
                if answering {
                    v.notice(
                        "请先暂停或提交语音回答",
                        "Pause or send the spoken reply first",
                    );
                } else {
                    v.notice("正在转写…", "Transcribing…");
                }
            }
            return false;
        }
        true
    }

    // A parked recording may be the only draft. Quit confirmation must
    // see it even after the user has switched to an empty text editor.
    fn confirm_exit(&self) -> bool {
        self.input().task != Task::Idle
            || !self.input().empty()
            || self.profile_in_use()
            || self.outbox.unsent() != 0
            || self.drafts.len() != 0
            || self.insertion_pending()
            || self.encoding_snip
            || self.pasting.is_some()
            || self.query_line().is_some()
    }

    fn execute(&mut self, events: &ActiveEventLoop, cmd: Command) -> Result<()> {
        self.execute_from(events, cmd, false)
    }

    // Tray commands and IPC can coincide with a query in either editor.
    // Only the gesture that accepted that query may clear or annotate it.
    fn execute_from(
        &mut self,
        events: &ActiveEventLoop,
        cmd: Command,
        editing: bool,
    ) -> Result<()> {
        use Command::*;
        if matches!(cmd, Quit | Hide)
            && (cmd == Quit || !self.controls.available)
            && let Some(editor) = self.providers.as_mut().filter(|e| e.dirty())
        {
            // Never let a tray action silently discard a partially typed
            // credential. Resolve this window before quitting the resident.
            return editor.confirm_close();
        }
        // The modal recorder owns the microphone. In particular, a second
        // wake gesture cannot turn its sample or the parked draft into a
        // task, even when the editor no longer has keyboard focus.
        if let Some(editor) = &mut self.user_voice {
            match cmd {
                Hide | Quit | ConfirmExit | Key(Shortcut::HideAll | Shortcut::ForceStop) => {
                    self.close_user_voice()
                }
                Key(key) => return editor.shortcut(key),
                _ => return editor.focus(),
            }
        }
        if self.snip.is_some() {
            match cmd {
                Key(Shortcut::ForceStop | Shortcut::HideAll) | Stop | Quit | ConfirmExit | Hide => {
                    self.end_snip(false, None)
                }
                _ => return Ok(()),
            }
        }
        self.menu = None;
        // Keep an explicit, visible way out of continuous capture. Tray
        // and global shortcut events must not open a second input path.
        if self.engine.duplex().is_some() {
            match cmd {
                Hide | Key(Shortcut::HideAll) => self.stop_request(),
                Show | Key(Shortcut::Wake) => return self.focus_surface(events),
                Stop
                | Shows
                | HideShows
                | Key(
                    Shortcut::ForceStop
                    | Shortcut::Focus
                    | Shortcut::Dismiss
                    | Shortcut::DismissAll,
                )
                | Quit
                | ConfirmExit
                | Models
                | Efforts
                | Speeds
                | Reload
                | Settings
                | Shortcuts
                | Capture(..)
                | SettingsBack
                | Microphones
                | Providers
                | Apply(_, _) => {}
                UserVoice => {
                    return self.panel(
                        events,
                        Panel::notice(self.controls.tr(
                            "请先结束通话再录制声音样本",
                            "End the call before recording a voice sample",
                        )),
                    );
                }
                _ => return Ok(()),
            }
        }
        // Tray commands bypass the editor's input filter. Mutating a
        // paused take or parking its editor here could discard a failed
        // upload or start a new recording under the old request.
        if self.engine.preparing
            && !matches!(
                cmd,
                Show | Hide
                    | Status
                    | Stop
                    | CancelInput(_)
                    | Key(Shortcut::ForceStop
                        | Shortcut::Focus
                        | Shortcut::HideAll
                        | Shortcut::Dismiss
                        | Shortcut::DismissAll)
                    | Shows
                    | HideShows
                    | ConfirmExit
                    | Reload
                    | Apply(
                        Setting::Model(_)
                            | Setting::Effort(..)
                            | Setting::Speed(..)
                            | Setting::VoiceWake(false)
                            | Setting::AutoRecordNextTurn(false),
                        _
                    )
            )
        {
            if let Some(v) = &mut self.preview {
                v.notice("正在准备输入，请稍候", "Preparing input, please wait");
            }
            return Ok(());
        }
        let task = self.input().task;
        let c = &self.controls;
        match cmd {
            Submit(action) => self.submit(events, Some(action))?,
            Compact(focus) => self.compact(events, focus)?,
            CancelCompaction(id) => self.cancel_compaction(id),
            Context => self.open_report(events, reports::Report::Context)?,
            Usage => self.open_report(events, reports::Report::Usage)?,
            Show => self.wake_editor(events, false)?,
            Send => self.send_input(events)?,
            Duplex(screen) => {
                if self.call(screen).is_err()
                    && let Some(v) = &mut self.preview
                {
                    v.notice(
                        "无法开始通话，请检查模型、音色和输入状态",
                        "Check model, voice and editor before calling",
                    );
                }
            }
            Live(text) => {
                if self
                    .submit_message(Some(text), vec![], false, None, true, &mut None)
                    .is_ok()
                {
                    // A spawned worker can still reject the pin or the
                    // session. Bind the local command to this exact run.
                    // IPC --live-screen does not own either editor line.
                    let query = self
                        .query_line()
                        .unwrap_or_else(|| self.input())
                        .command()
                        .map(str::to_owned);
                    self.engine.run.as_mut().expect("live request").live_query = query;
                } else if let Some(view) = &mut self.preview {
                    view.notice(
                        "无法开始桌面共享，请检查模型和任务状态",
                        "Cannot share screen. Check model and task state",
                    );
                }
            }
            Move => {
                if let Some(view) = &mut self.preview {
                    view.begin_move();
                }
            }
            Voice(enabled) => {
                if self.preview.is_none() {
                    self.show(events)?;
                }
                if enabled && !self.editor_can_record() {
                    return Ok(());
                }
                let v = self.preview.as_mut().unwrap();
                let voice = v.input.native() || v.input.recording() != audio::State::Off;
                if enabled != voice && v.input.toggle_voice() {
                    v.update();
                }
            }
            EditorVoiceOnce => {
                if self.editor_can_record()
                    && let Some(v) = &mut self.preview
                    && v.input.voice_once()
                {
                    v.update();
                }
            }
            EditorSegment(segment) => {
                self.remember_recorder();
                if (segment == Segment::Pause || self.editor_can_record())
                    && let Some(v) = &mut self.preview
                {
                    v.segment(segment);
                }
            }
            Attach => {
                if self.preview.is_none() {
                    self.show(events)?;
                }
                let v = self.preview.as_mut().unwrap();
                v.start_picker("@");
                v.refresh_picker(&self.controls);
            }
            Path(_, _) => {}
            History(menu) => self.recall(events, menu)?,
            Unsent => self.recover_unsent(events)?,
            Messages(target) => self.browse(events, target, false, None),
            Shows => self.restore_shows(events)?,
            HideShows => self.hide_shows()?,
            Recall(text) => {
                if let Some(view) = &mut self.preview {
                    if view.input.native() {
                        view.input.toggle_voice();
                    }
                    view.input.insert_literal(&text);
                    view.update();
                }
            }
            Hide | Key(Shortcut::HideAll) if c.available => {
                // The automatic hide in admitted() happens after preparation.
                // Only a user dismissal while waiting cancels a future take.
                if self.engine.preparing {
                    self.engine.suppress_next_take();
                }
                if matches!(cmd, Key(Shortcut::HideAll)) {
                    if let Some(editor) = &mut self.providers {
                        editor.hide();
                    }
                    self.cancel_spoken_turn();
                    self.hide_shows()?;
                    if let Some(view) = self.delivery.as_mut().filter(|v| v.reviewing()) {
                        view.hide()?;
                    }
                }
                // A manual dismissal also cancels a scheduled return
                // when the editor was already hidden after submission.
                self.input_mut().disarm_next_take();
                if self
                    .preview
                    .as_ref()
                    .is_some_and(|v| v.recorder.automatic())
                {
                    self.cancel_spoken_turn();
                }
                if !self
                    .delivery
                    .as_ref()
                    .is_some_and(|v| v.transcription.is_some())
                {
                    self.engine.dictation = None;
                }
                if let Some(mut v) = self.preview.take() {
                    // Keep the editor and undo history, never a GPU surface,
                    // in-flight composition or a stale hover target.
                    if let Some(previous) = v.previous.take() {
                        previous.restore(&v.window);
                    }
                    v.window.set_visible(false);
                    // X11 can deliver the release to the newly focused
                    // application. Keep only the native handle until winit
                    // consumes FocusOut and clears its key repeat state.
                    #[cfg(target_os = "linux")]
                    if !wayland() && v.window.has_focus() {
                        self.unmapping = Some(v.window);
                    }
                    v.lens.suspend();
                    v.thumbnails.suspend();
                    v.input.pause_recording();
                    v.recorder.set(v.input.device_state())?;
                    v.input.pending.clear();
                    v.input.hovering_files = false;
                    self.parked_line = v.picker.line.take().filter(|line| !line.value().is_empty());
                    if let Some(line) = &mut self.parked_line {
                        line.pending.clear();
                    }
                    self.parked = v.input;
                    self.resources = Some(Resources {
                        gpu: v.canvas.renderer.gpu.clone(),
                        lens: v.lens,
                        fonts: v.line.into_fonts(),
                        recorder: v.recorder,
                        thumbnails: v.thumbnails,
                    });
                }
                // Return unused software renderer and decoder arenas to
                // the OS after the per-window resources have been dropped.
                #[cfg(all(target_os = "linux", target_env = "gnu"))]
                unsafe {
                    libc::malloc_trim(0);
                }
                self.sync_tray();
            }
            Key(Shortcut::HideAll) => {}
            Key(shortcut) => self.shortcut(events, shortcut)?,
            Hide | Quit if self.confirm_exit() => {
                if let Some(v) = &mut self.preview {
                    v.input.pause_recording();
                    v.refresh_state();
                }
                if let Some(view) = &mut self.delivery {
                    view.pause_reply();
                }
                self.panel(
                    events,
                    Panel::choices(
                        c.tr(
                            "退出将清空草稿和任务状态",
                            "Quit and discard draft and task state?",
                        ),
                        vec![
                            Item::new(c.tr("取消", "Cancel"), Cancel),
                            Item::new(c.tr("确认退出", "Discard and quit"), ConfirmExit),
                        ],
                    ),
                )?;
            }
            Hide | Quit | ConfirmExit => {
                self.listener = None;
                if let Some(v) = &mut self.preview
                    && let Some(previous) = v.previous.take()
                {
                    previous.restore(&v.window);
                }
                self.engine.stop();
                self.delivery = None;
                events.exit();
            }
            Cancel => {}
            Showcase => {
                self.show(events)?;
                let v = self.preview.as_mut().unwrap();
                v.tooltip.aim(None);
                v.panel = Panel::default();
                v.showcase = None;
                v.showcase = Some(show::Showcase::open(
                    events,
                    v,
                    self.controls.app.glass_cursor,
                )?);
                v.refresh = false;
                let window = v.showcase.as_ref().unwrap().window.clone();
                self.sync_shortcuts();
                window.set_visible(true);
                tooltip::Popup::focus(&window)?;
            }
            Settings => self.panel(events, c.settings(wayland()))?,
            Providers => {
                if let Err(error) = self.open_providers(events) {
                    eprintln!("Cannot open model settings: {error}");
                    self.panel(
                        events,
                        Panel::notice(self.controls.tr(
                            "无法打开模型配置，请检查 models.json 与 auth.json",
                            "Cannot open model settings. Check models.json and auth.json.",
                        )),
                    )?;
                }
            }
            Annotations(action) => self.annotation_menu(events, action)?,
            UserVoice => self.open_user_voice(events)?,
            Shortcuts => self.panel(events, c.shortcuts())?,
            SettingsBack => {
                if let Some(v) = &self.preview {
                    self.panel(events, v.panel.settings_parent(c))?;
                }
            }
            Microphones => {
                // Enumerate only when requested. Opening the picker
                // rapidly shares a single in-flight driver query.
                if self.inputs.as_ref().is_none_or(|job| job.is_finished()) {
                    let job = std::thread::Builder::new()
                        .name("audio-inputs".into())
                        .spawn(audio::inputs);
                    match job {
                        Ok(job) => self.inputs = Some(job),
                        Err(error) => return self.panel(events, c.microphones(Err(error.into()))),
                    }
                }
                let mut panel =
                    Panel::choices(c.tr("正在查找麦克风…", "Finding microphones…"), vec![]);
                panel.loading_inputs = true;
                panel.settings = true;
                self.panel(events, panel)?;
            }
            Capture(which, candidate) => self.panel(events, c.shortcut_editor(which, candidate))?,
            Apply(Setting::Model(_) | Setting::Effort(..) | Setting::Speed(..), _) | Reload => {
                self.select_profile(events, cmd, editing)?;
            }
            Apply(setting, save) => {
                let disabling_mic = matches!(
                    setting,
                    Setting::VoiceWake(false) | Setting::AutoRecordNextTurn(false)
                );
                let next_mic =
                    matches!(setting, Setting::Microphone(_)) && self.engine.duplex().is_some();
                let result = self.apply(setting, save);
                let c = &self.controls;
                let message = match result {
                    Ok(()) if next_mic && save => c.tr(
                        "已保存，下次录音使用新麦克风",
                        "Saved. New mic on next recording",
                    ),
                    Ok(()) if next_mic => c.tr(
                        "仅本次运行，下次录音使用新麦克风",
                        "New mic next recording, this session only",
                    ),
                    Ok(()) if save => c.tr("已保存设置", "Settings saved"),
                    Ok(()) => c.tr("仅本次运行生效", "Applied for this session"),
                    Err(SettingsError::PersistentUnavailable) => c.tr(
                        "模型已切换或不支持持续模式",
                        "Model changed or persistent reasoning unavailable",
                    ),
                    Err(SettingsError::Save(e)) => {
                        eprintln!("Cannot save settings: {e:#}");
                        if disabling_mic {
                            c.tr(
                                "本次已关闭此选项，保存失败，请检查配置",
                                "Option off for now. Could not save settings",
                            )
                        } else {
                            c.tr(
                                "保存失败，请检查 app.json 和写入权限",
                                "Cannot save. Check app.json and permissions",
                            )
                        }
                    }
                    Err(SettingsError::Register(e)) => {
                        eprintln!("Shortcut registration failed: {e:#}");
                        c.tr(
                            "快捷键不可用，原设置已保留",
                            "Shortcut unavailable. Previous setting kept",
                        )
                    }
                    Err(SettingsError::Annotations(e)) => {
                        eprintln!("Cannot update annotation material: {e:#}");
                        c.tr(
                            "批注暂时不可用，请重试",
                            "Annotations unavailable. Try again",
                        )
                    }
                };
                self.panel(events, Panel::notice(message))?;
            }
            Help => self.panel(events, Panel::help(c, task))?,
            Status => self.open_report(events, reports::Report::Status)?,
            Models => self.panel(events, Panel::models(c))?,
            Efforts => self.panel(events, Panel::efforts(c))?,
            Speeds => self.panel(events, Panel::speeds(c))?,
            Rename(title) => match self.rename_session(&title) {
                Ok(name) => {
                    let message = format!("{}  {name}", c.tr("已重命名", "Renamed"));
                    if editing {
                        self.consume_query();
                    }
                    self.panel(events, Panel::notice(message))?;
                }
                Err(_) => self.query_problem(
                    events,
                    editing,
                    c.tr("无法保存会话标题", "Could not save the conversation title")
                        .to_owned(),
                )?,
            },
            New | Sessions | Pin(_) if self.engine.run.is_some() => {
                self.query_problem(
                    events,
                    editing,
                    c.tr(
                        "任务完成后可切换会话",
                        "Switch conversations after this task finishes",
                    )
                    .to_owned(),
                )?;
            }
            New | Pin(_) if self.profile_in_use() => {
                // A new pin would orphan the unfinished take or the
                // current journal writer. Keep both the pin and the draft.
                self.query_problem(
                    events,
                    editing,
                    c.tr(
                        "录音或压缩结束后可切换会话",
                        "Switch after recording or compaction finishes",
                    )
                    .to_owned(),
                )?;
            }
            Sessions => self.open_sessions(events, false)?,
            UnsentSessions => self.open_sessions(events, true)?,
            New | Pin(_) => {
                let target = match cmd {
                    Pin(id) => Some(id),
                    _ => None,
                };
                let result = self.change_pin_from(target, editing);
                let c = &self.controls;
                let message = if let Err(error) = &result {
                    eprintln!("Cannot pin conversation: {error:#}");
                    c.session_format_notice(error)
                        .unwrap_or_else(|| {
                            c.tr(
                                "会话不可用或配置已改变，请检查后 /reload",
                                "Check the session ID and /reload settings",
                            )
                        })
                        .to_owned()
                } else {
                    format!(
                        "{}  {}",
                        c.tr("已固定", "Pinned"),
                        c.app.pinned_session.as_deref().unwrap()
                    )
                };
                if result.is_err() {
                    self.query_problem(events, editing, message)?;
                } else if self.input().command().is_none() && self.query_line().is_none() {
                    self.panel(events, Panel::notice(message))?;
                }
                self.sync_tray();
            }
            Stop => self.stop_request(),
            CancelInput(request) => {
                // The tray can stay open longer than the request. A late
                // selection must not stop an admitted or replacement task.
                if self.engine.admission_target() == Some(request) {
                    self.stop_request();
                }
            }
            Tasks => {
                let rows: Vec<_> = self
                    .engine
                    .run
                    .as_ref()
                    .into_iter()
                    .flat_map(|run| run.control.tasks())
                    .map(|task| {
                        let label = if let Some(pointer) = task.pointer_id {
                            format!("{}  {pointer}", task.tool)
                        } else {
                            task.tool.to_owned()
                        };
                        Item {
                            hint: task.id.clone(),
                            ..Item::new(
                                format!("{}  {label}", c.tr("停止", "Stop")),
                                StopTask(task.id),
                            )
                        }
                    })
                    .chain(
                        self.engine
                            .browsers
                            .tasks()
                            .into_iter()
                            .flat_map(|browser| {
                                let mode = if browser.attached {
                                    c.tr("已接入", "Attached")
                                } else if browser.persistent {
                                    c.tr("持久", "Persistent")
                                } else {
                                    c.tr("隔离", "Isolated")
                                };
                                let label = format!(
                                    "{}  {}  {}  {}  {}",
                                    browser.session,
                                    browser.controller,
                                    browser.preset.as_deref().unwrap_or_default(),
                                    mode,
                                    browser.product
                                );
                                // A pause can end while a palette remains visible.
                                // Include both IDs in each action to prevent a
                                // stale selection from advancing the next pause.
                                let mut items = Vec::new();
                                if let Some(pause) = browser.debug["pauseId"].as_str()
                                    && browser.debug["manual"] != true
                                {
                                    let at = browser.debug["location"].as_str().unwrap_or_default();
                                    for (verb, step) in [
                                        (c.tr("继续", "Resume"), false),
                                        (c.tr("单步", "Step"), true),
                                    ] {
                                        items.push(Item {
                                            hint: browser.id.clone(),
                                            ..Item::new(
                                                format!("{verb}  {at}  {label}"),
                                                ResumeBrowser {
                                                    id: browser.id.clone(),
                                                    pause: pause.into(),
                                                    step,
                                                },
                                            )
                                        })
                                    }
                                }
                                let (verb, open) = match browser.review {
                                    "open" | "opening" | "closing" => {
                                        (c.tr("关闭审阅", "Close viewer"), false)
                                    }
                                    "failed" => (c.tr("重试审阅", "Retry viewer"), true),
                                    _ => (c.tr("审阅", "Review"), true),
                                };
                                items.push(Item {
                                    hint: browser.id.clone(),
                                    ..Item::new(
                                        format!("{verb}  {label}"),
                                        ReviewBrowser {
                                            id: browser.id.clone(),
                                            open,
                                        },
                                    )
                                });
                                items.push(Item {
                                    hint: browser.id.clone(),
                                    ..Item::new(
                                        format!("{}  {label}", c.tr("停止", "Stop")),
                                        StopTask(browser.id),
                                    )
                                });
                                items
                            }),
                    )
                    .collect();
                let panel = if rows.is_empty() {
                    Panel::notice(c.tr("没有运行中的工具任务", "No active tool tasks"))
                } else {
                    Panel::choices(
                        c.tr(
                            "任务    Enter 执行选中操作    Esc 返回",
                            "Tasks    Enter Apply selected action    Esc Back",
                        ),
                        rows,
                    )
                };
                self.panel(events, panel)?;
            }
            ReviewBrowser { id, open } => {
                let notice = if !self.engine.browsers.review(&id, open) {
                    c.tr("浏览器或审阅窗口已关闭", "Browser or viewer closed")
                } else if open {
                    c.tr("正在打开审阅窗口", "Opening browser viewer")
                } else {
                    c.tr("正在关闭审阅窗口", "Closing browser viewer")
                };
                self.panel(events, Panel::notice(notice))?;
            }
            ResumeBrowser { id, pause, step } => {
                let notice = if self.engine.browsers.resume(&id, &pause, step) {
                    c.tr("已继续浏览器脚本", "Browser script resumed")
                } else {
                    c.tr("这次暂停已结束", "This pause has ended")
                };
                self.panel(events, Panel::notice(notice))?;
            }
            StopTask(id) => {
                let sent = self.engine.browsers.stop(&id)
                    || self
                        .engine
                        .run
                        .as_ref()
                        .is_some_and(|run| run.control.stop_task(&id).is_ok());
                let notice = if sent {
                    c.tr("已请求停止指定任务", "Task cancellation requested")
                } else {
                    c.tr("任务已结束或 ID 无效", "Task finished or ID unknown")
                };
                self.panel(events, Panel::notice(notice))?;
            }
            Continue if task == Task::Stopped => self.submit(events, None)?,
            Continue => {}
        }
        Ok(())
    }

    // Both entry points name the live pin, never the last modified journal.
    // In particular this must not reset the context cache or clear a draft.
    fn rename_session(&self, title: &str) -> Result<String> {
        let id = self
            .controls
            .app
            .pinned_session
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("No pinned conversation"))?;
        let title = cyberhand_computer_use::session::title::rename(
            &cyberhand_config::home()?.join("agent"),
            id,
            title,
        )?;
        if let Some(run) = &self.engine.run {
            run.control.title_changed(id, title.clone());
        }
        Ok(title)
    }

    // IPC and the editor must invalidate the same session state. Leave
    // presentation to the caller so a remote change never opens a panel.
    fn change_pin(&mut self, target: Option<String>) -> Result<()> {
        self.change_pin_from(target, false)
    }

    // An explicit hide can park either line during admission. Check the
    // original query again before consuming it, and leave any newer tray
    // panel or draft untouched. A rejection drops the run, not the query.
    fn consume_live_query(&mut self, query: &str) {
        let footer = self.query_line();
        if footer.unwrap_or_else(|| self.input()).command() != Some(query) {
            return;
        }
        if footer.is_some() {
            if let Some(view) = &mut self.preview {
                view.picker.set("");
                view.window.set_ime_allowed(!view.input.native());
            } else {
                self.parked_line = None;
            }
        } else {
            self.input_mut().set_command("");
        }
        if let Some(view) = &mut self.preview {
            if view.panel.source.as_deref() == Some(query) {
                view.dismiss_panel();
            }
            view.draft_changed();
            view.refresh_state();
        }
    }

    fn consume_query(&mut self) {
        if let Some(view) = &mut self.preview {
            if view.panel.source.is_none() {
                // A list opened from the tray may be in front of an
                // unrelated command or draft. Consume only that list.
                view.dismiss_panel();
            } else if view.picker.line.is_some() {
                view.end_picker();
            } else {
                view.input.set_command("");
                view.dismiss_panel();
            }
            view.update();
        }
    }

    fn query_problem(
        &mut self,
        events: &ActiveEventLoop,
        editing: bool,
        message: String,
    ) -> Result<()> {
        if editing && let Some(view) = &mut self.preview {
            view.query_problem(message);
            return Ok(());
        }
        self.panel(events, Panel::notice(message))
    }

    fn change_pin_from(&mut self, target: Option<String>, editing: bool) -> Result<()> {
        let previous = self.controls.app.pinned_session.clone();
        if target != previous && !self.can_park(target.as_deref()) {
            return Err(drafts::Full.into());
        }
        let fresh = target.is_none();
        self.controls.pin(&cyberhand_config::home()?, target)?;
        // Consume on the source editor, before parking it. A recovered
        // query in the destination belongs to an independent conversation.
        if editing {
            self.consume_query();
        }
        self.switched_pin(previous, fresh);
        Ok(())
    }

    fn change_profile(&mut self, cmd: Command) -> Result<()> {
        if cmd == Command::Reload && self.profile_in_use() {
            self.reload_later = Some(settings::PendingReload::default());
            return Ok(());
        }
        let destination = match &cmd {
            Command::Apply(Setting::Model(id), _) => id != &self.controls.selected,
            Command::Apply(Setting::Effort(..) | Setting::Speed(..), _) => false,
            _ => true,
        };
        self.transition_profile(destination, |app| match cmd {
            Command::Apply(setting, save) => {
                let home = save.then(cyberhand_config::home).transpose()?;
                app.controls.select(&setting, home.as_deref())?;
                if let Some(pending) = &mut app.reload_later {
                    pending.remember(&setting, save);
                }
                Ok(())
            }
            _ => {
                app.reload_later = None;
                app.reload()
            }
        })
    }

    fn profile_in_use(&self) -> bool {
        // A deferred reload can repin while the screenshot overlay is up.
        // Keep both the selected pixels and the encoder with the old pin.
        self.snip.is_some()
            || self.encoding_snip
            || self.engine.run.is_some()
            || self.engine.preparing
            || self.context.busy()
            || self.engine.dictation.is_some()
            || self.input().device_state() != audio::State::Off
            || self.user_voice.is_some()
            || self.pending_question()
            || self
                .listener
                .as_ref()
                .is_some_and(voice::Listener::taking_input)
    }

    fn modes_pending(&self) -> bool {
        self.engine.run.as_ref().is_some_and(|r| {
            r.ultrahand != self.controls.ultrahand() || r.persistent != self.controls.persistent()
        })
    }

    fn channel_pending(
        &self,
        active: Option<&cyberhand::agent::interaction::ActiveProfile>,
    ) -> bool {
        let origin = self
            .engine
            .run
            .as_ref()
            .map(|run| &run.input)
            .or(self.controls.bound_input.as_ref());
        origin.is_some_and(|p| {
            self.controls
                .replaced_channel(p, active.map_or(&p.model, |a| &a.model))
        })
    }

    fn pending_profile_label(&self) -> Option<String> {
        let c = &self.controls;
        if self.reload_later.is_some() {
            return Some(c.tr("空闲后重载", "Reload when idle").into());
        }
        let active = self
            .engine
            .run
            .as_ref()
            .and_then(|r| r.control.active_profile());
        if self.channel_pending(active.as_ref()) {
            return Some(
                c.tr("下次任务使用新渠道", "New provider route next task")
                    .into(),
            );
        }
        if let Some(current) = active {
            if c.differs_from(&current) {
                return Some(format!(
                    "{} {} {}{}    {}",
                    c.tr("当前", "Active"),
                    controls::clean(&current.model),
                    c.describe_effort(current.effort.as_deref()),
                    current
                        .speed
                        .as_deref()
                        .map(|s| format!(" {}", c.describe_speed(Some(s))))
                        .unwrap_or_default(),
                    c.tr("待切换", "Change queued")
                ));
            }
        } else if c
            .bound_input
            .as_ref()
            .is_some_and(|p| p.model != c.selected)
        {
            return Some(
                c.tr("当前输入结束后切换", "Switch after current input")
                    .into(),
            );
        }
        self.modes_pending()
            .then(|| c.tr("下次任务启用新模式", "Mode changes next task").into())
    }

    fn finish_reload(&mut self, mut pending: settings::PendingReload) -> Result<()> {
        let previous = self.controls.app.voice_wake.clone();
        self.change_profile(Command::Reload)?;
        let wake_unchanged =
            pending.reconcile_wake(previous.as_ref(), self.controls.app.voice_wake.as_ref());
        let restored = self.restore_preferences(pending);
        if let Some(v) = &mut self.preview {
            v.profile_changed(&self.controls);
        }
        self.sync_shortcuts();
        anyhow::ensure!(
            wake_unchanged && restored,
            "some temporary settings are no longer available"
        );
        Ok(())
    }

    fn restore_preferences(&mut self, mut pending: settings::PendingReload) -> bool {
        // Restore the selection first so a temporary effort is applied
        // to the right model. A removed model or shortcut conflict must
        // not prevent independent overrides (including mute) from landing.
        let mut failed = false;
        pending
            .overrides
            .sort_by_key(|s| !matches!(s, Setting::Model(_)));
        for setting in pending.overrides {
            let result = match setting {
                Setting::Model(_) => self.change_profile(Command::Apply(setting, false)).is_ok(),
                Setting::Effort(id, level) => self.controls.restore_level(&id, level).is_ok(),
                Setting::Speed(id, speed) => self.controls.restore_speed(&id, speed).is_ok(),
                // The model ID guards the original menu click. The
                // preference itself is global and already validated.
                // Keep it even while an unsupported model hides the UI.
                Setting::Persistent(_, enabled) => {
                    self.controls.app.persistent = Some(enabled);
                    true
                }
                _ => self.apply(setting, false).is_ok(),
            };
            failed |= !result;
        }
        !failed
    }

    fn release_profile(&mut self) {
        if (self.reload_later.is_none() && self.controls.bound_input.is_none())
            || self.profile_in_use()
        {
            return;
        }
        let old_voice = self.controls.voice();
        let old_live = self.controls.live_audio();
        let rebound = self.controls.bound_input.take().is_some();
        if let Some(pending) = self.reload_later.take()
            && let Err(error) = self.finish_reload(pending)
        {
            eprintln!("Cannot reload settings: {error:#}");
            if let Some(v) = &mut self.preview {
                v.notice("重载失败，请检查配置", "Reload failed. Check settings");
            }
        }
        let voice = self.controls.voice();
        // A streaming transcription URL or credential may have changed
        // even though both profiles still present the same dictation UI.
        if voice != old_voice
            || self.controls.live_audio() != old_live
            || (rebound && voice == input::Voice::Dictation)
        {
            self.clear_listener();
            self.voice_failed = false;
            self.input_mut().set_voice(voice);
            if let Some(v) = &mut self.preview {
                v.recorder
                    .configure(&self.controls, self.engine.sharing_desktop());
                v.refresh_state();
            }
        }
        self.sync_tray();
    }

    // File reloads, direct selections and visual edits all invalidate
    // stale media destinations and context estimates in the same order.
    fn transition_profile(
        &mut self,
        destination: bool,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let previous = self.controls.app.pinned_session.clone();
        let previous_model = self.controls.selected.clone();
        let previous_live = self.controls.live_audio();
        let previous_valid = self.controls.valid();
        let in_use = self.profile_in_use();
        let bind = (destination && in_use && self.controls.bound_input.is_none())
            .then(|| self.controls.chosen_input());
        let mut result = change(self);
        let refreshed = result.is_ok() || self.controls.failed;
        if previous != self.controls.app.pinned_session {
            // A reload can change the persisted pin independently of
            // the catalog. Keep the in-memory pin on a failed transfer.
            // Submission checks the on-disk pin before contacting a model.
            if in_use || !self.can_park(self.controls.app.pinned_session.as_deref()) {
                self.controls.app.pinned_session.clone_from(&previous);
                result = Err(if in_use {
                    anyhow::anyhow!("conversation in use")
                } else {
                    drafts::Full.into()
                });
            } else {
                self.switched_pin(previous.clone(), false);
            }
        }
        if result.is_ok() {
            if let Some(binding) = bind {
                self.controls.bound_input = Some(binding);
            }
            if let Some(run) = self
                .engine
                .run
                .as_ref()
                .filter(|r| !r.stopping && r.duplex.is_none())
            {
                self.hold_recording_profile(run);
                self.controls.request_profile(&run.control);
            }
        }
        let input_changed = !in_use && (destination || previous_valid != self.controls.valid());
        if input_changed && refreshed {
            self.engine.dictation = None;
            self.clear_listener();
            self.voice_failed = false;
        }
        let c = &self.controls;
        if refreshed {
            // An explicit summary has its own immutable profile and
            // commit guard. A preference edit must not cancel that work.
            if !self.context.busy() {
                self.context.invalidate();
            }
            if let Some(editor) = &mut self.providers {
                editor.selection(&c.selected);
            }
        }
        if !in_use
            && (previous != c.app.pinned_session
                || previous_model != c.selected
                || previous_live != c.live_audio())
        {
            self.preview
                .as_mut()
                .map_or(&mut self.parked, |v| &mut v.input)
                .discard_recording();
            if let Some(resources) = &mut self.resources {
                resources.recorder.discard();
            }
        }
        if refreshed && let Some(v) = &mut self.preview {
            v.profile_changed(c);
        }
        if refreshed && input_changed {
            if let Some(v) = &mut self.preview {
                v.input.set_voice(c.voice());
                v.recorder.configure(c, self.engine.sharing_desktop());
                v.pressed = None;
                v.refresh_state();
            } else {
                // A hidden native editor can lose audio support. Its IPC
                // status and send eligibility must change before the next
                // wake, without opening a window or the microphone.
                self.parked.set_voice(c.voice());
            }
        }
        result
    }

    fn select_profile(
        &mut self,
        events: &ActiveEventLoop,
        cmd: Command,
        editing: bool,
    ) -> Result<()> {
        let temporary = matches!(cmd, Command::Apply(_, false));
        let reloading = cmd == Command::Reload;
        let result = self.change_profile(cmd);
        if result.is_ok() && editing && !reloading {
            self.consume_query();
        }
        let c = &self.controls;
        let message = if let Err(error) = &result {
            eprintln!("Cannot apply profile: {error:#}");
            c.tr(
                "无法应用，请检查模型、配置和写入权限",
                "Check model, configuration and write permissions",
            )
            .to_owned()
        } else if let Some(notice) = c.selection_notice() {
            notice.to_owned()
        } else if let Some(label) = self.pending_profile_label() {
            format!("{}    {label}", c.status(self.input().task))
        } else if c.wake_failed {
            c.tr(
                "唤醒键不可用，原快捷键已保留",
                "Shortcut unavailable. Previous shortcut kept",
            )
            .to_owned()
        } else if reloading && let Some(notice) = c.service_notice() {
            notice
        } else if temporary {
            format!(
                "{}    {}",
                c.tr("仅本次", "This session"),
                c.status(self.input().task)
            )
        } else {
            c.status(self.input().task)
        };
        // A selection made in the notification area while hidden
        // must not steal focus from another application.
        if result.is_err() && editing {
            self.query_problem(events, true, message)?;
        } else if result.is_err() || c.wake_failed {
            self.queue_problem(message);
        } else if self.preview.as_ref().is_some_and(|v| !v.choosing()) {
            self.panel(events, Panel::notice(message))?;
        }
        self.sync_tray();
        Ok(())
    }

    fn insertion_pending(&self) -> bool {
        self.selecting.as_ref().is_some_and(selection::Read::active)
            || self.preview.as_ref().is_some_and(|v| v.insertion.is_some())
    }

    fn draft_target(&self) -> DraftTarget {
        DraftTarget {
            request: self.engine.run.as_ref().map(|r| r.id),
            task: self.input().task,
            pin: self.controls.app.pinned_session.clone(),
            model: self.controls.selected.clone(),
            question: self.pending_question(),
        }
    }

    fn finish_paste(
        &mut self,
        events: &ActiveEventLoop,
        id: WindowId,
        result: Result<clipboard::Clip>,
    ) -> Result<()> {
        use clipboard::{AfterPaste, Clip, PasteInto};
        let Some((_, target)) = self.pasting.take_if(|(window, _)| *window == id) else {
            return Ok(());
        };
        let (ticket, before) = match target {
            PasteInto::Provider(before) => {
                if let Some(editor) = self.providers.as_mut().filter(|e| e.id() == id)
                    && editor.changed == before
                    && let Ok(Clip::Text(text)) = result
                {
                    editor.paste(&text);
                }
                return Ok(());
            }
            PasteInto::Answer => {
                if self.delivery.as_ref().is_some_and(|v| v.id() == Some(id)) {
                    return self.paste_reply(match &result {
                        Ok(Clip::Text(text)) => Some(text),
                        _ => None,
                    });
                }
                return Ok(());
            }
            PasteInto::Editor(ticket, before) => (ticket, before),
        };
        let destination = self.draft_target();
        let Some(v) = self.preview.as_mut().filter(|v| v.window.id() == id) else {
            return Ok(());
        };
        let Some(pending) = ticket.take(&mut v.insertion) else {
            return Ok(());
        };
        let after = pending.finish(destination);
        if after == AfterPaste::Discard
            || v.changed != before
            || self.engine.preparing
            || v.showcase.is_some()
            || self.snip.is_some()
            || (v.panel.active()
                && v.panel.expires.is_none()
                && v.picker.line.is_none()
                && v.input.command().is_none())
        {
            // A delayed conversion must not replace a newer command menu.
            if !v.panel.active() || v.panel.expires.is_some() {
                v.notice("草稿已更改，未粘贴或发送", "Draft changed. Paste cancelled");
            }
            return Ok(());
        }
        let picking = v.picker.line.is_some();
        let pasted = match result {
            Ok(Clip::Text(text)) if picking => v.picker.line.as_mut().unwrap().insert_plain(&text),
            _ if picking => false,
            Ok(Clip::Text(text)) => v.input.insert_plain(&text),
            Ok(Clip::Image(bytes)) => v.input.paste_image(bytes),
            Ok(Clip::Files(paths)) => v.input.attach_files(paths),
            Err(_) => false,
        };
        v.update_edit();
        if !pasted {
            v.notice("无法粘贴此内容，未发送", "Cannot paste. Nothing sent");
            return Ok(());
        }
        v.sync_picker(&self.controls, false);
        self.finish_insertion(events, after)
    }

    fn finish_insertion(
        &mut self,
        events: &ActiveEventLoop,
        after: clipboard::AfterPaste,
    ) -> Result<()> {
        use clipboard::AfterPaste;
        let Some(v) = &mut self.preview else {
            return Ok(());
        };
        if after == AfterPaste::DestinationChanged {
            v.notice("任务或模型已更改，草稿未发送", "Target changed. Draft kept");
        } else if after == AfterPaste::Submit
            && v.picker.line.is_none()
            && v.input.command().is_none()
            && !v.panel.settings
            && self.engine.dictation.is_none()
        {
            // A delayed insert must never activate a command, record or
            // turn an empty submission into a stop after a late key press.
            v.submit_draft(true);
            if let Some(command) = v.request.take() {
                return self.execute(events, command);
            }
        }
        Ok(())
    }

    fn route(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) -> Result<()> {
        if self
            .providers
            .as_ref()
            .is_some_and(|editor| editor.id() == id)
        {
            return self.provider_event(events, event);
        }
        if let Some(editor) = &mut self.user_voice
            && let Some(view) = &mut self.preview
        {
            if id == editor.id()
                || (id == view.window.id()
                    && matches!(
                        event,
                        WindowEvent::KeyboardInput { .. } | WindowEvent::ModifiersChanged(_)
                    ))
            {
                if editor.event(event, &mut view.line)? {
                    self.close_user_voice();
                }
                return Ok(());
            }
            if id == view.window.id()
                && !matches!(
                    event,
                    WindowEvent::RedrawRequested
                        | WindowEvent::Occluded(_)
                        | WindowEvent::Resized(_)
                        | WindowEvent::ScaleFactorChanged { .. }
                        | WindowEvent::Focused(_)
                        | WindowEvent::Moved(_)
                )
            {
                if matches!(event, WindowEvent::CloseRequested) {
                    self.close_user_voice();
                } else if matches!(
                    event,
                    WindowEvent::MouseInput {
                        state: ElementState::Pressed,
                        ..
                    }
                ) {
                    editor.focus()?;
                }
                return Ok(());
            }
        }
        if self.engine.duplex().is_some()
            && let Some(v) = self.preview.as_ref().filter(|v| v.window.id() == id)
        {
            match &event {
                // Esc backs out of the focused menu. A held Esc may
                // produce repeats after it closes, never hang up on one.
                WindowEvent::KeyboardInput { .. } if v.panel.settings => {}
                WindowEvent::KeyboardInput {
                    event: key,
                    is_synthetic: false,
                    ..
                } if key.state.is_pressed()
                    && !key.repeat
                    && key.logical_key == Key::Named(NamedKey::Escape) =>
                {
                    self.stop_request();
                    return Ok(());
                }
                WindowEvent::KeyboardInput { .. }
                | WindowEvent::Ime(_)
                | WindowEvent::DroppedFile(_)
                | WindowEvent::HoveredFile(_) => return Ok(()),
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                } if !matches!(v.target(), Target::Button | Target::Handle) => return Ok(()),
                _ => {}
            }
        }
        if let Some(snip) = &self.snip {
            if snip.window.id() == id {
                self.snip_event(events, event);
                return Ok(());
            }
            if self.preview.as_ref().is_some_and(|v| v.window.id() == id) {
                return Ok(());
            }
        }
        if let WindowEvent::KeyboardInput {
            event: key,
            is_synthetic: false,
            ..
        } = &event
            && key.state.is_pressed()
            && !key.repeat
            && matches!(key.logical_key.as_ref(), Key::Character("v" | "V"))
            && !self.engine.preparing
            && self.pasting.is_none()
        {
            let editor = self.preview.as_ref().filter(|v| {
                v.window.id() == id
                    && crate::edit_modifier(v.modifiers)
                    && v.insertion.is_none()
                    && v.input.pending.is_empty()
                    && !v.panel.settings
                    && v.showcase.is_none()
            });
            let reply = self
                .delivery
                .as_ref()
                .is_some_and(|view| view.id() == Some(id) && view.can_paste());
            if reply || editor.is_some() {
                let before = editor.map_or_else(Instant::now, |v| v.changed);
                let proxy = self.engine.proxy.clone().unwrap();
                let clipboard = self.clipboard.clone();
                std::thread::Builder::new()
                    .name("paste".into())
                    .spawn(move || {
                        let _ = proxy.send_event(Event::Paste(id, clipboard.read(reply)));
                    })?;
                // Only claim the paste after worker creation succeeds.
                // The event loop cannot drain its result until we return.
                let target = if reply {
                    self.delivery.as_mut().unwrap().begin_paste();
                    self.clear_listener();
                    clipboard::PasteInto::Answer
                } else {
                    let pending = clipboard::Pending::new(self.draft_target());
                    let ticket = pending.ticket;
                    self.preview.as_mut().unwrap().insertion = Some(pending);
                    clipboard::PasteInto::Editor(ticket, before)
                };
                self.pasting = Some((id, target));
                return Ok(());
            }
        }
        if self
            .result_window()
            .is_some_and(|view| view.id() == Some(id))
        {
            return self.delivery_event(events, event);
        }
        if let Some(menu) = &mut self.menu
            && menu.id() == id
        {
            match menu.handle(events, event) {
                Ok(Some(cmd)) => self.execute(events, cmd)?,
                Ok(None) => {}
                Err(error) => {
                    eprintln!("Cannot update tray menu: {error}");
                    self.menu = None;
                }
            }
            return Ok(());
        }
        let Some(v) = &mut self.preview else {
            return Ok(());
        };
        // A visible editor already repaints for its reflections. Consume
        // only completed queries here. Dismissed pickers must stay closed.
        if self.inputs.as_ref().is_some_and(|job| job.is_finished()) {
            let job = self.inputs.take().unwrap();
            if v.panel.loading_inputs {
                let devices = job
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("device query failed")));
                v.panel = self.controls.microphones(devices);
                v.window.request_redraw();
            }
        }
        // Native input and Ready may be delivered in one batch, before
        // about_to_wait. Retire a stale press before every dispatch.
        v.prepare_input(self.engine.admission_target());
        if v.window.id() == id && v.cancel_input_event(&event) {
            self.stop_request();
            return Ok(());
        }
        // Until admission, the worker references the exact draft on
        // screen. Keep it editable again on failure, never clear later edits.
        if self.engine.preparing
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Ime(_)
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::DroppedFile(_)
                    | WindowEvent::HoveredFile(_)
            )
        {
            return Ok(());
        }
        if self.engine.dictation.is_some()
            && !self
                .delivery
                .as_ref()
                .is_some_and(|v| v.transcription.is_some())
            && matches!(&event, WindowEvent::KeyboardInput {event:key,..} if key.state.is_pressed() && key.logical_key == Key::Named(NamedKey::Escape))
        {
            self.engine.dictation = None;
            v.input.interim(String::new());
            v.update();
            v.notice("已取消转写", "Dictation cancelled");
            return Ok(());
        }
        let task = v.input.task;
        let picking = v.panel.settings;
        v.sync_picker(&self.controls, false);
        if v.window.id() == id {
            v.handle(event, events, &self.clipboard)?;
        } else {
            v.popup_event(id, event)?;
        }
        let command = v.request.take();
        v.sync_picker(&self.controls, task != v.input.task);
        if task != v.input.task {
            self.sync_tray();
        }
        if let Some(cmd) = command {
            let editing = self
                .preview
                .as_ref()
                .is_some_and(|view| view.panel.owns_choice(&cmd));
            self.execute_from(events, cmd, editing)?;
        }
        // A disconnect or a dropped file can dismiss the device list
        // without a click or Esc. Restore composition only after the
        // final panel is known, never between two settings pickers.
        if picking
            && let Some(v) = &self.preview
            && !v.panel.settings
            && !v.input.native()
        {
            v.window.set_ime_allowed(true);
        }
        Ok(())
    }

    fn check(&mut self, events: &ActiveEventLoop, result: Result<()>) {
        if let Err(error) = result {
            self.error = Some(error);
            events.exit();
        }
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if !self.started {
            self.started = true;
            if self.providers_only {
                let result = self.open_providers(events);
                self.check(events, result);
                return;
            }
            // Background and hands-free launches do not need a surface,
            // fonts or a graphics device until something must be shown.
            if self.controls.available
                && self.controls.valid()
                && !self.controls.wake_failed
                && (self.background || self.wake_enabled())
            {
                self.sync_tray();
                return;
            }
            let result = self.show(events);
            self.check(events, result);
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Event) {
        let cmd = match event {
            Event::Control(request) => {
                self.control(events, request);
                None
            }
            Event::Annotations(token, result) => {
                self.annotation_ready(token, result);
                None
            }
            Event::Context(id, summary) => {
                self.context_loaded(id, summary);
                None
            }
            Event::Sessions(id, recent) => {
                self.sessions_loaded(id, recent);
                None
            }
            Event::Compacted(id, result) => {
                let result = self.compact_finished(events, id, result);
                self.check(events, result);
                None
            }
            Event::History(window, changed, id, menu, result) => {
                self.history_loaded(window, changed, id, menu, result);
                None
            }
            Event::Messages(loaded) => {
                self.messages_loaded(events, *loaded);
                None
            }
            Event::Replayed(token, success) => {
                self.replayed(token, success);
                None
            }
            Event::TitleSaved(session, title) => {
                // Metadata can outlive the run that initiated it. Control
                // validates the actual admitted session and manual edits
                // before updating the current overlay and tray.
                if let Some(run) = &self.engine.run
                    && !run.stopping
                    && self.controls.app.pinned_session.as_deref() == Some(&session)
                {
                    run.control.title_suggested(&session, title);
                }
                self.refresh_sessions();
                None
            }
            Event::Agent(id, signal) => {
                let result = self.agent_event(events, id, signal);
                self.check(events, result);
                None
            }
            Event::Spoken(id, result) => {
                self.spoken(events, id, result);
                None
            }
            Event::Snipped(id, result) => {
                self.encoding_snip = false;
                if self
                    .snip
                    .as_ref()
                    .is_some_and(|s| s.window.id() == id && s.encoding())
                {
                    self.end_snip(true, Some(result));
                }
                None
            }
            Event::Voice(id, signal) => {
                let result = self.voice_event(events, id, signal);
                self.check(events, result);
                None
            }
            Event::Selection(source, start, selection) => {
                let result = self.finish_selection(events, source, start, selection);
                self.check(events, result);
                None
            }
            Event::Transcript(id, result) => {
                self.transcript(id, result);
                None
            }
            Event::Paste(id, result) => {
                let result = self.finish_paste(events, id, result);
                self.check(events, result);
                None
            }
            // The desktop panel can already have posted this click
            // before a newer catalog replaced the menu. Reopen the
            // matching picker instead of attempting an unrelated write.
            Event::Invoke(Command::Apply(Setting::Speed(id, speed), _))
                if id != self.controls.selected
                    || !self.controls.has_speeds()
                    || speed
                        .as_ref()
                        .is_some_and(|v| !self.controls.speed_levels().contains(v)) =>
            {
                Some(Command::Speeds)
            }
            Event::Invoke(Command::Apply(Setting::Effort(id, level), _))
                if id != self.controls.selected
                    || level
                        .as_ref()
                        .is_some_and(|v| !self.controls.effort_levels().contains(v)) =>
            {
                Some(Command::Efforts)
            }
            Event::Invoke(Command::Apply(Setting::Model(id), _))
                if !self.controls.profile_ids().contains(&id.as_str()) =>
            {
                Some(Command::Models)
            }
            Event::Invoke(cmd) => Some(cmd),
            Event::Shortcut(key, time) => {
                let scope = self.shortcut_scope();
                let matched = self.shortcuts.press(&self.controls.app, scope, key, time);
                if matched == Some(Shortcut::ForceStop)
                    && (self.engine.run.is_some() || self.context.busy())
                {
                    Some(Command::Key(Shortcut::ForceStop))
                } else if let Some(kind) = self
                    .preview
                    .as_ref()
                    .filter(|v| v.panel.capture.is_some() && focus::owns_shortcut(&v.window))
                    .and_then(|v| v.panel.capture)
                {
                    Some(Command::Capture(kind, Some(key)))
                } else if matched == Some(Shortcut::HideAll)
                    && self.user_voice.is_none()
                    && !self.show_visible()
                    && self.snip.is_none()
                    && self.engine.duplex().is_none()
                    && self.shows_hidden()
                {
                    // Only the physical shortcut toggles. Explicit hide
                    // commands stay idempotent for scripts and retries.
                    Some(Command::Shows)
                } else {
                    matched.map(Command::Key)
                }
            }
            #[cfg(target_os = "linux")]
            Event::KeyboardChanged => {
                // Never complete a multi-press shortcut with one press
                // from each of two different keyboard layouts.
                self.shortcuts = wake::Shortcuts::default();
                self.sync_shortcuts();
                self.sync_tray();
                None
            }
            #[cfg(target_os = "linux")]
            Event::WakeLost => {
                self.controls.wake_failed = true;
                for kind in Shortcut::ALL {
                    self.controls.app.set_shortcut(kind, None);
                }
                Some(Command::Show)
            }
            Event::Popup(x, y) => {
                self.refresh_theme(events);
                if let Some(editor) = &self.user_voice {
                    let _ = editor.focus();
                    return;
                }
                self.menu = None;
                let menu = self.tray_menu();
                match tray::TrayMenu::open(
                    events,
                    menu,
                    [x, y],
                    &self.controls,
                    self.preview.as_ref().map(|v| &v.canvas),
                    self.resources.as_ref().map(|r| &r.gpu),
                ) {
                    Ok(menu) => {
                        self.menu = Some(menu);
                        None
                    }
                    Err(error) => {
                        eprintln!("Cannot open tray menu: {error}");
                        Some(Command::Help)
                    }
                }
            }
            #[cfg(windows)]
            Event::Reinstall => {
                self.sync_tray();
                None
            }
        };
        if let Some(cmd) = cmd {
            let result = self.execute(events, cmd);
            self.check(events, result);
            // An IPC query or the next key may already be queued in
            // this event batch. Install Resume immediately after Pause
            // rather than waiting for the next sleep boundary.
            if !events.exiting() {
                self.sync_shortcuts();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let WindowEvent::ThemeChanged(theme) = event {
            self.update_theme(theme);
        }
        #[cfg(target_os = "linux")]
        if matches!(event, WindowEvent::Focused(false) | WindowEvent::Destroyed)
            && self.unmapping.as_ref().is_some_and(|w| w.id() == id)
        {
            self.unmapping = None;
            return;
        }
        let result = self.route(events, id, event);
        self.check(events, result);
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if !events.exiting() && !self.providers_only {
            let admission = self.engine.admission_target();
            if let Some(v) = &mut self.preview {
                v.prepare_input(admission);
            }
            if self.tray_admission != admission {
                self.sync_tray();
            }
            self.release_profile();
            self.flush_problem();
            self.settle_shows(events);
            self.quiet_for_recording();
            self.sync_shortcuts();
            let result = self.sync_listener(events);
            self.check(events, result);
        }
        let now = Instant::now();
        // Share the editor's normal animation tick. Changing a setting
        // from the command picker, /reload or IPC follows the same path.
        let modes = (u8::from(self.controls.ultrahand()) * render::activation::ULTRAHAND)
            | (u8::from(self.controls.persistent()) * render::activation::PERSISTENT);
        let visible = self.preview.as_ref().is_some_and(|v| !v.occluded) && self.snip.is_none();
        let pulse = self.activation.sample(modes, visible, now);
        if let Some(view) = &mut self.preview {
            view.frame.activation = pulse;
        }
        // The tray can scroll with the editor hidden. Once scrolling
        // settles neither popup needs a timer or a background redraw.
        let next = [
            if events.exiting() || self.providers_only {
                None
            } else {
                self.idle_deadline(now)
            },
            self.report_deadline(now),
            self.admission_deadline(),
            self.selection_deadline(now),
            self.result_window_mut().and_then(|window| window.tick(now)),
            self.user_voice.as_ref().and_then(|editor| editor.tick(now)),
            self.providers.as_ref().and_then(|editor| editor.tick(now)),
            self.menu.as_ref().and_then(|menu| menu.tick(now)),
            self.preview.as_ref().and_then(|view| view.panel.tick(now)),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(view) = &self.preview
            && !view.occluded
            && self.snip.is_none()
        {
            if Instant::now() >= view.next {
                view.window.request_redraw();
            }
            events.set_control_flow(ControlFlow::WaitUntil(
                next.map_or(view.next, |deadline| view.next.min(deadline)),
            ));
        } else if let Some(deadline) = next {
            events.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            events.set_control_flow(ControlFlow::Wait);
        }
    }
}

#[derive(Parser)]
#[command(
    name = "cyberhand-harness",
    version,
    about,
    args_conflicts_with_subcommands = true
)]
struct Args {
    /// Start with the input hidden.
    #[arg(long)]
    background: bool,
    #[command(subcommand)]
    command: Option<Operation>,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Manage the optional local voice example for audio-capable main models.
    UserVoice {
        #[command(subcommand)]
        action: Option<user_voice::Action>,
    },
    #[command(flatten)]
    Install(cyberhand::install::Command),
    #[command(flatten)]
    Control(remote::Operation),
}

/// Run Harness on the main thread. Handle aliases and skills before
/// connecting to the display or touching a running instance.
pub fn run() -> Result<()> {
    // Both standalone and bundled entry points call this function. A
    // bin-specific linker flag in the Harness crate would leave the
    // bundle without its microphone purpose string and TCC could abort
    // it on first use. Retain the exact bytes through full LTO here.
    #[cfg(target_os = "macos")]
    {
        const PLIST: &[u8] = include_bytes!("macos/Info.plist");
        #[used]
        #[unsafe(link_section = "__TEXT,__info_plist")]
        static INFO: [u8; PLIST.len()] = *include_bytes!("macos/Info.plist");
        std::hint::black_box(&INFO);
    }
    let Args {
        background,
        command,
    } = Args::parse();
    let providers_only = match command {
        Some(Operation::UserVoice { action }) => {
            return user_voice::command(action.unwrap_or_default());
        }
        Some(Operation::Install(command)) => {
            println!("{}", command.run()?);
            return Ok(());
        }
        Some(Operation::Control(remote::Operation::Providers)) => {
            if remote::open_providers()? {
                return Ok(());
            }
            true
        }
        Some(Operation::Control(command)) => return remote::call(command),
        None => false,
    };
    // A Mac desktop instance needs screen access for both the glass and
    // computer use. Fail before creating a tray item, microphone listener
    // or IPC endpoint, including --background and standalone providers.
    // A short-lived client controlling an existing owner needs none of
    // those resources and must not prompt under a different TCC identity.
    #[cfg(target_os = "macos")]
    cyberhand_computer_use::desktop::ScreenCapture::request_access()
        .context("CyberHand Harness requires Screen Recording permission on macOS")?;
    let mut builder = EventLoop::<Event>::with_user_event();
    #[cfg(target_os = "linux")]
    if wayland() {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        builder.with_wayland();
    } else {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_x11();
    }
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        // The status item owns the resident lifetime. Do not add a Dock
        // window or take activation when starting in background mode.
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(!background)
            .with_default_menu(false);
    }
    let events = builder.build()?;
    // A standalone settings page has no microphone, global bindings or
    // desktop-control portal. Closing its only window ends this process.
    if providers_only {
        let mut app = App {
            providers_only,
            ..Default::default()
        };
        app.engine.proxy = Some(events.create_proxy());
        let _ = app.controls.reload(|_| Ok(()));
        #[cfg(target_os = "linux")]
        if wayland() {
            app.clipboard.connect(events.owned_display_handle())?;
        }
        events.run_app(&mut app)?;
        return app.error.map_or(Ok(()), Err);
    }
    let tray = match Tray::start(events.create_proxy()) {
        Ok(Some(tray)) => Some(tray),
        Ok(None) => return remote::recall(),
        Err(error) => {
            eprintln!("Tray unavailable: {error}");
            None
        }
    };
    let mut app = App {
        tray,
        background,
        ..Default::default()
    };
    app.engine.proxy = Some(events.create_proxy());
    #[cfg(target_os = "linux")]
    if wayland() {
        // Only the desktop owner may open a consent dialog.
        app.engine.wayland_access =
            Some(cyberhand_computer_use::desktop::WaylandAccess::request()?);
        if let Err(e) = app.clipboard.connect(events.owned_display_handle()) {
            eprintln!("Wayland clipboard unavailable: {e:#}");
        }
    }
    // Only park the editor if it can be recalled without a panel.
    app.controls.available = app.tray.is_some();
    // Until the first successful registration no shortcut is active.
    app.controls.app.wake = None;
    app.controls.app.attach = None;
    let _ = app.reload();
    drafts::restore_task(&mut app.parked, app.controls.app.pinned_session.as_deref());
    let _server = remote::Server::start(events.create_proxy(), app.engine.annotations.clone())
        .map_err(|e| {
            app.controls.available = false;
            eprintln!("Harness control unavailable: {e:#}");
        });
    if let Ok(server) = &_server {
        app.engine.background = Some(server.handle.clone());
    }
    events.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
