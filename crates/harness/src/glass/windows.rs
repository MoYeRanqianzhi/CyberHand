//! HostBackdropBrush keeps the blur and text contrast live but cannot
//! displace its source. A hidden, unscaled Magnifier control supplies just
//! the editor rectangle, excluding the editor itself. It never changes
//! screen magnification, cursor visibility or window capture affinity.
use super::Backdrop;
use cyberhand_computer_use::{cursor::Magnification, desktop::Region};
use std::{
    cell::Cell,
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, RECT, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Graphics::Gdi::{
            GetMonitorInfoW, HRGN, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect,
        },
        System::Threading::{CreateEventW, INFINITE, SetEvent},
        UI::{HiDpi::*, Magnification::*, WindowsAndMessaging::*},
    },
    core::w,
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

#[derive(Clone, Copy, PartialEq)]
struct View {
    window: isize,
    region: Region,
    scale: f32,
}

#[derive(Default)]
pub(super) enum Update {
    #[default]
    Waiting,
    Ready(Arc<Backdrop>),
    Unavailable,
}

// Only the most recent geometry and one completed reduction can wait for
// a paint. No lock spans a system call, pixel reduction or texture upload.
#[derive(Default)]
struct Slot {
    view: Option<Arc<View>>,
    update: Update,
    expires: Option<Instant>,
    waiting_for_release: bool,
    quit: bool,
}

impl Slot {
    fn select(&mut self, view: View, now: Instant) -> bool {
        if self.view.as_deref() == Some(&view) {
            return false;
        }
        // A new identity also invalidates an in-flight read after moving
        // away and returning to the very same coordinates.
        self.view = Some(Arc::new(view));
        self.update = Update::Waiting;
        self.expires = Some(now + Duration::from_secs(1));
        true
    }

    fn current(&self, view: &Arc<View>) -> bool {
        !self.quit
            && self
                .view
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, view))
    }

    fn take(&mut self, now: Instant) -> Update {
        let update = std::mem::take(&mut self.update);
        if self.expires.is_some_and(|until| now >= until) {
            return Update::Unavailable;
        }
        update
    }
}

// A hidden top-level window still receives synchronous system broadcasts.
// Wait on both the message queue and an auto-reset event. A notification
// issued just before the worker enters the wait must not be lost.
struct Shared {
    slot: Mutex<Slot>,
    wake: OwnedHandle,
}

impl Shared {
    fn new() -> Option<Self> {
        // SAFETY: This unnamed, non-inheritable event has one owner.
        let handle = unsafe { CreateEventW(null_mut(), 0, 0, null_mut()) };
        (!handle.is_null()).then(|| Self {
            slot: Mutex::default(),
            wake: unsafe { OwnedHandle::from_raw_handle(handle) },
        })
    }

    fn notify(&self) {
        // SAFETY: Both threads retain the owner across every event call.
        unsafe { SetEvent(self.wake.as_raw_handle()) };
    }

