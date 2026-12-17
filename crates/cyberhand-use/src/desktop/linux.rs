use super::{Button, Point, State, chord, key_index};
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, thread::sleep, time::Duration};
use x11rb::{
    connection::Connection,
    protocol::{shm::ConnectionExt as _, xproto::*, xtest::ConnectionExt as _},
    rust_connection::RustConnection,
};

pub(crate) struct Native {
    conn: RustConnection,
    root: Window,
    pub size: Point,
    keys: HashMap<u32, (u8, bool)>,
    spare: Option<u8>,
    columns: u8,
}

// Only input connections need XTEST and the keyboard map. A frame producer
// can use its own socket without queuing reads ahead of takeover checks.
fn display() -> Result<(RustConnection, Window, Point)> {
    ensure!(
        std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland"),
        "desktop capture and coordinate input require an X11 session"
    );
    let (conn, index) = x11rb::connect(None).context("an X11 desktop or Xvfb is required")?;
    let setup = conn.setup();
    let screen = &setup.roots[index];
    ensure!(
        matches!(screen.root_depth, 24 | 32)
            && setup.image_byte_order == ImageOrder::LSB_FIRST
            && setup
                .pixmap_formats
                .iter()
                .any(|f| f.depth == screen.root_depth && f.bits_per_pixel == 32)
            && screen
                .allowed_depths
                .iter()
                .flat_map(|d| &d.visuals)
                .any(|v| v.visual_id == screen.root_visual
                    && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)),
        "expected a BGRA-compatible X11 root visual"
    );
    let size = [
        screen.width_in_pixels.into(),
        screen.height_in_pixels.into(),
    ];
    let root = screen.root;
    Ok((conn, root, size))
}

fn read_image(conn: &RustConnection, root: Window, [w, h]: Point) -> Result<Vec<u8>> {
    let frame = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            0,
            0,
            w as u16,
            h as u16,
            u32::MAX,
        )?
        .reply()?;
    ensure!(
        frame.data.len() == w as usize * h as usize * 4,
        "unexpected X11 pixel format"
    );
    Ok(frame.data)
}

// A private, anonymous segment shared only with the X server. No globally
// addressable SysV ID, filesystem path, or stale segment after a disconnect.
struct SharedFrame {
    id: u32,
    data: *mut std::ffi::c_void,
    len: usize,
}
impl SharedFrame {
    fn attach(conn: &RustConnection, len: usize) -> Result<Self> {
        use rustix::{fs::*, mm::*};
        let version = conn.shm_query_version()?.reply()?;
        ensure!(
            (version.major_version, version.minor_version) >= (1, 2),
            "MIT-SHM fd transfer unavailable"
        );
        let fd = memfd_create(
            c"cyberhand-frame",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        ftruncate(&fd, len as u64)?;
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
        let id = conn.generate_id()?;
        // SAFETY: the sealed length cannot shrink. Only the server writes,
        // between the request and reply. Drop closes our mapping even if
        // the server refuses fd passing (for example over remote X11).
        let data = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                ProtFlags::READ,
                MapFlags::SHARED,
                &fd,
                0,
            )?
        };
        let frame = Self { id, data, len };
        conn.shm_attach_fd(id, fd, false)?.check()?;
        Ok(frame)
    }
}
impl Drop for SharedFrame {
    fn drop(&mut self) {
        // SAFETY: this object uniquely owns the complete mapping. The
        // dedicated connection releases the server's reference on close.
        unsafe {
            let _ = rustix::mm::munmap(self.data, self.len);
        }
    }
}

