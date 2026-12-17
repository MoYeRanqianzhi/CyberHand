use super::{Button, Display, Point, Region, State, key_index};
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, thread::sleep, time::Duration};
use x11rb::{
    connection::{Connection, RequestConnection},
    cookie::Cookie,
    protocol::{
        Event,
        randr::{self, ConnectionExt as _, NotifyMask},
        shm::ConnectionExt as _,
        xproto::*,
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

pub(crate) struct Native {
    conn: RustConnection,
    root: Window,
    monitors: Vec<Monitor>,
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

/// RandR 1.5 supplies an output's geometry and its stable name together.
/// Older X servers expose just one addressable root surface.
pub fn displays() -> Result<Vec<Display>> {
    Observer::default().displays()
}

/// Read the pointer in root pixels and locate its monitor on the same X11
/// connection. The query needs neither XTEST nor a keyboard mapping. A root
/// pixel can lie in a gap between the active RandR monitors.
pub fn pointer() -> Result<(Point, Option<Display>)> {
    Observer::default().pointer()
}

// An observation can arrive during a drag. Its connection must neither
// wait for the input lease nor consume events from the input connection.
// Retain at most one socket per controller, without an idle task or timer.
#[derive(Default)]
pub(crate) struct Observer(Option<Box<Screen>>);

struct Screen {
    conn: RustConnection,
    root: Window,
    monitors: Vec<Monitor>,
}

impl Observer {
    // Query the pointer and the layout in the same round trip when warm.
    // Atom names are stable for the connection, geometry is not. Discard a
    // failed connection so a subsequent request can discover a new server.
    fn query(&mut self, pointer: bool) -> Result<(Option<Point>, &[Monitor])> {
        let (mut screen, initial_size) = match self.0.take() {
            Some(screen) => (screen, None),
            None => {
                let (conn, root, size) = display()?;
                (
                    Box::new(Screen {
                        conn,
                        root,
                        monitors: Vec::new(),
                    }),
                    Some(size),
                )
            }
        };
        let pending = pointer
            .then(|| screen.conn.query_pointer(screen.root))
            .transpose()?;
        if let Some(size) = initial_size {
            screen.monitors = open_monitors(&screen.conn, screen.root, size, false)?;
        } else {
            refresh_monitors(&screen.conn, screen.root, &mut screen.monitors)?;
        }
        let at = pending.map(|p| pointer_point(p.reply()?)).transpose()?;
        // X11 can broadcast MappingNotify even without an event subscription.
        // No read-only observation needs to retain keyboard mapping events.
        while screen.conn.poll_for_event()?.is_some() {}
        Ok((at, &self.0.insert(screen).monitors))
    }

    pub fn displays(&mut self) -> Result<Vec<Display>> {
        let (_, monitors) = self.query(false)?;
        Ok(monitors.iter().map(|m| m.display.clone()).collect())
    }

    pub fn pointer(&mut self) -> Result<(Point, Option<Display>)> {
        let (at, monitors) = self.query(true)?;
        let at = at.expect("requested pointer coordinates");
        let output = monitors.iter().find(|m| m.display.contains(at));
        Ok((at, output.map(|m| m.display.clone())))
    }
}

fn pointer_point(p: QueryPointerReply) -> Result<Point> {
    ensure!(p.same_screen, "pointer is on a different X11 screen");
    Ok([p.root_x.into(), p.root_y.into()])
}

// Atom names only need resolving when the layout changes. Keep the output
// IDs too, since RandR can rebind a logical monitor to a different device.
pub(crate) struct Monitor {
    pub(crate) display: Display,
    atom: Option<Atom>,
    outputs: Vec<randr::Output>,
}

impl Monitor {
    fn root(size: Point) -> Self {
        Self {
            display: Display {
                id: "root".into(),
                origin: [0, 0],
                width: size[0],
                height: size[1],
                primary: true,
            },
            atom: None,
            outputs: Vec::new(),
        }
    }

    fn matches(&self, m: &randr::MonitorInfo) -> bool {
        self.atom == Some(m.name)
            && self.outputs == m.outputs
            && self.display.primary == m.primary
            && self.display.origin == [i32::from(m.x), i32::from(m.y)]
            && self.display.size() == [i32::from(m.width), i32::from(m.height)]
    }

    // SetMonitor can change an origin without a root resize or a RandR
    // event. One live query checks the binding even on such X servers.
    fn current(&self, conn: &RustConnection, root: Window) -> Result<bool> {
        self.query(conn, root)?.matches(self)
    }

    fn query<'a>(&self, conn: &'a RustConnection, root: Window) -> Result<Layout<'a>> {
        Ok(if self.atom.is_some() {
            Layout::Monitors(conn.randr_get_monitors(root, true)?)
        } else {
            Layout::Root(conn.get_geometry(root)?)
        })
    }
}

// Separate request submission from reply validation. X11 processes requests
// on one connection in order even when all three share a socket flush.
enum Layout<'a> {
    Monitors(Cookie<'a, RustConnection, randr::GetMonitorsReply>),
    Root(Cookie<'a, RustConnection, GetGeometryReply>),
}

impl Layout<'_> {
    fn matches(self, selected: &Monitor) -> Result<bool> {
        match self {
            Self::Monitors(query) => Ok(primary_first(query.reply()?.monitors)?
                .iter()
                .any(|m| selected.matches(m))),
            Self::Root(query) => {
                let root = query.reply()?;
                Ok(selected.display.size() == [i32::from(root.width), i32::from(root.height)])
            }
        }
    }
}

fn root_size(conn: &RustConnection, root: Window) -> Result<Point> {
    let geometry = conn.get_geometry(root)?.reply()?;
    Ok([geometry.width.into(), geometry.height.into()])
}

fn active_monitors(conn: &RustConnection, root: Window) -> Result<Vec<randr::MonitorInfo>> {
    primary_first(conn.randr_get_monitors(root, true)?.reply()?.monitors)
}

fn primary_first(mut outputs: Vec<randr::MonitorInfo>) -> Result<Vec<randr::MonitorInfo>> {
    ensure!(!outputs.is_empty(), "X11 has no active monitors");
    // A layout can omit a primary. Apply the same fallback on discovery,
    // input and capture, including when the root origin lies in a gap.
    let primary = outputs
        .iter()
        .position(|m| m.primary)
        .or_else(|| {
            outputs.iter().position(|m| {
                m.x <= 0
                    && m.y <= 0
                    && i32::from(m.x) + i32::from(m.width) > 0
                    && i32::from(m.y) + i32::from(m.height) > 0
            })
        })
        .unwrap_or(0);
    outputs.swap(0, primary);
    outputs[0].primary = true;
    Ok(outputs)
}

fn resolve_monitors(
    conn: &RustConnection,
    outputs: Vec<randr::MonitorInfo>,
) -> Result<Vec<Monitor>> {
    // Pipeline the atom-name lookups on a single connection. A monitor's
    // numeric atom has no meaning on another X server.
    let names = outputs
        .iter()
        .map(|m| conn.get_atom_name(m.name))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = Vec::with_capacity(outputs.len());
    for (m, name) in outputs.into_iter().zip(names) {
        result.push(Monitor {
            display: Display {
                id: String::from_utf8(name.reply()?.name)?,
                origin: [m.x.into(), m.y.into()],
                width: m.width.into(),
                height: m.height.into(),
                primary: m.primary,
            },
            atom: Some(m.name),
            outputs: m.outputs,
        });
    }
    Ok(result)
}

pub(crate) fn open_monitors(
    conn: &RustConnection,
    root: Window,
    size: Point,
    watch: bool,
) -> Result<Vec<Monitor>> {
    if conn
        .extension_information(randr::X11_EXTENSION_NAME)?
        .is_some()
    {
        let version = conn.randr_query_version(1, 5)?.reply()?;
        if (version.major_version, version.minor_version) >= (1, 5) {
            if watch {
                // Subscribe before reading geometry. A DPI or layout change
                // can move outputs even when the root size is unchanged.
                conn.randr_select_input(
                    root,
                    NotifyMask::SCREEN_CHANGE
                        | NotifyMask::CRTC_CHANGE
                        | NotifyMask::OUTPUT_CHANGE
                        | NotifyMask::RESOURCE_CHANGE,
                )?
                .check()?;
            }
            return resolve_monitors(conn, active_monitors(conn, root)?);
        }
    }
    Ok(vec![Monitor::root(size)])
}

// A parked cursor and a cached input device can both outlive a silent
// RandR layout change. Check one live snapshot per activation and avoid
// resolving any atom names on an unchanged desktop.
pub(crate) fn refresh_monitors(
    conn: &RustConnection,
    root: Window,
    monitors: &mut Vec<Monitor>,
) -> Result<bool> {
    if monitors[0].atom.is_some() {
        let current = active_monitors(conn, root)?;
        if monitors.len() == current.len()
            && monitors.iter().zip(&current).all(|(a, b)| a.matches(b))
        {
            return Ok(false);
        }
        *monitors = resolve_monitors(conn, current)?;
    } else {
        let size = root_size(conn, root)?;
        if monitors[0].display.size() == size {
            return Ok(false);
        }
        monitors[0] = Monitor::root(size);
    }
    Ok(true)
}

fn request_image(
    conn: &RustConnection,
    root: Window,
    [x, y]: Point,
    [w, h]: Point,
) -> Result<Cookie<'_, RustConnection, GetImageReply>> {
    Ok(conn.get_image(
        ImageFormat::Z_PIXMAP,
        root,
        x.try_into()?,
        y.try_into()?,
        w as u16,
        h as u16,
        u32::MAX,
    )?)
}

