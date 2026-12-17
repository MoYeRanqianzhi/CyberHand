use super::render::bgra;
use crate::desktop::{
    Point,
    windows::{Bitmap, PhysicalPixels, point},
};
use anyhow::{Context, Result, ensure};
use std::ptr::{null, null_mut};
use tiny_skia::Pixmap;
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE, HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::w,
};

// The magnification library pulls in the graphics stack. Only a visible
// coordinate cursor needs it. IPC clients and semantic badges never load it.
struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

type Switch = unsafe extern "system" fn(i32) -> i32;
type Lifecycle = unsafe extern "system" fn() -> i32;

struct Pointer {
    _module: Module,
    show: Switch,
    uninitialize: Lifecycle,
    hidden: bool,
}

impl Pointer {
    fn new() -> Result<Self> {
        // SAFETY: only load the OS copy. Each export uses its Win32 ABI and
        // BOOL is a signed 32-bit value. The module outlives every call,
        // including uninitialization on this same native UI thread.
        unsafe {
            let handle = LoadLibraryExW(
                w!("magnification.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            ensure!(!handle.is_null(), "cannot load system cursor support");
            let module = Module(handle);
            let export = |name: &std::ffi::CStr| {
                GetProcAddress(handle, name.as_ptr().cast())
                    .context("system cursor function unavailable")
            };
            let initialize: Lifecycle = std::mem::transmute(export(c"MagInitialize")?);
            let uninitialize: Lifecycle = std::mem::transmute(export(c"MagUninitialize")?);
            let show: Switch = std::mem::transmute(export(c"MagShowSystemCursor")?);
            ensure!(
                initialize() != 0,
                "cannot initialize system cursor visibility"
            );
            Ok(Self {
                _module: module,
                show,
                uninitialize,
                hidden: false,
            })
        }
    }
    fn set_hidden(&mut self, hidden: bool) -> Result<()> {
        if self.hidden != hidden {
            ensure!(
                unsafe { (self.show)(i32::from(!hidden)) } != 0,
                "cannot change system cursor visibility"
            );
            self.hidden = hidden;
        }
        Ok(())
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        let _ = self.set_hidden(false);
        unsafe {
            (self.uninitialize)();
        }
    }
}

pub struct Window {
    hwnd: HWND,
    bounds: RECT,
    pub scale: f32,
    pointer: Option<Pointer>,
    excluded: bool,
    _physical: PhysicalPixels,
}

impl Window {
    pub fn new() -> Result<Self> {
        let physical = PhysicalPixels::enter()?;
        // SAFETY: the built-in STATIC class needs no custom window procedure.
        // WS_EX_TRANSPARENT on a layered window passes clicks through every pixel.
        unsafe {
            let style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW;
            let hwnd = CreateWindowExW(
                style,
                w!("STATIC"),
                w!("CyberHand cursor"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            ensure!(!hwnd.is_null(), "cannot create cursor window");
            let excluded = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0;
            Ok(Self {
                hwnd,
                bounds: RECT::default(),
                scale: 1.,
                pointer: None,
                excluded,
                _physical: physical,
            })
        }
    }
    pub fn point(&self) -> Result<Point> {
        point()
    }
    pub fn current(&self) -> Result<bool> {
        // A parked HWND can be reused. The first draw rechecks its monitor.
        Ok(unsafe { IsWindow(self.hwnd) } != 0)
    }
    pub fn edge(&self) -> Point {
        [self.bounds.right, self.bounds.bottom]
    }
    pub fn layout(&mut self, [x, y]: Point, refresh: bool) -> Result<bool> {
        // The hotspot decides which monitor owns the label. A wide label
        // or a transparent margin can put the window's center on its neighbor.
        let old = self.bounds;
        if !refresh && (old.left..old.right).contains(&x) && (old.top..old.bottom).contains(&y) {
            return Ok(false);
        }
        // SAFETY: all HWNDs are owned by this per-monitor-aware thread.
        // Query a hidden one-pixel window only on transitions, so measuring
        // the destination DPI never moves a visible pointer or steals focus.
        unsafe {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            ensure!(
                GetMonitorInfoW(monitor, &mut info) != 0,
                "cannot locate cursor monitor"
            );
            let area = info.rcMonitor;
            let dpi = if MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONULL) == monitor {
                GetDpiForWindow(self.hwnd)
            } else {
                let probe = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    null(),
                    WS_POPUP,
                    area.left,
                    area.top,
                    1,
                    1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                ensure!(!probe.is_null(), "cannot measure monitor DPI");
                let dpi = GetDpiForWindow(probe);
                DestroyWindow(probe);
                dpi
            };
            ensure!(dpi != 0, "cannot read monitor DPI");
            let scale = (dpi as f32 / 96.).clamp(1., 3.);
            let changed =
                self.scale != scale || old.right != area.right || old.bottom != area.bottom;
            self.bounds = area;
            self.scale = scale;
            Ok(changed)
        }
    }

    pub fn reposition(&mut self, at: Point, follow: bool, remap: bool) -> Result<()> {
        // SAFETY: the layered window retains its surface across moves and
        // short hidden intervals. Never activate or resize it on this path.
        unsafe {
            ensure!(
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    at[0],
                    at[1],
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOOWNERZORDER
                ) != 0,
                "cannot move cursor"
            );
        }
        if remap {
            self.reveal(follow)?;
        }
        Ok(())
    }
    pub fn show(&mut self, pix: &Pixmap, at: Point, follow: bool) -> Result<()> {
        let size = SIZE {
            cx: pix.width() as i32,
            cy: pix.height() as i32,
        };
        let mut bitmap = Bitmap::new([size.cx, size.cy])?;
        bitmap.upload(&bgra(pix));
        let dest = POINT { x: at[0], y: at[1] };
        let blend = BLENDFUNCTION {
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        // SAFETY: the DIB remains selected and all coordinates and the alpha
        // descriptor live until UpdateLayeredWindow finishes copying.
        unsafe {
            ensure!(
                UpdateLayeredWindow(
                    self.hwnd,
                    null_mut(),
                    &dest,
                    &size,
                    bitmap.dc,
                    &POINT::default(),
                    0,
                    &blend,
                    ULW_ALPHA
                ) != 0,
                "cannot display cursor"
            );
        }
        self.reveal(follow)
    }
    fn reveal(&mut self, follow: bool) -> Result<()> {
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        if follow {
            // Only the coordinate lease owner can replace the native cursor.
            if self.pointer.is_none() {
                self.pointer = Some(Pointer::new()?);
            }
            self.pointer.as_mut().unwrap().set_hidden(true)?;
        }
        Ok(())
    }
    pub fn park(&mut self) -> Result<()> {
        self.hide(false)?;
        if let Some(pointer) = &mut self.pointer {
            pointer.set_hidden(false)?;
        }
        Ok(())
    }
    pub fn hide(&mut self, for_capture: bool) -> Result<()> {
        if !for_capture || !self.excluded {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        Ok(())
    }
    pub fn pump(&self) {
        let mut msg = MSG::default();
        // SAFETY: this helper owns the native thread and its message queue.
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        // Restore native visibility on normal exit, broken pipes and errors.
        drop(self.pointer.take());
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