    fn wait(&self, deadline: Option<Instant>) -> bool {
        let event = self.wake.as_raw_handle();
        loop {
            // System messages must neither trigger a capture nor postpone
            // one. Preserve the current frame deadline across dispatches.
            let timeout = deadline.map_or(INFINITE, |end| {
                end.saturating_duration_since(Instant::now())
                    .as_nanos()
                    .div_ceil(1_000_000) as u32
            });
            // SAFETY: This thread owns the message queue and retains
            // the handle. No slot lock spans a call into a window proc.
            let reason = unsafe {
                MsgWaitForMultipleObjectsEx(1, &event, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            match reason {
                WAIT_OBJECT_0 | WAIT_TIMEOUT => return true,
                n if n == WAIT_OBJECT_0 + 1 => pump(),
                _ => return false,
            }
        }
    }
}

fn pump() {
    // SAFETY: Only dispatch messages from the worker's own queue.
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Worker {
    fn start() -> Option<Self> {
        let shared = Arc::new(Shared::new()?);
        let sampler = shared.clone();
        let task = thread::Builder::new()
            .name("glass".into())
            .spawn(move || run(sampler))
            .ok()?;
        Some(Self { shared, task })
    }
}

#[derive(Default)]
pub(super) struct Refresh {
    worker: Option<Worker>,
}

impl Refresh {
    pub fn poll(&mut self, window: &Window, region: Region, scale: f32) -> Update {
        let Some(RawWindowHandle::Win32(raw)) = window.window_handle().ok().map(|w| w.as_raw())
        else {
            return Update::Unavailable;
        };
        let view = View {
            window: raw.hwnd.get(),
            region,
            scale,
        };
        let worker = match &self.worker {
            Some(worker) if worker.task.is_finished() => return Update::Unavailable,
            Some(worker) => worker,
            None => {
                let Some(worker) = Worker::start() else {
                    return Update::Unavailable;
                };
                self.worker.insert(worker)
            }
        };
        let mut slot = worker.shared.slot.lock().unwrap();
        let now = Instant::now();
        let changed = slot.select(view, now);
        if slot.waiting_for_release && Magnification::in_use() {
            return Update::Unavailable;
        }
        let notify = changed || slot.waiting_for_release;
        slot.waiting_for_release = false;
        let update = slot.take(now);
        drop(slot);
        if notify {
            // Control creation can take longer than a redraw. The first
            // frame already has a sample from just before mapping.
            worker.shared.notify();
        }
        update
    }

    pub fn suspend(&mut self) {
        if let Some(worker) = &self.worker {
            *worker.shared.slot.lock().unwrap() = Slot::default();
            worker.shared.notify();
        }
    }
}

impl Drop for Refresh {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.shared.slot.lock().unwrap().quit = true;
            worker.shared.notify();
        }
    }
}

fn run(shared: Arc<Shared>) {
    let slot = &shared.slot;
    let mut control: Option<Control> = None;
    let mut previous: Option<(Arc<View>, Arc<Backdrop>)> = None;
    let mut delay = 0;
    loop {
        let view = {
            let state = slot.lock().unwrap();
            if state.quit {
                return;
            }
            state.view.clone()
        };
        let Some(view) = view else {
            // Recreating a sampled Magnifier on each wake can retain a
            // full frame per retired control in the Windows graphics stack.
            // Park one empty control with no source, frames or timer.
            if let Some(active) = control.as_mut()
                && !active.suspend()
            {
                control = None;
            }
            previous = None;
            delay = 0;
            if !shared.wait(None) {
                return;
            }
            continue;
        };
        if control.is_none() {
            let Some(created) = Control::new(view.region.size) else {
                // A busy magnifier can make an otherwise supported scaling
                // callback fail. Preserve system blur until the next frame
                // after release. A permanent failure retires this sampler.
                if !Magnification::in_use() {
                    return;
                }
                let mut state = slot.lock().unwrap();
                if state.current(&view) {
                    state.waiting_for_release = true;
                    state.update = Update::Unavailable;
                    drop(state);
                    if !shared.wait(None) {
                        return;
                    }
                }
                continue;
            };
            control = Some(created);
            continue;
        }
        let frame = control.as_mut().unwrap().read(*view);
        let changed = match (&previous, &frame) {
            (Some((old_view, old)), Some(bg)) => {
                !Arc::ptr_eq(old_view, &view) || old.as_ref() != bg
            }
            (None, None) => false,
            _ => true,
        };
        let now = Instant::now();
        let mut state = slot.lock().unwrap();
        if !state.current(&view) {
            previous = None;
            continue;
        }
        let expired = state.expires.is_none_or(|until| now >= until);
        if let Some(bg) = frame {
            if changed || expired {
                let bg = Arc::new(bg);
                state.update = Update::Ready(bg.clone());
                previous = Some((view, bg));
            }
            state.expires = Some(now + Duration::from_millis(340));
        } else {
            previous = None;
            state.update = Update::Unavailable;
            state.expires = None;
        }
        drop(state);
        // A moving scene needs fresh silhouettes. On a static desktop
        // stop uploading and progressively reduce the read cadence.
        delay = if changed { 32 } else { (delay + 32).min(160) };
        if !shared.wait(Some(Instant::now() + Duration::from_millis(delay))) {
            return;
        }
    }
}

struct Control {
    host: HWND,
    child: HWND,
    size: Option<[i32; 2]>,
    excluded: HWND,
    // The visibility controller can outlive this window and vice versa.
    // Drop the guard only after the callback and child have been removed.
    _magnification: Magnification,
}

impl Control {
    fn new(size: [i32; 2]) -> Option<Self> {
        let [w, h] = size;
        // SAFETY: Both windows belong to this worker. Only the child has
        // WS_VISIBLE. Its parent is never mapped or offered for activation.
        unsafe {
            // The dedicated thread can inherit a virtualized DPI
            // context even when the editor uses physical coordinates.
            // Establish it before creating either window on this thread.
            if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
                return None;
            }
            let mut control = Self {
                host: null_mut(),
                child: null_mut(),
                size: Some(size),
                excluded: null_mut(),
                _magnification: Magnification::acquire().ok()?,
            };
            control.host = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                w!("STATIC"),
                w!(""),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                w,
                h,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if control.host.is_null()
                || SetLayeredWindowAttributes(control.host, 0, 255, LWA_ALPHA) == 0
            {
                return None;
            }
            control.child = CreateWindowExW(
                0,
                WC_MAGNIFIER,
                w!(""),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                w,
                h,
                control.host,
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if control.child.is_null()
                || MagSetImageScalingCallback(control.child, Some(reduce)) == 0
            {
                return None;
            }
            Some(control)
        }
    }

