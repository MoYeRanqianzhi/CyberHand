//! The material, logo, caret and controls share a pass. The text mask is
//! updated only when the line changes, independently of the animated glass.
use crate::{
    glass::{Backdrop, PanelSample},
    input::{Action, Line, MAX_FILES, VoiceUi},
    placement::{
        BUTTON_RADIUS, CARD_SIDE, CONTROL_INSET, CORNER, Card, Chip, GLASS_HEIGHT, HistoryBar,
        MAX_CARDS, POPUP_CORNER, POPUP_INSET, Pages, SHADOW, SPEECH_OFFSET, center_y, text_origin,
        toolbar_uniforms,
    },
    thumbnail::SIDE,
};
use anyhow::{Context, Result, bail};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use wgpu::*;
use winit::{dpi::PhysicalSize, monitor::MonitorHandle, window::Window};

pub(crate) mod activation;
#[cfg(windows)]
mod composition;
#[cfg(windows)]
mod contrast;
mod damage;
pub(crate) use damage::MenuDamage;
#[cfg(any(test, target_os = "linux"))]
mod offscreen;
mod region;
pub(super) mod sheet;
pub(crate) mod traffic;
#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "macos")]
fn instance() -> Instance {
    let mut options = InstanceDescriptor::new_without_display_handle();
    options.backends = Backends::METAL;
    Instance::new(options)
}

#[cfg(windows)]
fn instance() -> Instance {
    let mut options = InstanceDescriptor::new_without_display_handle();
    // A regular HWND swap chain discards alpha. Use DirectComposition
    // and keep the backend on the system's shader model 5.1 compiler.
    options.backend_options.dx12.presentation_system = Dx12SwapchainKind::DxgiFromVisual;
    options.backend_options.dx12.shader_compiler = Dx12Compiler::Fxc;
    Instance::new(options)
}