// A GetImage reply is a fixed 32-byte X11 header followed by the ZPixmap.
// The generated GetImageReply parser copies the entire payload into a
// second Vec. Keep the connection's complete, checked packet instead.
const IMAGE_HEADER: usize = 32;

fn image_packet(bytes: &[u8], [w, h]: Point) -> Result<&[u8]> {
    let pixels = w as usize * h as usize;
    ensure!(
        bytes.len() >= IMAGE_HEADER
            && bytes[0] == 1
            && u32::from_ne_bytes(bytes[4..8].try_into().unwrap()) as usize == pixels
            && pixels.checked_mul(4) == Some(bytes.len() - IMAGE_HEADER),
        "unexpected X11 pixel format"
    );
    Ok(&bytes[IMAGE_HEADER..])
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
    region: Region,
    selected: Monitor,
    shared: Option<SharedFrame>,
    owned: Vec<u8>,
}
impl ScreenCapture {
    pub fn open() -> Result<Self> {
        Self::open_region(None)
    }

    /// Bind the stream to one physical monitor in the X11 root.
    pub fn for_display(display: &Display) -> Result<Self> {
        Self::for_region(display, display.bounds())
    }

    /// Read a rectangle in absolute desktop pixels. Both MIT-SHM and
    /// GetImage transfer only this rectangle from the root window.
    pub fn for_region(display: &Display, region: Region) -> Result<Self> {
        Self::open_region(Some((display, region)))
    }

