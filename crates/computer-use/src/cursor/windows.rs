use super::render::bgra;
use crate::desktop::{
    Point,
    windows::{Bitmap, PhysicalPixels, cloak_state, point},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::Cell,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::Mutex,
    time::Instant,
};
use tiny_skia::Pixmap;
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE, HWND, POINT, RECT, SIZE, WAIT_FAILED},
        Graphics::{
            Dwm::{DWM_CLOAKED_APP, DWMWA_CLOAK, DwmIsCompositionEnabled, DwmSetWindowAttribute},
            Gdi::*,
        },
        System::{
            LibraryLoader::{
                GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
            },
            Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent},
        },
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::w,
};

// An auto-reset event wakes the native message wait for a new view or
// disconnect. It stays signalled if the update arrives just before the wait.
pub(super) struct Wake(OwnedHandle);

impl Wake {
    pub fn new() -> Result<Self> {
        // SAFETY: the unnamed event is private and owned by this handle.
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        ensure!(!event.is_null(), "cannot create cursor wake event");
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    pub fn notify(&self) {
        // SAFETY: the renderer and owner share the lifetime of the handle.
        unsafe {
            SetEvent(self.0.as_raw_handle());
        }
    }
}

thread_local! {
    static MOTION: Cell<Option<Point>> = const { Cell::new(None) };
}

unsafe extern "system" fn moved(code: i32, message: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 && message == WM_MOUSEMOVE as usize {
        // SAFETY: the low-level hook supplies physical coordinates before
        // the system pointer query necessarily reflects the movement. Only
        // the latest location is needed. Never render inside the callback.
        let pt = unsafe { (*(data as *const MSLLHOOKSTRUCT)).pt };
        if MOTION.replace(Some([pt.x, pt.y])).is_none() {
            // A sent hook callback can run inside the OS wait without
            // completing it. Post one wake for the whole burst of moves.
            unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_NULL, 0, 0) };
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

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

// Each native UI thread needs its own initialization to create a control.
// Keep a concurrent teardown out of a visibility transition. No lock
// spans painting, waiting for an acknowledgement or sleeping on retry.
static MAGNIFICATION_USERS: Mutex<usize> = Mutex::new(0);

/// Keeps the Windows Magnification API available for a native control.
/// Embedders using a magnifier alongside a CyberHand cursor can hold this
/// guard until their control has been destroyed. Acquiring it has no effect
/// on system pointer visibility, magnification or the current display.
pub struct Magnification {
    _module: Module,
    show: Switch,
    uninitialize: Lifecycle,
}

impl Magnification {
    /// Initialize on the calling thread. Each guard owns a loader reference
    /// and pairs its initialization with a release on that same thread.
    pub fn acquire() -> Result<Self> {
        // SAFETY: only load the OS copy. Each export uses its Win32 ABI and
        // BOOL is a signed 32-bit value. The module outlives every call.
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
            let mut users = MAGNIFICATION_USERS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ensure!(initialize() != 0, "cannot initialize magnification");
            *users += 1;
            Ok(Self {
                _module: module,
                show,
                uninitialize,
            })
        }
    }

    /// Some Windows builds decline to register an image callback while
    /// another UI thread holds the API. A failed sampler can wait for a
    /// later frame with no active users instead of retrying every frame.
    pub fn in_use() -> bool {
        *MAGNIFICATION_USERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            != 0
    }
}

impl Drop for Magnification {
    fn drop(&mut self) {
        let mut users = MAGNIFICATION_USERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: this thread still owns its loader reference.
        unsafe {
            (self.uninitialize)();
        }
        *users -= 1;
    }
}

#[derive(Default)]
struct Visibility {
    restore_pending: bool,
}

impl Visibility {
    fn set(&mut self, hide: bool, mut show: impl FnMut(bool) -> bool) -> Result<()> {
        if self.restore_pending == hide {
            return Ok(());
        }
        if hide {
            // Arm cleanup before the native boundary. Even a reported
            // failure must not strand a partially applied visibility change.
            self.restore_pending = true;
            ensure!(show(false), "cannot hide the system cursor");
            return Ok(());
        }
        // A successful release is normally a single call. On a transient
        // failure, retain the input lease through a short bounded retry.
        // If all attempts fail, Drop still owes a final restoration.
        for delay in [0, 1, 16] {
            if delay != 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            if show(true) {
                self.restore_pending = false;
                return Ok(());
            }
        }
        anyhow::bail!("cannot restore the system cursor")
    }
}

struct Pointer {
    api: Magnification,
    visibility: Visibility,
}

impl Pointer {
    fn new() -> Result<Self> {
        Ok(Self {
            api: Magnification::acquire()?,
            visibility: Visibility::default(),
        })
    }

