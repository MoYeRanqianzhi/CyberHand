//! Remember the active application before presenting an editor or question.
//! Only hand focus back while the same surface still owns it. A user switch,
//! a closed window or a stale handle always takes priority over restoration.
use winit::window::Window;

/// Resolve the owner when selecting an attachment or passing keyboard
/// focus to the next card. A newly mapped window can receive input before
/// winit delivers FocusIn. X11 passive grabs can also report FocusOut
/// while GetInputFocus still names the card. Never guess by visibility:
/// a background card must not steal a file-manager selection.
pub fn owns_shortcut(window: &Window) -> bool {
    #[cfg(target_os = "linux")]
    if !crate::wayland() {
        use x11rb::protocol::xproto::ConnectionExt;
        // Query only for a relevant gesture, never once per frame. A
        // floating popup can own keyboard focus independently of the
        // window manager's active top-level window.
        if let Ok(id) = crate::placement::x11_id(window)
            && let Ok((conn, _)) = x11rb::connect(None)
            && let Ok(request) = conn.get_input_focus()
            && let Ok(reply) = request.reply()
        {
            return reply.focus == id;
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            // SAFETY: The borrowed window owns this HWND throughout the comparison.
            return unsafe { GetForegroundWindow() == h.hwnd.get() as _ };
        }
    }
    window.has_focus()
}

/// Ask Windows to activate the editor or a question without injecting
/// a key into the previous application. Winit's Win32 focus helper can
/// synthesize an Alt press and release, including while the user still
/// holds Alt for the wake shortcut. If Windows declines activation, the
/// visible surface remains available for a click or another shortcut.
#[cfg(windows)]
pub fn activate(window: &Window) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = window.window_handle()
        && let RawWindowHandle::Win32(h) = handle.as_raw()
    {
        let hwnd = h.hwnd.get() as _;
        // SAFETY: The borrowed window keeps this HWND alive for both calls.
        unsafe {
            if GetForegroundWindow() != hwnd {
                SetForegroundWindow(hwnd);
            }
        }
    }
}

/// A mapped top-level window receives no keyboard focus from bare X11.
/// Defer to the compositor or window manager whenever one is present.
#[cfg(target_os = "linux")]
pub fn activate(window: &Window) {
    window.focus_window();
    if !crate::wayland()
        && let Err(error) = crate::placement::activate_unmanaged(window)
    {
        eprintln!("Cannot focus the X11 editor: {error}");
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Previous {
    pub(crate) handle: isize,
    process: u32,
    thread: u32,
}

#[cfg(windows)]
impl Previous {
    pub fn capture() -> Option<Self> {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: These queries borrow no memory from the foreign window.
        unsafe {
            let handle = GetForegroundWindow();
            let mut process = 0;
            let thread = GetWindowThreadProcessId(handle, &mut process);
            (thread != 0 && process != std::process::id()).then_some(Self {
                handle: handle as isize,
                process,
                thread,
            })
        }
    }

    pub fn restore(self, owner: &Window) {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = owner.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let target = self.handle as _;
        // SAFETY: HWNDs are opaque system handles. The thread and process
        // recheck guards against reuse. Never force activation via input.
        unsafe {
            let mut process = 0;
            if GetWindowThreadProcessId(target, &mut process) == self.thread
                && process == self.process
                && IsWindowVisible(target) != 0
                && IsIconic(target) == 0
                && GetForegroundWindow() == h.hwnd.get() as _
            {
                SetForegroundWindow(target);
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Previous {
    pub(crate) target: u32,
    root: u32,
    managed: bool,
}

#[cfg(target_os = "linux")]
impl Previous {
    pub fn capture() -> Option<Self> {
        if crate::wayland() {
            return None;
        }
        use x11rb::{
            connection::Connection,
            protocol::xproto::{AtomEnum, ConnectionExt, EventMask},
        };
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let mode = conn.get_window_attributes(root).ok()?;
        let active = conn.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?;
        let focus = conn.get_input_focus().ok()?;
        let managed = mode
            .reply()
            .ok()?
            .all_event_masks
            .contains(EventMask::SUBSTRUCTURE_REDIRECT);
        let target = if managed {
            let key = active.reply().ok()?.atom;
            conn.get_property(false, root, key, AtomEnum::WINDOW, 0, 1)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .next()?
        } else {
            focus.reply().ok()?.focus
        };
        (target > 1 && target != root).then_some(Self {
            target,
            root,
            managed,
        })
    }

    pub fn restore(self, owner: &Window) {
        // A closing application commonly disappears between the focus
        // snapshot and the restore. BadWindow means there is nothing to do.
        let _ = self.try_restore(owner);
    }

    fn try_restore(self, owner: &Window) -> anyhow::Result<()> {
        use x11rb::{
            CURRENT_TIME,
            connection::Connection,
            protocol::xproto::{
                ClientMessageEvent, ConnectionExt, EventMask, InputFocus, MapState,
            },
        };
        let owner = crate::placement::x11_id(owner)?;
        let (conn, screen) = x11rb::connect(None)?;
        if conn.setup().roots[screen].root != self.root || self.target == owner {
            return Ok(());
        }
        let attrs = conn.get_window_attributes(self.target)?;
        let active = conn.intern_atom(true, b"_NET_ACTIVE_WINDOW")?;
        let focus = conn.get_input_focus()?;
        if attrs.reply()?.map_state != MapState::VIEWABLE || focus.reply()?.focus != owner {
            return Ok(());
        }
        if self.managed {
            // Respect the window manager's workspace and activation policy.
            let event = ClientMessageEvent::new(
                32,
                self.target,
                active.reply()?.atom,
                [1, CURRENT_TIME, owner, 0, 0],
            );
            conn.send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                event,
            )?
            .check()?;
        } else {
            conn.set_input_focus(InputFocus::POINTER_ROOT, self.target, CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn ch_activate(view: *mut std::ffi::c_void);
    fn ch_previous(start: *mut i64, window: *mut u32) -> i32;
    fn ch_restore(view: *mut std::ffi::c_void, pid: i32, start: i64);
}

#[cfg(target_os = "macos")]
pub fn activate(window: &Window) {
    if let Ok(view) = crate::macos::view(window) {
        // SAFETY: activation and first-responder selection happen on the
        // winit thread while the window owns this NSView.
        unsafe { ch_activate(view) }
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Previous {
    pub pid: i32,
    start: i64,
    // Distinguish switches between two windows of the same process while
    // a selection request is in flight on the accessibility worker.
    number: u32,
}

#[cfg(target_os = "macos")]
impl Previous {
    pub fn capture() -> Option<Self> {
        let mut start = 0;
        let mut number = 0;
        // SAFETY: only process and window metadata leave the native call.
        let pid = unsafe { ch_previous(&mut start, &mut number) };
        (pid > 0).then_some(Self { pid, start, number })
    }
    pub fn restore(self, owner: &Window) {
        if let Ok(view) = crate::macos::view(owner) {
            // SAFETY: the helper checks current key-window ownership and
            // the launch timestamp before handing back activation.
            unsafe { ch_restore(view, self.pid, self.start) }
        }
    }
}

/// Show a supplementary window without changing the keyboard destination.
/// Active menus and questions request focus explicitly after presentation.
pub fn present(window: &Window) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn ch_order(view: *mut std::ffi::c_void);
        }
        // SAFETY: the winit thread owns the view for the entire call.
        unsafe { ch_order(crate::macos::view(window)?) };
    }
    #[cfg(not(target_os = "macos"))]
    window.set_visible(true);
    Ok(())
}
