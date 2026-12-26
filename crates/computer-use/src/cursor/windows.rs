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
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
            Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent},
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

// An auto-reset event wakes the native message wait for a new view or
// disconnect. It stays signalled if the update arrives just before the wait.
pub(crate) struct Wake(OwnedHandle);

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
    static RECHECK: Cell<bool> = const { Cell::new(false) };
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

// The window manager can cover a stationary pointer while the render
// thread sleeps. Coalesce that burst just like mouse motion. Out-of-context
// callbacks run on this thread and must never render or change focus.
unsafe extern "system" fn presentation_changed(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    match event {
        EVENT_SYSTEM_DESKTOPSWITCH => MOTION.set(None),
        EVENT_SYSTEM_FOREGROUND => {}
        // Reordering top-level windows changes the desktop's child list.
        EVENT_OBJECT_REORDER if hwnd == unsafe { GetDesktopWindow() } => {}
        EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_LOCATIONCHANGE
            if object == OBJID_WINDOW
                && !hwnd.is_null()
                && unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_CHILD == 0 => {}
        _ => return,
    }
    if !RECHECK.replace(true) {
        unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_NULL, 0, 0) };
    }
}

// Only the physical cursor owner subscribes. Skip this thread so moving,
// raising or withdrawing our own surface cannot cause a feedback loop.
struct PresentationWatch([HWINEVENTHOOK; 4]);

impl PresentationWatch {
    fn new() -> Self {
        let events = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
            (EVENT_OBJECT_SHOW, EVENT_OBJECT_REORDER),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        ];
        // SAFETY: User32 queues these callbacks on the registering thread.
        // The static callback borrows no window or host application state.
        Self(events.map(|(first, last)| unsafe {
            SetWinEventHook(
                first,
                last,
                null_mut(),
                Some(presentation_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNTHREAD,
            )
        }))
    }

    fn available(&self) -> bool {
        self.0.iter().all(|h| !h.is_null())
    }
}

impl Drop for PresentationWatch {
    fn drop(&mut self) {
        for hook in self.0 {
            if !hook.is_null() {
                // SAFETY: the registration belongs to this native UI thread.
                unsafe { UnhookWinEvent(hook) };
            }
        }
        RECHECK.set(false);
    }
}

fn on_input_desktop() -> bool {
    let mut active = 0i32;
    // SAFETY: query a BOOL on the thread's borrowed desktop. The input
    // desktop can be protected. Never try to open it or switch to it.
    unsafe {
        GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_IO,
            (&raw mut active).cast(),
            size_of::<i32>() as u32,
            null_mut(),
        ) != 0
            && active != 0
    }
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
pub(crate) struct Image {
    bitmap: Bitmap,
    size: SIZE,
}

impl Image {
    pub fn bytes(&self) -> usize {
        self.size.cx as usize * self.size.cy as usize * 4
    }
}

pub struct Window {
    hwnd: HWND,
    motion: HHOOK,
    watch: Option<PresentationWatch>,
    bounds: RECT,
    pub scale: f32,
    pointer: Option<Pointer>,
    excluded: bool,
    cloaked: bool,
    _physical: PhysicalPixels,
}

// A drawing can outlive the command that created it, including when it
// belongs to an embedded controller in another process. Mark the native
// surface itself so observers need no title, executable or PID heuristics.
const OVERLAY_PROPERTY: *const u16 = w!("CyberHand.ComputerUse.Overlay");

impl Window {
    pub(crate) fn is_overlay(hwnd: HWND) -> bool {
        // SAFETY: User32 looks up a non-owning property on a window handle.
        // A disappearing window simply has no property to report.
        unsafe { GetPropW(hwnd, OVERLAY_PROPERTY) == hwnd }
    }

    pub fn new() -> Result<Self> {
        let mut cursor = Self::overlay(w!("CyberHand cursor"))?;
        // Only the agent's pointer is presentation chrome. Annotations
        // are shared desktop content, including in a user's own recording.
        // SAFETY: the new top-level HWND is owned by this thread. On a
        // desktop without capture exclusion we hide the cursor on demand.
        cursor.excluded =
            unsafe { SetWindowDisplayAffinity(cursor.hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 };
        Ok(cursor)
    }

    pub(crate) fn annotation() -> Result<Self> {
        Self::overlay(w!("CyberHand annotations"))
    }

    fn overlay(title: *const u16) -> Result<Self> {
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
                title,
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
            ensure!(!hwnd.is_null(), "cannot create overlay window");
            // The HWND is a marker, never a pointer to process memory.
            // Install before showing the window and release it on teardown.
            if SetPropW(hwnd, OVERLAY_PROPERTY, hwnd) == 0 {
                let error = std::io::Error::last_os_error();
                DestroyWindow(hwnd);
                return Err(error).context("cannot mark overlay window");
            }
            Ok(Self {
                hwnd,
                motion: null_mut(),
                watch: None,
                bounds: RECT::default(),
                scale: 1.,
                pointer: None,
                excluded: false,
                cloaked: false,
                _physical: physical,
            })
        }
    }
    pub fn follow_point(&mut self) -> Result<Option<Point>> {
        // Subscribe before reading the desktop so a switch while the
        // pointer is settling cannot be lost. Leave the native pointer in
        // charge if we cannot watch it or can no longer follow its position.
        let motion = MOTION.take();
        if self
            .watch
            .get_or_insert_with(PresentationWatch::new)
            .available()
            && on_input_desktop()
            && let Some(at) = motion.or_else(|| point().ok())
        {
            return Ok(Some(at));
        }
        RECHECK.set(false);
        self.hide(false)?;
        Ok(None)
    }

