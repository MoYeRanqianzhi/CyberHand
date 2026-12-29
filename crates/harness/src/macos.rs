//! All AppKit view access stays on the winit thread. The editor and popups
//! share the same physical hit bands and logical glass geometry.
use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

unsafe extern "C" {
    fn ch_surface_attach(view: *mut c_void, snip: bool) -> *mut c_void;
    fn ch_surface_number(view: *mut c_void) -> u32;
    fn ch_surface_region(view: *mut c_void, bands: *const [i32; 4], count: usize) -> bool;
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
    let layer = std::ptr::NonNull::new(unsafe { ch_surface_attach(view(window)?, snip) })
        .context("cannot create the Harness Metal view")?;
    Ok(unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(
            layer.as_ptr(),
        ))?
    })
}

// The selection window shows an already frozen screenshot. Only glass
// surfaces open a live source, never a selection or a hidden tray item.
pub fn background(window: &Window) -> Result<cyberhand_computer_use::desktop::WindowBackdrop> {
    // SAFETY: Window owns its content view for the synchronous lookup.
    let number = unsafe { ch_surface_number(view(window)?) };
    cyberhand_computer_use::desktop::WindowBackdrop::open(number)
}

pub fn shape(window: &Window, bands: &[[i32; 4]]) -> Result<()> {
    // SAFETY: AppKit copies the physical bands before returning.
    ensure!(
        unsafe { ch_surface_region(view(window)?, bands.as_ptr(), bands.len()) },
        "cannot align the glass surface with its input region"
    );
    Ok(())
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
