use super::{Button, Point, State, chord, key_index};
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, thread::sleep, time::Duration};
use x11rb::{
    connection::Connection,
    protocol::{xproto::*, xtest::ConnectionExt as _},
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

impl Native {
    pub fn open() -> Result<Self> {
        ensure!(
            std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland"),
            "coordinate input requires an X11 session"
        );
        let (conn, index) = x11rb::connect(None).context("an X11 desktop or Xvfb is required")?;
        conn.xtest_get_version(2, 2)?
            .reply()
            .context("XTEST is required")?;
        let setup = conn.setup();
        let screen = &setup.roots[index];
        ensure!(
            matches!(screen.root_depth, 24 | 32) && setup.image_byte_order == ImageOrder::LSB_FIRST,
            "expected little-endian 24/32 bit X11 desktop"
        );
        let size = [
            screen.width_in_pixels.into(),
            screen.height_in_pixels.into(),
        ];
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
            root: screen.root,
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
        let [w, h] = self.size;
        let frame = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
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