    fn set_hidden(&mut self, hidden: bool) -> Result<()> {
        // SAFETY: the lease keeps the module and initialization alive
        // through all attempts. Only the physical input owner hides it.
        self.visibility.set(hidden, |show| {
            let _transition = MAGNIFICATION_USERS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            unsafe { (self.api.show)(i32::from(show)) != 0 }
        })
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        let _ = self.set_hidden(false);
    }
}

// UpdateLayeredWindow copies the selected DIB. Retain that DIB on this
// UI thread only when its caption can be presented again during a burst.
pub(super) struct Image {
    bitmap: Bitmap,
    size: SIZE,
}

impl Image {
    pub fn bytes(&self) -> usize {
        self.size.cx as usize * self.size.cy as usize * 4
    }
}

// Only the small, explicitly interactive close control uses this
// procedure. Never activate an application or steal focus from an editor
// when the user dismisses ink. The main layered surface stays transparent.
unsafe extern "system" fn button_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_NCHITTEST => HTCLIENT as isize,
        // SAFETY: the private HWND stores the original procedure from
        // SetWindowLongPtrW. Forward all lifecycle messages, including
        // WM_NCDESTROY, so STATIC can release its own state normally.
        _ => unsafe {
            let original = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            CallWindowProcW(
                std::mem::transmute::<isize, WNDPROC>(original),
                hwnd,
                msg,
                w,
                l,
            )
        },
    }
}

pub struct Window {
    hwnd: HWND,
    pub(super) click: super::annotations::Click,
    motion: HHOOK,
    bounds: RECT,
    pub scale: f32,
    pointer: Option<Pointer>,
    excluded: bool,
    cloaked: bool,
    _physical: PhysicalPixels,
}

impl Window {
    pub fn new() -> Result<Self> {
        Self::create(true)
    }

    // The compositor supplies ink to desktop captures in its visible
    // position and layer order. Only the pointer and dismissal control
    // request capture exclusion, where the compositor supports it.
    pub(super) fn ink() -> Result<Self> {
        Self::create(false)
    }