    // Only higher top-level windows can obscure the pointer. Test the
    // arrow body as well as its tip, leaving a label free to straddle
    // another window. Hidden or cloaked system surfaces are common even
    // at the very front of the Z order. Bound the walk under window churn.
    fn exposed(&self, [x, y]: Point) -> bool {
        let extent = (20. * self.scale).ceil() as i32;
        let mut above = self.hwnd;
        for _ in 0..128 {
            // SAFETY: User32 owns these non-borrowed HWNDs. A disappearing
            // window cannot obstruct input. No messages go to other apps.
            unsafe {
                above = GetWindow(above, GW_HWNDPREV);
                if above.is_null() {
                    return true;
                }
                let mut area = RECT::default();
                if IsWindowVisible(above) != 0
                    && IsIconic(above) == 0
                    && (GetWindowRect(above, &mut area) == 0
                        || (area.left < x + extent
                            && x < area.right
                            && area.top < y + extent
                            && y < area.bottom))
                    && cloak_state(above).is_none_or(|v| v == 0)
                {
                    return false;
                }
            }
        }
        false
    }

    fn bring_forward(&self, at: Point) -> bool {
        if self.exposed(at) {
            return true;
        }
        // HWND_TOPMOST orders peers on this desktop. A successful call
        // cannot guarantee visibility above shell or protected surfaces.
        // Try once without activating our window, then verify the result.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            ) != 0
                && self.exposed(at)
        }
    }

    pub fn maintain_pointer(&mut self, at: Point, moved: bool) -> Result<()> {
        let changed = RECHECK.take();
        if !changed && !moved {
            return Ok(());
        }
        if !self.bring_forward(at) {
            return self.hide(false);
        }
        // A higher window may have disappeared while we waited. Reuse
        // the last painted bitmap, including the current physical hotspot.
        if unsafe { IsWindowVisible(self.hwnd) } == 0 {
            self.reveal(true)?;
        }
        if !on_input_desktop()
            || unsafe { IsWindowVisible(self.hwnd) } == 0
            || cloak_state(self.hwnd) != Some(0)
        {
            return self.hide(false);
        }
        self.pointer.as_mut().unwrap().set_hidden(true)
    }

    pub fn excluded(&self) -> bool {
        self.excluded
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
            // Only maintain_pointer can hide the native cursor, after
            // verifying that this window actually covers the hotspot.
            self.prepare_pointer()?;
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
        self.watch = None;
        self.track(false)?;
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
            self.restore_pointer()?;
            unsafe {
                if IsWindowVisible(self.hwnd) != 0 {
                    ShowWindow(self.hwnd, SW_HIDE);
                }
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
        let _ = self.track(false);
        // Restore native visibility on normal exit, broken pipes and errors.
        drop(self.pointer.take());
        self.watch = None;
        unsafe {
            RemovePropW(self.hwnd, OVERLAY_PROPERTY);
            DestroyWindow(self.hwnd);
        }
    }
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
#[ignore = "briefly displays a click-through swatch on the interactive Windows desktop"]
fn annotation_pixels_are_available_to_an_independent_screen_reader() -> Result<()> {
    use crate::desktop::{Region, ScreenCapture, displays};
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;

    // Verify the OS policy for external recorders as well as a native
    // read from the same small region. No user desktop image is saved.
    let display = displays()?
        .into_iter()
        .find(|d| d.primary)
        .context("no primary display")?;
    let at = display.desktop_point([128, 128])?;
    let mut overlay = Window::annotation()?;
    let mut affinity = u32::MAX;
    // SAFETY: the top-level window and DWORD remain alive until return.
    ensure!(unsafe { GetWindowDisplayAffinity(overlay.hwnd, &mut affinity) } != 0);
    ensure!(
        affinity == WDA_NONE,
        "annotations excluded from desktop capture"
    );
    let mut patch = Pixmap::new(24, 24).unwrap();
    patch.fill(tiny_skia::Color::from_rgba8(231, 49, 86, 255));
    overlay.upload(patch, at)?;
    overlay.reveal(false)?;
    // SAFETY: wait for the test window's first composed presentation.
    ensure!(unsafe { DwmFlush() } >= 0);
    let region = Region {
        at: at.map(|p| p + 8),
        size: [8, 8],
    };
    let mut screen = ScreenCapture::for_region(&display, region)?;
    for _ in 0..3 {
        ensure!(
            screen
                .frame()?
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [86, 49, 231]),
            "missing annotation in desktop pixels"
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "briefly stacks two click-through swatches on the interactive Windows desktop"]
fn stationary_pointer_recovers_from_a_new_topmost_window_without_activation() -> Result<()> {
    use crate::desktop::{Region, ScreenCapture, displays};
    use std::{sync::mpsc, time::Duration};
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;

    let _lease = crate::session::coordinate_lock()?;
    let display = displays()?
        .into_iter()
        .find(|d| d.primary)
        .context("no primary display")?;
    let at = display.desktop_point([128, 128])?;
    let region = Region {
        at: at.map(|p| p + 8),
        size: [8, 8],
    };
    let mut screen = ScreenCapture::for_region(&display, region)?;
    let mut check = |color: u8| -> Result<()> {
        // Read the compositor's result, not the order requested by the app.
        ensure!(unsafe { DwmFlush() } >= 0);
        ensure!(
            screen
                .frame()?
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [color; 3]),
            "expected a {color} swatch"
        );
        Ok(())
    };
    let paint = |window: &mut Window, color: tiny_skia::Color| -> Result<()> {
        let mut patch = Pixmap::new(24, 24).unwrap();
        patch.fill(color);
        window.upload(patch, at)?;
        window.reveal(false)?;
        window.reposition(at)
    };
    let mut cursor = Window::new()?;
    ensure!(
        cursor.follow_point()?.is_some(),
        "desktop event monitoring unavailable"
    );
    // Expose just this test swatch to the independent pixel reader.
    // No call here hides the user's real pointer or moves it to the sample.
    ensure!(unsafe { SetWindowDisplayAffinity(cursor.hwnd, WDA_NONE) } != 0);
    paint(&mut cursor, tiny_skia::Color::BLACK)?;
    check(0)?;
    ensure!(cursor.exposed(at), "unexpected initial obstruction");
    let focus = unsafe { GetForegroundWindow() };
    std::thread::scope(|scope| -> Result<()> {
        let (ready, shown) = mpsc::sync_channel(1);
        let (_keep, done) = mpsc::channel::<()>();
        let wake = Wake::new()?;
        cursor.pump();
        RECHECK.set(false);
        // A second UI thread exercises the real WinEvent notification.
        // Dropping the owner channel always releases the covering window.
        scope.spawn(move || {
            let mut cover = Window::annotation().unwrap();
            ready
                .send(paint(&mut cover, tiny_skia::Color::WHITE))
                .unwrap();
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                done.recv_timeout(Duration::from_millis(10))
            {
                cover.pump();
            }
        });
        shown.recv_timeout(Duration::from_secs(2))??;
        check(255)?;
        ensure!(!cursor.exposed(at), "topmost overlap was missed");
        let deadline = Instant::now() + Duration::from_secs(1);
        while !RECHECK.get() && Instant::now() < deadline {
            cursor.wait(&wake, Some(deadline))?;
        }
        ensure!(
            RECHECK.take(),
            "stationary cursor did not receive a window event"
        );
        ensure!(
            cursor.bring_forward(at),
            "could not raise the covered cursor"
        );
        check(0)?;
        ensure!(unsafe { GetForegroundWindow() } == focus, "focus changed");
        cursor.park()?;
        ensure!(cursor.watch.is_none());
        check(255)
    })
}

#[cfg(test)]
#[test]
#[ignore = "briefly replaces the real cursor at its unchanged position on the Windows desktop"]
fn loss_of_compositor_visibility_restores_the_native_pointer() -> Result<()> {
    use super::{Surface, View};
    let _lease = crate::session::coordinate_lock()?;
    let mut surface = Surface::new(None)?;
    let mut view = View {
        follow: true,
        ..View::default()
    };
    surface.display(&mut view, false)?;
    let window = &mut surface.window;
    let hidden = |w: &Window| {
        w.pointer
            .as_ref()
            .is_some_and(|p| p.visibility.restore_pending)
    };
    ensure!(hidden(window), "physical cursor was not replaced");
    // Simulate loss of presentation on our own HWND only. Do not request
    // elevation or change desktops to exercise the fail-safe path.
    ensure!(window.set_cloak(true));
    RECHECK.set(true);
    window.maintain_pointer(surface.last.unwrap(), false)?;
    ensure!(
        !hidden(window),
        "native cursor left hidden behind a cloaked surface"
    );
    ensure!(window.set_cloak(false));
    RECHECK.set(true);
    surface.display(&mut view, false)?;
    ensure!(hidden(&surface.window), "decoration did not resume");
    surface.window.park()?;
    ensure!(!hidden(&surface.window));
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
