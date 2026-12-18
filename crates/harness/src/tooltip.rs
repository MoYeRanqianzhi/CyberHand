//! A delayed, non-activating inspector. The popup owns only its small
//! presentation surface. It is discarded on edit, leave or focus change.
use crate::{
    Preview,
    placement::{TEXT_INSET, work_area},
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

struct Popup {
    window: Arc<Window>,
    canvas: Canvas,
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
        let Some(chip) = frame.chips.iter().find(|c| c.id == id) else {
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
        let size = PhysicalSize::new(contents.width, contents.height);
        let origin = parent.inner_position()?;
        let monitor = parent
            .current_monitor()
            .context("no monitor for attachment details")?;
        let m = monitor.position();
        let extent = monitor.size();
        let [left, top, right, bottom] = work_area(&monitor).unwrap_or([
            m.x,
            m.y,
            m.x + extent.width as i32,
            m.y + extent.height as i32,
        ]);
        let x = origin.x + ((TEXT_INSET + chip.left + chip.width * 0.5) * scale).round() as i32
            - size.width as i32 / 2;
        let above = origin.y + (27. * scale).round() as i32 - size.height as i32;
        let below = origin.y + (117. * scale).round() as i32;
        let y = if above < top { below } else { above };
        let at = PhysicalPosition::new(
            x.clamp(left, (right - size.width as i32).max(left)),
            y.clamp(top, (bottom - size.height as i32).max(top)),
        );
        let attrs = Window::default_attributes()
            .with_title("CyberHand attachment")
            .with_active(false)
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
                .with_x11_window_type(vec![WindowType::Tooltip])
                .with_override_redirect(true)
        };
        let window = Arc::new(events.create_window(attrs)?);
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
            window.set_outer_position(at);
        }
        anyhow::ensure!(
            window.inner_size() == size,
            "attachment preview resized during creation"
        );
        let mut canvas = canvas.detail(window.clone(), &contents.mask, info.picture.as_ref())?;
        let frame = Frame {
            scale,
            info: contents.info,
            ..Default::default()
        };
        canvas.draw(&frame)?;
        window.set_visible(true);
        window.request_redraw();
        tooltip.visible = Some(Popup {
            window,
            canvas,
            frame,
        });
        Ok(())
    }
}
