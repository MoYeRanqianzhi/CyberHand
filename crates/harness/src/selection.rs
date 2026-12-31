//! Import one selection from the foreground application into the draft.
//! No synthetic keystroke or clipboard mutation may be part of this path.
use crate::{
    App,
    clipboard::{AfterPaste, Clip, Pending},
    focus::Previous,
    tray::Event,
};
use anyhow::{Context, Result};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use winit::{event_loop::ActiveEventLoop, window::WindowId};

/// An external application can stop responding in the middle of a COM
/// or accessibility read. Retire the editor intent at its deadline, but
/// keep the worker slot until it exits so repeated shortcuts stay bounded.
pub(super) struct Read {
    editor: Option<(WindowId, crate::clipboard::Ticket)>,
    pin: Option<String>,
    until: Option<Instant>,
}

impl Read {
    // Keep the single native reader slot occupied, but permanently
    // revoke its right to insert into a later editor with the same pin.
    pub(super) fn cancel(&mut self) {
        self.until = None;
    }

    pub(super) fn active(&self) -> bool {
        self.until.is_some()
    }
}

impl App {
    pub(super) fn selection_deadline(&mut self, now: Instant) -> Option<Instant> {
        let read = self.selecting.as_mut()?;
        let until = read.until?;
        if now < until {
            return Some(until);
        }
        read.until = None;
        if let Some((window, ticket)) = read.editor
            && let Some(view) = &mut self.preview
            && view.window.id() == window
            && ticket.take(&mut view.insertion).is_some()
        {
            view.notice("读取选区超时，未发送", "Selection timed out. Nothing sent");
        }
        None
    }

    pub(super) fn reserve_selection(&mut self, start: Instant) {
        let destination = self.draft_target();
        let editor = self.preview.as_mut().map(|view| {
            let pending = Pending::new(destination);
            let key = (view.window.id(), pending.ticket);
            view.insertion = Some(pending);
            key
        });
        self.selecting = Some(Read {
            editor,
            pin: self.controls.app.pinned_session.clone(),
            until: Some(start + Duration::from_secs(2)),
        });
    }

    pub fn select_previous(&mut self, quote: bool) -> Result<()> {
        if self.selecting.is_some()
            || self.insertion_pending()
            || self.snip.is_some()
            || self.engine.preparing
            || self.engine.dictation.is_some()
            || self.pending_question()
        {
            return Ok(());
        }
        let editing = self.preview.as_ref().filter(|v| v.window.has_focus());
        let target = if let Some(view) = editing {
            // A slash command already owns focus. Return to the precise
            // window that was active on entry, without synthesizing Copy.
            if let Some(origin) = view.previous {
                origin.restore(&view.window);
            }
            view.previous
        } else {
            Previous::capture()
        };
        let Some(source) = target else {
            if let Some(view) = &mut self.preview {
                view.notice("请先在应用中选择内容", "Select content in an app first");
            }
            return Ok(());
        };
        // A shell extension can block a COM call. Only one outstanding
        // worker is allowed and ordinary wake remains independent of it.
        let proxy = self.engine.proxy.clone().context("missing event loop")?;
        let start = Instant::now();
        std::thread::Builder::new()
            .name("desktop-selection".into())
            .spawn(move || {
                // Some window managers acknowledge activation on the next
                // event turn. Bound this wait and never follow a new target.
                while Previous::capture() != Some(source) && start.elapsed().as_millis() < 160 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                let value = if Previous::capture() != Some(source) {
                    Err(anyhow::anyhow!("selection window lost focus"))
                } else if quote {
                    #[cfg(target_os = "macos")]
                    let text = cyberhand_computer_use::access::selected_text(source.pid);
                    #[cfg(windows)]
                    let text = cyberhand_computer_use::access::selected_text(source.handle);
                    #[cfg(target_os = "linux")]
                    let text = crate::clipboard::selected_text(source.target)
                        .or_else(|_| cyberhand_computer_use::access::selected_text(source.target));
                    text.map(Clip::Text)
                } else {
                    selected(source).map(Clip::Files)
                };
                let _ = proxy.send_event(Event::Selection(source, start, value));
            })?;
        self.reserve_selection(start);
        Ok(())
    }

