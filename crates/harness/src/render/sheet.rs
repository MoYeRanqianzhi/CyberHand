//! Resizable glass for the catalog. A form can have hundreds of hit
//! targets but only needs two textures the size of the visible viewport.
//! The popup compositor supplies the blur and adaptive ink while idle.
use super::{Backdrop, Canvas, Frame, Graphics, Line, Renderer};
use anyhow::{Result, ensure};
use std::sync::Arc;
use wgpu::{Device, TexelCopyBufferLayout, Texture, TextureFormat};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    window::Window,
};

pub(crate) struct Sheet {
    canvas: Canvas,
    frame: Frame,
    size: PhysicalSize<u32>,
    // Sample validity follows physical desktop pixels. The form can
    // reduce its logical scale on a small work area without moving.
    sample: Option<(PhysicalPosition<i32>, PhysicalSize<u32>)>,
}

impl Sheet {
    pub fn style(&mut self, appearance: super::Appearance, lights: Option<super::traffic::Lights>) {
        self.frame.appearance = appearance;
        self.frame.lights = lights;
    }

    pub async fn new(
        window: Arc<Window>,
        cached: Option<&Graphics>,
        line: &Line,
        scale: f32,
    ) -> Result<Self> {
        let size = window.inner_size();
        let mut frame = Frame {
            info: Frame::SHEET,
            scale,
            ..Frame::default()
        };
        // Native blur or a live per-window sample can start after mapping.
        // Never borrow a previous window's image in settings-only mode.
        let canvas = Canvas::new(window, line, &Backdrop::empty(), &mut frame, cached).await?;
        Ok(Self {
            canvas,
            frame,
            size,
            sample: None,
        })
    }

    /// Only sample an unmapped window. Moving or resizing it later must
    /// never paint an old desktop over the new position, or feed labels
    /// and credential placeholders back through the optical pass.
    pub fn prepare(&mut self, window: &Window) {
        if self.frame.live() || crate::wayland() || cfg!(target_os = "macos") {
            return;
        }
        let bg = Backdrop::behind(window, self.frame.scale);
        self.sample = window
            .inner_position()
            .ok()
            .filter(|_| bg.width > 1)
            .map(|origin| (origin, window.inner_size()));
        self.frame.matte = self.sample.is_none();
        self.canvas.renderer.update_background(&bg);
    }

    pub fn discard_sample(&mut self) {
        // AppKit streams stop on occlusion. A hidden sheet can outlive
        // them without another present() to consume the clear event.
        // Release the GPU sample now and leave the edit buffer intact.
        #[cfg(target_os = "macos")]
        if self.canvas.renderer.backdrop.width() > 1 {
            self.canvas.renderer.update_background(&Backdrop::empty());
        }
        if self.sample.take().is_some() {
            // Dropping the binding matters for a parked form. It can keep
            // an unsaved draft for hours but needs no old desktop pixels.
            self.frame.matte = true;
            self.canvas.renderer.update_background(&Backdrop::empty());
        }
    }

    pub fn moved(&mut self, window: &Window) {
        if let Some((origin, _)) = self.sample
            && window.inner_position().ok() != Some(origin)
        {
            self.discard_sample();
            window.request_redraw();
        }
    }

    pub fn present(
        &mut self,
        window: &Window,
        line: &Line,
        pixels: &[u8],
        scale: f32,
    ) -> Result<()> {
        let size = PhysicalSize::new(line.width, line.height);
        if size != self.size || self.frame.scale != scale {
            self.frame
                .check_sheet_size(&self.canvas.renderer.gpu.device, line)?;
            // On a high-DPI display the first layout can select a
            // smaller scale than the monitor. The desktop sample is
            // still exact unless its physical footprint changed.
            if self.sample.is_some_and(|(_, sampled)| sampled != size) {
                self.discard_sample();
            }
            self.frame.scale = scale;
            self.size = size;
            self.canvas.resize(size, line, &self.frame)?;
        } else {
            self.canvas.renderer.update_text(line);
        }
        self.canvas.renderer.update_sheet(pixels);
        window.pre_present_notify();
        self.canvas.draw(&self.frame)
    }
}

impl Frame {
    pub(super) fn check_sheet_size(&self, device: &Device, line: &Line) -> Result<()> {
        // The live compositor reads a second, equally tall ink strip.
        // Validate before creating any texture, both on first open and
        // after a monitor change. GLES may allow less than the 8192 cap.
        let limit = device.limits().max_texture_dimension_2d;
        ensure!(
            line.width <= limit && line.height <= if self.live() { limit / 2 } else { limit },
            "settings window exceeds GPU limits"
        );
        Ok(())
    }
}

impl Renderer {
    // A form never displays attachment thumbnails. Reuse their binding
    // for the premultiplied controls so the glass pass and native shaders
    // remain identical for standalone and resident windows.
    pub(super) fn sheet_layer(device: &Device, line: &Line) -> Texture {
        Self::texture(
            device,
            "Settings controls",
            line.width,
            line.height,
            TextureFormat::Rgba8Unorm,
        )
    }

    pub(super) fn update_sheet(&self, pixels: &[u8]) {
        self.gpu.queue.write_texture(
            self.photos.as_image_copy(),
            pixels,
            TexelCopyBufferLayout {
                bytes_per_row: Some(self.photos.width() * 4),
                ..Default::default()
            },
            self.photos.size(),
        );
    }
}
