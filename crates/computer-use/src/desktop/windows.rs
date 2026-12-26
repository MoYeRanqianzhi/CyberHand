use super::{
    Button, Display, InputError, Point, Region, ReleaseErrors, State, StopSource, StopToken,
    Takeover, key_index, stop::Sequence, text_chars,
};
use crate::config::Stop;
use anyhow::{Result, ensure};
use std::{
    cell::Cell,
    mem::size_of,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::{copy_nonoverlapping, null_mut},
    sync::mpsc,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Gdi::*,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
mod duplication;

// A focus HWND can be reused. Include the owning thread and its layout.
pub(super) type KeyboardTarget = (usize, u32, usize);

pub(crate) struct Native {
    primary: Display,
    pub(super) interrupt: StopSource,
    pub(super) releases: ReleaseErrors,
    // Cache at most one unhooked message thread per physical connection.
    // There is no shared sequence state between tasks or watch windows.
    keyboard: Keyboard,
}

// A cloaked top-level window retains WS_VISIBLE but the compositor does
// not present it. Keep a failed query distinct from a confirmed zero mask.
pub(crate) fn cloak_state(hwnd: HWND) -> Option<u32> {
    let mut state = 0u32;
    // SAFETY: DWMWA_CLOAKED returns a DWORD into the supplied stack slot.
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut state).cast(),
            size_of::<u32>() as u32,
        )
    };
    (result >= 0).then_some(state)
}

// DPI awareness is a property of the host application. Enter physical
// coordinates for a synchronous desktop call, then restore the host thread
// before it can run any other work on its event loop.
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub fn enter() -> Result<Self> {
        // SAFETY: the previous context is an opaque OS value, valid for the
        // matching restoration on the same thread. The raw pointer is !Send.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        ensure!(
            !previous.is_null(),
            "physical pixel coordinates require per-monitor DPI awareness"
        );
        Ok(Self(previous))
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

pub(crate) fn point() -> Result<Point> {
    // Even GetPhysicalCursorPos can return virtualized coordinates on a
    // DPI-unaware host thread. Read in the same space as BitBlt and the
    // overlay so targeting checks compare actual screen pixels.
    let _physical = PhysicalPixels::enter()?;
    let mut p = POINT::default();
    // SAFETY: the OS fills one writable POINT in the current desktop's space.
    ensure!(
        unsafe { GetPhysicalCursorPos(&mut p) } != 0,
        "cannot read desktop pointer"
    );
    Ok([p.x, p.y])
}

fn primary_display() -> Result<Display> {
    let _physical = PhysicalPixels::enter()?;
    monitor_info(monitor_at([0, 0]))
}

// A device name survives changes in enumeration order. A numeric monitor
// index can silently select the wrong desktop after a hotplug.
fn query_monitor(monitor: HMONITOR) -> Result<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with MONITORINFO. The size above tells
    // Windows to fill the trailing UTF-16 device name as well.
    ensure!(
        unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) } != 0,
        "display is unavailable"
    );
    Ok(info)
}

fn device_name(info: &MONITORINFOEXW) -> &[u16] {
    let name = info.szDevice.split(|&c| c == 0).next().unwrap();
    name.strip_prefix(&[92, 92, 46, 92]).unwrap_or(name)
}

