//! Pick two corners of a frozen output. Drawing, pointer input and the
//! final PNG all share one physical coordinate system and one frame.
//! Neither the full output nor the selected region is written to disk.
use crate::{
    App, Preview,
    glass::Backdrop,
    render::{Canvas, Frame},
    tooltip::Popup,
    tray::Event,
};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::desktop::{self, Display, Point, Region, ScreenCapture};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use std::sync::Arc;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Window, WindowLevel},
};

#[derive(Clone, Copy)]
struct Corners {
    point: Point,
    first: Option<Point>,
    size: Point,
}

impl Corners {
    fn move_to(&mut self, pt: Point) {
        for (n, v) in pt.into_iter().enumerate() {
            self.point[n] = v.clamp(0, self.size[n] - 1);
        }
    }

    fn rectangle(&self) -> Region {
        let [x, y] = self.point;
        let [u, v] = self.first.unwrap_or(self.point);
        Region {
            at: [x.min(u), y.min(v)],
            size: [(x - u).abs() + 1, (y - v).abs() + 1],
        }
    }

    fn press(&mut self) -> bool {
        if self.first.is_some() {
            true
        } else {
            self.first = Some(self.point);
            false
        }
    }
}

enum Action {
    Stay,
    Switch,
    Cancel,
    LostFocus,
    Accept,
}

pub struct Selection {
    pub window: Arc<Window>,
    display: Display,
    canvas: Canvas,
    frame: Frame,
    image: Option<Backdrop>,
    corners: Corners,
    dragging: bool,
    focused: bool,
    modifiers: ModifiersState,
}

impl Selection {
    pub fn encoding(&self) -> bool {
        self.image.is_none()
    }

