//! Explorer sends TaskbarCreated to top-level windows, including hidden
//! ones. Keep this tiny owner alive independently of the GPU input window.
use super::{Event, SIDE, pixels};
use crate::controls::{Command, Item, Menu};
use anyhow::{Result, ensure};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
    System::{LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};
use winit::event_loop::EventLoopProxy;

const NOTIFY: u32 = WM_APP + 1;
const RECALL: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT | 1;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct Callback {
    proxy: EventLoopProxy<Event>,
    recreated: u32,
}

unsafe extern "system" fn messages(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: The owner installs this immutable callback after creation
    // and clears it before destruction, all on the event loop thread.
    unsafe {
        let cb = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Callback;
        if let Some(cb) = cb.as_ref() {
            let event = match msg {
                NOTIFY => match l as u32 & 0xffff {
                    NIN_SELECT | KEY_SELECT => Some(Event::Invoke(Command::Show)),
                    WM_CONTEXTMENU => Some(Event::Popup(w as i16 as i32, (w >> 16) as i16 as i32)),
                    _ => None,
                },
                RECALL => Some(Event::Invoke(Command::Show)),
                WM_CLOSE => Some(Event::Invoke(Command::Quit)),
                value if value != 0 && value == cb.recreated => Some(Event::Reinstall),
                _ => return DefWindowProcW(hwnd, msg, w, l),
            };
            if let Some(event) = event {
                let _ = cb.proxy.send_event(event);
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

pub struct Tray {
    hwnd: HWND,
    callback: Box<Callback>,
    installed: bool,
}

// Serialize just discovery and owner creation. The logon id scopes the
// rendezvous to the user session, FindWindow further limits it to this
// desktop. The only cross-process request is to show the input window.
struct Startup(HANDLE);
impl Drop for Startup {
    fn drop(&mut self) {
        // SAFETY: This thread acquired the mutex before constructing Self.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

impl Tray {
    pub fn start(proxy: EventLoopProxy<Event>) -> Result<Option<Self>> {
        // SAFETY: Buffers are sized for the requested token information.
        // All strings outlive their synchronous Win32 calls. No pointer
        // from a second process is ever interpreted by the receiver.
        unsafe {
            let mut token = null_mut();
            ensure!(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0);
            let mut info = TOKEN_STATISTICS::default();
            let ok = GetTokenInformation(
                token,
                TokenStatistics,
                (&raw mut info).cast(),
                size_of::<TOKEN_STATISTICS>() as u32,
                &mut 0,
            );
            CloseHandle(token);
            ensure!(ok != 0);
            let id = info.AuthenticationId;
            let class = wide(&format!(
                "CyberHand.Harness.{:x}.{:x}",
                id.HighPart, id.LowPart
            ));
            let mutex = CreateMutexW(null(), 0, class.as_ptr());
            ensure!(!mutex.is_null());
            if !matches!(
                WaitForSingleObject(mutex, 3000),
                WAIT_OBJECT_0 | WAIT_ABANDONED
            ) {
                CloseHandle(mutex);
                anyhow::bail!("tray startup busy");
            }
            let _startup = Startup(mutex);
            let other = FindWindowW(class.as_ptr(), null());
            if !other.is_null() {
                let mut pid = 0;
                GetWindowThreadProcessId(other, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                ensure!(PostMessageW(other, RECALL, 0, 0) != 0);
                return Ok(None);
            }
            let wc = WNDCLASSW {
                lpfnWndProc: Some(messages),
                lpszClassName: class.as_ptr(),
                hInstance: GetModuleHandleW(null()),
                ..Default::default()
            };
            ensure!(RegisterClassW(&wc) != 0);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                wc.hInstance,
                null(),
            );
            ensure!(!hwnd.is_null());
            let callback = Box::new(Callback {
                proxy,
                recreated: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *callback) as isize);
            Ok(Some(Self {
                hwnd,
                callback,
                installed: false,
            }))
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        }
    }

    pub fn update(&mut self, menu: &Menu) {
        let mut tip = [0u16; 128];
        for (dst, src) in tip[..127].iter_mut().zip(menu.title.encode_utf16()) {
            *dst = src;
        }
        if (0xd800..=0xdbff).contains(&tip[126]) {
            tip[126] = 0;
        }
        let bgra: Vec<u8> = pixels(menu.task)
            .into_iter()
            .flat_map(|[r, g, b, a]| {
                let pre = |v| (u16::from(v) * u16::from(a) / 255) as u8;
                [pre(b), pre(g), pre(r), a]
            })
            .collect();
        // SAFETY: The 32-bit icon has a complete AND mask and color
        // plane. Explorer copies the icon, so no HICON survives this call.
        let installed = unsafe {
            let icon = CreateIcon(
                GetModuleHandleW(null()),
                SIDE as i32,
                SIDE as i32,
                1,
                32,
                [0u8; SIDE * SIDE / 8].as_ptr(),
                bgra.as_ptr(),
            );
            let mut data = NOTIFYICONDATAW {
                uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP,
                uCallbackMessage: NOTIFY,
                hIcon: icon,
                szTip: tip,
                ..self.data()
            };
            let ok = if self.installed && Shell_NotifyIconW(NIM_MODIFY, &data) != 0 {
                true
            } else if Shell_NotifyIconW(NIM_ADD, &data) != 0 {
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                if Shell_NotifyIconW(NIM_SETVERSION, &data) != 0 {
                    true
                } else {
                    Shell_NotifyIconW(NIM_DELETE, &data);
                    false
                }
            } else {
                false
            };
            if !icon.is_null() {
                DestroyIcon(icon);
            }
            ok
        };
        if self.installed != installed || !installed {
            self.installed = installed;
            let _ = self.callback.proxy.send_event(Event::Available(installed));
        }
    }

    pub fn popup(&self, menu: &Menu, x: i32, y: i32) -> Option<Command> {
        let mut commands = Vec::new();
        let root = NativeMenu::build(&menu.items, &mut commands)?;
        // SAFETY: TrackPopupMenu runs synchronously. The menu and its
        // command table are one snapshot even in a nested message loop.
        let id = unsafe {
            SetForegroundWindow(self.hwnd);
            let id = TrackPopupMenu(
                root.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_RIGHTALIGN,
                x,
                y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            id
        };
        commands.get((id as usize).checked_sub(1)?).cloned()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: Remove the icon before releasing its callback target.
        unsafe {
            if self.installed {
                Shell_NotifyIconW(NIM_DELETE, &self.data());
            }
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd);
        }
    }
}

struct NativeMenu(HMENU);

impl NativeMenu {
    fn build(items: &[Item], commands: &mut Vec<Command>) -> Option<Self> {
        // SAFETY: Successful MF_POPUP insertion transfers ownership of a
        // submenu to its parent. On any error each unlinked menu drops.
        unsafe {
            let handle = CreatePopupMenu();
            if handle.is_null() {
                return None;
            }
            let menu = Self(handle);
            for item in items {
                let mut flags = MF_STRING;
                let mut child = None;
                let id = if !item.children.is_empty() {
                    flags |= MF_POPUP;
                    let sub = Self::build(&item.children, commands)?;
                    let id = sub.0 as usize;
                    child = Some(sub);
                    id
                } else if let Some(command) = &item.command {
                    commands.push(command.clone());
                    commands.len()
                } else {
                    flags |= MF_GRAYED;
                    0
                };
                if item.checked == Some(true) {
                    flags |= MF_CHECKED;
                }
                let label = wide(&item.label.replace('&', "&&"));
                if AppendMenuW(handle, flags, id, label.as_ptr()) == 0 {
                    return None;
                }
                if let Some(sub) = child {
                    std::mem::forget(sub);
                }
            }
            Some(menu)
        }
    }
}
impl Drop for NativeMenu {
    fn drop(&mut self) {
        // SAFETY: This object owns the entire attached menu tree.
        unsafe {
            DestroyMenu(self.0);
        }
    }
}