/// Read-only X11 desktop stream. Local servers can write BGRA pixels
/// directly into a reusable surface. Plain GetImage also works remotely.
pub struct ScreenCapture {
    conn: RustConnection,
    root: Window,
    size: Point,
    shared: Option<SharedFrame>,
    owned: Vec<u8>,
}
impl ScreenCapture {
    pub fn open() -> Result<Self> {
        let (conn, root, size) = display()?;
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
        let bytes = size[0] as u64 * size[1] as u64 * 4;
        ensure!(
            bytes <= u32::MAX as u64 && bytes <= isize::MAX as u64,
            "desktop frame too large"
        );
        let shared = SharedFrame::attach(&conn, bytes as usize).ok();
        Ok(Self {
            conn,
            root,
            size,
            shared,
            owned: Vec::new(),
        })
    }

    pub fn size(&self) -> Point {
        self.size
    }

    /// The slice is valid until the next frame. Stop on resize rather than
    /// transmitting a cropped image with obsolete coordinate bounds.
    pub fn frame(&mut self) -> Result<&[u8]> {
        while let Some(event) = self.conn.poll_for_event()? {
            if let x11rb::protocol::Event::ConfigureNotify(e) = event {
                ensure!(
                    self.size == [i32::from(e.width), i32::from(e.height)],
                    "display size changed during capture"
                );
            }
        }
        if let Some(frame) = &self.shared {
            let [w, h] = self.size;
            let image = self
                .conn
                .shm_get_image(
                    self.root,
                    0,
                    0,
                    w as u16,
                    h as u16,
                    u32::MAX,
                    ImageFormat::Z_PIXMAP.into(),
                    frame.id,
                    0,
                )?
                .reply()?;
            ensure!(
                image.size as usize == frame.len,
                "unexpected shared pixel format"
            );
            // SAFETY: the reply completes the server write. The next
            // request requires an exclusive borrow of this same stream.
            Ok(unsafe { std::slice::from_raw_parts(frame.data.cast(), frame.len) })
        } else {
            self.owned = read_image(&self.conn, self.root, self.size)?;
            Ok(&self.owned)
        }
    }
}

