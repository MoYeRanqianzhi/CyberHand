//! ScreenCaptureKit behind an AppKit window. Use the native window
//! number instead of multiplying a global position by the current DPI.
//! This keeps display-local crops correct on mixed Retina desktops.
use anyhow::{Context, Result, ensure};
use std::{ffi::c_void, marker::PhantomData, ptr::NonNull};

unsafe extern "C" {
    fn ch_macos_backdrop_open(number: u32) -> *mut c_void;
    fn ch_macos_backdrop_close(handle: *mut c_void);
    fn ch_macos_backdrop_take(
        handle: *mut c_void,
        lease: *mut *mut c_void,
        pixels: *mut *const u8,
        stride: *mut usize,
        width: *mut usize,
        height: *mut usize,
    ) -> i32;
    fn ch_macos_backdrop_release(lease: *mut c_void);
}

/// A live, window-sized optical sample on the AppKit main thread.
///
/// Pass the number of an NSWindow in this process after requesting screen
/// access. New frames invalidate its content view. Hidden windows have no
/// running stream. The feed omits the host, cursor and audio. It can be
/// reduced for large windows and is unsuitable for pixel targeting.
pub struct WindowBackdrop(NonNull<c_void>);

/// A repaint does not necessarily mean a new desktop frame. An invalid
/// crop, on the other hand, requires dropping any cached image immediately.
pub enum BackdropUpdate<'a> {
    Unchanged,
    Clear,
    Frame(BackdropFrame<'a>),
}

/// A read-only BGRA surface borrowed for one presentation. Its row stride
/// includes Core Video alignment. Drop it before waiting on the device.
pub struct BackdropFrame<'a> {
    lease: NonNull<c_void>,
    pixels: *const u8,
    stride: usize,
    size: [u32; 2],
    _source: PhantomData<&'a mut WindowBackdrop>,
}

impl WindowBackdrop {
    pub fn open(window_number: u32) -> Result<Self> {
        // SAFETY: AppKit validates the number in its own window list and
        // refuses to create a stream off the main thread. NonNull keeps
        // this owner and Drop on the thread that opened it.
        NonNull::new(unsafe { ch_macos_backdrop_open(window_number) })
            .map(Self)
            .context("no AppKit window on this thread for background capture")
    }

    /// Take the latest frame without waiting. On error, clear the old
    /// image as for `Clear`. A later geometry change opens a fresh stream.
    pub fn poll(&mut self) -> Result<BackdropUpdate<'_>> {
        let mut lease = std::ptr::null_mut();
        let mut pixels = std::ptr::null();
        let (mut stride, mut width, mut height) = (0, 0, 0);
        // SAFETY: All outputs are live for this call. Only status 2
        // transfers a retained read lock, released by BackdropFrame.
        match unsafe {
            ch_macos_backdrop_take(
                self.0.as_ptr(),
                &mut lease,
                &mut pixels,
                &mut stride,
                &mut width,
                &mut height,
            )
        } {
            0 => Ok(BackdropUpdate::Unchanged),
            1 => Ok(BackdropUpdate::Clear),
            2 => {
                let frame = BackdropFrame {
                    lease: NonNull::new(lease).context("missing desktop pixel buffer")?,
                    pixels,
                    stride,
                    size: [width as u32, height as u32],
                    _source: PhantomData,
                };
                // Validate before exposing a slice. Even malformed frame
                // metadata now unwinds through the same unlock path.
                ensure!(
                    !pixels.is_null()
                        && width > 0
                        && height > 0
                        && u32::try_from(width).is_ok()
                        && u32::try_from(height).is_ok()
                        && width <= stride / 4
                        && stride <= isize::MAX as usize / height,
                    "invalid desktop background dimensions"
                );
                Ok(BackdropUpdate::Frame(frame))
            }
            status => Err(super::macos::capture_error(status)),
        }
    }
}

impl Drop for WindowBackdrop {
    fn drop(&mut self) {
        // SAFETY: One retained owner per open. Closing invalidates all
        // pending generations before releasing its observation tokens.
        unsafe { ch_macos_backdrop_close(self.0.as_ptr()) }
    }
}

impl BackdropFrame<'_> {
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
    pub fn stride(&self) -> usize {
        self.stride
    }
    pub fn bgra(&self) -> &[u8] {
        // SAFETY: poll checked the byte extent and the nonplanar BGRA
        // surface stays retained and locked for the entire borrow.
        unsafe { std::slice::from_raw_parts(self.pixels, self.stride * self.size[1] as usize) }
    }
}

impl Drop for BackdropFrame<'_> {
    fn drop(&mut self) {
        // SAFETY: Sole owner of the read lock taken by the bridge.
        unsafe { ch_macos_backdrop_release(self.lease.as_ptr()) }
    }
}