fn monitor_info(monitor: HMONITOR) -> Result<Display> {
    let info = query_monitor(monitor)?;
    let rect = info.monitorInfo.rcMonitor;
    Ok(Display {
        id: String::from_utf16(device_name(&info))?,
        origin: [rect.left, rect.top],
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

fn monitor_at([x, y]: Point) -> HMONITOR {
    // A virtual desktop's bounding rectangle can include gaps. Returning
    // the nearest monitor would turn an invalid click into a real one.
    unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) }
}

/// Read the actual pointer and the output at that desktop pixel. A gap
/// has no output. Never substitute the nearest monitor or a cached target.
pub fn pointer() -> Result<(Point, Option<Display>)> {
    let at = point()?;
    let _physical = PhysicalPixels::enter()?;
    let monitor = monitor_at(at);
    let output = (!monitor.is_null())
        .then(|| monitor_info(monitor))
        .transpose()?;
    Ok((at, output))
}

fn verify_display(display: &Display) -> Result<()> {
    // Compare the fixed-size OS buffer in place on the video path. The
    // origin alone can point to a different device after a rearrangement.
    let info = query_monitor(monitor_at(display.origin))?;
    let rect = info.monitorInfo.rcMonitor;
    ensure!(
        [rect.left, rect.top] == display.origin
            && rect.right - rect.left == display.width
            && rect.bottom - rect.top == display.height
            && (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0) == display.primary
            && device_name(&info)
                .iter()
                .copied()
                .eq(display.id.encode_utf16()),
        "display changed. Run list-displays again"
    );
    Ok(())
}

/// Enumerate current monitor rectangles in signed physical desktop pixels.
pub fn displays() -> Result<Vec<Display>> {
    unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: isize) -> i32 {
        // SAFETY: enumeration is synchronous and exclusively borrows this
        // vector for the lifetime of each callback.
        unsafe { (&mut *(data as *mut Vec<HMONITOR>)).push(monitor) };
        1
    }
    let _physical = PhysicalPixels::enter()?;
    let mut handles = Vec::<HMONITOR>::new();
    let data = (&mut handles as *mut Vec<HMONITOR>) as isize;
    ensure!(
        unsafe { EnumDisplayMonitors(null_mut(), std::ptr::null(), Some(collect), data) } != 0
            && !handles.is_empty(),
        "cannot enumerate displays"
    );
    handles.into_iter().map(monitor_info).collect()
}

// Own the selected bitmap together with its memory DC. Restore the previous
// selection before releasing either handle, including on early return.
pub(crate) struct Bitmap {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    data: *mut u8,
    len: usize,
}