    fn open_region(selected: Option<(&Display, Region)>) -> Result<Self> {
        let (conn, root, root_size) = display()?;
        let mut outputs = open_monitors(&conn, root, root_size, false)?;
        let (selected, region) = match selected {
            Some((d, region)) => (
                outputs
                    .into_iter()
                    .find(|m| m.display == *d)
                    .context("display changed before capture")?,
                region,
            ),
            None => {
                let primary = outputs.swap_remove(0);
                let region = primary.display.bounds();
                (primary, region)
            }
        };
        selected.display.check_region(region)?;
        let size = region.size;
        let bytes = size[0] as u64 * size[1] as u64 * 4;
        ensure!(
            bytes <= u32::MAX as u64 && bytes <= isize::MAX as u64,
            "desktop frame too large"
        );
        let shared = SharedFrame::attach(&conn, bytes as usize).ok();
        Ok(Self {
            conn,
            root,
            region,
            selected,
            shared,
            owned: Vec::new(),
        })
    }

    pub fn size(&self) -> Point {
        self.region.size
    }

    /// The slice is valid until the next frame. Check the selected output
    /// on both sides of the read before handing its pixels to the encoder.
    pub fn frame(&mut self) -> Result<&[u8]> {
        // MappingNotify is broadcast even to a read-only connection. A
        // long-lived video stream must not accumulate keyboard map events.
        while self.conn.poll_for_event()?.is_some() {}
        let before = self.selected.query(&self.conn, self.root)?;
        // Enqueue the second snapshot immediately after the image request.
        // Consume both replies before exposing any pixels, including when a
        // logical monitor moves without changing the root's dimensions.
        let validate = || -> Result<()> {
            let after = self.selected.query(&self.conn, self.root)?;
            ensure!(
                before.matches(&self.selected)? && after.matches(&self.selected)?,
                "display changed during capture"
            );
            Ok(())
        };
        let origin = self.region.at;
        if let Some(frame) = &self.shared {
            let [w, h] = self.region.size;
            let image = self.conn.shm_get_image(
                self.root,
                origin[0].try_into()?,
                origin[1].try_into()?,
                w as u16,
                h as u16,
                u32::MAX,
                ImageFormat::Z_PIXMAP.into(),
                frame.id,
                0,
            )?;
            validate()?;
            let image = image.reply()?;
            ensure!(
                image.size as usize == frame.len,
                "unexpected shared pixel format"
            );
            // SAFETY: the reply completes the server write. The next
            // request requires an exclusive borrow of this same stream.
            Ok(unsafe { std::slice::from_raw_parts(frame.data.cast(), frame.len) })
        } else {
            // Release the previous packet before reading another full frame.
            self.owned = Vec::new();
            let image = request_image(&self.conn, self.root, origin, self.region.size)?;
            validate()?;
            self.owned = image.raw_reply()?;
            image_packet(&self.owned, self.region.size)
        }
    }
}

