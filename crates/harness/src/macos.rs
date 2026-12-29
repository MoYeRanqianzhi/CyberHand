//! All AppKit view access stays on the winit thread. The editor and popups
//! share the same physical hit bands and logical glass geometry.
use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

unsafe extern "C" {
    fn ch_material_attach(view: *mut c_void, snip: bool) -> *mut c_void;
    fn ch_material_ink(view: *mut c_void, editor: bool, sheet: bool) -> *mut c_void;
    fn ch_material_region(
        view: *mut c_void,
        bands: *const [i32; 4],
        count: usize,
        lenses: *const [f32; 5],
        n: usize,
        editor: bool,
        sheet: bool,
        frosted: bool,
    ) -> bool;
    fn ch_dark_material() -> bool;
    fn ch_visible_area(display: u32, insets: *mut i32) -> bool;
}

pub fn view(window: &Window) -> Result<*mut c_void> {
    let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
        anyhow::bail!("expected an AppKit content view");
    };
    Ok(handle.ns_view.as_ptr())
}

pub fn surface(
    instance: &wgpu::Instance,
    window: &Window,
    snip: bool,
) -> Result<wgpu::Surface<'static>> {
    // SAFETY: the native helper installs a CAMetalLayer on a child view.
    // Canvas drops its presentation before InputRegion, which owns the
    // parent Arc<Window>. Metal retains the layer during presentation.
    let layer = std::ptr::NonNull::new(unsafe { ch_material_attach(view(window)?, snip) })
        .context("cannot create the Harness Metal view")?;
    Ok(unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
            layer.as_ptr(),
        ))?
    })
}

/// Only Tahoe's clear material has the second live contrast plane. On
/// earlier systems the standard vibrancy material supplies a predictable
/// light or dark backing for the existing inline ink shader.
pub fn ink_surface(
    instance: &wgpu::Instance,
    window: &Window,
    editor: bool,
    sheet: bool,
) -> Result<Option<wgpu::Surface<'static>>> {
    // SAFETY: Same lifetime as the foreground plane. AppKit retains the
    // mask until Canvas drops its surfaces and then the owning window.
    let Some(layer) =
        std::ptr::NonNull::new(unsafe { ch_material_ink(view(window)?, editor, sheet) })
    else {
        return Ok(None);
    };
    Ok(Some(unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
            layer.as_ptr(),
        ))?
    }))
}

pub fn shape(
    window: &Window,
    bands: &[[i32; 4]],
    lenses: &[[f32; 5]],
    editor: bool,
    sheet: bool,
    frosted: bool,
) -> Result<()> {
    // SAFETY: AppKit copies the bands and consumes the geometry before return.
    ensure!(
        unsafe {
            ch_material_region(
                view(window)?,
                bands.as_ptr(),
                bands.len(),
                lenses.as_ptr(),
                lenses.len(),
                editor,
                sheet,
                frosted,
            )
        },
        "cannot align the glass material with its input region"
    );
    Ok(())
}

/// The shader still draws the glass rims, ink, animation and attachments.
/// AppKit supplies transmitted light. Never read a desktop to decorate a
/// window or prompt for recording access before a genuine capture request.
pub fn material() -> f32 {
    // SAFETY: called during paint on the main thread, no retained pointers.
    if unsafe { ch_dark_material() } {
        3.
    } else {
        2.
    }
}

pub fn work_area(monitor: &winit::monitor::MonitorHandle) -> Option<[i32; 4]> {
    use winit::platform::macos::MonitorHandleExtMacOS;
    let mut edge = [0i32; 4];
    // SAFETY: the bridge writes four physical insets for the requested ID.
    if !unsafe { ch_visible_area(monitor.native_id(), edge.as_mut_ptr()) } {
        return None;
    }
    let at = monitor.position();
    let size = monitor.size();
    Some([
        at.x + edge[0],
        at.y + edge[1],
        at.x + size.width as i32 - edge[2],
        at.y + size.height as i32 - edge[3],
    ])
}