    fn open(events: &ActiveEventLoop, view: &mut Preview, display: Display) -> Result<Self> {
        let [w, h] = display.size();
        let size = PhysicalSize::new(w as u32, h as u32);
        ensure!(
            w > 0
                && h > 0
                && i64::from(w) * i64::from(h) <= 32 << 20
                && view
                    .canvas
                    .renderer
                    .fits_screen(size.width, size.height + view.line.height),
            "display exceeds graphics limits"
        );
        let position = PhysicalPosition::new(display.origin[0], display.origin[1]);
        let attrs = Window::default_attributes()
            .with_title("CyberHand snip")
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
            use winit::platform::x11::WindowAttributesExtX11;
            attrs.with_override_redirect(true)
        };
        let window = Arc::new(events.create_window(attrs)?);
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
        }
        window.set_outer_position(position);
        ensure!(window.inner_size() == size, "display size changed");
        // Capture after hiding the editor, before mapping the picker.
        // Opaque screen pixels are BGRA even on desktops with zero alpha.
        let mut capture = ScreenCapture::for_display(&display)?;
        let mut rgba = capture.frame()?.to_owned();
        drop(capture);
        ensure!(
            rgba.len() == w as usize * h as usize * 4,
            "unexpected pixel layout"
        );
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = u8::MAX;
        }
        let image = Backdrop {
            width: size.width,
            height: size.height,
            rgba,
        };
        let mut frame = Frame {
            info: Frame::SNIP,
            scale: view.frame.scale,
            ..Default::default()
        };
        view.line.snip_caption(frame.scale);
        let canvas = pollster::block_on(Canvas::new(
            window.clone(),
            &view.line,
            &image,
            &mut frame,
            Some(&view.canvas.renderer.gpu),
        ))?;
        let corners = Corners {
            first: None,
            point: desktop::pointer()
                .ok()
                .and_then(|(p, _)| display.local_point(p).ok())
                .unwrap_or([w / 2, h / 2]),
            size: display.size(),
        };
        let mut picker = Self {
            window,
            display,
            canvas,
            frame,
            image: Some(image),
            corners,
            dragging: false,
            focused: false,
            modifiers: ModifiersState::empty(),
        };
        picker.draw()?;
        picker.window.set_cursor(CursorIcon::Crosshair);
        picker.window.set_visible(true);
        Popup::focus(&picker.window)?;
        Ok(picker)
    }

    fn draw(&mut self) -> Result<()> {
        let Region {
            at: [x, y],
            size: [w, h],
        } = self.corners.rectangle();
        self.frame.exhibit = [x as f32, y as f32, (x + w) as f32, (y + h) as f32];
        self.frame.gesture = [
            self.corners.point[0] as f32 + 0.5,
            self.corners.point[1] as f32 + 0.5,
            f32::from(self.corners.first.is_some()),
            0.,
        ];
        self.canvas.draw(&self.frame)
    }

    fn event(&mut self, event: WindowEvent) -> Result<Action> {
        use NamedKey::*;
        match event {
            WindowEvent::CloseRequested => return Ok(Action::Cancel),
            // X11 may report the initial unfocused state before the
            // explicit focus request takes effect. Only a transition
            // away from this picker dismisses the frozen frame.
            WindowEvent::Focused(false) if self.focused => return Ok(Action::LostFocus),
            WindowEvent::Focused(now) => self.focused = now,
            WindowEvent::Resized(size)
                if [size.width as i32, size.height as i32] != self.display.size() =>
            {
                return Ok(Action::Cancel);
            }
            WindowEvent::RedrawRequested => self.draw()?,
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() && key.logical_key == Key::Named(Escape) => {
                return Ok(Action::Cancel);
            }
            _ if self.encoding() => {}
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.corners
                    .move_to([position.x.floor() as i32, position.y.floor() as i32]);
                self.window.request_redraw();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state.is_pressed() {
                    self.dragging = true;
                    self.corners.first = Some(self.corners.point);
                    self.window.request_redraw();
                } else if self.dragging {
                    return Ok(Action::Accept);
                }
            }
            WindowEvent::MouseInput {
                button: MouseButton::Right,
                ..
            } => return Ok(Action::Cancel),
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() && !self.dragging => {
                let [x, y] = self.corners.point;
                let step = if crate::edit_modifier(self.modifiers) {
                    100
                } else if self.modifiers.shift_key() {
                    10
                } else {
                    1
                };
                let pt = match key.logical_key.as_ref() {
                    Key::Named(ArrowLeft) => [x - step, y],
                    Key::Named(ArrowRight) => [x + step, y],
                    Key::Named(ArrowUp) => [x, y - step],
                    Key::Named(ArrowDown) => [x, y + step],
                    Key::Named(Home) => [0, 0],
                    Key::Named(End) => self.corners.size,
                    Key::Named(Tab) if !key.repeat => return Ok(Action::Switch),
                    Key::Named(Enter | Space) if !key.repeat => {
                        if self.corners.press() {
                            return Ok(Action::Accept);
                        }
                        [x, y]
                    }
                    _ => return Ok(Action::Stay),
                };
                self.corners.move_to(pt);
                self.window.request_redraw();
            }
            _ => {}
        }
        Ok(Action::Stay)
    }
}

// Compact selected rows in place before encoding. No resampling or
// display conversion can include the UI or pixels outside the rectangle.
fn encode(mut image: Backdrop, region: Region) -> Result<Arc<[u8]>> {
    let [x, y] = region.at.map(|i| i as usize);
    let [w, h] = region.size.map(|i| i as usize);
    for row in 0..h {
        let offset = ((y + row) * image.width as usize + x) * 4;
        image.rgba.copy_within(offset..offset + w * 4, row * w * 4);
    }
    let mut output = Vec::new();
    PngEncoder::new(&mut output).write_image(
        &image.rgba[..w * h * 4],
        w as u32,
        h as u32,
        ExtendedColorType::Rgba8,
    )?;
    ensure!(output.len() <= 32 << 20, "selected picture too large");
    Ok(output.into())
}

