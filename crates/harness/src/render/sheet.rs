//! Opaque, resizable settings window. It never samples the desktop or
//! needs a timer for the glass animation. Share the input's device when
//! available and allocate a single upload texture for the current size.
use super::{Graphics, adapter, instance};
use anyhow::{Context, Result, bail, ensure};
use std::sync::{Arc, atomic::Ordering};
use wgpu::*;
use winit::{dpi::PhysicalSize, window::Window};

pub(crate) struct Sheet {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Device,
    queue: Queue,
    blit: util::TextureBlitter,
    texture: Option<Texture>,
}

impl Sheet {
    pub async fn new(window: Arc<Window>, cached: Option<&Graphics>) -> Result<Self> {
        let cached = cached.filter(|g| !g.lost.load(Ordering::Acquire));
        let instance = cached.map_or_else(instance, |g| g.instance.clone());
        let surface = instance.create_surface(window)?;
        let (adapter, device, queue) =
            if let Some(g) = cached.filter(|g| g.adapter.is_surface_supported(&surface)) {
                (g.adapter.clone(), g.device.clone(), g.queue.clone())
            } else {
                let adapter = adapter(&instance, Some(&surface)).await?;
                let (device, queue) = adapter
                    .request_device(&DeviceDescriptor {
                        memory_hints: MemoryHints::MemoryUsage,
                        required_limits: Limits {
                            max_texture_dimension_2d: adapter
                                .limits()
                                .max_texture_dimension_2d
                                .min(8192),
                            ..Limits::downlevel_webgl2_defaults()
                        },
                        ..Default::default()
                    })
                    .await?;
                (adapter, device, queue)
            };
        let config = surface
            .get_default_config(&adapter, 1, 1)
            .context("no presentation surface for model settings")?;
        let blit = util::TextureBlitter::new(&device, config.format);
        Ok(Self {
            surface,
            config,
            device,
            queue,
            blit,
            texture: None,
        })
    }

    pub fn present(
        &mut self,
        window: &Window,
        size: PhysicalSize<u32>,
        pixels: &[u8],
    ) -> Result<()> {
        let (w, h) = (size.width, size.height);
        ensure!(
            w.max(h) <= self.device.limits().max_texture_dimension_2d,
            "settings window exceeds GPU limits"
        );
        if self.texture.is_none() || self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
            // Match the surface transfer function. The rasterizer already
            // produced display colors, so the copy must not brighten them.
            let format = if self.config.format.is_srgb() {
                TextureFormat::Rgba8UnormSrgb
            } else {
                TextureFormat::Rgba8Unorm
            };
            self.texture = Some(self.device.create_texture(&TextureDescriptor {
                label: Some("Provider settings"),
                size: Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            }));
        }
        let frame = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => t,
            CurrentSurfaceTexture::Occluded => return Ok(()),
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                window.request_redraw();
                return Ok(());
            }
            _ => bail!("lost settings window surface"),
        };
        let src = self.texture.as_ref().unwrap();
        self.queue.write_texture(
            src.as_image_copy(),
            pixels,
            TexelCopyBufferLayout {
                bytes_per_row: Some(w * 4),
                ..Default::default()
            },
            src.size(),
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.blit.copy(
            &self.device,
            &mut encoder,
            &src.create_view(&Default::default()),
            &frame.texture.create_view(&Default::default()),
        );
        self.queue.submit([encoder.finish()]);
        window.pre_present_notify();
        frame.present();
        Ok(())
    }
}