impl Native {
    pub fn open() -> Result<Self> {
        let (conn, root, size) = display()?;
        conn.xtest_get_version(2, 2)?
            .reply()
            .context("XTEST is required")?;
        let setup = conn.setup();
        let map = conn
            .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)?
            .reply()?;
        let columns = map.keysyms_per_keycode;
        ensure!(columns > 0, "empty keyboard layout");
        let mut keys = HashMap::new();
        let mut spare = None;
        for (i, row) in map.keysyms.chunks_exact(columns as usize).enumerate() {
            let code = setup.min_keycode + i as u8;
            if row.iter().all(|v| *v == 0) {
                spare = Some(code)
            }
            // Prefer an unshifted key in group one when a symbol occurs twice.
            for (level, sym) in row.iter().take(2).enumerate() {
                if *sym != 0 && (level == 0 || !keys.contains_key(sym)) {
                    keys.insert(*sym, (code, level == 1));
                }
            }
        }
        Ok(Self {
            root,
            conn,
            size,
            keys,
            spare,
            columns,
        })
    }

    pub fn refresh(&mut self) -> Result<()> {
        // A changed keymap makes cached codes unsafe, especially the spare
        // code used for Unicode text. Reopen before injecting any events.
        while let Some(event) = self.conn.poll_for_event()? {
            ensure!(
                !matches!(event, x11rb::protocol::Event::MappingNotify(_)),
                "keyboard layout changed"
            );
        }
        let geometry = self.conn.get_geometry(self.root)?.reply()?;
        self.size = [geometry.width.into(), geometry.height.into()];
        Ok(())
    }
    pub fn point(&self) -> Result<Point> {
        let p = self.conn.query_pointer(self.root)?.reply()?;
        Ok([p.root_x.into(), p.root_y.into()])
    }
    pub(super) fn state(&self) -> Result<State> {
        let p = self.conn.query_pointer(self.root)?;
        let keys = self.conn.query_keymap()?;
        let p = p.reply()?;
        Ok(State {
            at: [p.root_x.into(), p.root_y.into()],
            buttons: (u16::from(p.mask) >> 8) as u8,
            key: keys.reply()?.keys.iter().any(|v| *v != 0),
        })
    }
    pub fn pixels(&self) -> Result<Vec<u8>> {
        read_image(&self.conn, self.root, self.size)
    }
    fn send(&self, kind: u8, detail: u8, [x, y]: Point) -> Result<()> {
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x.try_into()?, y.try_into()?, 0)?
            .check()?;
        Ok(())
    }
    pub fn move_to(&self, at: Point) -> Result<()> {
        self.send(MOTION_NOTIFY_EVENT, 0, at)
    }
    fn mouse(&self, n: u8, down: bool) -> Result<()> {
        self.send(
            if down {
                BUTTON_PRESS_EVENT
            } else {
                BUTTON_RELEASE_EVENT
            },
            n,
            [0, 0],
        )
    }
    pub fn button(&self, b: Button, down: bool) -> Result<()> {
        self.mouse(b as u8 + 1, down)
    }
    pub fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        let n = if horizontal { 6 } else { 4 } + u8::from(delta > 0);
        self.mouse(n, true)?;
        self.mouse(n, false)
    }
    fn key(&self, n: u8, down: bool) -> Result<()> {
        self.send(
            if down {
                KEY_PRESS_EVENT
            } else {
                KEY_RELEASE_EVENT
            },
            n,
            [0, 0],
        )
    }
    fn resolve(&self, s: &str) -> Result<u8> {
        let sym = match s {
            "ctrl" | "control" => 0xffe3,
            "alt" => 0xffe9,
            "shift" => 0xffe1,
            "super" | "win" | "meta" => 0xffeb,
            "enter" | "return" => 0xff0d,
            "space" => 32,
            "tab" => 0xff09,
            "esc" | "escape" => 0xff1b,
            "backspace" => 0xff08,
            "delete" => 0xffff,
            "insert" => 0xff63,
            "home" => 0xff50,
            "end" => 0xff57,
            "left" => 0xff51,
            "up" => 0xff52,
            "right" => 0xff53,
            "down" => 0xff54,
            "pageup" => 0xff55,
            "pagedown" => 0xff56,
            _ if s.len() == 1 => u32::from(s.as_bytes()[0]),
            _ => 0xffbe + u32::from(key_index(s)?),
        };
        self.keys
            .get(&sym)
            .filter(|(_, shift)| !*shift)
            .map(|(key, _)| *key)
            .context("unknown X11 key or missing shift modifier")
    }
    pub fn chord(&self, s: &str) -> Result<()> {
        chord(s, |k| self.resolve(k), |k, d| self.key(k, d))
    }
    fn stroke(&self, code: u8, shift: bool) -> Result<()> {
        let modifier = if shift {
            Some(self.resolve("shift")?)
        } else {
            None
        };
        if let Some(k) = modifier {
            self.key(k, true)?;
        }
        let sent = self.key(code, true).and_then(|()| self.key(code, false));
        if let Some(k) = modifier {
            self.key(k, false)?;
        }
        sent
    }
    pub fn character(&self, ch: char) -> Result<()> {
        let sym = match ch {
            '\n' | '\r' => 0xff0d,
            '\t' => 0xff09,
            _ if ch as u32 > 255 => 0x01000000 | ch as u32,
            _ => ch as u32,
        };
        if let Some(&(code, shift)) = self.keys.get(&sym) {
            return self.stroke(code, shift);
        }
        // An unused keyboard row supports non-Latin characters without
        // touching CLIPBOARD. Restore the row even if injection fails.
        let spare = self.spare.context("no empty X11 keycode for text")?;
        let mut row = vec![0; self.columns as usize];
        row[0] = sym;
        self.conn
            .change_keyboard_mapping(1, spare, self.columns, &row)?
            .check()?;
        sleep(Duration::from_millis(10));
        let result = self.stroke(spare, false);
        sleep(Duration::from_millis(15));
        row[0] = 0;
        self.conn
            .change_keyboard_mapping(1, spare, self.columns, &row)?
            .check()?;
        result
    }
}