impl Bitmap {
    pub fn new(size: Point) -> Result<Self> {
        let [w, h] = size;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: a top-down 32-bit DIB has exactly four bytes per pixel.
        // All pointers remain owned by this object until Drop.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            ensure!(!dc.is_null(), "cannot allocate drawing surface");
            let mut data = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut data, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                anyhow::bail!("cannot allocate bitmap")
            }
            let old = SelectObject(dc, bitmap);
            let result = Self {
                dc,
                bitmap,
                old,
                data: data.cast(),
                len: w as usize * h as usize * 4,
            };
            ensure!(!data.is_null() && !old.is_null(), "cannot select bitmap");
            Ok(result)
        }
    }
    pub fn upload(&mut self, bytes: &[u8]) {
        assert_eq!(bytes.len(), self.len);
        // SAFETY: the source is an independent premultiplied BGRA buffer.
        unsafe { copy_nonoverlapping(bytes.as_ptr(), self.data, self.len) }
    }

    fn capture(&mut self, region: Region) -> Result<&[u8]> {
        let [x, y] = region.at;
        let [w, h] = region.size;
        // SAFETY: the selected bitmap belongs to this thread. Release the
        // screen DC on every path and flush pending writes before borrowing
        // the pixels. The mutable receiver prevents another blit meanwhile.
        unsafe {
            let dc = GetDC(null_mut());
            ensure!(!dc.is_null(), "cannot acquire screen");
            // Ink lives in independent layered windows. Include those
            // pixels even for a small crop that never uses duplication.
            let ok = BitBlt(self.dc, 0, 0, w, h, dc, x, y, SRCCOPY | CAPTUREBLT);
            ReleaseDC(null_mut(), dc);
            ensure!(ok != 0 && GdiFlush() != 0, "cannot capture desktop");
            Ok(std::slice::from_raw_parts(self.data, self.len))
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: all three handles were obtained from this memory DC.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// A read-only stream of top-down BGRA frames in physical pixels. Keep the
/// surface on its creating thread. It owns no input device or pointer lease.
pub struct ScreenCapture {
    display: Display,
    region: Region,
    bitmap: Option<Bitmap>,
    acceleration: duplication::Stream,
}

impl ScreenCapture {
    pub fn open() -> Result<Self> {
        Self::for_display(&primary_display()?)
    }

    /// Capture only this output. Recheck the geometry before allocating
    /// the bitmap and on every frame so an old selection cannot drift.
    pub fn for_display(display: &Display) -> Result<Self> {
        Self::for_region(display, display.bounds())
    }

    /// Read a rectangle in absolute desktop pixels. Allocate surfaces for
    /// just this rectangle while retaining the complete monitor binding.
    pub fn for_region(display: &Display, region: Region) -> Result<Self> {
        let _physical = PhysicalPixels::enter()?;
        verify_display(display)?;
        display.check_region(region)?;
        Ok(Self {
            display: display.clone(),
            region,
            bitmap: None,
            acceleration: duplication::Stream::default(),
        })
    }

    pub fn size(&self) -> Point {
        self.region.size
    }

    // Both the DIB stride and the staging texture belong to the original
    // dimensions. Release them on their owning thread. The next native
    // read verifies the display again before allocating the new bitmap.
    pub(super) fn resize(&mut self, region: Region) -> Result<()> {
        self.display.check_region(region)?;
        self.bitmap = None;
        self.acceleration = duplication::Stream::default();
        self.region = region;
        Ok(())
    }

    /// Prepare a long-running stream. Initialization overlaps ordinary GDI
    /// reads. A short-lived embedder can omit this to avoid loading GPU
    /// drivers into its process. Only large frames justify GPU readback.
    pub fn prepare_stream(&mut self) {
        let [w, h] = self.region.size;
        let area = i64::from(w) * i64::from(h);
        let output = i64::from(self.display.width) * i64::from(self.display.height);
        // Duplication tracks the whole output even for a partial copy.
        // Keep small and medium crops on the region-sized GDI path.
        if area >= 2_000_000 && area >= output - output / 4 {
            self.acceleration.start(&self.display, self.region.size);
        }
    }

    /// The next capture reuses this storage. Refuse a display resize so a
    /// previously negotiated coordinate space never refers to another image.
    pub fn frame(&mut self) -> Result<&[u8]> {
        self.frame_at(self.region.at)
    }

    // A DIB and a mapped staging texture both belong to the capture
    // thread. Deliver a snapshot that survives the next blit or unmap.
    pub(super) fn owned_frame(&mut self) -> Result<Vec<u8>> {
        Ok(self.frame()?.to_vec())
    }

    // Keep the allocation fixed, but select the requested source rectangle
    // for both native paths. A pan must never carry over the previous pixels.
    pub(super) fn frame_at(&mut self, at: Point) -> Result<&[u8]> {
        let region = Region { at, ..self.region };
        self.display.check_region(region)?;
        let _physical = PhysicalPixels::enter()?;
        let [w, h] = self.size();
        verify_display(&self.display)?;
        if let Some(pixels) = self.acceleration.read(at) {
            verify_display(&self.display)?;
            // Release the bootstrap DIB as soon as the mapped texture
            // supplies the frame. Recreate it only for an actual GDI read.
            self.bitmap = None;
            return Ok(pixels);
        }
        let bitmap = match &mut self.bitmap {
            Some(bitmap) => bitmap,
            slot @ None => slot.insert(Bitmap::new([w, h])?),
        };
        let pixels = bitmap.capture(region)?;
        verify_display(&self.display)?;
        Ok(pixels)
    }
}

impl Native {
    pub fn open() -> Result<Self> {
        Ok(Self {
            primary: primary_display()?,
            interrupt: StopSource::default(),
            releases: ReleaseErrors::default(),
            keyboard: Keyboard::default(),
        })
    }
    pub(super) async fn monitor(&self, stop: &Stop) -> Result<()> {
        self.keyboard.monitor(stop, self.interrupt.token()).await
    }
    pub fn refresh(&mut self) -> Result<Point> {
        self.primary = primary_display()?;
        point()
    }
    pub fn primary(&self) -> &Display {
        &self.primary
    }
    pub fn find_display(&self, id: &str) -> Result<Option<Display>> {
        if self.primary.id == id {
            return Ok(Some(self.primary.clone()));
        }
        Ok(displays()?.into_iter().find(|d| d.id == id))
    }
    pub fn point(&self) -> Result<Point> {
        point()
    }
    pub(super) fn state(&self) -> Result<State> {
        // A desktop switch can also make GetAsyncKeyState report all zeroes.
        let at = point()?;
        let mut s = State {
            at,
            ..Default::default()
        };
        // Only the high bit indicates a held key. The shared low bit can
        // describe a completed synthetic event, including our previous click.
        for k in 1u16..=254 {
            if unsafe { GetAsyncKeyState(k.into()) } >= 0 {
                continue;
            }
            match k {
                VK_LBUTTON => s.buttons |= 1,
                VK_MBUTTON => s.buttons |= 2,
                VK_RBUTTON => s.buttons |= 4,
                VK_XBUTTON1 => s.buttons |= 8,
                VK_XBUTTON2 => s.buttons |= 16,
                // Windows reports both the generic modifier and its side.
                // Compare physical sides to distinguish user-held Right Ctrl
                // from an intentional Left Ctrl in a synthetic chord.
                VK_CONTROL | VK_MENU | VK_SHIFT => (),
                _ => s.set_key(k as u8, true),
            }
        }
        Ok(s)
    }
    pub(super) fn pointer_window(&self) -> Result<(usize, u32)> {
        let [x, y] = point()?;
        // The point read restores the host DPI context. WindowFromPhysicalPoint
        // can still virtualize its argument on an unaware thread, selecting
        // a different window or missing the desktop near a scaled edge.
        let _physical = PhysicalPixels::enter()?;
        // Track the source top level, not a child that may be replaced as
        // part of the drag. HWND is opaque and can be recycled after exit.
        let root = unsafe { GetAncestor(WindowFromPhysicalPoint(POINT { x, y }), GA_ROOT) };
        let mut pid = 0;
        ensure!(
            !root.is_null() && unsafe { GetWindowThreadProcessId(root, &mut pid) } != 0,
            "cannot identify the drag source window"
        );
        Ok((root as usize, pid))
    }
    pub(super) fn stroke_state(
        &self,
        display: &Display,
        source: Option<(usize, u32)>,
    ) -> Result<State> {
        // Keep the held-key snapshot as close as possible to injection.
        // An HWND can be reused after the drag source exits.
        self.verify(display)?;
        if let Some((root, owner)) = source {
            let mut pid = 0;
            ensure!(
                unsafe { GetWindowThreadProcessId(root as HWND, &mut pid) } != 0 && pid == owner,
                "drag source window closed"
            );
        }
        self.state()
    }
    pub(super) fn keyboard_target(&self) -> Result<KeyboardTarget> {
        // Query the foreground input queue without attaching to it. Focus
        // may change between two fields in the same top-level application.
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        ensure!(
            unsafe { GetGUIThreadInfo(0, &mut gui) } != 0,
            InputError::FocusUnavailable
        );
        let target = if gui.hwndFocus.is_null() {
            gui.hwndActive
        } else {
            gui.hwndFocus
        };
        ensure!(!target.is_null(), InputError::FocusUnavailable);
        let tid = unsafe { GetWindowThreadProcessId(target, null_mut()) };
        ensure!(tid != 0, InputError::FocusUnavailable);
        Ok((target as usize, tid, unsafe { GetKeyboardLayout(tid) }
            as usize))
    }
    pub fn verify(&self, display: &Display) -> Result<()> {
        let _physical = PhysicalPixels::enter()?;
        verify_display(display)
    }
    pub fn contains(&self, at: Point) -> bool {
        let Ok(_physical) = PhysicalPixels::enter() else {
            return false;
        };
        !monitor_at(at).is_null()
    }
    pub fn move_to(&self, [x, y]: Point) -> Result<()> {
        // A cursor warp can generate WM_MOUSEMOVE without WM_POINTERUPDATE.
        // Use one input stream for hover, button transitions and every held
        // sample so pointer-aware canvases see the entire path.
        let _physical = PhysicalPixels::enter()?;
        // SAFETY: these metrics have no pointer arguments. Read the live
        // virtual bounds, including monitors above or left of the primary.
        let absolute = unsafe {
            [
                absolute_axis(
                    x,
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                )?,
                absolute_axis(
                    y,
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )?,
            ]
        };
        self.interrupt.check()?;
        mouse(
            MOUSEEVENTF_MOVE
                | MOUSEEVENTF_ABSOLUTE
                | MOUSEEVENTF_VIRTUALDESK
                | MOUSEEVENTF_MOVE_NOCOALESCE,
            0,
            absolute,
        )
    }
    pub fn button(&self, button: Button, down: bool) -> Result<()> {
        if down {
            self.interrupt.check()?;
        }
        let flag = match button {
            Button::Left => MOUSEEVENTF_LEFTDOWN,
            Button::Middle => MOUSEEVENTF_MIDDLEDOWN,
            Button::Right => MOUSEEVENTF_RIGHTDOWN,
        };
        mouse(if down { flag } else { flag << 1 }, 0, [0, 0])
    }
    pub fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        self.interrupt.check()?;
        if horizontal {
            mouse(MOUSEEVENTF_HWHEEL, 120 * delta, [0, 0])
        } else {
            mouse(MOUSEEVENTF_WHEEL, -120 * delta, [0, 0])
        }
    }
    pub(super) fn resolve_keys<'a>(&self, names: impl Iterator<Item = &'a str>) -> Result<Vec<u8>> {
        super::resolve_keys(names, |name| Ok(virtual_key(name)?.try_into()?))
    }
    pub(super) fn publish_hold(&self, keys: &[u8]) -> Result<Vec<OwnedHandle>> {
        keys.iter().copied().map(mark_hold).collect()
    }
    pub(super) fn key(&self, code: u8, down: bool) -> Result<()> {
        let k = u16::from(code);
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if (VK_PRIOR..=VK_DOWN).contains(&k) || matches!(k, VK_INSERT | VK_DELETE | VK_LWIN) {
            flags |= KEYEVENTF_EXTENDEDKEY
        }
        if down {
            self.interrupt.check()?;
            send(&[key(k, 0, flags)])
        } else {
            send(&[key(k, 0, flags)]).inspect_err(|e| ReleaseErrors::note(&self.releases.key, e))
        }
    }
    pub(super) async fn type_text(
        &self,
        text: &str,
        expected: State,
        wait: impl AsyncFn(State, KeyboardTarget) -> Result<()>,
    ) -> Result<()> {
        let target = self.keyboard_target()?;
        for ch in text_chars(text) {
            let state = self.state()?;
            if !state.matches(&expected) {
                wait(state, self.keyboard_target()?).await?;
            }
            ensure!(self.keyboard_target()? == target, InputError::FocusChanged);
            self.character(ch)?;
            // A cancellation boundary never splits a UTF-16 surrogate pair.
            tokio::task::yield_now().await;
        }
        Ok(())
    }
    fn character(&self, ch: char) -> Result<()> {
        // Keep surrogate pairs together and never borrow the clipboard.
        let mut units = [0; 2];
        let mut events = [INPUT::default(); 4];
        let encoded = (if ch == '\n' { '\r' } else { ch }).encode_utf16(&mut units);
        for (i, u) in encoded.iter().enumerate() {
            events[2 * i] = key(0, *u, KEYEVENTF_UNICODE);
            events[2 * i + 1] = key(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
        self.interrupt.check()?;
        send(&events[..encoded.len() * 2])
    }
}

fn send(events: &[INPUT]) -> Result<()> {
    // SAFETY: INPUT is the native union and each constructor sets its matching
    // discriminant. SendInput consumes the slice synchronously.
    let n = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    ensure!(n as usize == events.len(), InputError::InputRejected);
    Ok(())
}

// Windows maps absolute input u to floor(u * span / 65536). Choose the
// middle of the integer interval for this pixel. Mapping endpoints with
// 65535 / (span - 1) can land one pixel off the intended target.
fn absolute_axis(pixel: i32, origin: i32, span: i32) -> Result<i32> {
    let offset = i64::from(pixel) - i64::from(origin);
    ensure!(
        (0..i64::from(span)).contains(&offset),
        "point outside virtual desktop"
    );
    let boundary = |n: u64| (n << 16).div_ceil(span as u64);
    let first = boundary(offset as u64);
    let end = boundary(offset as u64 + 1);
    ensure!(
        first < end,
        "pixel cannot be addressed by absolute mouse input"
    );
    Ok(((first + end - 1) / 2) as i32)
}

fn mouse(flags: u32, data: i32, [dx, dy]: Point) -> Result<()> {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: flags,
                mouseData: data as u32,
                ..Default::default()
            },
        },
    }])
}
// Identify our own submissions, including Unicode packets, across CLI and
// embedded tasks. An injected key from an assistive device can still stop us.
const KEY_SOURCE: usize = 0x43484b59;

