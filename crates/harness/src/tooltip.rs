//! A delayed, non-activating inspector. The popup owns only its small
//! presentation surface. It is discarded on edit, leave or focus change.
use crate::{
    Preview,
    placement::TEXT_INSET,
    render::{Canvas, Frame},
};
use anyhow::{Context, Result};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::ActiveEventLoop,
    window::{Window, WindowId, WindowLevel},
};

const DELAY: Duration = Duration::from_millis(500);
// Offsets from the editor origin to the facing edge of a popup, in DIPs.
pub(super) const ABOVE: f32 = 27.;
pub(super) const BELOW: f32 = 117.;

pub struct Contents {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    pub info: [f32; 2],
}

pub struct Popup {
    pub window: Arc<Window>,
    pub canvas: Canvas,
    pub frame: Frame,
    // The surface may retain older pixels after a timeout. For inline
    // menus only a successful parent presentation sets this flag.
    pub submitted: bool,
}

#[derive(Default)]
pub struct Tooltip {
    waiting: Option<(u64, Instant)>,
    pub(super) visible: Option<Popup>,
}

impl Tooltip {
    pub fn aim(&mut self, id: Option<u64>) {
        if self.waiting.map(|v| v.0) != id {
            self.visible = None;
            self.waiting = id.map(|id| (id, Instant::now()));
        }
    }

    pub fn redraw(&mut self, id: WindowId) {
        if let Some(p) = &mut self.visible
            && p.window.id() == id
            && let Err(error) = p.canvas.draw(&p.frame)
        {
            eprintln!("Cannot refresh attachment details: {error}");
            self.aim(None);
        }
    }
}

impl Preview {
    pub(super) fn show_details(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let Preview {
            window: parent,
            canvas,
            frame,
            input,
            line,
            thumbnails,
            tooltip,
            ..
        } = self;
        let Some((id, since)) = tooltip.waiting else {
            return Ok(());
        };
        if tooltip.visible.is_some() || since.elapsed() < DELAY {
            return Ok(());
        }
        // The compact voice strip only has thumbnail cards. Both anchors
        // use the same origin as the text editor's inline file chips.
        let center = if input.native() {
            frame
                .cards
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.x - TEXT_INSET)
        } else {
            frame
                .chips
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.left + c.width * 0.5)
        };
        let Some(center) = center else {
            return Ok(());
        };
        let Some(file) = input.files.iter().find(|f| f.id == id) else {
            return Ok(());
        };
        let Some(info) = thumbnails.info(id) else {
            return Ok(());
        };
        let scale = frame.scale;
        let contents = line.details(file, info, scale);
        tooltip.visible = Some(Popup::open(
            events,
            parent,
            canvas,
            frame,
            &contents,
            Some(center),
            info.picture.as_ref(),
        )?);
        Ok(())
    }
}

