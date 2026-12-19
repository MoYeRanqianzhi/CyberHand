//! Import the foreground file view's selection before focusing the editor.
//! No synthetic keystroke or clipboard mutation may be part of this path.
use crate::{App, focus::Previous, tray::Event};
use anyhow::{Context, Result};
use std::{path::PathBuf, time::Instant};
use winit::event_loop::ActiveEventLoop;

impl App {
    pub fn select_files(&mut self) -> Result<()> {
        if self.selecting || self.engine.preparing {
            return Ok(());
        }
        let Some(source) = Previous::capture() else {
            return Ok(());
        };
        // A shell extension can block a COM call. Only one outstanding
        // worker is allowed and ordinary wake remains independent of it.
        let proxy = self.engine.proxy.clone().context("missing event loop")?;
        let start = Instant::now();
        std::thread::Builder::new()
            .name("file-selection".into())
            .spawn(move || {
                let files = selected(source);
                let _ = proxy.send_event(Event::Selection(source, start, files));
            })?;
        self.selecting = true;
        Ok(())
    }

    pub fn finish_selection(
        &mut self,
        events: &ActiveEventLoop,
        source: Previous,
        start: Instant,
        files: Result<Vec<PathBuf>>,
    ) -> Result<()> {
        self.selecting = false;
        // Ignore a delayed answer after the user switched applications,
        // edited a different draft or started submitting this one.
        if self.engine.preparing
            || start.elapsed().as_secs() >= 2
            || self.preview.as_ref().is_some_and(|v| v.changed > start)
            || Previous::capture() != Some(source)
        {
            return Ok(());
        }
        self.show(events)?;
        let view = self.preview.as_mut().unwrap();
        let added = files.is_ok_and(|paths| view.input.attach_files(paths));
        view.update();
        if !added && !view.input.overflow {
            view.notice(
                "没有可添加的选中文件，请拖入文件",
                "No new selected files. Drag files here",
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn selected(source: Previous) -> Result<Vec<PathBuf>> {
    crate::clipboard::selected_files(source.target)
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