#[cfg(target_os = "linux")]
fn instance() -> Instance {
    // Discovery can load EGL even when Vulkan wins. Unloading Mesa while
    // a driver still owns thread-local destructors can crash on thread
    // exit or register LLVM options twice on reopen. Keep the loader for
    // the process lifetime. Window surfaces are still short-lived.
    static INSTANCE: std::sync::OnceLock<Instance> = std::sync::OnceLock::new();
    INSTANCE
        .get_or_init(|| Instance::new(InstanceDescriptor::new_without_display_handle()))
        .clone()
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

// Only the device and compiled program survive an editor dismissal.
// Text, thumbnails, desktop samples and presentation surfaces belong to
// individual windows. Keeping the program avoids a driver/compiler cold
// start on every shortcut without rendering a single frame while hidden.
#[derive(Clone)]
pub struct Graphics {
    instance: Instance,
    adapter: Adapter,
    format: TextureFormat,
    device: Device,
    queue: Queue,
    pipeline: RenderPipeline,
    #[cfg(target_os = "linux")]
    software_gl: bool,
    lost: Arc<AtomicBool>,
}

pub struct Canvas {
    presentation: Presentation,
    // Native windows share one logical outline and per-platform input regions. Inline
    // panels share the Wayland surface and must never open an X display.
    input: Option<region::InputRegion>,
    pub renderer: Renderer,
}

enum Presentation {
    // Wayland presents the menu inside the editor. Other desktops use
    // separate windows and never need a texture-only presentation.
    #[cfg(target_os = "linux")]
    Inline(Option<Texture>),
    Native {
        surface: Surface<'static>,
        #[cfg(target_os = "macos")]
        // A crop belongs to one visible native window. A reused device
        // or popup renderer must never inherit the parent window's feed.
        backdrop: Option<cyberhand_computer_use::desktop::WindowBackdrop>,
        #[cfg(windows)]
        composition: Option<composition::Composition>,
        config: SurfaceConfiguration,
    },
    #[cfg(target_os = "linux")]
    X11(Box<x11::ArgbWindow>),
}

impl Canvas {
    /// Keep the editor center or the picker's facing edge fixed. Separate
    /// resize and move requests can briefly put the wrong button under a
    /// click. Preserve focus and stacking throughout the geometry change.
    pub fn place_window(
        &self,
        window: &Window,
        layout: &crate::placement::Placement,
    ) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let _ = window.request_inner_size(layout.size);
            window.set_outer_position(layout.position);
            Ok(())
        }
        #[cfg(target_os = "linux")]
        {
            self.input
                .as_ref()
                .context("missing X11 input region")?
                .display
                .place_editor(window, layout)
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPos,
            };
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
                anyhow::bail!("expected a Win32 window");
            };
            // SAFETY: The calling UI thread owns this undecorated HWND.
            // Client and window bounds coincide in physical pixels.
            let ok = unsafe {
                SetWindowPos(
                    raw.hwnd.get() as _,
                    std::ptr::null_mut(),
                    layout.position.x,
                    layout.position.y,
                    layout.size.width as i32,
                    layout.size.height as i32,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(())
        }
    }

    pub async fn new(
        window: Arc<Window>,
        line: &Line,
        bg: &Backdrop,
        frame: &mut Frame,
        cached: Option<&Graphics>,
    ) -> Result<Self> {
        let cached = cached.filter(|gpu| !gpu.lost.load(Ordering::Acquire));
        let instance = cached.map_or_else(instance, |gpu| gpu.instance.clone());
        let size = window.inner_size();
        let input = (!crate::wayland())
            .then(|| region::InputRegion::new(window.clone(), size))
            .transpose()?;
        #[cfg(windows)]
        let composition =
            composition::Composition::attach(window.clone(), frame.scale, line.height, None)
                .map_err(|e| eprintln!("Live desktop blur unavailable: {e}"))
                .ok();
        #[cfg(windows)]
        let surface = if let Some(layers) = &composition {
            // SAFETY: Canvas drops the surface before the owning composition,
            // and locals are dropped in reverse order on early return.
            let surface = unsafe { instance.create_surface_unsafe(layers.surface_target())? };
            frame.blend = DesktopBlend::Live;
            surface
        } else {
            instance.create_surface(window)?
        };
        #[cfg(target_os = "macos")]
        let (surface, backdrop) = {
            let snip = frame.info == Frame::SNIP;
            let surface = crate::macos::surface(&instance, &window, snip)?;
            let backdrop = if snip {
                None
            } else {
                frame.blend = DesktopBlend::Sampled;
                Some(crate::macos::background(&window)?)
            };
            (surface, backdrop)
        };
        #[cfg(any(windows, target_os = "macos"))]
        let adapter = match cached {
            Some(gpu) if gpu.adapter.is_surface_supported(&surface) => gpu.adapter.clone(),
            _ => adapter(&instance, Some(&surface)).await?,
        };
        #[cfg(target_os = "linux")]
        let (surface, adapter) = if crate::wayland() {
            // Wayland has a composited surface even on a software
            // renderer. Select a device that can present to that surface
            // without consulting X11 visuals or sampling the desktop.
            frame.matte = true;
            let surface = instance.create_surface(window)?;
            let gpu = match cached {
                Some(gpu) if gpu.adapter.is_surface_supported(&surface) => gpu.adapter.clone(),
                _ => adapter(&instance, Some(&surface)).await?,
            };
            (surface, gpu)
        } else {
            // Some software Vulkan drivers accept an ARGB surface but
            // present only to 24-bit windows. EGL surfaces can also be
            // opaque-only. Preserve the same shader and let X11 composite
            // its pixels on these devices. On an uncomposited screen,
            // present the resolved desktop color inside the window shape.
            let mut gpu = match cached {
                Some(gpu) => gpu.adapter.clone(),
                None => adapter(&instance, None).await?,
            };
            // Prefer a stable EGL renderer over software Vulkan. On
            // Mesa 22 lavapipe a small animated surface retained several
            // MiB per frame even with a single submission in flight.
            if gpu.get_info().device_type == DeviceType::Cpu
                && gpu.get_info().backend == Backend::Vulkan
                && let Some(gl) = instance
                    .enumerate_adapters(Backends::GL)
                    .await
                    .into_iter()
                    .next()
            {
                gpu = gl;
            }
            let display = &input.as_ref().context("missing X11 input region")?.display;
            let info = gpu.get_info();
            if info.device_type == DeviceType::Cpu || info.backend == Backend::Gl || !display.alpha
            {
                let gpu = Graphics::get(instance, gpu, TextureFormat::Bgra8Unorm, cached).await?;
                let renderer = Renderer::new(gpu, line, bg, frame)?;
                let screen = display.attach(&window, &renderer, frame)?;
                return Ok(Self {
                    presentation: Presentation::X11(Box::new(screen)),
                    input,
                    renderer,
                });
            }
            let surface = instance.create_surface(window)?;
            if !gpu.is_surface_supported(&surface) {
                gpu = adapter(&instance, Some(&surface)).await?;
            }
            (surface, gpu)
        };
        let caps = surface.get_capabilities(&adapter);
        let height = size.height + if frame.live() { line.height } else { 0 };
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
            // wgpu's Metal backend advertises PostMultiplied as its
            // transparent CAMetalLayer mode. It sets isOpaque = false,
            // leaving Core Animation to composite our premultiplied plane.
            #[cfg(target_os = "macos")]
            CompositeAlphaMode::PostMultiplied,
        ]
        .into_iter()
        .find(|a| caps.alpha_modes.contains(a))
        .context("a composited desktop with transparent windows is required")?;
        // A Wayland menu sits on the same surface as the animated bar.
        // A direct copy can restore its static pixels to each new image.
        // Keep the two-pass shader path on render-only window systems.
        #[cfg(target_os = "linux")]
        if crate::wayland() && caps.usages.contains(TextureUsages::COPY_DST) {
            // Reading the cleared area under the editor also lets a
            // retained menu reset just the rows of a moving selection.
            config.usage |= caps.usages & (TextureUsages::COPY_DST | TextureUsages::COPY_SRC);
        }
        let gpu = Graphics::get(instance, adapter, config.format, cached).await?;
        let renderer = Renderer::new(gpu, line, bg, frame)?;
        surface.configure(&renderer.gpu.device, &config);
        Ok(Self {
            input,
            presentation: Presentation::Native {
                surface,
                #[cfg(target_os = "macos")]
                backdrop,
                #[cfg(windows)]
                composition,
                config,
            },
            renderer,
        })
    }

    // A transient preview shares the device, pipeline and atlas. It
    // presents only on expose and owns no independent animation clock.
    pub fn detail(
        &self,
        window: Arc<Window>,
        mask: &[u8],
        photo: Option<&image::RgbaImage>,
        frame: &mut Frame,
    ) -> Result<Self> {
        let size = window.inner_size();
        let input = (!crate::wayland())
            .then(|| region::InputRegion::new(window.clone(), size))
            .transpose()?;
        #[cfg(windows)]
        let composition = {
            let Presentation::Native { composition, .. } = &self.presentation;
            composition::Composition::attach(
                window.clone(),
                frame.scale,
                size.height,
                composition.as_ref(),
            )
            .ok()
        };
        #[cfg(windows)]
        if composition.is_some() {
            frame.blend = DesktopBlend::Live;
        }
        // A popup samples its own desktop region, never the pixels behind
        // the input bar. Native blur needs no second screen capture.
        frame.matte = crate::wayland();
        let bg = if cfg!(target_os = "macos") {
            // Start with no desktop content, including when child and
            // parent happen to have equal texture dimensions.
            Some(Backdrop::empty())
        } else if frame.live() || frame.matte {
            None
        } else {
            let (bg, sample) = Backdrop::panel(&window, frame.scale);
            frame.panel_sample = sample;
            Some(bg)
        };
        let renderer = self.renderer.detail(size, mask, photo, bg.as_ref());
        let instance = &renderer.gpu.instance;
        let presentation = match &self.presentation {
            #[cfg(target_os = "linux")]
            Presentation::Inline(_) => unreachable!("only a window can own a panel"),
            Presentation::Native { config, .. } => {
                #[cfg(windows)]
                let surface = if let Some(layers) = &composition {
                    // SAFETY: The popup keeps the composition handle alive
                    // until its presentation surface has been dropped.
                    unsafe { instance.create_surface_unsafe(layers.surface_target())? }
                } else {
                    instance.create_surface(window)?
                };
                #[cfg(target_os = "linux")]
                let surface = instance.create_surface(window)?;
                #[cfg(target_os = "macos")]
                let surface = crate::macos::surface(instance, &window, false)?;
                let mut config = config.clone();
                config.width = size.width;
                config.height = size.height * if frame.live() { 2 } else { 1 };
                surface.configure(&renderer.gpu.device, &config);
                #[cfg(target_os = "macos")]
                let backdrop = {
                    frame.blend = DesktopBlend::Sampled;
                    Some(crate::macos::background(&window)?)
                };
                Presentation::Native {
                    surface,
                    config,
                    #[cfg(target_os = "macos")]
                    backdrop,
                    #[cfg(windows)]
                    composition,
                }
            }
            #[cfg(target_os = "linux")]
            Presentation::X11(_) => Presentation::X11(Box::new(
                input
                    .as_ref()
                    .context("missing X11 input region")?
                    .display
                    .attach(&window, &renderer, frame)?,
            )),
        };
        Ok(Self {
            presentation,
            input,
            renderer,
        })
    }

    // Reuse the graphics device and shaders when moving across displays.
    // Only pixel-sized resources depend on DPI.
    pub fn resize(&mut self, size: PhysicalSize<u32>, line: &Line, frame: &Frame) -> Result<()> {
        if let Some(input) = &mut self.input {
            input.resize(size);
        }
        if frame.sheet() {
            self.renderer.photos = Renderer::sheet_layer(&self.renderer.gpu.device, line);
        }
        self.renderer.resize_text(line);
        match &mut self.presentation {
            #[cfg(target_os = "linux")]
            Presentation::Inline(_) => unreachable!("inline panels are rebuilt on resize"),
            Presentation::Native {
                surface,
                config,
                #[cfg(windows)]
                composition,
                ..
            } => {
                config.width = size.width;
                config.height = size.height + if frame.live() { line.height } else { 0 };
                surface.configure(&self.renderer.gpu.device, config);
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
        self.draw_frame(state).map(drop)
    }

    // A transiently unavailable swap chain is recoverable. A retained
    // picker still shows its previous pixels in that case, so it must
    // distinguish a skipped frame from a successful presentation.
    pub fn draw_frame(&mut self, state: &Frame) -> Result<bool> {
        // A region picker is a separate full-output window. The glass
        // silhouette would pass clicks to applications behind the photo.
        if state.info != Frame::SNIP
            && let Some(input) = &mut self.input
        {
            input.update(state)?;
        }
        self.present(state, None)
    }

    /// A Wayland toplevel has no global origin. Put transient choices and
    /// file previews on the same surface so they cannot cover the editor,
    /// move to a different display, or take the text field's focus.
    #[cfg(target_os = "linux")]
    pub fn inline(
        &self,
        size: PhysicalSize<u32>,
        mask: &[u8],
        photo: Option<&image::RgbaImage>,
    ) -> Self {
        let layer = match &self.presentation {
            Presentation::Native { config, .. }
                if config.usage.contains(TextureUsages::COPY_DST) && size.width <= config.width =>
            {
                Some(self.renderer.layer(size))
            }
            _ => None,
        };
        Self {
            presentation: Presentation::Inline(layer),
            input: None,
            renderer: self.renderer.detail(size, mask, photo, None),
        }
    }

    pub fn panel_size(&self) -> PhysicalSize<u32> {
        self.renderer.ink_size
    }

    // Prefer a window's existing X11 connection for the two synchronous
    // queries on the filter path. Cache neither the work area nor the
    // pointer position. Both can change between keystrokes.
    pub fn panel_bounds(&self, monitor: &MonitorHandle) -> [i32; 4] {
        #[cfg(target_os = "linux")]
        if let Some(input) = &self.input {
            return crate::placement::monitor_work_area(monitor, input.display.work_area());
        }
        crate::placement::usable(monitor)
    }

    pub fn panel_pointer(&self, window: &Window) -> Option<[i32; 2]> {
        #[cfg(target_os = "linux")]
        let at = self.input.as_ref()?.display.pointer(window)?;
        #[cfg(any(windows, target_os = "macos"))]
        let at = {
            let origin = window.inner_position().ok()?;
            let ([x, y], _) = cyberhand_computer_use::desktop::pointer().ok()?;
            [x - origin.x, y - origin.y]
        };
        // The window manager's size notification may still be queued.
        // Hit-test only pixels from the frame we are about to present.
        let size = self.panel_size();
        ((0..size.width as i32).contains(&at[0]) && (0..size.height as i32).contains(&at[1]))
            .then_some(at)
    }

    // The visible rows and the GPU allocation have different lifetimes.
    // A composition visual or a software X11 target can clip the largest
    // menu seen so far. An ordinary swap chain has to match the client
    // area, but can still keep its glyph texture and background bindings.
    pub fn resize_panel(&mut self, size: PhysicalSize<u32>, scale: f32) -> Result<()> {
        // Metal follows the physical drawable. Only the Windows
        // composition layer also needs a logical scale for its clip.
        #[cfg(target_os = "macos")]
        let _ = scale;
        let r = &mut self.renderer;
        if size.height > r.text.height() {
            let allocation = r.panel_ink_extent(size);
            (r.text, r.bindings) = Renderer::inputs(
                &r.gpu.device,
                &r.gpu.pipeline,
                &r.uniforms,
                &r.backdrop,
                &r.photos,
                allocation,
            );
        }
        r.ink_size = size;
        match &mut self.presentation {
            #[cfg(windows)]
            Presentation::Native {
                surface,
                config,
                composition: Some(layers),
            } => {
                if config.height < 2 * size.height {
                    config.height = 2 * size.height;
                    surface.configure(&r.gpu.device, config);
                }
                layers.resize_panel(size, scale)?;
            }
            Presentation::Native {
                surface, config, ..
            } => {
                config.height = size.height;
                surface.configure(&r.gpu.device, config);
            }
            #[cfg(target_os = "linux")]
            Presentation::Inline(Some(layer)) if size.height > layer.height() => {
                *layer = r.layer(size);
            }
            #[cfg(target_os = "linux")]
            Presentation::Inline(_) | Presentation::X11(_) => {
                // An inline menu resizes its parent at presentation.
                // A sampled menu only reuses a subset of its first frame.
                let _ = scale;
            }
        }
        if let Some(input) = &mut self.input {
            input.resize(size);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn draw_editor(
        &mut self,
        window: &Window,
        size: PhysicalSize<u32>,
        state: &Frame,
        panel: Option<&crate::tooltip::Popup>,
    ) -> Result<bool> {
        if !crate::wayland() {
            return self.draw_frame(state);
        }
        let Presentation::Native {
            surface, config, ..
        } = &mut self.presentation
        else {
            unreachable!("Wayland requires a native editor surface")
        };
        let height = size.height + panel.map_or(0, |p| p.canvas.panel_size().height);
        if config.height != height || config.width != size.width {
            let _ = window.request_inner_size(PhysicalSize::new(size.width, height));
            config.width = size.width;
            config.height = height;
            surface.configure(&self.renderer.gpu.device, config);
        }
        self.present(state, panel)
    }

    fn present(&mut self, state: &Frame, panel: Option<&crate::tooltip::Popup>) -> Result<bool> {
        // A menu may update without an editor animation. ScreenCaptureKit
        // invalidates that window's content view when a new frame arrives.
        // Never block the first paint waiting for the desktop compositor.
        #[cfg(target_os = "macos")]
        if let Presentation::Native {
            backdrop: Some(source),
            config,
            ..
        } = &mut self.presentation
        {
            use cyberhand_computer_use::desktop::BackdropUpdate;
            let background = match source.poll() {
                Ok(BackdropUpdate::Unchanged) => None,
                Ok(BackdropUpdate::Clear) => Some(Backdrop::empty()),
                Ok(BackdropUpdate::Frame(frame)) => {
                    let [width, height] = frame.size();
                    // The system may pre-reduce a large sheet. Its texture
                    // still spans the same logical width as the Metal target.
                    let scale = state.scale * width as f32 / config.width as f32;
                    // A full-height card puts several lines of small type
                    // over a much larger field than the input capsule.
                    // Diffuse background lettering a little further here,
                    // without whitening the desktop or blurring the UI.
                    let diffusion = if state.popup() { 1.5 } else { 1. };
                    Some(Backdrop::blur_strided(
                        frame.bgra(),
                        width,
                        height,
                        frame.stride(),
                        scale * diffusion,
                    ))
                }
                Err(error) => {
                    eprintln!("Cannot refresh glass background: {error:#}");
                    Some(Backdrop::empty())
                }
            };
            if let Some(background) = background {
                self.renderer.update_background(&background);
            }
        }
        // A full-screen snip uses no glass shape. For an editor, the
        // native window region already excludes the transparent margins.
        let rows = if state.info[0] == 0. {
            self.input
                .as_ref()
                .and_then(region::InputRegion::visible_rows)
        } else {
            None
        };
        let (surface, config) = match &mut self.presentation {
            #[cfg(target_os = "linux")]
            Presentation::Inline(_) => return Ok(false),
            Presentation::Native {
                surface,
                config,
                #[cfg(windows)]
                composition,
                ..
            } => {
                #[cfg(windows)]
                if let Some(layers) = composition
                    && state.info != Frame::SNIP
                {
                    layers.finish(state)?;
                }
                (surface, config)
            }
            #[cfg(target_os = "linux")]
            Presentation::X11(window) => {
                window.draw(&self.renderer, state, rows)?;
                return Ok(true);
            }
        };
        let frame = match surface.get_current_texture() {
            CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => return Ok(false),
            CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.renderer.gpu.device, config);
                return Ok(false);
            }
            _ => bail!("lost the desktop graphics surface"),
        };
        if let Some(panel) = panel {
            #[cfg(target_os = "linux")]
            let layer = match &panel.canvas.presentation {
                Presentation::Inline(layer) => layer.as_ref().map(|t| (t, panel.submitted)),
                _ => None,
            };
            #[cfg(not(target_os = "linux"))]
            let layer = None;
            self.renderer.compose(
                &frame.texture,
                state,
                &panel.canvas.renderer,
                &panel.frame,
                layer,
            );
        } else {
            let encoder = self.renderer.encode(&frame.texture, state, rows);
            self.renderer.gpu.queue.submit([encoder.finish()]);
        }
        frame.present();
        Ok(true)
    }
}

// The shader needs a separate glyph strip only for native live blur.
// A shaped X11 window carries its already composited color in RGB.
// All other surfaces use premultiplied alpha.
#[derive(Clone, Copy, Default, PartialEq)]
#[repr(i8)]
pub enum DesktopBlend {
    #[cfg(target_os = "linux")]
    Shaped = -1,
    #[default]
    Alpha = 0,
    Live = 1,
    #[cfg(any(target_os = "macos", test))]
    // A live texture with inline contrast. Unlike DirectComposition
    // there is no second mask and no native layer below the shader.
    Sampled = 2,
}

/// A snapshot shared by the editor, its popups and independent windows.
/// Keep this out of Graphics. A parked device can outlive a reload, and
/// a style change needs no new surface, pipeline or desktop capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Appearance {
    pub traffic_lights: bool,
    pub uniform_text: bool,
    pub frosted_glass: bool,
    pub dark: bool,
}

