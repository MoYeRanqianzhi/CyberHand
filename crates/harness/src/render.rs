//! The material, logo, caret and controls share one draw. The text mask is
//! updated only when the line changes, independently of the animated glass.
use crate::{
    glass::Backdrop,
    input::{Action, Line},
    placement::{
        BUTTON_RADIUS, CONTROL_INSET, CORNER, GLASS_HEIGHT, SHADOW, center_y, text_origin,
    },
};
use anyhow::{Context, Result, bail};
use std::sync::Arc;
use wgpu::*;
use winit::{dpi::PhysicalSize, window::Window};

#[cfg(windows)]
mod composition;
#[cfg(windows)]
mod contrast;
#[cfg(any(test, target_os = "linux"))]
mod offscreen;
#[cfg(target_os = "linux")]
mod x11;

pub fn instance() -> Instance {
    let options = InstanceDescriptor::new_without_display_handle();
    #[cfg(windows)]
    let options = {
        let mut options = options;
        // A regular HWND swap chain discards alpha. Use DirectComposition
        // and the system compiler so the window needs no extra DLLs.
        options.backend_options.dx12.presentation_system = Dx12SwapchainKind::DxgiFromVisual;
        options.backend_options.dx12.shader_compiler = Dx12Compiler::Fxc;
        options
    };
    Instance::new(options)
}

async fn adapter(instance: &Instance, surface: Option<&Surface<'_>>) -> Result<Adapter> {
    Ok(instance
        .request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::LowPower,
            compatible_surface: surface,
            ..Default::default()
        })
        .await?)
}

pub struct Canvas {
    presentation: Presentation,
    pub renderer: Renderer,
}

enum Presentation {
    Native {
        surface: Surface<'static>,
        #[cfg(windows)]
        composition: Option<composition::Composition>,
        config: SurfaceConfiguration,
    },
    #[cfg(target_os = "linux")]
    X11(Box<x11::ArgbWindow>),
}

impl Canvas {
    pub async fn new(
        window: Arc<Window>,
        line: &Line,
        bg: &Backdrop,
        frame: &mut Frame,
    ) -> Result<Self> {
        let instance = instance();
        let size = window.inner_size();
        #[cfg(windows)]
        let composition =
            composition::Composition::attach(window.clone(), frame.scale, line.height)
                .map_err(|e| eprintln!("Live desktop blur unavailable: {e}"))
                .ok();
        #[cfg(windows)]
        let surface = if let Some(layers) = &composition {
            // SAFETY: Canvas drops the surface before the owning composition,
            // and locals are dropped in reverse order on early return.
            let surface = unsafe { instance.create_surface_unsafe(layers.surface_target())? };
            frame.live = true;
            surface
        } else {
            instance.create_surface(window)?
        };
        #[cfg(windows)]
        let adapter = adapter(&instance, Some(&surface)).await?;
        #[cfg(target_os = "linux")]
        let (surface, adapter) = {
            // Some software Vulkan drivers accept an ARGB surface but
            // present only to 24-bit windows. EGL surfaces can also be
            // opaque-only. Preserve the same shader and let X11 composite
            // its pixels on these devices. Hardware Vulkan stays zero-copy.
            let gpu = adapter(&instance, None).await?;
            let info = gpu.get_info();
            if info.device_type == DeviceType::Cpu || info.backend == Backend::Gl {
                let renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm, line, bg).await?;
                let screen = x11::ArgbWindow::new(&window, &renderer)?;
                return Ok(Self {
                    presentation: Presentation::X11(Box::new(screen)),
                    renderer,
                });
            }
            let surface = instance.create_surface(window)?;
            (surface, gpu)
        };
        let caps = surface.get_capabilities(&adapter);
        let height = size.height + if frame.live { line.height } else { 0 };
        let mut config = surface
            .get_default_config(&adapter, size.width, height)
            .context("graphics device cannot present to this window")?;
        // The shader mixes display-referred colors with the desktop. An
        // sRGB render attachment would apply a second transfer function.
        config.format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm))
            .context("no 8-bit desktop surface")?;
        config.alpha_mode = [
            CompositeAlphaMode::PreMultiplied,
            CompositeAlphaMode::Inherit,
        ]
        .into_iter()
        .find(|a| caps.alpha_modes.contains(a))
        .context("a composited desktop with transparent windows is required")?;
        let renderer = Renderer::new(adapter, config.format, line, bg).await?;
        surface.configure(&renderer.device, &config);
        Ok(Self {
            presentation: Presentation::Native {
                surface,
                #[cfg(windows)]
                composition,
                config,
            },
            renderer,
        })
    }

    // Reuse the graphics device, shaders and initial defocused field when
    // moving across displays. Only pixel-sized resources depend on DPI.
    pub fn resize(&mut self, size: PhysicalSize<u32>, line: &Line, frame: &Frame) -> Result<()> {
        self.renderer.resize_text(line);
        match &mut self.presentation {
            Presentation::Native {
                surface,
                config,
                #[cfg(windows)]
                composition,
            } => {
                config.width = size.width;
                config.height = size.height + if frame.live { line.height } else { 0 };
                surface.configure(&self.renderer.device, config);
                #[cfg(windows)]
                if let Some(layers) = composition {
                    layers.resize(size, frame.scale, line.height)?;
                }
            }
            #[cfg(target_os = "linux")]
            Presentation::X11(layer) => layer.resize(size, &self.renderer)?,
        }
        Ok(())
    }

    pub fn draw(&mut self, state: &Frame) -> Result<()> {
        let (surface, config) = match &mut self.presentation {
            Presentation::Native {
                surface, config, ..
            } => (surface, config),
            #[cfg(target_os = "linux")]
            Presentation::X11(window) => return window.draw(&self.renderer, state),
        };
        let frame = match surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => return Ok(()),
            CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.renderer.device, config);
                return Ok(());
            }
            _ => bail!("lost the desktop graphics surface"),
        };
        let encoder = self.renderer.encode(&frame.texture, state);
        self.renderer.queue.submit([encoder.finish()]);
        frame.present();
        Ok(())
    }
}