impl Popup {
    /// Menus and questions need a keyboard target. An X11 override-redirect
    /// surface has no window manager to handle an activation request.
    pub fn focus(window: &Window) -> Result<()> {
        if crate::wayland() {
            window.focus_window();
            return Ok(());
        }
        #[cfg(any(windows, target_os = "macos"))]
        crate::focus::activate(window);
        #[cfg(target_os = "linux")]
        {
            use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
            let id = crate::placement::x11_id(window)?;
            let (conn, _) = x11rb::connect(None)?;
            conn.set_input_focus(InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }

    pub fn appearance(&mut self, appearance: crate::render::Appearance) {
        self.frame.appearance = appearance;
        self.window.request_redraw();
    }

    pub fn redraw(&mut self) -> Result<()> {
        self.submitted = self.canvas.draw_frame(&self.frame)?;
        Ok(())
    }

    /// Refresh an existing non-activating picker only. No attachment,
    /// tray menu or question may inherit another window's input focus.
    pub fn update_panel(
        &mut self,
        parent: &Window,
        parent_frame: &Frame,
        contents: &Contents,
        previous_ink: &[u8],
    ) -> Result<bool> {
        let scale = parent_frame.scale;
        let size = PhysicalSize::new(contents.width, contents.height);
        let previous = self.canvas.panel_size();
        if self.frame.scale != scale || previous.width != size.width {
            if !crate::wayland() {
                self.window.set_visible(false);
            }
            return Ok(false);
        }
        let mut sample = self.frame.panel_sample;
        if size != previous {
            if !crate::wayland() {
                let position = Self::position(parent, &self.canvas, size, scale, None)?;
                // AppKit refreshes its own live crop after a resize.
                // Only a pre-map desktop sample can run out of pixels.
                if self.frame.blend != crate::render::DesktopBlend::Live
                    && !cfg!(target_os = "macos")
                {
                    // Never capture a mapped menu or stretch a sample
                    // when changing sides near the edge of a monitor.
                    sample = sample.and_then(|s| s.crop(position, size));
                    if sample.is_none() {
                        self.window.set_visible(false);
                        return Ok(false);
                    }
                }
                self.canvas.place_window(
                    &self.window,
                    &crate::placement::Placement {
                        position,
                        size,
                        scale,
                    },
                )?;
            }
            self.canvas.resize_panel(size, scale)?;
        }
        // A reused picker might follow a different panel type. Only its
        // surface properties survive. Recompute gestures and highlights
        // from the current choices before presenting.
        self.frame = Frame {
            scale,
            // A hidden picker can outlive an appearance change.
            appearance: parent_frame.appearance,
            info: contents.info,
            blend: self.frame.blend,
            matte: self.frame.matte,
            panel_sample: sample,
            ..Default::default()
        };
        self.canvas
            .renderer
            .update_changed(previous_ink, &contents.mask);
        self.submitted = false;
        Ok(true)
    }

    // Both surfaces use the existing device and font system. An inspector
    // is centered on its attachment. The command list stays centered
    // over the editor even when the list is wider than its text field.
    pub fn open(
        events: &ActiveEventLoop,
        parent: &Arc<Window>,
        canvas: &Canvas,
        parent_frame: &Frame,
        contents: &Contents,
        center: Option<f32>,
        photo: Option<&image::RgbaImage>,
    ) -> Result<Self> {
        let size = PhysicalSize::new(contents.width, contents.height);
        let scale = parent_frame.scale;
        let mut frame = Frame {
            scale,
            appearance: parent_frame.appearance,
            info: contents.info,
            ..Default::default()
        };
        #[cfg(target_os = "linux")]
        if crate::wayland() {
            frame.matte = true;
            parent.request_redraw();
            return Ok(Self {
                window: parent.clone(),
                canvas: canvas.inline(size, &contents.mask, photo),
                frame,
                submitted: false,
            });
        }
        let at = Self::position(parent, canvas, size, scale, center)?;
        let window = Self::window(events, at, size, false, center.is_some())?;
        let canvas = canvas.detail(window.clone(), &contents.mask, photo, &mut frame)?;
        Self::present(window, canvas, frame)
    }

    fn position(
        parent: &Window,
        canvas: &Canvas,
        size: PhysicalSize<u32>,
        scale: f32,
        center: Option<f32>,
    ) -> Result<PhysicalPosition<i32>> {
        let origin = parent.inner_position()?;
        let monitor = parent.current_monitor().context("no monitor for popup")?;
        let [left, top, right, bottom] = canvas.panel_bounds(&monitor);
        // Match the editor's separate pixel rounding for the inset and
        // attachment. Only a centered popup needs the native window width.
        let anchor = match center {
            Some(x) => (TEXT_INSET * scale).round() as i32 + (x * scale).round() as i32,
            None => parent.inner_size().width as i32 / 2,
        };
        let x = origin.x + anchor - size.width as i32 / 2;
        let above = origin.y + (ABOVE * scale).round() as i32 - size.height as i32;
        let below = origin.y + (BELOW * scale).round() as i32;
        let y = if above < top { below } else { above };
        Ok(PhysicalPosition::new(
            x.clamp(left, (right - size.width as i32).max(left)),
            y.clamp(top, (bottom - size.height as i32).max(top)),
        ))
    }

    pub fn window(
        events: &ActiveEventLoop,
        at: PhysicalPosition<i32>,
        size: PhysicalSize<u32>,
        active: bool,
        attachment: bool,
    ) -> Result<Arc<Window>> {
        let attrs = Window::default_attributes()
            .with_title(if active {
                "CyberHand menu"
            } else if attachment {
                "CyberHand attachment"
            } else {
                "CyberHand commands"
            })
            .with_active(active)
            .with_visible(false)
            .with_position(at)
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
                .with_drag_and_drop(false)
        };
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::x11::{WindowAttributesExtX11, WindowType};
            attrs
                .with_x11_window_type(vec![if active {
                    WindowType::PopupMenu
                } else {
                    WindowType::Tooltip
                }])
                .with_override_redirect(true)
        };
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs.with_accepts_first_mouse(true).with_has_shadow(false)
        };
        let window = Arc::new(events.create_window(attrs)?);
        #[cfg(windows)]
        if !active {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() {
                // SAFETY: This thread owns the HWND. The command panel
                // accepts pointer input without stealing the IME focus.
                unsafe {
                    let hwnd = handle.hwnd.get() as _;
                    let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                    SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE as i32);
                }
            }
        }
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
            window.set_outer_position(at);
        }
        anyhow::ensure!(window.inner_size() == size, "popup resized during creation");
        Ok(window)
    }

    pub fn present(window: Arc<Window>, mut canvas: Canvas, frame: Frame) -> Result<Self> {
        let submitted = canvas.draw_frame(&frame)?;
        crate::focus::present(&window)?;
        window.request_redraw();
        Ok(Self {
            window,
            canvas,
            frame,
            submitted,
        })
    }
}