    fn resize(&mut self, size: [i32; 2]) -> Option<()> {
        if self.size == Some(size) {
            return Some(());
        }
        // SAFETY: Only the worker manipulates these private windows. No
        // resize can show or activate the host. An incomplete resize must
        // be retried even if the next view has the previous dimensions.
        self.size = None;
        for win in [self.host, self.child] {
            if unsafe {
                SetWindowPos(
                    win,
                    null_mut(),
                    0,
                    0,
                    size[0],
                    size[1],
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            } == 0
            {
                return None;
            }
        }
        self.size = Some(size);
        Some(())
    }

    fn suspend(&mut self) -> bool {
        if self.size == Some([0, 0]) {
            return true;
        }
        // SAFETY: No read is active on this thread. Empty the source and
        // its exclusion list before parking so even a reused editor HWND
        // must be bound again. Discard the control on any partial reset.
        self.excluded = null_mut();
        self.resize([0, 0]).is_some()
            && unsafe { MagSetWindowSource(self.child, RECT::default()) } != 0
            && unsafe { MagSetWindowFilterList(self.child, MW_FILTERMODE_EXCLUDE, 0, null_mut()) }
                != 0
    }

    fn read(&mut self, view: View) -> Option<Backdrop> {
        let hwnd = view.window as HWND;
        let [x, y] = view.region.at;
        let [w, h] = view.region.size;
        let rect = RECT {
            left: x,
            top: y,
            right: x.checked_add(w)?,
            bottom: y.checked_add(h)?,
        };
        // SAFETY: The event loop owns the excluded HWND. Ask Windows to
        // revalidate it on each read, never dereference it or draw into it.
        unsafe {
            pump();
            let mut pid = 0;
            let mut actual = RECT::default();
            if GetWindowThreadProcessId(hwnd, &mut pid) == 0
                || pid != std::process::id()
                || IsWindowVisible(hwnd) == 0
                || GetWindowRect(hwnd, &mut actual) == 0
                || (actual.left, actual.top, actual.right, actual.bottom)
                    != (x, y, rect.right, rect.bottom)
            {
                return None;
            }
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if monitor.is_null()
                || GetMonitorInfoW(monitor, &mut info) == 0
                || x < info.rcMonitor.left
                || y < info.rcMonitor.top
                || rect.right > info.rcMonitor.right
                || rect.bottom > info.rcMonitor.bottom
            {
                return None;
            }
            self.resize([w, h])?;
            if self.excluded != hwnd {
                let mut exclude = hwnd;
                if MagSetWindowFilterList(self.child, MW_FILTERMODE_EXCLUDE, 1, &mut exclude) == 0 {
                    return None;
                }
                self.excluded = hwnd;
            }
            // Accept only a synchronous response to this particular read.
            // A paint caused by creation, resize or cleanup has no request.
            REQUEST.set(Some(Request {
                child: self.child,
                view,
                image: None,
            }));
            let ok = MagSetWindowSource(self.child, rect);
            let response = REQUEST.take()?;
            if ok == 0 {
                return None;
            }
            response.image
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        // SAFETY: Destruction runs on the creating thread. The hidden
        // parent owns the child even if initialization only partly succeeded.
        unsafe {
            if !self.child.is_null() {
                MagSetImageScalingCallback(self.child, None);
            }
            if !self.host.is_null() {
                DestroyWindow(self.host);
            }
        }
    }
}

struct Request {
    child: HWND,
    view: View,
    image: Option<Backdrop>,
}

thread_local! {
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
}

fn length(header: MAGIMAGEHEADER, [w, h]: [i32; 2]) -> Option<usize> {
    let format = header.format;
    let stride = header.width.checked_mul(4)?;
    let len = (stride as usize).checked_mul(header.height as usize)?;
    // The control reports the WIC 32bpp RGBA identifier. On the Windows
    // desktop the packed color words arrive blue byte first, like GDI.
    (w > 0
        && h > 0
        && header.width == w as u32
        && header.height == h as u32
        && format.data1 == 0xf5c7ad2d
        && format.data2 == 0x6a8d
        && format.data3 == 0x43dd
        && format.data4 == [0xa7, 0xa8, 0xa2, 0x99, 0x35, 0x26, 0x1a, 0xe9]
        && header.offset == 0
        && header.stride == stride
        && len <= isize::MAX as usize
        && header.cbSize == len)
        .then_some(len)
}

unsafe extern "system" fn reduce(
    child: HWND,
    pixels: *mut c_void,
    header: MAGIMAGEHEADER,
    _: *mut c_void,
    _: MAGIMAGEHEADER,
    _: RECT,
    _: RECT,
    _: HRGN,
) -> i32 {
    if let Some(mut request) = REQUEST.take() {
        // Windows can report the control's internal rendering window.
        // SAFETY: IsChild only queries the two handles. The control
        // remains owned by this thread for the synchronous read.
        let owned = child == request.child || unsafe { IsChild(request.child, child) } != 0;
        if owned
            && !pixels.is_null()
            && request.image.is_none()
            && let Some(len) = length(header, request.view.region.size)
        {
            // SAFETY: The OS lends exactly cbSize bytes for this callback.
            // Retain only the reduced field, never the borrowed pointer.
            let bytes = unsafe { std::slice::from_raw_parts(pixels.cast::<u8>(), len) };
            request.image = Some(Backdrop::blur(
                bytes,
                header.width,
                header.height,
                request.view.scale,
            ));
        }
        REQUEST.set(Some(request));
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the Windows Magnifier control on an interactive desktop"]
    fn hidden_magnifier_survives_another_users_thread_exiting() {
        // Exercise both initialization orders. No window is mapped, no
        // desktop pixels are read and no system pointer changes are made.
        for first in [false, true] {
            let (ready, wait) = std::sync::mpsc::channel();
            let (release, done) = std::sync::mpsc::channel();
            let control = (!first).then(|| Control::new([64, 32]).expect("first magnifier"));
            let owner = thread::spawn(move || {
                let _guard = Magnification::acquire().unwrap();
                ready.send(()).unwrap();
                let _ = done.recv();
            });
            wait.recv().unwrap();
            let control = control.or_else(|| Control::new([64, 32]));
            if control.is_none() {
                assert!(first && Magnification::in_use());
            }
            release.send(()).unwrap();
            owner.join().unwrap();
            if control.is_none() {
                assert!(!Magnification::in_use());
            }
            let mut control =
                control.unwrap_or_else(|| Control::new([64, 32]).expect("after worker exit"));
            let mut matrix = MAGTRANSFORM::default();
            // SAFETY: the guard and native child outlive this synchronous query.
            assert_ne!(
                unsafe { MagGetWindowTransform(control.child, &mut matrix) },
                0
            );
            // A parked sampler must remain reusable after another
            // Magnification user has released its thread's guard.
            for size in [[128, 64], [64, 32]] {
                assert!(control.suspend());
                assert!(control.suspend());
                assert!(control.excluded.is_null());
                let mut source = RECT::default();
                // SAFETY: Both queries inspect private control state
                // without setting a nonempty desktop source.
                unsafe {
                    assert_ne!(MagGetWindowSource(control.child, &mut source), 0);
                    assert_eq!(
                        (source.left, source.top, source.right, source.bottom),
                        (0, 0, 0, 0)
                    );
                    assert_ne!(GetClientRect(control.child, &mut source), 0);
                    assert_eq!((source.right, source.bottom), (0, 0));
                }
                control.resize(size).unwrap();
                assert_ne!(unsafe { GetClientRect(control.child, &mut source) }, 0);
                assert_eq!([source.right, source.bottom], size);
            }
            // A synchronous broadcast to the parked host cannot depend
            // on the editor reopening. The sender wakes the worker only
            // after the message has been answered or timed out.
            assert!(control.suspend());
            let shared = Shared::new().unwrap();
            let host = control.host as isize;
            thread::scope(|scope| {
                let sender = scope.spawn(|| {
                    // SAFETY: The scope keeps the hidden host alive.
                    // WM_NULL carries no pointers and changes no state.
                    let ok = unsafe {
                        SendMessageTimeoutW(
                            host as HWND,
                            WM_NULL,
                            0,
                            0,
                            SMTO_BLOCK,
                            2_000,
                            null_mut(),
                        )
                    };
                    shared.notify();
                    ok
                });
                assert!(shared.wait(Some(Instant::now() + Duration::from_secs(3))));
                assert_ne!(sender.join().unwrap(), 0);
            });
        }
    }

    #[test]
    fn late_samples_cannot_cross_moves_or_reopenings() {
        let now = Instant::now();
        let mut view = View {
            window: 1,
            region: Region {
                at: [-1450, 220],
                size: [780, 160],
            },
            scale: 1.25,
        };
        let mut slot = Slot::default();
        assert!(slot.select(view, now));
        let job = slot.view.clone().unwrap();
        assert!(!slot.select(view, now));
        assert!(slot.current(&job));
        view.region.at[0] += 1;
        assert!(slot.select(view, now));
        assert!(!slot.current(&job));
        assert!(slot.select(*job, now));
        assert!(!slot.current(&job));
        assert!(matches!(slot.take(now), Update::Waiting));
        assert!(matches!(
            slot.take(now + Duration::from_secs(1)),
            Update::Unavailable
        ));
        let current = slot.view.clone().unwrap();
        slot = Slot::default();
        assert!(slot.select(*current, now));
        assert!(!slot.current(&current));
    }

    #[test]
    fn accept_only_tightly_packed_pixels_of_the_requested_size() {
        let header = MAGIMAGEHEADER {
            width: 780,
            height: 160,
            stride: 3120,
            offset: 0,
            cbSize: 499200,
            format: windows_sys::core::GUID::from_u128(0xf5c7ad2d_6a8d_43dd_a7a8_a29935261ae9),
        };
        let expected = [780, 160];
        assert_eq!(length(header, expected), Some(499200));
        assert_eq!(length(header, [781, 160]), None);
        for invalid in [
            MAGIMAGEHEADER {
                cbSize: 499199,
                ..header
            },
            MAGIMAGEHEADER {
                stride: 3119,
                ..header
            },
            MAGIMAGEHEADER {
                offset: 1,
                ..header
            },
            MAGIMAGEHEADER {
                width: u32::MAX,
                ..header
            },
            MAGIMAGEHEADER {
                format: Default::default(),
                ..header
            },
        ] {
            assert_eq!(length(invalid, expected), None);
        }
    }
}