// Low-level hooks have no history. Session-local events identify just the
// keys deliberately held across a wait or gesture, so a newly armed hook
// can exclude them from the initial snapshot. The OS retires the names on
// last close, even on process exit. No key log or polling is involved.
fn hold_name(key: u8) -> Vec<u16> {
    format!("Local\\CyberHand.HeldKey.v1.{key}\0")
        .encode_utf16()
        .collect()
}

fn mark_hold(key: u8) -> Result<OwnedHandle> {
    use windows_sys::Win32::System::Threading::CreateEventW;
    // SAFETY: the name is NUL-terminated and a successful, non-inheritable
    // event handle is transferred to one owner for the entire gesture.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, hold_name(key).as_ptr()) };
    if event.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

fn held_by_cyberhand(key: u8) -> bool {
    use windows_sys::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    // SAFETY: only probe the lifetime of the event. There is no wait or
    // state change, and an absent or inaccessible name proves nothing.
    unsafe {
        let event = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, hold_name(key).as_ptr());
        if event.is_null() {
            return false;
        }
        drop(OwnedHandle::from_raw_handle(event));
        true
    }
}

fn key(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                dwExtraInfo: KEY_SOURCE,
                ..Default::default()
            },
        },
    }
}

// Low-level keyboard notifications are delivered to the installing thread.
// Keep its message queue independent of the embedding application's UI and
// the async runtime. The callback never consumes keys or writes event data.
struct Listener {
    sequence: Sequence,
    token: StopToken,
    signal: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Listener {
    fn input(&mut self, event: &KBDLLHOOKSTRUCT) {
        let Ok(key) = u8::try_from(event.vkCode) else {
            return;
        };
        let down = event.flags & LLKHF_UP == 0;
        // A tagged key-up can end a tap caught in the startup snapshot.
        // It cannot end an independently observed user's hold of that key.
        if event.flags & LLKHF_INJECTED != 0 && event.dwExtraInfo == KEY_SOURCE {
            if !down {
                self.sequence.release_snapshot(key);
            }
            return;
        }
        if self.sequence.event(key, down, event.time)
            && let Some(signal) = self.signal.take()
        {
            self.token.trigger();
            let _ = signal.send(());
        }
    }
}

thread_local! {
    static LISTENER: std::cell::RefCell<Option<Listener>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn on_key(code: i32, w: usize, l: isize) -> isize {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION the OS supplies this structure for the
        // synchronous duration of the callback. No pointer escapes it.
        let e = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        LISTENER.with_borrow_mut(|slot| {
            if let Some(listener) = slot {
                listener.input(e);
            }
        });
    }
    // SAFETY: forward the original hook parameters unchanged.
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

struct Watch {
    listener: Listener,
    ready: mpsc::SyncSender<std::io::Result<u32>>,
}

impl Watch {
    fn listen(mut self) {
        use windows_sys::Win32::System::{
            LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId,
        };
        // SAFETY: the thread owns its queue, hook and matching state until
        // UnhookWindowsHookEx completes. No host window is subclassed.
        unsafe {
            let mut msg = MSG::default();
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
            let hook = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(on_key),
                GetModuleHandleW(std::ptr::null()),
                0,
            );
            if hook.is_null() {
                let _ = self.ready.send(Err(std::io::Error::last_os_error()));
                return;
            }
            // Ignore auto-repeat from a key already held at task startup.
            for key in 8..=254u8 {
                if !matches!(u16::from(key), VK_CONTROL | VK_MENU | VK_SHIFT)
                    && GetAsyncKeyState(key.into()) < 0
                    && !held_by_cyberhand(key)
                {
                    self.listener.sequence.mark_held(key);
                }
            }
            LISTENER.set(Some(self.listener));
            if self.ready.send(Ok(GetCurrentThreadId())).is_ok() {
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
            }
            UnhookWindowsHookEx(hook);
            LISTENER.set(None);
            // Dropping ready acknowledges that all callbacks have finished.
        }
    }
}

#[derive(Default)]
pub(crate) struct Keyboard(Cell<Option<mpsc::SyncSender<Watch>>>);

struct Armed<'a> {
    id: u32,
    ack: mpsc::Receiver<std::io::Result<u32>>,
    jobs: mpsc::SyncSender<Watch>,
    idle: &'a Keyboard,
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        // The worker publishes its ID only after it owns a message queue.
        // Wait for unhook, even on cancellation, before releasing the lease.
        unsafe {
            PostThreadMessageW(self.id, WM_QUIT, 0, 0);
        }
        let _ = self.ack.recv();
        self.idle.0.set(Some(self.jobs.clone()));
    }
}

