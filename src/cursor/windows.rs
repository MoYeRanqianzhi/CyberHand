use super::render::bgra;
use crate::desktop::{
    Point,
    windows::{Bitmap, point, screen},
};
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use tiny_skia::Pixmap;
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, SIZE},
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForSystem, Magnification::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub struct Window {
    hwnd: HWND,
    pub size: Point,
    pub scale: f32,
    replaced: bool,
    excluded: bool,
}

impl Window {
    pub fn new() -> Result<Self> {
        let size = screen()?;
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
                size,
                scale: (GetDpiForSystem() as f32 / 96.).clamp(1., 3.),
                replaced: false,
                excluded,
            })
        }
    }
    pub fn point(&self) -> Result<Point> {
        point()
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
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            if follow && !self.replaced {
                // Only the coordinate lock owner reaches here. Leave the
                // user's registered pointer scheme and hotspots untouched.
                ensure!(
                    MagInitialize() != 0,
                    "cannot initialize system cursor visibility"
                );
                if MagShowSystemCursor(0) == 0 {
                    MagUninitialize();
                    anyhow::bail!("cannot substitute the system cursor")
                }
                self.replaced = true;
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
                DispatchMessageW(&msg);
            }
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        // Restore native visibility on normal exit, broken pipes and errors.
        unsafe {
            if self.replaced {
                MagShowSystemCursor(1);
                MagUninitialize();
            }
            DestroyWindow(self.hwnd);
        }
    }
}