impl Native {
    pub fn open() -> Result<Self> {
        let (conn, root, size) = display()?;
        let monitors = open_monitors(&conn, root, size, false)?;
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
            monitors,
            keys,
            spare,
            columns,
        })
    }

    pub fn refresh(&mut self) -> Result<()> {
        refresh_monitors(&self.conn, self.root, &mut self.monitors)?;
        // A changed keymap makes cached codes unsafe, especially the spare
        // code used for Unicode text. Reopen before injecting any events.
        while let Some(event) = self.conn.poll_for_event()? {
            ensure!(
                !matches!(event, Event::MappingNotify(_)),
                "keyboard layout changed"
            );
        }
        Ok(())
    }
    pub fn primary(&self) -> &Display {
        &self.monitors[0].display
    }
    pub fn find_display(&self, id: &str) -> Result<Option<Display>> {
        Ok(self
            .monitors
            .iter()
            .find(|m| m.display.id == id)
            .map(|m| m.display.clone()))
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
            keys: keys.reply()?.keys,
        })
    }
    pub fn pixels(&self, display: &Display) -> Result<Vec<u8>> {
        let mut data =
            request_image(&self.conn, self.root, display.origin, display.size())?.raw_reply()?;
        image_packet(&data, display.size())?;
        self.verify(display)?;
        // An owned frame must start at offset zero. Shift over the header
        // in place instead of allocating another desktop-sized buffer.
        data.drain(..IMAGE_HEADER);
        Ok(data)
    }
    pub fn verify(&self, display: &Display) -> Result<()> {
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.display == *display)
            .context("display changed. Run list-displays again")?;
        ensure!(
            monitor.current(&self.conn, self.root)?,
            "display changed. Run list-displays again"
        );
        Ok(())
    }
    pub fn contains(&self, at: Point) -> bool {
        self.monitors.iter().any(|m| m.display.contains(at))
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
    pub(super) fn key(&self, n: u8, down: bool) -> Result<()> {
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
    pub(super) fn resolve(&self, s: &str) -> Result<u8> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Desktop;

    #[test]
    fn borrowed_image_matches_the_protocol_and_rejects_bad_lengths() -> Result<()> {
        use x11rb::x11_utils::Serialize;
        let reply = GetImageReply {
            depth: 24,
            sequence: 42,
            visual: 17,
            data: (0..60).collect(),
        };
        let mut packet = reply.serialize();
        assert_eq!(image_packet(&packet, [5, 3])?, reply.data);
        assert!(image_packet(&packet, [3, 4]).is_err());
        assert!(image_packet(&packet[..31], [5, 3]).is_err());
        assert!(image_packet(&packet[..packet.len() - 1], [5, 3]).is_err());
        packet[0] = 0;
        assert!(image_packet(&packet, [5, 3]).is_err());
        packet[0] = 1;
        packet[4..8].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert!(image_packet(&packet, [5, 3]).is_err());
        Ok(())
    }

    #[test]
    fn monitor_binding_includes_physical_outputs_and_primary() {
        let mut logical = randr::MonitorInfo {
            name: 11,
            width: 1920,
            height: 1080,
            primary: true,
            outputs: vec![22],
            ..Default::default()
        };
        let monitor = Monitor {
            display: Display {
                id: "display".into(),
                origin: [0, 0],
                width: 1920,
                height: 1080,
                primary: true,
            },
            atom: Some(logical.name),
            outputs: logical.outputs.clone(),
        };
        assert!(monitor.matches(&logical));
        logical.primary = false;
        assert!(!monitor.matches(&logical));
        logical.primary = true;
        logical.outputs[0] = 33;
        assert!(!monitor.matches(&logical));
    }

    // Only run on a fresh, explicitly opted-in Xvfb server. The layout is
    // owned by that disposable server for the duration of this test.
    #[tokio::test]
    #[ignore = "requires CYBERHAND_TEST_XVFB=1 and a dedicated 1600x900 Xvfb"]
    async fn reject_moved_or_replaced_monitor_without_resize() -> Result<()> {
        ensure!(std::env::var("CYBERHAND_TEST_XVFB").as_deref() == Ok("1"));
        let (conn, root, size) = display()?;
        ensure!(size == [1600, 900]);
        let original = active_monitors(&conn, root)?;
        let atom =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        ensure!(original.len() == 1 && original[0].name == atom(b"screen")?);
        ensure!(original[0].outputs.len() == 1);
        let left = randr::MonitorInfo {
            name: atom(b"left")?,
            width: 900,
            height: 900,
            width_in_millimeters: 240,
            height_in_millimeters: 180,
            outputs: original[0].outputs.clone(),
            ..Default::default()
        };
        let mut right = randr::MonitorInfo {
            name: atom(b"right")?,
            primary: true,
            x: 900,
            y: 40,
            width: 700,
            height: 600,
            width_in_millimeters: 240,
            height_in_millimeters: 180,
            ..Default::default()
        };
        conn.randr_set_monitor(root, left)?.check()?;
        conn.randr_set_monitor(root, right.clone())?.check()?;
        let mut desktop = Desktop::open()?;
        assert_eq!(desktop.capture_display().origin, [900, 40]);
        let secondary = desktop.native.find_display("left")?.unwrap();
        desktop.native.verify(&secondary)?;
        for change_origin in [true, false] {
            let target = desktop.capture_display().clone();
            let mut stream = ScreenCapture::for_display(&target)?;
            let mut tile = ScreenCapture::for_region(
                &target,
                Region {
                    at: target.desktop_point([12, 30])?,
                    size: [15, 7],
                },
            )?;
            stream.frame()?;
            assert_eq!(tile.frame()?.len(), 15 * 7 * 4);
            desktop.native.verify(&target)?;
            desktop
                .capture_jpeg(&target, target.bounds())
                .await?
                .await??;

            conn.randr_delete_monitor(root, right.name)?.check()?;
            if change_origin {
                right.y = 120;
            } else {
                right.name = atom(b"replacement")?;
            }
            conn.randr_set_monitor(root, right.clone())?.check()?;
            assert!(stream.frame().is_err());
            assert!(tile.frame().is_err());
            assert!(desktop.native.verify(&target).is_err());
            desktop.native.verify(&secondary)?;
            assert!(
                desktop
                    .capture_jpeg(&target, target.bounds())
                    .await
                    .is_err()
            );
            desktop.refresh()?;
            let updated = desktop.capture_display();
            assert_eq!(updated.size(), target.size());
            assert_eq!(updated.origin, [900, 120]);
            assert_eq!(
                updated.id,
                if change_origin {
                    "right"
                } else {
                    "replacement"
                }
            );
        }
        let target = desktop.capture_display();
        desktop
            .capture_jpeg(target, target.bounds())
            .await?
            .await??;
        Ok(())
    }
}