/// Text endpoints are physical pixels from the shaper. Attachments and
/// their vertical offset share logical geometry with pointer hit testing.
#[derive(Default)]
pub struct Frame {
    pub scale: f32,
    pub seconds: f32,
    pub caret: f32,
    pub anchor: f32,
    pub blink: f32,
    pub hover: f32,
    pub filled: bool,
    pub voice: VoiceUi,
    pub voice_seconds: Option<u64>,
    pub wave: [f32; 2],
    pub bars: [f32; crate::audio::BARS],
    pub text_width: f32,
    pub rise: f32,
    pub chips: Vec<Chip>,
    pub cards: Vec<Card>,
    pub hovered: Option<u64>,
    pub file_hover: f32,
    pub ripple: f32,
    pub activation: f32,
    pub composition: [f32; 2],
    pub action: Action,
    pub blend: DesktopBlend,
    // Only native windows without access to a backdrop use the tint.
    // Offscreen rendering can supply a texture on every desktop.
    pub matte: bool,
    pub backdrop_fraction: f32,
    pub panel_sample: Option<PanelSample>,
    // Computed from two submitted picker states. This CPU-only hint
    // never changes the shader's logical viewport or hit geometry.
    pub menu_damage: MenuDamage,
    pub info: [f32; 2],
    // Only live results carry page state. The history browser has its
    // own navigation and never participates in the unread count.
    pub pages: Pages,
    pub history: Option<HistoryBar>,
    pub appearance: Appearance,
    pub lights: Option<traffic::Lights>,
    // Popups share two uniform rows because only one surface type is
    // drawn per pass. In a result, exhibit holds the mode (-1 for a
    // document, -2 during replay), hover ID, thumb center and enabled
    // arrow bits. Gesture holds the reply row count, submit y, microphone
    // state and thumb half-height. Zero rows keep even an archived
    // question read-only. Playback changes the icon without moving it.
    //
    // The preview uses logical pixels relative to its own window. A
    // separate press origin keeps an expanding ring fixed during motion.
    pub exhibit: [f32; 4], // preview: selected option, hovered target, tip x/y
    pub gesture: [f32; 4], // preview: press x/y, remaining life, pointer visible
    // Light coordinates are relative to the center of the visible
    // capsule. A stale sample must never follow a moving window.
    pub light: [f32; 3],
    pub stale: bool,
}