    pub fn finish_selection(
        &mut self,
        events: &ActiveEventLoop,
        source: Previous,
        start: Instant,
        selection: Result<Clip>,
    ) -> Result<()> {
        let Some(read) = self.selecting.take().filter(Read::active) else {
            return Ok(());
        };
        // Never reopen a deliberately hidden editor or put an old
        // selection on a newly opened window, even for the same pin.
        if self.preview.as_ref().map(|v| v.window.id()) != read.editor.map(|(id, _)| id) {
            return Ok(());
        }
        let destination = self.draft_target();
        let after = if let (Some(view), Some((_, ticket))) = (&mut self.preview, read.editor) {
            let Some(pending) = ticket.take(&mut view.insertion) else {
                return Ok(());
            };
            pending.finish(destination)
        } else {
            AfterPaste::Insert
        };
        if after == AfterPaste::Discard
            || read.pin != self.controls.app.pinned_session
            || self.engine.preparing
            || self.engine.dictation.is_some()
            || self.pending_question()
            || start.elapsed().as_secs() >= 2
            || self.preview.as_ref().is_some_and(|v| v.changed > start)
            || Previous::capture() != Some(source)
        {
            if let Some(view) = &mut self.preview
                && !view.panel.active()
            {
                view.notice(
                    "选区或草稿已更改，未发送",
                    "Selection or draft changed. Nothing sent",
                );
            }
            return Ok(());
        }
        self.show(events)?;
        let view = self.preview.as_mut().unwrap();
        let native = view.input.native();
        let added = match selection {
            Ok(Clip::Files(paths)) => view.input.attach_files(paths),
            Ok(Clip::Text(text)) if !text.trim().is_empty() && text.len() <= 16384 => {
                // Quote marks keep slash-prefixed selections literal. The
                // result remains editable and cannot send itself.
                if view.input.native() {
                    view.input.toggle_voice();
                }
                view.input.insert_plain(&format!("“{text}”"))
            }
            _ => false,
        };
        view.update();
        if added && native == view.input.native() {
            return self.finish_insertion(events, after);
        }
        if !added && !view.input.overflow {
            view.notice(
                "未取得可用选区，可用 Ctrl+V 粘贴或 @ 选文件",
                "No usable selection. Paste with Ctrl+V or pick files with @",
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn selected(source: Previous) -> Result<Vec<PathBuf>> {
    crate::clipboard::selected_files(source.target)
}

#[cfg(target_os = "macos")]
fn selected(source: Previous) -> Result<Vec<PathBuf>> {
    cyberhand_computer_use::access::selected_files(source.pid)
}

#[cfg(windows)]
fn selected(source: Previous) -> Result<Vec<PathBuf>> {
    use anyhow::{bail, ensure};
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        Win32::{
            System::{Com::*, Variant::VARIANT},
            UI::Shell::*,
        },
        core::Interface,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: Only constructed after the corresponding successful
            // initialization on this worker, outliving all shell objects.
            unsafe { CoUninitialize() }
        }
    }

    fn active(dispatch: IDispatch, source: Previous) -> Result<IFolderView2> {
        // SAFETY: The visible view must actually be under the recorded
        // foreground HWND. Explorer can expose several tabs with the same
        // top-level HWND, including inactive views with old selections.
        unsafe {
            let service: IServiceProvider = dispatch.cast()?;
            let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
            let view = browser.QueryActiveShellView()?;
            let child = view.GetWindow()?.0;
            ensure!(
                IsWindowVisible(child) != 0 && IsChild(source.handle as _, child) != 0,
                "inactive shell view"
            );
            Ok(view.cast()?)
        }
    }

    // SAFETY: Use only a visible foreground Explorer or desktop view.
    // The Shell owns item identities. The caller owns each returned path
    // and frees it after making a lossless copy of its UTF-16 code units.
    unsafe {
        let mut class = [0u16; 64];
        let n = GetClassNameW(source.handle as _, class.as_mut_ptr(), class.len() as i32);
        let desktop = match String::from_utf16_lossy(&class[..n as usize]).as_str() {
            "CabinetWClass" | "ExploreWClass" => false,
            "Progman" | "WorkerW" => true,
            _ => bail!("no foreground file view"),
        };
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let view = if desktop {
            let mut hwnd = 0;
            let empty = VARIANT::default();
            let dispatch =
                windows.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
            active(dispatch, source)?
        } else {
            (0..windows.Count()?)
                .find_map(|i| active(windows.Item(&VARIANT::from(i)).ok()?, source).ok())
                .context("no visible Explorer tab")?
        };
        let items = view.GetSelection(false)?;
        let count = items.GetCount()? as usize;
        ensure!(
            (1..=crate::input::MAX_FILES).contains(&count),
            "invalid selection size"
        );
        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let item = items.GetItemAt(i as u32)?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            ensure!(!name.is_null(), "item has no file path");
            let path = PathBuf::from(OsString::from_wide(name.as_wide()));
            CoTaskMemFree(Some(name.0.cast()));
            ensure!(path.is_absolute(), "missing absolute shell path");
            paths.push(path);
        }
        Ok(paths)
    }
}
