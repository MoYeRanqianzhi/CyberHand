//! The desktop compositor owns the live text contrast and fallback blur.
//! A separate premultiplied swap chain carries the refraction, rim and ink.
use crate::placement::{
    CORNER, GLASS_HEIGHT, POPUP_CORNER, POPUP_INSET, SHADOW, center_y, text_origin,
};
use anyhow::{Result, bail};
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    rc::Rc,
    sync::Arc,
};
use windows::{
    System::{DispatcherQueue, DispatcherQueueController},
    UI::Composition::{
        CompositionEffectFactory, CompositionRoundedRectangleGeometry, CompositionStretch,
        CompositionSurfaceBrush, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
        SpriteVisual,
    },
    Win32::{
        Foundation::HWND,
        Graphics::{
            DirectComposition::{
                COMPOSITIONOBJECT_READ, COMPOSITIONOBJECT_WRITE, DCompositionCreateSurfaceHandle,
            },
            Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        },
        System::WinRT::{
            Composition::{ICompositorDesktopInterop, ICompositorInterop},
            CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    },
    core::Interface,
};
use windows_numerics::{Vector2, Vector3};
use winit::{
    dpi::PhysicalSize,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

// A command window belongs to the same UI thread as its editor. Share
// the compositor and compiled contrast graph across its short-lived
// targets, but never a visual, swap chain, HWND or desktop sample.
// The last target releases the queue even if the parent closes first.
struct Host {
    contrast: CompositionEffectFactory,
    compositor: Compositor,
    _queue: Option<DispatcherQueueController>,
}

impl Host {
    fn new() -> Result<Self> {
        let queue = if DispatcherQueue::GetForCurrentThread().is_ok() {
            None
        } else {
            // Winit pumps this thread's messages and owns its COM apartment.
            Some(unsafe {
                CreateDispatcherQueueController(DispatcherQueueOptions {
                    dwSize: size_of::<DispatcherQueueOptions>() as u32,
                    threadType: DQTYPE_THREAD_CURRENT,
                    apartmentType: DQTAT_COM_NONE,
                })?
            })
        };
        let compositor = Compositor::new()?;
        Ok(Self {
            contrast: super::contrast::factory(&compositor)?,
            compositor,
            _queue: queue,
        })
    }
}

/// Kept after the wgpu surface in Canvas so its borrowed handle stays
/// valid until DXGI has released the swap chain, including on errors.
pub(super) struct Composition {
    root: ContainerVisual,
    shape: CompositionRoundedRectangleGeometry,
    backdrop: SpriteVisual,
    blur_opacity: f32,
    overlay: SpriteVisual,
    ink: SpriteVisual,
    coverage: CompositionSurfaceBrush,
    _target: DesktopWindowTarget,
    _handle: OwnedHandle,
    host: Rc<Host>,
    _window: Arc<Window>,
}

impl Composition {
    pub fn attach(
        window: Arc<Window>,
        scale: f32,
        ink_height: u32,
        parent: Option<&Self>,
    ) -> Result<Self> {
        let RawWindowHandle::Win32(raw) = window.window_handle()?.as_raw() else {
            bail!("native composition needs a Win32 window");
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        // Only request a host brush when DWM supports it. Older compositors
        // can still present the in-memory blur through a regular visual.
        let enabled = 1i32;
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                std::ptr::from_ref(&enabled).cast(),
                size_of_val(&enabled) as u32,
            )?;
        }
        let host = match parent {
            Some(owner) => owner.host.clone(),
            None => Rc::new(Host::new()?),
        };
        let compositor = &host.compositor;
        let interop: ICompositorInterop = compositor.cast()?;
        let access = (COMPOSITIONOBJECT_READ | COMPOSITIONOBJECT_WRITE) as u32;
        let raw = unsafe { DCompositionCreateSurfaceHandle(access, None)? };
        let handle = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        let surface = unsafe { interop.CreateCompositionSurfaceForHandle(raw)? };
        let root = compositor.CreateContainerVisual()?;
        let shape = compositor.CreateRoundedRectangleGeometry()?;
        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
        let desktop_blur = compositor.CreateHostBackdropBrush()?;
        backdrop.SetBrush(&desktop_blur)?;
        // Crossfade between actual and defocused desktop pixels. Neither
        // surface needs a colored wash. Denser popup text needs more blur
        // while the input bar preserves fine detail through the center.
        let blur_opacity = if ink_height == window.inner_size().height {
            0.88
        } else {
            0.50
        };
        backdrop.SetOpacity(blur_opacity)?;
        root.Children()?.InsertAtBottom(&backdrop)?;

        // Both brushes read the same presentation. The mask begins just
        // after the visible material, even if a filtered menu uses only
        // part of the swap chain. One present keeps caret and ink in sync.
        let glass = compositor.CreateSurfaceBrushWithSurface(&surface)?;
        glass.SetStretch(CompositionStretch::None)?;
        glass.SetVerticalAlignmentRatio(0.)?;
        let overlay = compositor.CreateSpriteVisual()?;
        overlay.SetBrush(&glass)?;
        root.Children()?.InsertAtTop(&overlay)?;
        let coverage = compositor.CreateSurfaceBrushWithSurface(&surface)?;
        coverage.SetStretch(CompositionStretch::None)?;
        coverage.SetVerticalAlignmentRatio(1.)?;
        let mask = compositor.CreateMaskBrush()?;
        mask.SetMask(&coverage)?;
        mask.SetSource(&super::contrast::ink(&host.contrast, &desktop_blur)?)?;
        let ink = compositor.CreateSpriteVisual()?;
        ink.SetBrush(&mask)?;
        root.Children()?.InsertAtTop(&ink)?;
        let desktop: ICompositorDesktopInterop = compositor.cast()?;
        let target = unsafe { desktop.CreateDesktopWindowTarget(hwnd, false)? };
        target.SetRoot(&root)?;
        let size = window.inner_size();
        let layers = Self {
            root,
            shape,
            backdrop,
            blur_opacity,
            overlay,
            ink,
            coverage,
            _target: target,
            _handle: handle,
            host,
            _window: window,
        };
        layers.resize(size, scale, ink_height)?;
        Ok(layers)
    }

    // A wide host blur under the narrower optical field leaves bright
    // bands beside high-contrast edges. Use one blur at a time. The
    // independent contrast brush remains live throughout the switch.
    pub fn finish(&mut self, frame: &super::Frame) -> Result<()> {
        // Frost uses the full host blur. The matching shader bypasses
        // the sharper refracted sample, keeping old desktop detail from
        // showing through the new finish on the very first frame.
        let opacity = if frame.appearance.frosted_glass {
            1.
        } else if frame.popup() {
            0.88
        } else if frame.stale {
            0.50
        } else {
            0.
        };
        if self.blur_opacity != opacity {
            self.backdrop.SetOpacity(opacity)?;
            self.blur_opacity = opacity;
        }
        Ok(())
    }

    pub fn resize(&self, size: PhysicalSize<u32>, scale: f32, ink_height: u32) -> Result<()> {
        let extent = Vector2::new(size.width as f32, size.height as f32);
        self.root.SetSize(extent)?;
        self.backdrop.SetSize(extent)?;
        self.overlay.SetSize(extent)?;
        // Keep the host blur just inside the same rounded edge as the
        // shader so no corner of the underlying desktop is clipped off.
        if ink_height == size.height {
            let inset = (POPUP_INSET + 1.) * scale;
            let radius = ((POPUP_CORNER - 1.) * scale).min(extent.Y * 0.5 - inset);
            self.shape
                .SetSize(Vector2::new(extent.X - 2. * inset, extent.Y - 2. * inset))?;
            self.shape.SetOffset(Vector2::new(inset, inset))?;
            self.shape.SetCornerRadius(Vector2::new(radius, radius))?;
            self.ink.SetSize(extent)?;
            return Ok(());
        }
        let x = (SHADOW + 1.) * scale;
        let h = (GLASS_HEIGHT - 2.) * scale;
        let radius = (CORNER - 1.) * scale;
        self.shape.SetSize(Vector2::new(extent.X - 2. * x, h))?;
        self.shape
            .SetOffset(Vector2::new(x, center_y(size.height, scale) - h * 0.5))?;
        self.shape.SetCornerRadius(Vector2::new(radius, radius))?;
        self.ink
            .SetSize(Vector2::new(extent.X, ink_height as f32))?;
        let [_, y] = text_origin(size.height, scale, ink_height);
        self.ink.SetOffset(Vector3::new(0., y, 0.))?;
        Ok(())
    }

    pub fn surface_target(&self) -> wgpu::SurfaceTargetUnsafe {
        use std::os::windows::io::AsRawHandle;
        wgpu::SurfaceTargetUnsafe::SurfaceHandle(self._handle.as_raw_handle())
    }

    /// A filtered popup still uses one presentation for the material
    /// and ink. Pin coverage to the first pixel after the visible glass
    /// instead of following the bottom of a now oversized swap chain.
    /// An ordinary editor or result keeps its original bottom alignment.
    pub fn resize_panel(&self, size: PhysicalSize<u32>, scale: f32) -> Result<()> {
        self.resize(size, scale, size.height)?;
        self.coverage.SetVerticalAlignmentRatio(0.)?;
        self.coverage
            .SetOffset(Vector2::new(0., -(size.height as f32)))?;
        Ok(())
    }
}