impl Keyboard {
    fn start(&self, mut watch: Watch) -> Result<mpsc::SyncSender<Watch>> {
        if let Some(sender) = self.0.take() {
            // Rendezvous means expiry cannot lose a request in a queue.
            match sender.send(watch) {
                Ok(()) => return Ok(sender),
                Err(expired) => watch = expired.0,
            }
        }
        let (send, next) = mpsc::sync_channel::<Watch>(0);
        std::thread::Builder::new()
            .name("stop-keys".into())
            .spawn(move || {
                watch.listen();
                // Only a disconnected queue or one idle deadline can wake the
                // parked thread. Each new operation installs a fresh hook.
                while let Ok(watch) = next.recv_timeout(Duration::from_secs(2)) {
                    watch.listen();
                }
            })?;
        Ok(send)
    }

    pub(crate) async fn monitor(&self, stop: &Stop, token: StopToken) -> Result<()> {
        let sequence = Sequence::new(
            stop,
            |name| Ok(virtual_key(name)?.try_into()?),
            State::default(),
        )?;
        let (signal, stopped) = tokio::sync::oneshot::channel();
        let (ready, ack) = mpsc::sync_channel(1);
        let jobs = self.start(Watch {
            listener: Listener {
                sequence,
                token,
                signal: Some(signal),
            },
            ready,
        })?;
        let _guard = Armed {
            id: ack.recv()??,
            ack,
            jobs,
            idle: self,
        };
        stopped.await?;
        Err(Takeover.into())
    }
}
fn virtual_key(s: &str) -> Result<u16> {
    if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(s.as_bytes()[0].to_ascii_uppercase() as u16);
    }
    Ok(match s {
        "ctrl" | "control" => VK_LCONTROL,
        "alt" => VK_LMENU,
        "shift" => VK_LSHIFT,
        "win" | "super" | "meta" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "space" => VK_SPACE,
        "tab" => VK_TAB,
        "esc" | "escape" => VK_ESCAPE,
        "backspace" => VK_BACK,
        "delete" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "up" => VK_UP,
        "left" => VK_LEFT,
        "down" => VK_DOWN,
        "right" => VK_RIGHT,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "-" => 0xbd,
        "=" => 0xbb,
        "," => 0xbc,
        "." => 0xbe,
        "/" => 0xbf,
        ";" => 0xba,
        "[" => 0xdb,
        "]" => 0xdd,
        "\\" => 0xdc,
        "'" => 0xde,
        _ if s.as_bytes() == [96] => 0xc0,
        _ => VK_F1 + key_index(s)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_marker_is_key_specific_and_expires_on_drop() -> Result<()> {
        // No keyboard input is sent. These codes are outside the F1–F12
        // range accepted by the desktop command parser.
        let marker = mark_hold(VK_F24 as u8)?;
        assert!(held_by_cyberhand(VK_F24 as u8));
        assert!(!held_by_cyberhand(VK_F23 as u8));
        drop(marker);
        assert!(!held_by_cyberhand(VK_F24 as u8));
        Ok(())
    }

    #[test]
    fn only_tagged_injected_presses_are_ignored() -> Result<()> {
        use tokio::sync::oneshot::{channel, error::TryRecvError};

        let (signal, mut stopped) = channel();
        let mut listener = Listener {
            token: StopToken::default(),
            sequence: Sequence::new(
                &Stop::default(),
                |name| Ok(virtual_key(name)?.try_into()?),
                State::default(),
            )?,
            signal: Some(signal),
        };
        let event = |vk, flags, tag, time| KBDLLHOOKSTRUCT {
            vkCode: u32::from(vk),
            flags,
            dwExtraInfo: tag,
            time,
            ..Default::default()
        };
        listener.sequence.mark_held(VK_F8 as u8);
        listener.input(&event(VK_F8, LLKHF_INJECTED | LLKHF_UP, KEY_SOURCE, 1));
        for time in [100, 200] {
            listener.input(&event(VK_ESCAPE, LLKHF_INJECTED, KEY_SOURCE, time));
            listener.input(&event(
                VK_ESCAPE,
                LLKHF_INJECTED | LLKHF_UP,
                KEY_SOURCE,
                time + 1,
            ));
        }
        assert_eq!(stopped.try_recv(), Err(TryRecvError::Empty));
        // A tagged release during a physical hold cannot turn repeat into
        // a second tap. The same rule keeps an unrelated modifier down.
        for key in [VK_LCONTROL, VK_ESCAPE] {
            listener.input(&event(key, 0, 0, 210));
            listener.input(&event(key, LLKHF_INJECTED | LLKHF_UP, KEY_SOURCE, 220));
            listener.input(&event(VK_ESCAPE, 0, 0, 230));
            if key == VK_LCONTROL {
                listener.input(&event(VK_ESCAPE, LLKHF_UP, 0, 231));
            }
            listener.input(&event(VK_ESCAPE, 0, 0, 240));
            assert_eq!(stopped.try_recv(), Err(TryRecvError::Empty));
            listener.input(&event(VK_ESCAPE, LLKHF_UP, 0, 250));
            listener.input(&event(key, LLKHF_UP, 0, 251));
            listener.input(&event(VK_F8, 0, 0, 252));
            listener.input(&event(VK_F8, LLKHF_UP, 0, 253));
        }
        // A remote keyboard can inject input, and a physical event can
        // carry extra data. Neither fact alone identifies a CyberHand key.
        listener.input(&event(VK_ESCAPE, LLKHF_INJECTED, 0, 300));
        listener.input(&event(VK_ESCAPE, LLKHF_INJECTED | LLKHF_UP, 0, 301));
        assert_eq!(stopped.try_recv(), Err(TryRecvError::Empty));
        listener.input(&event(VK_ESCAPE, 0, KEY_SOURCE, 700));
        assert_eq!(stopped.try_recv(), Ok(()));
        assert!(listener.token.check().unwrap_err().is::<Takeover>());
        Ok(())
    }

    #[test]
    fn absolute_mouse_coordinates_round_trip_every_desktop_pixel() {
        // Include odd extents, virtual origins on either side of zero and
        // the limit where a single input unit corresponds to one pixel.
        for (origin, span) in [
            (0, 1),
            (-160, 1600),
            (-2560, 5120),
            (11, 3841),
            (-32767, 65535),
            (-32768, 65536),
        ] {
            for offset in 0..span {
                let unit = absolute_axis(origin + offset, origin, span).unwrap();
                assert!((0..65536).contains(&unit));
                assert_eq!((i64::from(unit) * i64::from(span)) >> 16, i64::from(offset));
            }
            assert!(absolute_axis(origin - 1, origin, span).is_err());
            assert!(absolute_axis(origin + span, origin, span).is_err());
        }
        assert!(absolute_axis(0, 0, 0).is_err());
        assert!(absolute_axis(65536, 0, 65537).is_err());
        assert!(absolute_axis(i32::MAX, i32::MIN, i32::MAX).is_err());
    }
}