/// Positions in this structure, including selection endpoints and the cursor,
/// are physical pixels. Only the shader converts to logical dimensions.
#[derive(Default)]
pub struct Frame {
    pub scale: f32,
    pub seconds: f32,
    pub caret: f32,
    pub anchor: f32,
    pub blink: f32,
    pub hover: f32,
    pub filled: bool,
    pub voice: f32,
    pub badge_width: f32,
    pub file_hover: f32,
    pub ripple: f32,
    pub composition: [f32; 2],
    pub action: Action,
    pub live: bool,
}

pub struct Renderer {
    device: Device,
    queue: Queue,
    pipeline: RenderPipeline,
    bindings: BindGroup,
    uniforms: Buffer,
    text: Texture,
    backdrop: Texture,
}

impl Renderer {
    async fn new(
        adapter: Adapter,
        format: TextureFormat,
        line: &Line,
        bg: &Backdrop,
    ) -> Result<Self> {
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                memory_hints: MemoryHints::MemoryUsage,
                required_limits: Limits::downlevel_defaults(),
                ..Default::default()
            })
            .await?;
        let module = device.create_shader_module(include_wgsl!("glass.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Harness glass"),
            layout: None,
            vertex: VertexState {
                module: &module,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&BufferDescriptor {
            label: Some("Glass frame"),
            size: size_of::<[f32; 28]>() as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let backdrop = Self::texture(
            &device,
            "Defocused backdrop",
            bg.width,
            bg.height,
            TextureFormat::Rgba8Unorm,
        );
        queue.write_texture(
            backdrop.as_image_copy(),
            &bg.rgba,
            TexelCopyBufferLayout {
                bytes_per_row: Some(4 * bg.width),
                ..Default::default()
            },
            backdrop.size(),
        );
        let (text, bindings) = Self::inputs(&device, &pipeline, &uniforms, &backdrop, line);
        let renderer = Self {
            device,
            queue,
            pipeline,
            bindings,
            uniforms,
            text,
            backdrop,
        };
        renderer.update_text(line);
        Ok(renderer)
    }

    fn texture(
        device: &Device,
        label: &str,
        width: u32,
        height: u32,
        format: TextureFormat,
    ) -> Texture {
        device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    fn resize_text(&mut self, line: &Line) {
        (self.text, self.bindings) = Self::inputs(
            &self.device,
            &self.pipeline,
            &self.uniforms,
            &self.backdrop,
            line,
        );
        self.update_text(line);
    }

    fn inputs(
        device: &Device,
        pipeline: &RenderPipeline,
        uniforms: &Buffer,
        backdrop: &Texture,
        line: &Line,
    ) -> (Texture, BindGroup) {
        let text = Self::texture(
            device,
            "Ink",
            line.width,
            line.height,
            TextureFormat::R8Unorm,
        );
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Glass inputs"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&text.create_view(&Default::default())),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(
                        &backdrop.create_view(&Default::default()),
                    ),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        (text, bindings)
    }

    pub fn update_text(&self, line: &Line) {
        self.queue.write_texture(
            self.text.as_image_copy(),
            &line.mask,
            TexelCopyBufferLayout {
                bytes_per_row: Some(line.width),
                ..Default::default()
            },
            self.text.size(),
        );
    }

    fn encode(&self, target: &Texture, f: &Frame) -> CommandEncoder {
        let height = target.height() - if f.live { self.text.height() } else { 0 };
        let [text_x, text_y] = text_origin(height, f.scale, self.text.height());
        // The first four rows contain pixel coordinates and state. Send the
        // logical dimensions separately so hit testing and the clip share
        // exactly the same layout as the shader.
        let data: [f32; 28] = [
            target.width() as f32,
            height as f32,
            f.scale,
            f.seconds,
            f.caret,
            f.anchor,
            f.blink,
            f.hover,
            u8::from(f.filled) as f32,
            f.voice,
            f.composition[0],
            f.composition[1],
            f.action as u32 as f32,
            u8::from(f.live) as f32,
            text_x,
            text_y,
            center_y(height, f.scale),
            SHADOW,
            GLASS_HEIGHT * 0.5,
            CORNER,
            CONTROL_INSET,
            BUTTON_RADIUS,
            f.badge_width,
            f.file_hover,
            f.ripple,
            crate::placement::REMOVE_INSET,
            0.,
            0.,
        ];
        self.queue
            .write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&data));
        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder
    }
}

#[cfg(test)]
mod tests;