    fn create(exclude_from_capture: bool) -> Result<Self> {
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
            let excluded =
                exclude_from_capture && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0;
            Ok(Self {
                hwnd,
                click: Default::default(),
                motion: null_mut(),
                bounds: RECT::default(),
                scale: 1.,
                pointer: None,
                excluded,
                cloaked: false,
                _physical: physical,
            })
        }
    }
    pub(super) fn enable_button(&mut self, _icon: &Pixmap) -> Result<()> {
        // SAFETY: this thread created the private popup and owns its
        // lifetime. Both the prior STATIC procedure and the extended
        // style are nonzero. Per-pixel alpha still excludes empty corners.
        unsafe {
            let original = GetWindowLongPtrW(self.hwnd, GWLP_WNDPROC);
            ensure!(original != 0, "cannot read annotation procedure");
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, original);
            ensure!(
                GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) == original
                    && SetWindowLongPtrW(
                        self.hwnd,
                        GWLP_WNDPROC,
                        button_proc as *const () as isize
                    ) != 0,
                "cannot install annotation button"
            );
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            ensure!(
                SetWindowLongPtrW(
                    self.hwnd,
                    GWL_EXSTYLE,
                    style & !(WS_EX_TRANSPARENT as isize)
                ) != 0,
                "cannot enable annotation button"
            );
        }
        self.track(true)
    }
    pub fn point(&self, _connected: bool, _refresh: bool) -> Result<Point> {
        MOTION.take().map_or_else(point, Ok)
    }

    pub fn alpha(&self) -> bool {
        let mut active = 0;
        // SAFETY: DWM writes one BOOL to this thread's stack.
        unsafe { DwmIsCompositionEnabled(&mut active) >= 0 && active != 0 }
    }

    pub fn track(&mut self, enabled: bool) -> Result<()> {
        // Use a thread-owned hook only between commands. The active drawing
        // path samples at its normal cadence without blocking injected input.
        unsafe {
            if enabled && self.motion.is_null() {
                MOTION.set(None);
                self.motion =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(moved), GetModuleHandleW(null()), 0);
                ensure!(
                    !self.motion.is_null(),
                    "cannot follow pointer between requests"
                );
            } else if !enabled && !self.motion.is_null() {
                UnhookWindowsHookEx(self.motion);
                self.motion = null_mut();
                MOTION.set(None);
            }
        }
        Ok(())
    }

    pub fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()> {
        let ms = deadline.map_or(INFINITE, |end| {
            end.saturating_duration_since(Instant::now())
                .as_nanos()
                .div_ceil(1_000_000) as u32
        });
        let event = wake.0.as_raw_handle();
        // SAFETY: wait on the retained event and this thread's message
        // queue, including sent messages that deliver low-level hooks.
        let reason =
            unsafe { MsgWaitForMultipleObjectsEx(1, &event, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        ensure!(reason != WAIT_FAILED, "cursor message wait failed");
        self.pump();
        Ok(())
    }
    pub fn current(&self) -> Result<bool> {
        // A parked HWND can be reused. The first draw rechecks its monitor.
        Ok(unsafe { IsWindow(self.hwnd) } != 0
            && (!self.cloaked || cloak_state(self.hwnd) == Some(DWM_CLOAKED_APP)))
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

    pub fn reposition(&self, at: Point) -> Result<()> {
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
        Ok(())
    }
    pub fn upload(&self, pix: Pixmap, at: Point) -> Result<Image> {
        let size = SIZE {
            cx: pix.width() as i32,
            cy: pix.height() as i32,
        };
        let mut bitmap = Bitmap::new([size.cx, size.cy])?;
        bitmap.upload(&bgra(pix));
        let image = Image { bitmap, size };
        self.paint(&image, at)?;
        Ok(image)
    }
    pub fn paint(&self, image: &Image, at: Point) -> Result<()> {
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
                    &image.size,
                    image.bitmap.dc,
                    &POINT::default(),
                    0,
                    &blend,
                    ULW_ALPHA
                ) != 0,
                "cannot display cursor"
            );
        }
        Ok(())
    }
    fn set_cloak(&self, hidden: bool) -> bool {
        let value = i32::from(hidden);
        // SAFETY: the compositor reads a BOOL synchronously. Cloaking
        // leaves the layered surface mapped and never activates the HWND.
        unsafe {
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CLOAK as u32,
                (&raw const value).cast(),
                size_of::<i32>() as u32,
            ) >= 0
        }
    }
    // Loading the system magnification stack can take several display
    // refreshes. Initialization alone leaves the physical pointer visible.
    pub fn prepare_pointer(&mut self) -> Result<()> {
        if self.pointer.is_none() {
            self.pointer = Some(Pointer::new()?);
        }
        Ok(())
    }
    pub fn reveal(&mut self, follow: bool) -> Result<()> {
        if self.cloaked {
            // Position and paint while still hidden. Only replace the
            // physical pointer once the compositor confirms presentation.
            ensure!(
                self.set_cloak(false) && cloak_state(self.hwnd) == Some(0),
                "cannot reveal the agent cursor"
            );
            self.cloaked = false;
        } else {
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        if follow {
            // Only the coordinate lease owner can replace the native cursor.
            self.prepare_pointer()?;
            self.pointer.as_mut().unwrap().set_hidden(true)?;
        }
        Ok(())
    }
    pub fn restore_pointer(&mut self) -> Result<()> {
        if let Some(pointer) = &mut self.pointer {
            pointer.set_hidden(false)?;
        }
        Ok(())
    }
    pub fn park(&mut self) -> Result<()> {
        // Restore before touching the compositor. Even if cloak verification
        // fails, a user stop must leave the real pointer available.
        self.restore_pointer()?;
        // Avoid a full hide/show and its window-manager notifications on
        // every request. Keep the ordinary hide path for capture and for
        // desktops that cannot cloak this window. A failed verification
        // retires the surface through Drop before the lease is released.
        if !self.cloaked && unsafe { IsWindowVisible(self.hwnd) } != 0 {
            if self.set_cloak(true) {
                ensure!(
                    cloak_state(self.hwnd).is_some_and(|mask| mask & DWM_CLOAKED_APP != 0),
                    "cannot verify that the agent cursor was hidden"
                );
                self.cloaked = true;
            } else {
                self.hide(false)?;
            }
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
                if msg.hwnd == self.hwnd {
                    match msg.message {
                        WM_LBUTTONDOWN => self.click.press(),
                        WM_LBUTTONUP => self.click.release(true),
                        WM_CANCELMODE | WM_CAPTURECHANGED => self.click.reset(),
                        _ => (),
                    }
                }
                DispatchMessageW(&msg);
            }
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.track(false);
        // Restore native visibility on normal exit, broken pipes and errors.
        drop(self.pointer.take());
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a window station that permits a private desktop"]
fn private_desktop_annotation_button_does_not_activate_or_block_ink() -> Result<()> {
    use windows_sys::Win32::{
        System::StationsAndDesktops::*, UI::Input::KeyboardAndMouse::GetActiveWindow,
    };

    fn check() -> Result<()> {
        let mut ink = Window::ink()?;
        let mut close = Window::new()?;
        let mut pixels = Pixmap::new(80, 80).unwrap();
        pixels.fill(tiny_skia::Color::WHITE);
        ink.upload(pixels, [80, 80])?;
        ink.reveal(false)?;
        let mut icon = Pixmap::new(22, 22).unwrap();
        icon.fill(tiny_skia::Color::BLACK);
        close.enable_button(&icon)?;
        close.upload(icon, [93, 93])?;
        close.reveal(false)?;
        // SAFETY: both targets belong to this thread on a non-input
        // desktop. Post only to the private HWND, never to the real mouse.
        unsafe {
            let hit = || WindowFromPoint(POINT { x: 104, y: 104 });
            ensure!(hit() == close.hwnd, "button did not receive the hit");
            ensure!(WindowFromPoint(POINT { x: 140, y: 140 }) != ink.hwnd);
            ensure!(SendMessageW(close.hwnd, WM_MOUSEACTIVATE, 0, 0) == MA_NOACTIVATE as isize);
            ensure!(PostMessageW(close.hwnd, WM_LBUTTONDOWN, 1, 0) != 0);
            ensure!(PostMessageW(close.hwnd, WM_LBUTTONUP, 0, 0) != 0);
            close.pump();
            ensure!(close.click.take() && !close.click.take());
            close.hide(false)?;
            ensure!(hit() != close.hwnd && hit() != ink.hwnd);
            ensure!(GetActiveWindow() != close.hwnd && GetActiveWindow() != ink.hwnd);
        }
        Ok(())
    }

    // The new desktop is never switched onto the physical display. A
    // fresh thread can bind before creating any windows or installing a
    // hook. Restore its original binding before closing the private one.
    std::thread::spawn(|| unsafe {
        let original = GetThreadDesktop(GetCurrentThreadId());
        let name: Vec<_> = format!("cyberhand-{}\0", uuid::Uuid::new_v4())
            .encode_utf16()
            .collect();
        let access =
            DESKTOP_CREATEWINDOW | DESKTOP_HOOKCONTROL | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS;
        let test = CreateDesktopW(name.as_ptr(), null(), null(), 0, access, null());
        ensure!(!test.is_null(), "cannot create test desktop");
        if SetThreadDesktop(test) == 0 {
            CloseDesktop(test);
            anyhow::bail!("cannot bind test desktop");
        }
        let result = check();
        ensure!(SetThreadDesktop(original) != 0);
        ensure!(CloseDesktop(test) != 0);
        result
    })
    .join()
    .unwrap()
}

#[cfg(test)]
#[test]
fn visibility_retries_only_when_a_physical_hide_was_attempted() -> Result<()> {
    let mut visibility = Visibility::default();
    visibility.set(false, |_| panic!("nothing to restore"))?;
    visibility.set(true, |show| !show)?;
    visibility.set(true, |_| panic!("already hidden"))?;
    let mut attempts = 0;
    visibility.set(false, |show| {
        assert!(show);
        attempts += 1;
        attempts == 2
    })?;
    assert_eq!(attempts, 2);
    visibility.set(false, |_| panic!("already restored"))?;
    assert!(visibility.set(true, |_| false).is_err());
    assert!(visibility.set(false, |_| false).is_err());
    assert!(visibility.restore_pending);
    visibility.set(false, |show| show)?;
    assert!(!visibility.restore_pending);
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires an idle, unobstructed interactive Windows desktop"]
fn parked_cursor_reveals_the_underlying_pixels() -> Result<()> {
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;

    let _lease = crate::session::coordinate_lock()?;
    let at = [128, 128];
    let mut backdrop = Window::new()?;
    let mut overlay = Window::new()?;
    // Both windows belong to this test. Make their pixels observable so
    // that capture exclusion cannot disguise an overlay left on screen.
    for window in [&mut backdrop, &mut overlay] {
        ensure!(unsafe { SetWindowDisplayAffinity(window.hwnd, WDA_NONE) } != 0);
        window.excluded = false;
    }
    let mut patch = Pixmap::new(20, 20).unwrap();
    patch.fill(tiny_skia::Color::WHITE);
    let white = backdrop.upload(patch, at)?;
    backdrop.reveal(false)?;
    let mut patch = Pixmap::new(20, 20).unwrap();
    patch.fill(tiny_skia::Color::BLACK);
    let sample = Bitmap::new([1, 1])?;
    let check = |white: bool| -> Result<()> {
        // SAFETY: wait for presentation and sample just the center of the
        // disposable patch, including layered windows. Always return the DC.
        unsafe {
            ensure!(DwmFlush() >= 0);
            let dc = GetDC(null_mut());
            ensure!(!dc.is_null());
            let copied = BitBlt(
                sample.dc,
                0,
                0,
                1,
                1,
                dc,
                at[0] + 10,
                at[1] + 10,
                SRCCOPY | CAPTUREBLT,
            );
            ReleaseDC(null_mut(), dc);
            ensure!(copied != 0);
            let color = GetPixel(sample.dc, 0, 0);
            ensure!(color != CLR_INVALID);
            for shift in [0, 8, 16] {
                let channel = (color >> shift) & 255;
                ensure!(
                    if white { channel > 200 } else { channel < 55 },
                    "expected white={white}, observed {color:#08x}"
                );
            }
        }
        Ok(())
    };
    check(true)?;
    let black = overlay.upload(patch, at)?;
    overlay.reveal(false)?;
    for _ in 0..3 {
        check(false)?;
        overlay.park()?;
        check(true)?;
        ensure!(overlay.current()?);
        overlay.reposition(at)?;
        overlay.reveal(false)?;
        check(false)?;
        overlay.paint(&white, at)?;
        check(true)?;
        overlay.paint(&black, at)?;
    }
    check(false)?;
    overlay.hide(true)?;
    check(true)
}