impl Frame {
    /// The floating strip is outside the document. Use one logical origin
    /// for the glyph mask, photo, scrollbar and pointer so switching between
    /// a live notice and a history card cannot offset clicks by a strip.
    pub fn card_top(&self) -> f32 {
        if self.history.is_some() {
            HistoryBar::HEIGHT
        } else {
            self.pages.top()
        }
    }

    // Positive values are popup content insets. The sheet shares the
    // popup outline, but its full-size control layer occupies the photo
    // binding. Keep its discriminator distinct from the snip surface (-1).
    pub(crate) const SNIP: [f32; 2] = [-1., 0.];
    const SHEET: [f32; 2] = [-2., 0.];

    fn sheet(&self) -> bool {
        self.info == Self::SHEET
    }

    fn popup(&self) -> bool {
        self.info[0] > 0. || self.sheet()
    }

    // DirectComposition appends a glyph coverage strip to its swap chain.
    fn live(&self) -> bool {
        self.blend == DesktopBlend::Live
    }

    // Map local normalized coordinates to the pre-map desktop texture.
    // Editor mode changes crop horizontally about the center. Filtering
    // a popup crops vertically relative to its actual desktop position.
    fn backdrop_uv(&self, height: u32) -> [f32; 4] {
        // ScreenCaptureKit tracks the window's current size, so the
        // editor's pre-map crop would narrow a voice bar a second time.
        #[cfg(any(target_os = "macos", test))]
        if self.blend == DesktopBlend::Sampled {
            return [1., 1., 0., 0.];
        }
        if let Some(sample) = self.panel_sample {
            let [scale, y] = sample.vertical(height);
            [1., scale, 0., y]
        } else if !self.popup() && self.backdrop_fraction > 0. {
            let scale = self.backdrop_fraction;
            [scale, 1., 0.5 * (1. - scale), 0.]
        } else {
            [1., 1., 0., 0.]
        }
    }
}

