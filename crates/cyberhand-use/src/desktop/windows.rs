use super::{Button, Point, State, chord, key_index};
use anyhow::{Result, ensure};
use std::{
    mem::size_of,
    ptr::{copy_nonoverlapping, null_mut},
};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::*,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(crate) struct Native {
    pub size: Point,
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
    // overlay so takeover detection compares actual screen pixels.
    let _physical = PhysicalPixels::enter()?;
    let mut p = POINT::default();
    // SAFETY: the OS fills one writable POINT in the current desktop's space.
    ensure!(
        unsafe { GetPhysicalCursorPos(&mut p) } != 0,
        "cannot read desktop pointer"
    );
    Ok([p.x, p.y])
}

pub(crate) fn screen() -> Result<Point> {
    let _physical = PhysicalPixels::enter()?;
    let size = unsafe { [GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)] };
    ensure!(
        size[0] > 0 && size[1] > 0,
        "an interactive Windows desktop is required"
    );
    Ok(size)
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
    size: Point,
    bitmap: Bitmap,
}

impl ScreenCapture {
    pub fn open() -> Result<Self> {
        let size = screen()?;
        Ok(Self {
            size,
            bitmap: Bitmap::new(size)?,
        })
    }

    pub fn size(&self) -> Point {
        self.size
    }

    /// The next capture reuses this storage. Refuse a display resize so a
    /// previously negotiated coordinate space never refers to another image.
    pub fn frame(&mut self) -> Result<&[u8]> {
        let _physical = PhysicalPixels::enter()?;
        let [w, h] = self.size;
        // SAFETY: the selected bitmap belongs to this thread. Release the
        // screen DC on every path and flush pending writes before borrowing
        // the pixels. The mutable receiver prevents another blit meanwhile.
        unsafe {
            ensure!(
                GetSystemMetrics(SM_CXSCREEN) == w && GetSystemMetrics(SM_CYSCREEN) == h,
                "display size changed during capture"
            );
            let dc = GetDC(null_mut());
            ensure!(!dc.is_null(), "cannot acquire screen");
            let ok = BitBlt(self.bitmap.dc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
            ReleaseDC(null_mut(), dc);
            ensure!(ok != 0 && GdiFlush() != 0, "cannot capture desktop");
            Ok(std::slice::from_raw_parts(
                self.bitmap.data,
                self.bitmap.len,
            ))
        }
    }
}

impl Native {
    pub fn open() -> Result<Self> {
        Ok(Self { size: screen()? })
    }
    pub fn refresh(&mut self) -> Result<()> {
        self.size = screen()?;
        Ok(())
    }
    pub fn point(&self) -> Result<Point> {
        point()
    }
    pub(super) fn state(&self) -> Result<State> {
        let mut s = State {
            at: point()?,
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
                _ => s.key = true,
            }
        }
        Ok(s)
    }
    pub fn pixels(&self) -> Result<Vec<u8>> {
        let mut capture = ScreenCapture::open()?;
        ensure!(
            capture.size() == self.size,
            "display size changed during capture"
        );
        Ok(capture.frame()?.to_vec())
    }
    pub fn move_to(&self, [x, y]: Point) -> Result<()> {
        // Keep the scope synchronous. At 150% scaling a virtualized write
        // and read can otherwise agree while the pointer misses its target.
        let _physical = PhysicalPixels::enter()?;
        ensure!(
            unsafe { SetPhysicalCursorPos(x, y) } != 0,
            "Windows rejected pointer movement"
        );
        Ok(())
    }
    pub fn button(&self, button: Button, down: bool) -> Result<()> {
        let flag = match button {
            Button::Left => MOUSEEVENTF_LEFTDOWN,
            Button::Middle => MOUSEEVENTF_MIDDLEDOWN,
            Button::Right => MOUSEEVENTF_RIGHTDOWN,
        };
        mouse(if down { flag } else { flag << 1 }, 0)
    }
    pub fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        if horizontal {
            mouse(MOUSEEVENTF_HWHEEL, 120 * delta)
        } else {
            mouse(MOUSEEVENTF_WHEEL, -120 * delta)
        }
    }
    pub fn chord(&self, s: &str) -> Result<()> {
        chord(s, virtual_key, |k, down| {
            let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
            if (VK_PRIOR..=VK_DOWN).contains(&k) || matches!(k, VK_INSERT | VK_DELETE | VK_LWIN) {
                flags |= KEYEVENTF_EXTENDEDKEY
            }
            send(&[key(k, 0, flags)])
        })
    }
    pub fn character(&self, ch: char) -> Result<()> {
        // Keep surrogate pairs together and never borrow the clipboard.
        let mut units = [0; 2];
        let mut events = [INPUT::default(); 4];
        let encoded = ch.encode_utf16(&mut units);
        for (i, u) in encoded.iter().enumerate() {
            events[2 * i] = key(0, *u, KEYEVENTF_UNICODE);
            events[2 * i + 1] = key(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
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
    ensure!(
        n as usize == events.len(),
        "Windows rejected input or accepted a partial batch"
    );
    Ok(())
}
fn mouse(flags: u32, data: i32) -> Result<()> {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: data as u32,
                ..Default::default()
            },
        },
    }])
}
fn key(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn virtual_key(s: &str) -> Result<u16> {
    if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() {
        return Ok(s.as_bytes()[0].to_ascii_uppercase() as u16);
    }
    Ok(match s {
        "ctrl" | "control" => VK_CONTROL,
        "alt" => VK_MENU,
        "shift" => VK_SHIFT,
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
