//! A delayed, non-activating inspector. The popup owns only its small
//! presentation surface. It is discarded on edit, leave or focus change.
use crate::{
    Preview,
    placement::{TEXT_INSET, usable},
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

pub struct Contents {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    pub info: [f32; 2],
}

pub struct Popup {
    pub window: Arc<Window>,
    pub canvas: Canvas,
    frame: Frame,
}

#[derive(Default)]
pub struct Tooltip {
    waiting: Option<(u64, Instant)>,
    visible: Option<Popup>,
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
            scale,
            contents,
            Some(center),
            info.picture.as_ref(),
        )?);
        Ok(())
    }
}

impl Popup {
    pub fn redraw(&mut self) -> Result<()> {
        self.canvas.draw(&self.frame)
    }

    pub fn highlight(&mut self, y: f32) {
        self.frame.info[1] = -y;
        self.window.request_redraw();
    }

    // Both surfaces use the existing device and font system. An inspector
    // is centered on its attachment. The command list aligns to the text.
    pub fn open(
        events: &ActiveEventLoop,
        parent: &Window,
        canvas: &Canvas,
        scale: f32,
        contents: Contents,
        center: Option<f32>,
        photo: Option<&image::RgbaImage>,
    ) -> Result<Self> {
        let size = PhysicalSize::new(contents.width, contents.height);
        let origin = parent.inner_position()?;
        let monitor = parent.current_monitor().context("no monitor for popup")?;
        let [left, top, right, bottom] = usable(&monitor);
        let x = origin.x
            + (TEXT_INSET * scale).round() as i32
            + center.map_or(-(15. * scale).round() as i32, |x| {
                (x * scale).round() as i32 - size.width as i32 / 2
            });
        let above = origin.y + (27. * scale).round() as i32 - size.height as i32;
        let below = origin.y + (117. * scale).round() as i32;
        let y = if above < top { below } else { above };
        let at = PhysicalPosition::new(
            x.clamp(left, (right - size.width as i32).max(left)),
            y.clamp(top, (bottom - size.height as i32).max(top)),
        );
        let window = Self::window(events, at, size, false, center.is_some())?;
        Self::present(window, Some(canvas), scale, contents, photo, None)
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

    pub fn present(
        window: Arc<Window>,
        parent: Option<&Canvas>,
        scale: f32,
        contents: Contents,
        photo: Option<&image::RgbaImage>,
        line: Option<&mut crate::input::Line>,
    ) -> Result<Self> {
        let mut frame = Frame {
            scale,
            info: contents.info,
            ..Default::default()
        };
        let mut canvas = if let Some(parent) = parent {
            parent.detail(window.clone(), &contents.mask, photo, &mut frame)?
        } else {
            // A tray menu can be the only mapped window. Allocate a device
            // on demand and release it along with this temporary surface.
            let bg = crate::glass::Backdrop::behind(&window, scale)?;
            let line = line.context("missing menu text")?;
            line.width = contents.width;
            line.height = contents.height;
            line.mask = contents.mask;
            pollster::block_on(Canvas::new(window.clone(), line, &bg, &mut frame))?
        };
        canvas.draw(&frame)?;
        window.set_visible(true);
        window.request_redraw();
        Ok(Self {
            window,
            canvas,
            frame,
        })
    }
}