pub struct Renderer {
    pub gpu: Graphics,
    bindings: BindGroup,
    uniforms: Buffer,
    text: Texture,
    // A filtered popup can occupy a prefix of its R8 texture. The
    // visible bounds drive the viewport, mask origin and hit testing.
    ink_size: PhysicalSize<u32>,
    backdrop: Texture,
    photos: Texture,
}

// Keep the floating controls in fixed, aligned rows even when absent.
// WGSL locates the eight microphone vectors and all attachment records
// by byte offset, so omitting an empty row would shift every later field.
// The original caption leaves both light rows zero. Keep the appearance
// row aligned on all backends, including precompiled DXBC on Windows.
const PARAMS: usize = 72;
const FRAME_FLOATS: usize = PARAMS + crate::audio::BARS;
const FRAME_BYTES: u64 = size_of::<[f32; FRAME_FLOATS + 8 * (MAX_FILES + MAX_CARDS)]>() as u64;

// Native Windows builds include driver-independent SM 5.1 bytecode. An
// automatic pipeline layout needs shader reflection, so declare the same
// bindings on every backend and let WGSL validation check them elsewhere.
fn glass_layout(device: &Device) -> PipelineLayout {
    let input = |binding, ty| BindGroupLayoutEntry {
        binding,
        visibility: if binding == 0 {
            ShaderStages::VERTEX_FRAGMENT
        } else {
            ShaderStages::FRAGMENT
        },
        ty,
        count: None,
    };
    let image = BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension: TextureViewDimension::D2,
        multisampled: false,
    };
    let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("Glass inputs"),
        entries: &[
            input(
                0,
                BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(FRAME_BYTES),
                },
            ),
            input(1, image),
            input(2, image),
            input(3, BindingType::Sampler(SamplerBindingType::Filtering)),
            input(4, image),
        ],
    });
    device.create_pipeline_layout(&PipelineLayoutDescriptor {
        bind_group_layouts: &[Some(&group)],
        ..Default::default()
    })
}

#[cfg(glass_dxbc)]
fn glass_stages(device: &Device) -> (ShaderModule, ShaderModule) {
    const _: () = assert!(FRAME_BYTES == include!(concat!(env!("OUT_DIR"), "/glass_size.rs")));
    let stage = |bytes: &'static [u8]| {
        // SAFETY: Only the validated glass.wgsl compiled by build.rs is
        // accepted here. Wgpu's DX12 bytecode slot forwards the complete
        // container to D3D12, with the bindings declared in glass_layout.
        unsafe {
            device.create_shader_module_passthrough(ShaderModuleDescriptorPassthrough {
                dxil: Some(std::borrow::Cow::Borrowed(bytes)),
                ..Default::default()
            })
        }
    };
    (
        stage(include_bytes!(concat!(env!("OUT_DIR"), "/vertex.dxbc"))),
        stage(include_bytes!(concat!(env!("OUT_DIR"), "/fragment.dxbc"))),
    )
}

#[cfg(not(glass_dxbc))]
fn glass_stages(device: &Device) -> (ShaderModule, ShaderModule) {
    let module = device.create_shader_module(include_wgsl!("glass.wgsl"));
    (module.clone(), module)
}