impl App {
    pub(super) fn begin_snip(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if self.engine.preparing
            || self.engine.dictation.is_some()
            || self.pending_question()
            || self.insertion_pending()
            || self.pasting.is_some()
            || self.snip.is_some()
            || self.encoding_snip
        {
            return Ok(());
        }
        if self.preview.is_none() {
            self.show(events)?;
        }
        let Some(view) = self.preview.as_mut() else {
            return Ok(());
        };
        if view.recorder.automatic() || !view.input.pending.is_empty() {
            return Ok(());
        }
        // The screenshot shortcut is independent of an in-progress
        // Ctrl+/ command. Hide its popup during capture, then rebuild the
        // choices from the preserved line, including on Esc or failure.
        if view.input.editing_command() {
            view.notice("请先完成或取消指令", "Finish or cancel the command first");
            return Ok(());
        }
        view.panel = Default::default();
        view.tooltip.aim(None);
        view.showcase = None;
        view.window.set_visible(false);
        view.lens.suspend();
        let result = desktop::pointer()
            .and_then(|(_, d)| d.context("pointer is outside a display"))
            .and_then(|d| Selection::open(events, view, d));
        match result {
            Ok(snip) => self.snip = Some(snip),
            Err(error) => {
                view.window.set_visible(true);
                view.focus();
                view.update();
                view.notice("无法截取此屏幕", "Cannot capture this display");
                eprintln!("Cannot select screen region: {error}");
            }
        }
        Ok(())
    }

    pub(super) fn snip_event(&mut self, events: &ActiveEventLoop, event: WindowEvent) {
        let apply = || -> Result<()> {
            let snip = self.snip.as_mut().context("no selection")?;
            match snip.event(event)? {
                Action::Stay => (),
                Action::Cancel => self.end_snip(true, None),
                Action::LostFocus => self.end_snip(false, None),
                Action::Switch => {
                    let screens = desktop::displays()?;
                    if screens.len() > 1 {
                        let current = screens
                            .iter()
                            .position(|s| s == &snip.display)
                            .context("screen disconnected")?;
                        let next = screens[(current + 1) % screens.len()].clone();
                        let view = self.preview.as_mut().context("editor closed")?;
                        snip.window.set_visible(false);
                        self.snip = Some(Selection::open(events, view, next)?);
                    }
                }
                Action::Accept => {
                    let region = snip.corners.rectangle();
                    let image = snip.image.take().context("image unavailable")?;
                    let proxy = self.engine.proxy.clone().context("no event loop")?;
                    let id = snip.window.id();
                    snip.window.set_cursor(CursorIcon::Progress);
                    std::thread::Builder::new()
                        .name("snip-png".into())
                        .spawn(move || {
                            let _ = proxy.send_event(Event::Snipped(id, encode(image, region)));
                        })?;
                    // Even after Esc the encoder owns a full screen.
                    // Do not queue another or reuse a window ID before
                    // its completion has returned to the event loop.
                    self.encoding_snip = true;
                }
            }
            Ok(())
        };
        if let Err(error) = apply() {
            self.end_snip(true, Some(Err(error)));
        }
    }

    pub(super) fn end_snip(&mut self, focus: bool, result: Option<Result<Arc<[u8]>>>) {
        let Some(snip) = self.snip.take() else { return };
        snip.window.set_visible(false);
        drop(snip);
        let Some(view) = &mut self.preview else {
            return;
        };
        view.window.set_visible(true);
        if focus {
            view.focus();
        }
        let failed =
            result.is_some_and(|bytes| !bytes.is_ok_and(|data| view.input.paste_image(data)));
        view.update();
        if failed {
            view.notice(
                "无法添加截图，请缩小选区",
                "Cannot attach image. Try a smaller region",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backwards_selection_is_inclusive_and_encodes_only_the_chosen_source_pixels() -> Result<()> {
        let mut corners = Corners {
            point: [3, 2],
            first: None,
            size: [4, 3],
        };
        assert!(!corners.press());
        assert_eq!(corners.rectangle().size, [1, 1]);
        corners.move_to([1, 1]);
        assert!(corners.press());
        let region = corners.rectangle();
        assert_eq!(
            region,
            Region {
                at: [1, 1],
                size: [3, 2]
            }
        );
        let pixels = (0..12u8).flat_map(|x| [x, 5, 6, 255]).collect();
        let png = encode(
            Backdrop {
                width: 4,
                height: 3,
                rgba: pixels,
            },
            region,
        )?;
        let frame = image::load_from_memory(&png)?.to_rgba8();
        assert_eq!(frame.dimensions(), (3, 2));
        assert_eq!(
            frame.pixels().map(|p| p[0]).collect::<Vec<_>>(),
            [5, 6, 7, 9, 10, 11]
        );
        Ok(())
    }
}