impl Graphics {
    async fn get(
        instance: Instance,
        adapter: Adapter,
        format: TextureFormat,
        cached: Option<&Self>,
    ) -> Result<Self> {
        if let Some(gpu) = cached
            && gpu.adapter == adapter
            && gpu.format == format
        {
            return Ok(gpu.clone());
        }
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                memory_hints: MemoryHints::MemoryUsage,
                #[cfg(glass_dxbc)]
                required_features: Features::PASSTHROUGH_SHADERS,
                // The glass pass has no compute or storage bindings.
                // EGL devices may expose only the GLES 3.0 render limits.
                required_limits: Limits {
                    // The frozen selection surface is one physical output.
                    max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d.min(8192),
                    ..Limits::downlevel_webgl2_defaults()
                },
                ..Default::default()
            })
            .await?;
        let pipeline = Self::pipeline(&device, format, glass_stages(&device));
        #[cfg(target_os = "linux")]
        let software_gl = {
            let info = adapter.get_info();
            info.backend == Backend::Gl && info.device_type == DeviceType::Cpu
        };
        // Sleep and display reconfiguration can invalidate an idle device.
        // Do not bind its pipeline to the next window after a loss.
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |_, _| flag.store(true, Ordering::Release));
        Ok(Self {
            instance,
            adapter,
            format,
            device,
            queue,
            pipeline,
            #[cfg(target_os = "linux")]
            software_gl,
            lost,
        })
    }

    fn pipeline(
        device: &Device,
        format: TextureFormat,
        (vertex, fragment): (ShaderModule, ShaderModule),
    ) -> RenderPipeline {
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Harness glass"),
            layout: Some(&glass_layout(device)),
            vertex: VertexState {
                module: &vertex,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &fragment,
                entry_point: Some("fragment"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    }
}

// Keep an exact axis whenever it already matches. A menu initially
// opened on a filtered row can later grow, so apply the same rule to
// replacements. Never request an extent beyond the adapter's limit.
#[cfg(any(test, target_os = "linux"))]
fn panel_axis(previous: u32, needed: u32, limit: u32) -> u32 {
    let padded = match (previous.is_power_of_two(), needed.is_power_of_two()) {
        (true, false) => needed.checked_next_power_of_two().unwrap_or(needed),
        (false, true) => needed.saturating_add(1).max(3),
        _ => needed,
    };
    if padded <= limit { padded } else { needed }
}

impl Renderer {
    pub fn fits_screen(&self, width: u32, height: u32) -> bool {
        let limits = self.gpu.device.limits();
        width.max(height) <= limits.max_texture_dimension_2d
            && u64::from((width * 4).next_multiple_of(256)) * u64::from(height)
                <= limits.max_buffer_size
    }

    fn new(gpu: Graphics, line: &Line, bg: &Backdrop, frame: &Frame) -> Result<Self> {
        if frame.sheet() {
            frame.check_sheet_size(&gpu.device, line)?;
        }
        let uniforms = gpu.device.create_buffer(&BufferDescriptor {
            label: Some("Glass frame"),
            size: FRAME_BYTES,
            usage: BufferUsages::COPY_DST | BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let backdrop = Self::background(&gpu.device, &gpu.queue, bg);
        let photos = if frame.sheet() {
            Self::sheet_layer(&gpu.device, line)
        } else {
            Self::texture(
                &gpu.device,
                "Visible thumbnails",
                SIDE * MAX_CARDS as u32,
                SIDE,
                TextureFormat::Rgba8Unorm,
            )
        };
        let (text, bindings) = Self::inputs(
            &gpu.device,
            &gpu.pipeline,
            &uniforms,
            &backdrop,
            &photos,
            [line.width, line.height],
        );
        let renderer = Self {
            gpu,
            bindings,
            uniforms,
            text,
            ink_size: PhysicalSize::new(line.width, line.height),
            backdrop,
            photos,
        };
        renderer.update_text(line);
        Ok(renderer)
    }

    // Mesa llvmpipe specializes a draw for power-of-two texture axes.
    // Switching from a 32-row editor mask to a 432-row menu incurred a
    // second half-second first submission even with one shared pipeline.
    // Match the existing allocation class on software GL only. Popup
    // shaders load ink by integer pixel coordinates, so unused storage
    // never changes filtering, layout, sampling or the amount uploaded.
    fn panel_ink_extent(&self, size: PhysicalSize<u32>) -> [u32; 2] {
        #[cfg(target_os = "linux")]
        if self.gpu.software_gl {
            let limit = self.gpu.device.limits().max_texture_dimension_2d;
            return [
                panel_axis(self.text.width(), size.width, limit),
                panel_axis(self.text.height(), size.height, limit),
            ];
        }
        [size.width, size.height]
    }

    pub(crate) fn detail(
        &self,
        size: PhysicalSize<u32>,
        mask: &[u8],
        photo: Option<&image::RgbaImage>,
        bg: Option<&Backdrop>,
    ) -> Self {
        let photos = if let Some(photo) = photo {
            let target = Self::texture(
                &self.gpu.device,
                "Uncropped picture",
                photo.width(),
                photo.height(),
                TextureFormat::Rgba8Unorm,
            );
            self.gpu.queue.write_texture(
                target.as_image_copy(),
                photo.as_raw(),
                TexelCopyBufferLayout {
                    bytes_per_row: Some(photo.width() * 4),
                    ..Default::default()
                },
                target.size(),
            );
            target
        } else {
            self.photos.clone()
        };
        let backdrop = bg.map_or_else(
            || self.backdrop.clone(),
            |bg| Self::background(&self.gpu.device, &self.gpu.queue, bg),
        );
        // Both windows submit on the same queue. An encode always writes
        // its own frame constants immediately before submitting the draw.
        let (text, bindings) = Self::inputs(
            &self.gpu.device,
            &self.gpu.pipeline,
            &self.uniforms,
            &backdrop,
            &photos,
            self.panel_ink_extent(size),
        );
        self.gpu.queue.write_texture(
            text.as_image_copy(),
            mask,
            TexelCopyBufferLayout {
                bytes_per_row: Some(size.width),
                ..Default::default()
            },
            Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
        );
        Self {
            gpu: self.gpu.clone(),
            uniforms: self.uniforms.clone(),
            photos,
            backdrop,
            text,
            ink_size: size,
            bindings,
        }
    }

    fn background(device: &Device, queue: &Queue, bg: &Backdrop) -> Texture {
        let target = Self::texture(
            device,
            "Defocused backdrop",
            bg.width,
            bg.height,
            TextureFormat::Rgba8Unorm,
        );
        Self::upload_background(queue, &target, bg);
        target
    }

    fn upload_background(queue: &Queue, target: &Texture, bg: &Backdrop) {
        queue.write_texture(
            target.as_image_copy(),
            &bg.rgba,
            TexelCopyBufferLayout {
                bytes_per_row: Some(4 * bg.width),
                ..Default::default()
            },
            target.size(),
        );
    }

    // Binding a new sample, or releasing one on hide, must not recreate
    // and upload the entire settings ink mask. Its lifetime follows the
    // client size, independent of the reduced backdrop resolution.
    pub fn update_background(&mut self, bg: &Backdrop) {
        if (self.backdrop.width(), self.backdrop.height()) == (bg.width, bg.height) {
            Self::upload_background(&self.gpu.queue, &self.backdrop, bg);
        } else {
            self.backdrop = Self::background(&self.gpu.device, &self.gpu.queue, bg);
            self.bindings = Self::bind(
                &self.gpu.device,
                &self.gpu.pipeline,
                &self.uniforms,
                &self.backdrop,
                &self.photos,
                &self.text,
            );
        }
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
        self.ink_size = PhysicalSize::new(line.width, line.height);
        (self.text, self.bindings) = Self::inputs(
            &self.gpu.device,
            &self.gpu.pipeline,
            &self.uniforms,
            &self.backdrop,
            &self.photos,
            [line.width, line.height],
        );
        self.update_text(line);
    }

    fn inputs(
        device: &Device,
        pipeline: &RenderPipeline,
        uniforms: &Buffer,
        backdrop: &Texture,
        photos: &Texture,
        [width, height]: [u32; 2],
    ) -> (Texture, BindGroup) {
        let text = Self::texture(device, "Ink", width, height, TextureFormat::R8Unorm);
        let bindings = Self::bind(device, pipeline, uniforms, backdrop, photos, &text);
        (text, bindings)
    }

    fn bind(
        device: &Device,
        pipeline: &RenderPipeline,
        uniforms: &Buffer,
        backdrop: &Texture,
        photos: &Texture,
        text: &Texture,
    ) -> BindGroup {
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        device.create_bind_group(&BindGroupDescriptor {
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
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(
                        &photos.create_view(&Default::default()),
                    ),
                },
            ],
        })
    }

    pub fn update_text(&self, line: &Line) {
        self.update_ink([0, 0], line.width, line.height, &line.mask);
    }

    pub fn update_ink(&self, [x, y]: [u32; 2], width: u32, height: u32, mask: &[u8]) {
        self.write_ink([x, y], width, height, mask, width);
    }

    /// Compare against the bytes last sent to this texture. A glyph
    /// edit can remove coverage or reshape neighbors on either side, so
    /// derive damage from the final raster, never from character counts.
    pub fn update_changed(&self, previous: &[u8], next: &[u8]) {
        let Some(change) = damage::Damage::between(self.ink_size, previous, next) else {
            return;
        };
        let stride = self.ink_size.width;
        // Keep the full source row pitch. The queue consumes just the
        // changed rectangle without an intermediate tightly packed copy.
        self.write_ink(
            change.at,
            change.width,
            change.height,
            &next[change.offset(stride)..],
            stride,
        );
    }

    fn write_ink(&self, [x, y]: [u32; 2], width: u32, height: u32, mask: &[u8], stride: u32) {
        let mut destination = self.text.as_image_copy();
        destination.origin = Origin3d { x, y, z: 0 };
        self.gpu.queue.write_texture(
            destination,
            mask,
            TexelCopyBufferLayout {
                bytes_per_row: Some(stride),
                ..Default::default()
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    pub fn upload_photo(&self, slot: usize, rgba: &[u8]) {
        let mut tile = self.photos.as_image_copy();
        tile.origin.x = slot as u32 * SIDE;
        self.gpu.queue.write_texture(
            tile,
            rgba,
            TexelCopyBufferLayout {
                bytes_per_row: Some(SIDE * 4),
                ..Default::default()
            },
            Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
        );
    }

    // Each item covers only its own quad. Upload geometry, never the
    // underlying pictures or shaped text, while a hover is animating.
    fn items(&self, f: &Frame, text_x: f32) -> u32 {
        if f.cards.is_empty() && f.chips.is_empty() {
            return 0;
        }
        let mut items = [[0f32; 8]; MAX_FILES + MAX_CARDS];
        let mut count = 0;
        for chip in &f.chips {
            let lift = f
                .cards
                .iter()
                .find(|c| c.id == chip.id)
                .map_or(0., |c| c.lift);
            items[count] = [
                text_x / f.scale + chip.left + chip.width * 0.5,
                -f.rise,
                chip.width * 0.5,
                chip.kind as u32 as f32,
                0.,
                lift,
                -1.,
                0.,
            ];
            count += 1;
        }
        // A raised card overlaps both neighbours, so paint it last.
        for c in f
            .cards
            .iter()
            .filter(|c| Some(c.id) != f.hovered)
            .chain(f.cards.iter().filter(|c| Some(c.id) == f.hovered))
        {
            items[count] = [
                c.x,
                c.y,
                CARD_SIDE * 0.5,
                c.kind as u32 as f32,
                c.angle,
                c.lift,
                c.photo.map_or(-1., |slot| slot as f32),
                1.,
            ];
            count += 1;
        }
        self.gpu.queue.write_buffer(
            &self.uniforms,
            size_of::<[f32; FRAME_FLOATS]>() as u64,
            bytemuck::cast_slice(&items[..count]),
        );
        count as u32
    }

    #[cfg(any(target_os = "linux", test))]
    fn layer(&self, size: PhysicalSize<u32>) -> Texture {
        self.gpu.device.create_texture(&TextureDescriptor {
            label: Some("Inline popup"),
            size: Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            format: self.gpu.format,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    // The editor and picker share a uniform buffer. Submit the editor
    // before overwriting its constants for a changed menu. A stable popup
    // costs just one copy in the editor command buffer. Never rely on a
    // swap chain's previous frame.
    fn compose(
        &self,
        target: &Texture,
        state: &Frame,
        menu: &Renderer,
        popup: &Frame,
        layer: Option<(&Texture, bool)>,
    ) {
        let queue = &self.gpu.queue;
        let size = menu.ink_size;
        let w = size.width.min(target.width());
        let h = target.height() - size.height;
        let x = (target.width() - w) / 2;
        let clear = LoadOp::Clear(Color::TRANSPARENT);
        let mut commands = self.encode_area(target, state, [0, 0, target.width(), h], None, clear);
        let Some((surface, valid)) = layer.filter(|_| w == size.width) else {
            queue.submit([commands.finish()]);
            let paint = menu.encode_area(target, popup, [x, h, w, size.height], None, LoadOp::Load);
            queue.submit([paint.finish()]);
            return;
        };
        let area = Extent3d {
            width: w,
            height: size.height,
            depth_or_array_layers: 1,
        };
        let mut window = target.as_image_copy();
        window.origin = Origin3d { x, y: h, z: 0 };
        if !valid {
            // Glass uses premultiplied source-over. Drawing straight
            // over the previous highlight would deepen the tint. The
            // editor pass cleared the *whole* window before drawing its
            // top viewport. Borrow transparent rows from the untouched
            // bottom to clear the band without a second scratch texture.
            let (rows, load) = if let MenuDamage::Rows([top, bottom]) = popup.menu_damage
                && target.usage().contains(TextureUsages::COPY_SRC)
            {
                let mut blank = window;
                blank.origin.y += top;
                let mut band = surface.as_image_copy();
                band.origin.y = top;
                commands.copy_texture_to_texture(
                    blank,
                    band,
                    Extent3d {
                        height: bottom - top,
                        ..area
                    },
                );
                (Some([top, bottom]), LoadOp::Load)
            } else {
                (None, clear)
            };
            queue.submit([commands.finish()]);
            commands = menu.encode_area(surface, popup, [0, 0, w, size.height], rows, load);
        }
        commands.copy_texture_to_texture(surface.as_image_copy(), window, area);
        queue.submit([commands.finish()]);
    }

    fn encode(&self, target: &Texture, f: &Frame, rows: Option<[u32; 2]>) -> CommandEncoder {
        let total = if f.popup() {
            self.ink_size.height * if f.live() { 2 } else { 1 }
        } else {
            target.height()
        };
        self.encode_area(
            target,
            f,
            [0, 0, target.width(), total],
            rows,
            LoadOp::Clear(Color::TRANSPARENT),
        )
    }

    fn encode_area(
        &self,
        target: &Texture,
        f: &Frame,
        [x, y, width, total]: [u32; 4],
        rows: Option<[u32; 2]>,
        load: LoadOp<Color>,
    ) -> CommandEncoder {
        let height = total - if f.live() { self.ink_size.height } else { 0 };
        let popup = f.popup();
        let [text_x, text_y] = text_origin(height, f.scale, self.ink_size.height);
        // The first four rows contain pixel coordinates and state. Send the
        // logical dimensions separately so hit testing and the clip share
        // exactly the same layout as the shader.
        let blend = f.blend as i8 as f32;
        let stale = f.stale;
        // ScreenCaptureKit supplies the exact current window, including
        // the narrower voice bar. A 1x1 empty binding means no valid crop
        // yet. Offscreen tests and frozen snips own their own textures.
        #[cfg(any(target_os = "macos", test))]
        let stale = if f.blend == DesktopBlend::Sampled {
            self.backdrop.width() == 1 && self.backdrop.height() == 1
        } else {
            stale
        };
        let mut data = [0.; FRAME_FLOATS];
        data[..48].copy_from_slice(&[
            width as f32,
            height as f32,
            f.scale,
            f.seconds,
            f.caret,
            f.anchor,
            f.blink,
            f.hover,
            u8::from(f.filled) as f32,
            f.voice as u32 as f32,
            f.composition[0],
            f.composition[1],
            f.action as u32 as f32,
            blend,
            text_x,
            text_y,
            center_y(height, f.scale),
            if popup { POPUP_INSET } else { SHADOW },
            GLASS_HEIGHT * 0.5,
            if popup { POPUP_CORNER } else { CORNER },
            CONTROL_INSET,
            if f.pages.count > 1 {
                Pages::RADIUS
            } else {
                BUTTON_RADIUS
            },
            f.rise,
            f.file_hover,
            f.ripple,
            CARD_SIDE,
            f.info[0],
            f.info[1],
            f.text_width,
            SPEECH_OFFSET,
            f.wave[0],
            f.wave[1],
            f.exhibit[0],
            f.exhibit[1],
            f.exhibit[2],
            f.exhibit[3],
            f.gesture[0],
            f.gesture[1],
            f.gesture[2],
            f.gesture[3],
            f.light[0],
            f.light[1],
            f.light[2],
            u8::from(stale) as f32,
            x as f32,
            y as f32,
            u8::from(f.matte) as f32,
            f.card_top(),
        ]);
        // Match the vec4 rows in glass.wgsl, including the crop even
        // when this window samples its entire background. Moving it into
        // the pages row would shift every light, audio bar and attachment.
        data[48..52].copy_from_slice(&f.backdrop_uv(height));
        data[52..56].copy_from_slice(&f.pages.uniforms());
        data[56..60].copy_from_slice(&toolbar_uniforms(f.history));
        if let Some(lights) = f.lights {
            data[60..68].copy_from_slice(&lights.uniforms());
        }
        data[68..PARAMS].copy_from_slice(&[
            f32::from(f.appearance.uniform_text),
            f32::from(f.appearance.frosted_glass),
            f32::from(f.appearance.dark),
            f.activation,
        ]);
        data[PARAMS..].copy_from_slice(&f.bars);
        self.gpu
            .queue
            .write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&data));
        let items = self.items(f, text_x);
        let view = target.create_view(&Default::default());
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load,
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.gpu.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            if width != target.width() || total != target.height() {
                pass.set_viewport(x as f32, y as f32, width as f32, total as f32, 0., 1.);
                pass.set_scissor_rect(x, y, width, total);
            }
            // Keep the viewport and fragment coordinates unchanged.
            // Scissoring only the installed rows avoids shading both
            // transparent margins. The live contrast strip is addressed
            // separately and must always cover the entire text plane.
            if let Some([top, bottom]) = rows {
                debug_assert!(top < bottom && bottom <= height);
                if f.live() {
                    pass.set_scissor_rect(x, y + height, width, total - height);
                    pass.draw(0..3, 0..1);
                }
                pass.set_scissor_rect(x, y + top, width, bottom - top);
            }
            pass.draw(0..3, 0..1);
            if items > 0 {
                // The live swap chain has an extra glyph strip below
                // the desktop. Project card quads into just the visible
                // window or their upper edges clip at fractional DPI.
                pass.set_viewport(x as f32, y as f32, width as f32, height as f32, 0., 1.);
                if rows.is_none() {
                    pass.set_scissor_rect(x, y, width, height);
                }
                pass.draw(0..6, 1..items + 1);
            }
        }
        encoder
    }
}

#[cfg(test)]
mod tests;
