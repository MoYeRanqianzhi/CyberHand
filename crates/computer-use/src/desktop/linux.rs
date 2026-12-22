use super::{
    Button, Display, Point, Region, ReleaseErrors, State, StopSource, StopToken, key_index,
    stop::Sequence, text_chars,
};
use crate::config::Stop;
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, RefCell},
    os::fd::AsFd,
    time::Duration,
};
use tokio::time::sleep;
use x11rb::{
    connection::{Connection, RequestConnection},
    cookie::{Cookie, VoidCookie},
    protocol::{
        Event,
        randr::{self, ConnectionExt as _, NotifyMask},
        shm::{self, ConnectionExt as _},
        xfixes::{self, ConnectionExt as _},
        xinput::{self, ConnectionExt as _},
        xkb,
        xproto::*,
        xtest::{self, ConnectionExt as _},
    },
    rust_connection::RustConnection,
};

// The focus window and the active XKB group both affect text delivery.
pub(super) type KeyboardTarget = (Window, u8);

pub(crate) struct Native {
    conn: RustConnection,
    root: Window,
    monitors: Vec<Monitor>,
    xkb: bool,
    xi_ready: Cell<bool>,
    mapping: RefCell<Vec<u32>>,
    map_changed: Cell<bool>,
    press_marker: Cell<Atom>,
    stop: RefCell<Option<Binding>>,
    pub(super) interrupt: StopSource,
    pub(super) releases: ReleaseErrors,
}

struct Binding {
    sequence: Sequence,
    policy: Stop,
    changed: bool,
}

// A layout belongs to a single keyboard operation. Switching the active
// group does not generate a core MappingNotify, even on a warm connection.
struct Layout {
    group: u8,
    // X11 keycodes are one byte. Most snapshots only need to resolve a
    // stop key or a short chord, so keep the two supported levels in
    // keycode order instead of hashing every symbol on each read.
    keys: Box<[[u32; 256]; 2]>,
    spare: Vec<u8>,
    columns: u8,
}

// A batch contains just the spare rows to install and the strokes up
// through their last use. Native keys can occur between borrowed ones.
struct TextBatch {
    rows: Vec<(u8, u32)>,
    strokes: Vec<(u8, bool)>,
}

// XTEST routes a key at dispatch time. Keep a focus check and one stroke,
// or a keymap check and its writes, atomic with respect to other X
// clients. Never hold the server while suspended or waiting for a user or
// application. Also ungrab on a failed query and during unwinding.
struct TextGrab<'a>(&'a RustConnection);

impl<'a> TextGrab<'a> {
    // Check the grab with the first query reply. Create the guard before
    // issuing that query so a failed request also releases the server.
    fn begin(conn: &'a RustConnection) -> Result<(Self, VoidCookie<'a, RustConnection>)> {
        let request = conn.grab_server()?;
        Ok((Self(conn), request))
    }
}

impl Drop for TextGrab<'_> {
    fn drop(&mut self) {
        if let Ok(request) = self.0.ungrab_server() {
            request.ignore_error();
            let _ = self.0.flush();
        }
    }
}

// An accessibility task needs only a passive X11 keyboard subscription.
// Do not require XTEST, screen capture or a physical input lease for it.
pub(crate) async fn monitor_accessibility(stop: &Stop, token: StopToken) -> Result<()> {
    ensure!(
        std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland"),
        "global stop keys require an X11 session"
    );
    let (conn, index) = x11rb::connect(None).context("stop keys require an X11 desktop")?;
    let root = conn.setup().roots[index].root;
    // Resolve keyboard extensions alongside XFixes. A passive listener
    // has no reason to query display outputs or require XTEST.
    for extension in [xkb::X11_EXTENSION_NAME, xinput::X11_EXTENSION_NAME] {
        conn.prefetch_extension_information(extension)?;
    }
    let peers = PeerKeys::subscribe(&conn, root)?;
    Native::connect(conn, root, None, StopSource::shared(token))?
        .watch(stop, Some(peers))
        .await
}

// Request serials are local to a connection. Enclose a single XTEST press
// in two server-ordered changes to a private selection, unrelated to either
// PRIMARY or CLIPBOARD. No key value, key history or user data is published.
// Only concurrent passive listeners subscribe. The sender queues all three
// requests before the existing XTEST round trip.
const PRESS_MARKER: &[u8] = b"_CYBERHAND_XTEST_PRESS_V1";
// Only incomplete markers wait. This bound is independent of the user's
// shortcut interval and never applies to unmarked or physical presses.
const MARKER_LIMIT_MS: u32 = 32;

// A transition marker cannot tell a new listener who already owns a
// pressed key. The physical lease permits one active chord. Attach its
// bitmap to an unmapped, connection-owned window for the hold alone.
// Closing the connection destroys the window and its selection together.
const HELD_KEYS: &[u8] = b"_CYBERHAND_HELD_KEYS_V1";

pub(super) struct ActiveHold<'a> {
    conn: &'a RustConnection,
    window: Window,
}

impl Drop for ActiveHold<'_> {
    fn drop(&mut self) {
        if let Ok(request) = self.conn.destroy_window(self.window) {
            request.ignore_error();
            let _ = self.conn.flush();
        }
    }
}

fn exclude_hold(conn: &RustConnection, held: &mut State) -> Result<()> {
    let atom = conn.intern_atom(true, HELD_KEYS)?.reply()?.atom;
    if atom == x11rb::NONE {
        return Ok(());
    }
    let owner = conn.get_selection_owner(atom)?.reply()?.owner;
    if owner == x11rb::NONE {
        return Ok(());
    }
    // A release may destroy the owner during the lookup. Its raw key-up
    // is already subscribed and will clear the snapshot in that case.
    if let Ok(reply) = conn
        .get_property(false, owner, atom, AtomEnum::INTEGER, 0, 8)?
        .reply()
        && reply.format == 8
        && reply.bytes_after == 0
        && reply.value.len() == held.keys.len()
    {
        for (snapshot, owned) in held.keys.iter_mut().zip(reply.value) {
            *snapshot &= !owned;
        }
    }
    Ok(())
}

struct PeerKeys {
    marker: Atom,
    xtest: Atom,
    opened: Option<Timestamp>,
    pending: Option<(u8, Timestamp)>,
    source: Option<xinput::DeviceId>,
}

impl PeerKeys {
    fn subscribe(conn: &RustConnection, root: Window) -> Result<Self> {
        use xfixes::SelectionEventMask as Mask;
        let version = conn.xfixes_query_version(1, 0)?;
        let marker = conn.intern_atom(false, PRESS_MARKER)?;
        let xtest = conn.intern_atom(true, b"XTEST Device")?;
        version
            .reply()
            .context("concurrent stop keys require XFixes")?;
        let marker = marker.reply()?.atom;
        conn.xfixes_select_selection_input(
            root,
            marker,
            Mask::SET_SELECTION_OWNER
                | Mask::SELECTION_CLIENT_CLOSE
                | Mask::SELECTION_WINDOW_DESTROY,
        )?
        .check()?;
        Ok(Self {
            marker,
            xtest: xtest.reply()?.atom,
            opened: None,
            pending: None,
            source: None,
        })
    }

    // An ordinary keyboard can deliver a press between two X requests.
    // Verify the originating device only for a marked event. XTEST alone
    // never exempts other clients, including remote keyboards, from stop.
    fn virtual_keyboard(&mut self, conn: &RustConnection, id: xinput::DeviceId) -> Result<bool> {
        if self.xtest == x11rb::NONE || id == 0 {
            return Ok(false);
        }
        if self.source == Some(id) {
            return Ok(true);
        }
        let property =
            conn.xinput_xi_get_property(id, false, self.xtest, AtomEnum::ANY.into(), 0, 1)?;
        if let Ok(reply) = property.reply()
            && matches!(reply.items, xinput::XIGetPropertyItems::Data8(ref bytes) if bytes == &[1])
        {
            self.source = Some(id);
            return Ok(true);
        }
        Ok(false)
    }

    // Ambiguous, nested or abandoned markers must not swallow a stop.
    // At most one candidate is deferred, retaining its server timestamp.
    fn flush(&mut self, native: &Native) {
        self.opened = None;
        if let Some((key, time)) = self.pending.take() {
            native.observe(key, true, time);
        }
    }

    fn boundary(&mut self, native: &Native, event: xfixes::SelectionNotifyEvent) {
        if event.selection != self.marker || event.response_type & 0x80 != 0 {
            return;
        }
        if event.subtype != xfixes::SelectionEvent::SET_SELECTION_OWNER {
            self.flush(native);
        } else if event.owner == x11rb::NONE {
            self.opened = None;
            if let Some((key, time)) = self.pending.take()
                && event.timestamp.wrapping_sub(time) > MARKER_LIMIT_MS
            {
                native.observe(key, true, time);
            }
        } else {
            self.flush(native);
            if event.owner == native.root {
                self.opened = Some(event.timestamp);
            }
        }
    }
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

    fn query<'a>(&self, conn: &'a RustConnection, root: Window) -> Result<CaptureLayout<'a>> {
        Ok(if self.atom.is_some() {
            CaptureLayout::Monitors(conn.randr_get_monitors(root, true)?)
        } else {
            CaptureLayout::Root(conn.get_geometry(root)?)
        })
    }
}

// Separate request submission from reply validation. X11 processes requests
// on one connection in order even when all three share a socket flush.
enum CaptureLayout<'a> {
    Monitors(Cookie<'a, RustConnection, randr::GetMonitorsReply>),
    Root(Cookie<'a, RustConnection, GetGeometryReply>),
}

impl CaptureLayout<'_> {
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
            let watching = if watch {
                // Subscribe before reading geometry. A DPI or layout change
                // can move outputs even when the root size is unchanged.
                Some(conn.randr_select_input(
                    root,
                    NotifyMask::SCREEN_CHANGE
                        | NotifyMask::CRTC_CHANGE
                        | NotifyMask::OUTPUT_CHANGE
                        | NotifyMask::RESOURCE_CHANGE,
                )?)
            } else {
                None
            };
            // The query follows the subscription on the same socket.
            // Its reply is also the barrier for a checked subscription.
            let monitors = active_monitors(conn, root)?;
            if let Some(request) = watching {
                request.check()?;
            }
            return resolve_monitors(conn, monitors);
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
    oversized: bool,
}
impl SharedFrame {
    fn attach(conn: &RustConnection, len: usize) -> Result<Self> {
        Self::map(conn, conn.generate_id()?, len)
    }

    fn map(conn: &RustConnection, id: u32, len: usize) -> Result<Self> {
        use rustix::{fs::*, mm::*};
        let fd = memfd_create(
            c"cyberhand-frame",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        ftruncate(&fd, len as u64)?;
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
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
        let frame = Self {
            id,
            data,
            len,
            oversized: false,
        };
        conn.shm_attach_fd(id, fd, false)?.check()?;
        Ok(frame)
    }

    // A single detail crop can separate two full-screen observations.
    // Grow immediately, but trim more than 4 MiB of spare capacity only
    // after two consecutive small reads, even if their sizes are equal.
    fn needs_remap(&mut self, bytes: usize) -> bool {
        let previous = self.oversized;
        self.oversized = self.len > bytes + (4 << 20);
        self.len < bytes || previous && self.oversized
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
        // Discover both extensions together. Negotiate fd transfer with
        // the monitor queries, but create no mapping until the selected
        // output and rectangle have been checked.
        conn.prefetch_extension_information(randr::X11_EXTENSION_NAME)?;
        conn.prefetch_extension_information(shm::X11_EXTENSION_NAME)?;
        let shm = conn.shm_query_version().ok();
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
        let bytes = Self::frame_bytes(region.size)?;
        // Missing or older MIT-SHM and rejected fd transfers all use
        // GetImage on this connection, including remote X servers.
        let shared = shm
            .and_then(|request| request.reply().ok())
            .filter(|v| (v.major_version, v.minor_version) >= (1, 2))
            .and_then(|_| SharedFrame::attach(&conn, bytes).ok());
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

    // A checked X11 rectangle has positive 16-bit dimensions. Its byte
    // count must fit both the reply size and a Rust slice.
    fn frame_bytes([w, h]: Point) -> Result<usize> {
        let bytes = w as u64 * h as u64 * 4;
        ensure!(
            bytes <= u32::MAX as u64 && bytes <= isize::MAX as u64,
            "desktop frame too large"
        );
        Ok(bytes as usize)
    }

    // GetImage packs rows according to the requested width. A smaller
    // rectangle can use the prefix of the same mapping.
    pub(super) fn resize(&mut self, region: Region) -> Result<()> {
        self.selected.display.check_region(region)?;
        Self::frame_bytes(region.size)?;
        self.region = region;
        Ok(())
    }

    fn prepare_mapping(&mut self, bytes: usize) -> Result<()> {
        if let Some(frame) = &mut self.shared
            && frame.needs_remap(bytes)
        {
            // Requests on this connection execute in order. Reuse the
            // segment ID after detach so repeated growth never consumes
            // more server resources. A failed attach leaves GetImage.
            let id = frame.id;
            let detach = self.conn.shm_detach(id)?;
            self.shared = None;
            self.shared = SharedFrame::map(&self.conn, id, bytes).ok();
            detach.check()?;
        }
        Ok(())
    }

    /// The slice is valid until the next frame. Check the selected output
    /// on both sides of the read before handing its pixels to the encoder.
    pub fn frame(&mut self) -> Result<&[u8]> {
        self.frame_at(self.region.at)
    }

    pub(super) fn owned_frame(&mut self) -> Result<Vec<u8>> {
        if self.shared.is_some() {
            return Ok(self.frame()?.to_vec());
        }
        self.frame()?;
        // An owned frame must start at offset zero. Shift over the header
        // in place instead of allocating another desktop-sized buffer.
        let mut data = std::mem::take(&mut self.owned);
        data.drain(..IMAGE_HEADER);
        Ok(data)
    }

    // A pan only changes the source coordinates of GetImage. The server
    // writes the same number of bytes into the existing shared segment.
    pub(super) fn frame_at(&mut self, origin: Point) -> Result<&[u8]> {
        self.selected.display.check_region(Region {
            at: origin,
            size: self.region.size,
        })?;
        let [w, h] = self.region.size;
        let bytes = w as usize * h as usize * 4;
        self.prepare_mapping(bytes)?;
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
        if let Some(frame) = &self.shared {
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
                image.size as usize == bytes && bytes <= frame.len,
                "unexpected shared pixel format"
            );
            // SAFETY: the reply completes the server write. Expose only
            // its initialized prefix. The next request requires an
            // exclusive borrow of this same stream.
            Ok(unsafe { std::slice::from_raw_parts(frame.data.cast(), bytes) })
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
        // Extension opcodes are local to the new connection. Queue the
        // independent lookups before waiting for the first version reply.
        // XI2 is still negotiated only when a stop listener is armed.
        for extension in [
            randr::X11_EXTENSION_NAME,
            xtest::X11_EXTENSION_NAME,
            xkb::X11_EXTENSION_NAME,
            xinput::X11_EXTENSION_NAME,
        ] {
            conn.prefetch_extension_information(extension)?;
        }
        Self::connect(conn, root, Some(size), StopSource::default())
    }

    fn connect(
        conn: RustConnection,
        root: Window,
        size: Option<Point>,
        interrupt: StopSource,
    ) -> Result<Self> {
        // XKB reports group switches that have no corresponding core map
        // change. Older servers can continue using their one core layout.
        let xkb = conn
            .extension_information(xkb::X11_EXTENSION_NAME)?
            .is_some()
            && xkb::use_extension(&conn, 1, 0)?.reply()?.supported;
        let events = if xkb {
            Some(xkb::select_events(
                &conn,
                xkb::ID::USE_CORE_KBD.into(),
                Default::default(),
                xkb::EventType::MAP_NOTIFY | xkb::EventType::NEW_KEYBOARD_NOTIFY,
                xkb::MapPart::KEY_SYMS,
                xkb::MapPart::KEY_SYMS,
                &xkb::SelectEventsAux::default().state_notify(xkb::SelectEventsAuxStateNotify {
                    affect_state: xkb::StatePart::GROUP_STATE,
                    state_details: xkb::StatePart::GROUP_STATE,
                }),
            )?)
        } else {
            None
        };
        // The checked keyboard subscription and XTEST version can share
        // the RandR round trip. The passive listener subscribes even on
        // servers without a physical input or capture backend.
        let monitors = if let Some(size) = size {
            let xtest = conn.xtest_get_version(2, 2)?;
            let monitors = open_monitors(&conn, root, size, false)?;
            xtest.reply().context("XTEST is required")?;
            monitors
        } else {
            Vec::new()
        };
        events.map(VoidCookie::check).transpose()?;
        Ok(Self {
            root,
            conn,
            monitors,
            xkb,
            xi_ready: Cell::new(false),
            mapping: RefCell::default(),
            map_changed: Cell::new(false),
            press_marker: Cell::new(x11rb::NONE),
            stop: RefCell::default(),
            interrupt,
            releases: ReleaseErrors::default(),
        })
    }

    // XInput and XKB share the XTEST socket. The server stamps an event
    // with the last request processed for this connection. Match exactly
    // one transition per checked request in server order, leaving
    // user presses of the same key on either side of it observable.
    fn drain(&self, own: &[(u64, u8, bool)]) -> Result<()> {
        self.drain_keys(own, None, 0)
    }

    fn observe(&self, key: u8, down: bool, time: Timestamp) {
        if let Some(binding) = self.stop.borrow_mut().as_mut()
            && binding.sequence.event(key, down, time)
        {
            self.interrupt.token().trigger();
        }
    }

    // Coalesce notifications, including temporary Unicode rows. Resolve
    // before the next external press without changing the map against which
    // a pending text operation validates its original destination.
    fn binding_changed(&self) {
        if let Some(binding) = self.stop.borrow_mut().as_mut() {
            binding.changed = true;
        }
    }

    fn refresh_binding(&self) -> Result<()> {
        if let Some(binding) = self.stop.borrow_mut().as_mut()
            && binding.changed
        {
            let (layout, _) = self.read_layout()?;
            binding
                .sequence
                .rebind(&binding.policy, |name| layout.resolve(name))?;
            binding.changed = false;
        }
        Ok(())
    }

    // Synchronous X11 replies can pull events off the socket without
    // waking the async listener. Check the buffered events at the point
    // of injection, even within a single poll of a multi-key gesture.
    fn before_input(&self) -> Result<()> {
        self.drain(&[])?;
        self.interrupt.check()
    }

    fn drain_keys(
        &self,
        mut own: &[(u64, u8, bool)],
        mut peers: Option<&mut PeerKeys>,
        since: u64,
    ) -> Result<()> {
        while let Some((event, serial)) = self.conn.poll_for_event_with_sequence()? {
            let (event, down) = match event {
                Event::XinputRawKeyPress(e) => (e, true),
                Event::XinputRawKeyRelease(e) => (e, false),
                Event::XfixesSelectionNotify(e) => {
                    if let Some(peer) = &mut peers {
                        peer.boundary(self, e);
                    }
                    continue;
                }
                Event::XkbMapNotify(_) | Event::XkbNewKeyboardNotify(_) => {
                    self.map_changed.set(true);
                    self.binding_changed();
                    continue;
                }
                Event::XkbStateNotify(_) => {
                    self.binding_changed();
                    continue;
                }
                Event::MappingNotify(e) if e.request != Mapping::POINTER => {
                    self.map_changed.set(true);
                    self.binding_changed();
                    continue;
                }
                _ => continue,
            };
            let Ok(key) = u8::try_from(event.detail) else {
                continue;
            };
            if let Some(index) = own.iter().position(|&event| event == (serial, key, down)) {
                own = &own[index + 1..];
                continue;
            }
            if serial < since || event.flags.contains(xinput::KeyEventFlags::KEY_REPEAT) {
                continue;
            }
            if down {
                self.refresh_binding()?;
            }
            if let Some(peer) = &mut peers {
                if down
                    && let Some(start) = peer.opened.take()
                    && event.time.wrapping_sub(start) <= MARKER_LIMIT_MS
                    && peer.virtual_keyboard(&self.conn, event.sourceid)?
                {
                    peer.pending = Some((key, event.time));
                    continue;
                }
                // A second transition makes the pair ambiguous. Preserve
                // both events in order. Releases also retire keys that
                // were already held in the initial QueryKeymap snapshot.
                peer.flush(self);
            }
            self.observe(key, down, event.time);
        }
        Ok(())
    }

    fn select_keys(&self, mask: xinput::XIEventMask) -> Result<VoidCookie<'_, RustConnection>> {
        Ok(self.conn.xinput_xi_select_events(
            self.root,
            &[xinput::EventMask {
                deviceid: xinput::Device::ALL_MASTER.into(),
                mask: vec![mask],
            }],
        )?)
    }

    pub(super) async fn monitor(&self, stop: &Stop) -> Result<()> {
        self.watch(stop, None).await
    }

    async fn watch(&self, stop: &Stop, peers: Option<PeerKeys>) -> Result<()> {
        use tokio::io::{Interest, unix::AsyncFd};
        use xinput::XIEventMask as Mask;
        // XI2 negotiates a protocol version for the connection. The
        // subscription, held keys and layout still belong to this run.
        if !self.xi_ready.get() {
            let version = self
                .conn
                .xinput_xi_query_version(2, 1)?
                .reply()
                .context("stop keys require XInput 2.1")?;
            ensure!(
                (version.major_version, version.minor_version) >= (2, 1),
                "stop keys require XInput 2.1"
            );
            self.xi_ready.set(true);
        }
        self.drain(&[])?;
        self.map_changed.set(false);
        // SAFETY: RustConnection keeps this stream open and never replaces
        // its descriptor. The registration borrows it for this task only.
        let fd = unsafe {
            AsyncFd::register_with_interest(self.conn.stream().as_fd(), Interest::READABLE)
        }
        .map_err(std::io::Error::from)?;
        let selected = self.select_keys(Mask::RAW_KEY_PRESS | Mask::RAW_KEY_RELEASE)?;
        struct Armed<'a> {
            native: &'a Native,
            peers: Option<PeerKeys>,
            since: u64,
        }
        impl Drop for Armed<'_> {
            fn drop(&mut self) {
                // The checked unsubscribe is a server-side barrier. Drain
                // the events it buffered before discarding the matcher.
                if let Ok(request) = self.native.select_keys(Mask::default()) {
                    let _ = request.check();
                }
                let _ = self.native.drain_keys(&[], self.peers.as_mut(), self.since);
                if let Some(peer) = &mut self.peers {
                    peer.flush(self.native);
                }
                self.native.stop.take();
            }
        }
        let mut armed = Armed {
            native: self,
            peers,
            since: 0,
        };
        // Subscribe before the snapshot so that no release can fall
        // between the two. Earlier transitions are already in the bitmap.
        let held = self.conn.query_keymap()?;
        armed.since = held.sequence_number();
        // Flush the subscription and snapshot with the map and group.
        // Leave queued transitions untouched until the matcher can see
        // them, including any that arrived while reading the layout.
        let (layout, symbols) = self.read_layout()?;
        *self.mapping.borrow_mut() = symbols;
        let mut held = State {
            keys: held.reply()?.keys,
            ..Default::default()
        };
        selected.check()?;
        if armed.peers.is_some() && held.keys != [0; 32] {
            exclude_hold(&self.conn, &mut held)?;
        }
        let sequence = Sequence::new(stop, |name| layout.resolve(name), held)?;
        self.stop.replace(Some(Binding {
            sequence,
            policy: stop.clone(),
            changed: false,
        }));
        self.drain_keys(&[], armed.peers.as_mut(), armed.since)?;
        self.validate_mapping(&[])?;
        // Synchronous X11 replies may have already buffered keyboard events
        // in x11rb. Drain on *every* poll, even without a fresh socket edge.
        let mut expiry = None;
        std::future::poll_fn(|cx| {
            loop {
                self.drain_keys(&[], armed.peers.as_mut(), armed.since)?;
                // A split socket read can end between the raw press and
                // its closing marker. Only that case needs a deadline.
                if let Some(peer) = &mut armed.peers {
                    if peer.pending.is_some() {
                        let timer = expiry.get_or_insert_with(|| {
                            Box::pin(sleep(Duration::from_millis(MARKER_LIMIT_MS.into())))
                        });
                        if timer.as_mut().poll(cx).is_ready() {
                            peer.flush(self);
                            expiry = None;
                        }
                    } else {
                        expiry = None;
                    }
                }
                self.interrupt.check()?;
                std::task::ready!(fd.poll_read_ready(cx))?.clear_ready();
            }
        })
        .await
    }

    pub fn refresh(&mut self) -> Result<Point> {
        // As with a read-only observation, a warm activation needs both
        // snapshots but neither request depends on the other's response.
        let pointer = self.conn.query_pointer(self.root)?;
        refresh_monitors(&self.conn, self.root, &mut self.monitors)?;
        let p = pointer.reply()?;
        // The next gesture resolves its keys from the live layout. Previous
        // notifications need not invalidate an otherwise reusable socket.
        while self.conn.poll_for_event()?.is_some() {}
        Ok([p.root_x.into(), p.root_y.into()])
    }
    pub(super) fn pointer_window(&self) -> Result<Window> {
        let child = self.conn.query_pointer(self.root)?.reply()?.child;
        Ok(if child == x11rb::NONE {
            self.root
        } else {
            child
        })
    }
    pub(super) fn stroke_state(&self, display: &Display, source: Option<Window>) -> Result<State> {
        // Queue the output and optional window checks before the pointer
        // and key queries. One round trip covers all four snapshots. A
        // motion request must wait for every reply to be validated.
        self.with_verified_display(display, || {
            let window = source
                .map(|id| self.conn.get_window_attributes(id))
                .transpose()?;
            let state = self.state()?;
            if let Some(window) = window {
                let attrs = window.reply().context("drag source window closed")?;
                ensure!(
                    attrs.map_state == MapState::VIEWABLE,
                    "drag source window hidden"
                );
            }
            Ok(state)
        })
    }

    // XTEST can activate a virtual keyboard on the first keystroke. XKB
    // sends NewKeyboardNotify even when every symbol is unchanged. Compare
    // the server's actual map and allow only our temporary rows to differ.
    fn check_mapping(&self, own: &[(u8, u32)]) -> Result<()> {
        self.drain(&[])?;
        self.validate_mapping(own)
    }
    fn keymap(&self) -> Result<Cookie<'_, RustConnection, GetKeyboardMappingReply>> {
        let setup = self.conn.setup();
        Ok(self
            .conn
            .get_keyboard_mapping(setup.min_keycode, setup.max_keycode - setup.min_keycode + 1)?)
    }
    fn validate_mapping(&self, own: &[(u8, u32)]) -> Result<()> {
        if !self.map_changed.replace(false) && own.is_empty() {
            return Ok(());
        }
        let map = self.keymap()?.reply()?;
        let mut expected = self.mapping.borrow_mut();
        ensure!(
            expected.len() == map.keysyms.len(),
            "keyboard layout changed"
        );
        for &(code, sym) in own {
            let width = usize::from(map.keysyms_per_keycode);
            let start = usize::from(code - self.conn.setup().min_keycode) * width;
            let row = &map.keysyms[start..start + width];
            ensure!(
                row.first() == Some(&sym) && row.iter().all(|s| *s == 0 || *s == sym),
                "keyboard layout changed"
            );
            expected[start..start + width].copy_from_slice(row);
        }
        ensure!(*expected == map.keysyms, "keyboard layout changed");
        Ok(())
    }
    fn group(&self) -> Result<u8> {
        if self.xkb {
            Ok(xkb::get_state(&self.conn, xkb::ID::USE_CORE_KBD.into())?
                .reply()?
                .group
                .into())
        } else {
            Ok(0)
        }
    }
    pub(super) fn keyboard_target(&self) -> Result<KeyboardTarget> {
        let focus = self.conn.get_input_focus()?;
        let group = self.group()?;
        let focus = focus.reply()?.focus;
        self.check_mapping(&[])?;
        ensure!(focus != x11rb::NONE, "no keyboard target");
        // PointerRoot routes keyboard input to whichever window is under
        // the pointer, so the pseudo-window alone cannot identify it.
        let window = if focus == u32::from(InputFocus::POINTER_ROOT) {
            self.pointer_window()?
        } else {
            focus
        };
        Ok((window, group))
    }
    fn layout(&self) -> Result<Layout> {
        self.drain(&[])?;
        self.map_changed.set(false);
        let (layout, symbols) = self.read_layout()?;
        *self.mapping.borrow_mut() = symbols;
        self.check_mapping(&[])?;
        Ok(layout)
    }

    fn read_layout(&self) -> Result<(Layout, Vec<u32>)> {
        let setup = self.conn.setup();
        let map = self.keymap()?;
        let group = self.group()?;
        let map = map.reply()?;
        let columns = map.keysyms_per_keycode;
        ensure!(columns > 0, "empty keyboard layout");
        let mut layout = Layout {
            group,
            keys: Box::new([[0; 256]; 2]),
            spare: Vec::new(),
            columns,
        };
        for (i, row) in map.keysyms.chunks_exact(columns as usize).enumerate() {
            let code = setup.min_keycode + i as u8;
            if row.iter().all(|v| *v == 0) {
                layout.spare.push(code);
            }
            if group == 0 {
                layout.insert(code, row);
            }
        }
        if group != 0 {
            for (code, levels) in x11_key_symbols(&self.conn, group)? {
                layout.insert(code, &levels);
            }
        }
        Ok((layout, map.keysyms))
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
        self.state_with(|| Ok(())).map(|(state, ())| state)
    }
    fn state_with<T>(&self, query: impl FnOnce() -> Result<T>) -> Result<(State, T)> {
        // Queue both device queries before requesting focus and the XKB
        // group. The first reply flushes all four requests in one round
        // trip. PointerRoot still resolves the window under the pointer
        // after the focus reply, including any intervening motion.
        let p = self.conn.query_pointer(self.root)?;
        let keys = self.conn.query_keymap()?;
        let target = query()?;
        let p = p.reply()?;
        let state = State {
            at: [p.root_x.into(), p.root_y.into()],
            // The core mask holds buttons 1..5 in bits 8..12. XKB places
            // the active keyboard group immediately above them.
            buttons: ((u16::from(p.mask) >> 8) & 0x1f) as u8,
            keys: keys.reply()?.keys,
        };
        Ok((state, target))
    }
    pub fn verify(&self, display: &Display) -> Result<()> {
        self.with_verified_display(display, || Ok(()))
    }
    fn with_verified_display<T>(
        &self,
        display: &Display,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.display == *display)
            .context("display changed. Run list-displays again")?;
        // SetMonitor can change an origin without a root resize or a RandR
        // event. One live query checks the binding even on such X servers.
        let layout = monitor.query(&self.conn, self.root)?;
        let result = read();
        ensure!(
            layout.matches(monitor)?,
            "display changed. Run list-displays again"
        );
        result
    }
    pub fn contains(&self, at: Point) -> bool {
        self.monitors.iter().any(|m| m.display.contains(at))
    }
    fn pointer_request(
        &self,
        kind: u8,
        detail: u8,
        [x, y]: Point,
    ) -> Result<VoidCookie<'_, RustConnection>> {
        if kind != BUTTON_RELEASE_EVENT {
            self.before_input()?;
        }
        Ok(self.conn.xtest_fake_input(
            kind,
            detail,
            0,
            self.root,
            x.try_into()?,
            y.try_into()?,
            0,
        )?)
    }
    pub fn move_to(&self, at: Point) -> Result<()> {
        Ok(self.pointer_request(MOTION_NOTIFY_EVENT, 0, at)?.check()?)
    }
    pub fn button(&self, b: Button, down: bool) -> Result<()> {
        let kind = if down {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        Ok(self.pointer_request(kind, b as u8 + 1, [0, 0])?.check()?)
    }
    pub fn wheel(&self, horizontal: bool, delta: i32) -> Result<()> {
        let n = if horizontal { 6 } else { 4 } + u8::from(delta > 0);
        // A wheel tick is a momentary X11 button with no hold time.
        // Queue just that pair before the first acknowledgement. A
        // failed press must not hide a failed release, and the next
        // tick must still observe fresh input state and cancellation.
        let down = self.pointer_request(BUTTON_PRESS_EVENT, n, [0, 0])?;
        let up = self.pointer_request(BUTTON_RELEASE_EVENT, n, [0, 0]);
        let pressed = down.check();
        let released = up
            .and_then(|request| Ok(request.check()?))
            .inspect_err(|e| ReleaseErrors::note(&self.releases.button, e));
        pressed?;
        released
    }
    pub(super) fn publish_hold(&self, keys: &[u8]) -> Result<ActiveHold<'_>> {
        use x11rb::wrapper::ConnectionExt as _;
        let conn = &self.conn;
        let atom = conn.intern_atom(false, HELD_KEYS)?;
        let window = conn.generate_id()?;
        let created = conn.create_window(
            0,
            window,
            self.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::default(),
        )?;
        let hold = ActiveHold { conn, window };
        let mut owned = State::default();
        for &key in keys {
            owned.set_key(key, true);
        }
        let atom = atom.reply()?.atom;
        let bitmap = conn.change_property8(
            PropMode::REPLACE,
            window,
            atom,
            AtomEnum::INTEGER,
            &owned.keys,
        )?;
        let selected = conn.set_selection_owner(window, atom, x11rb::CURRENT_TIME)?;
        selected.check()?;
        bitmap.check()?;
        created.check()?;
        Ok(hold)
    }

    pub(super) fn key(&self, n: u8, down: bool) -> Result<()> {
        if down {
            self.key_transition(n, true)
        } else {
            self.key_transition(n, false)
                .inspect_err(|e| ReleaseErrors::note(&self.releases.key, e))
        }
    }

    // Resolve the marker before entering the first text transaction.
    // Pointer-only work and releases never need the atom.
    fn press_atom(&self) -> Result<Atom> {
        if self.press_marker.get() == x11rb::NONE {
            self.press_marker
                .set(self.conn.intern_atom(false, PRESS_MARKER)?.reply()?.atom);
        }
        Ok(self.press_marker.get())
    }

    fn key_request(&self, n: u8, down: bool) -> Result<VoidCookie<'_, RustConnection>> {
        let kind = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        // Releases do not advance a shortcut. Publish only presses.
        if down {
            let atom = self.press_atom()?;
            self.before_input()?;
            self.conn
                .set_selection_owner(self.root, atom, x11rb::CURRENT_TIME)?;
        }
        let request = self.conn.xtest_fake_input(kind, n, 0, self.root, 0, 0, 0)?;
        if down {
            self.conn.set_selection_owner(
                x11rb::NONE,
                self.press_marker.get(),
                x11rb::CURRENT_TIME,
            )?;
        }
        Ok(request)
    }

    fn key_transition(&self, n: u8, down: bool) -> Result<()> {
        let request = self.key_request(n, down)?;
        let serial = request.sequence_number();
        request.check()?;
        // A successful down belongs to the caller only once this returns
        // Ok. Roll it back locally if processing the reply itself fails.
        let result = self.drain(&[(serial, n, down)]);
        if down && result.is_err() {
            let _ = self.key(n, false);
        }
        result
    }
    pub(super) fn resolve_keys<'a>(&self, names: impl Iterator<Item = &'a str>) -> Result<Vec<u8>> {
        let layout = self.layout()?;
        super::resolve_keys(names, |name| layout.resolve(name))
    }
    fn stroke(&self, layout: &Layout, code: u8, shift: bool, grab: TextGrab<'_>) -> Result<()> {
        let modifier = shift.then(|| layout.resolve("shift")).transpose()?;
        if let Some(k) = modifier {
            self.key(k, true)?;
        }
        // A modifier must be confirmed before a dependent press. The
        // printable key has no hold duration. Queue its release and any
        // owned Shift release together, then let other clients run before
        // waiting for acknowledgements. Check every queued transition even
        // if an earlier one failed, preserving release errors separately.
        let press = self.key_request(code, true);
        let release = press
            .is_ok()
            .then(|| (code, false, self.key_request(code, false)));
        let shift_up = modifier.map(|k| (k, false, self.key_request(k, false)));
        drop(grab);
        let requests = [Some((code, true, press)), release, shift_up];
        let mut own = [(0, 0, false); 3];
        let mut count = 0;
        let mut result = Ok(());
        for (key, down, request) in requests.into_iter().flatten() {
            match request.and_then(|request| {
                let serial = request.sequence_number();
                request.check()?;
                Ok(serial)
            }) {
                Ok(serial) => {
                    own[count] = (serial, key, down);
                    count += 1;
                }
                Err(error) => {
                    if !down {
                        ReleaseErrors::note(&self.releases.key, &error);
                    }
                    result = result.and(Err(error));
                }
            }
        }
        result.and(self.drain(&own[..count]))
    }
    pub(super) async fn type_text(
        &self,
        text: &str,
        expected: State,
        wait: impl AsyncFn(State, KeyboardTarget) -> Result<()>,
    ) -> Result<()> {
        let layout = self.layout()?;
        let target = self.keyboard_target()?;
        ensure!(target.1 == layout.group, "keyboard layout changed");
        self.press_atom()?;
        let step = async |remap: bool| -> Result<TextGrab<'_>> {
            loop {
                // A spare keycode can be claimed after layout discovery.
                // Read it with the other live state, under the same grab
                // that will cover its write. Release before any retry.
                let busy = {
                    let (grab, request) = TextGrab::begin(&self.conn)?;
                    let map = remap.then(|| self.keymap()).transpose()?;
                    let (state, current) = self.state_with(|| self.keyboard_target())?;
                    request.check()?;
                    ensure!(
                        current == target,
                        "keyboard focus or layout changed during text"
                    );
                    if let Some(map) = map {
                        // The original layout identified all spare rows as
                        // empty. Require the entire snapshot to still match.
                        let map = map.reply()?;
                        ensure!(
                            map.keysyms_per_keycode == layout.columns
                                && map.keysyms == *self.mapping.borrow(),
                            "keyboard layout changed"
                        );
                    }
                    if state.matches(&expected) {
                        return Ok(grab);
                    }
                    state
                };
                wait(busy, target).await?;
            }
        };
        let mut symbols = text_chars(text).map(keysym).peekable();
        while let Some(&sym) = symbols.peek() {
            if let Some((code, shift)) = layout.key(sym) {
                self.stroke(&layout, code, shift, step(false).await?)?;
                symbols.next();
                tokio::task::yield_now().await;
                continue;
            }

            // Resolve strokes before taking the server grab. A single
            // mapping update covers this mixed run, but the target and
            // physical input state must still be checked per character.
            let batch = layout.text_batch(symbols.clone())?;
            let mut temporary = TemporaryKeys {
                native: self,
                rows: Vec::with_capacity(batch.rows.len()),
            };
            let grab = step(true).await?;
            self.before_input()?;
            temporary.change(&batch.rows, layout.columns, grab)?;
            // Other clients need time to observe the new map before the
            // first press and to consume the final press before restore.
            sleep(Duration::from_millis(10)).await;
            for (code, shift) in batch.strokes {
                self.stroke(&layout, code, shift, step(false).await?)?;
                symbols.next();
                tokio::task::yield_now().await;
            }
            sleep(Duration::from_millis(15)).await;
            temporary.restore()?;
        }
        Ok(())
    }
}

fn keysym(ch: char) -> u32 {
    match ch {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        _ if ch as u32 > 255 => 0x01000000 | ch as u32,
        _ => ch as u32,
    }
}

/// Return the unshifted and shifted keysyms for each X11 keycode in one
/// XKB group. The connection must have negotiated XKB. Zero means that
/// level is unassigned. Refresh after a group or keyboard map change.
///
/// Core GetKeyboardMapping flattens alternate groups together with extra
/// levels. XKB keeps each key's actual width and out-of-range group policy.
pub fn x11_key_symbols(
    conn: &RustConnection,
    group: u8,
) -> Result<impl Iterator<Item = (u8, [u32; 2])> + use<>> {
    let map = xkb::get_map(
        conn,
        xkb::ID::USE_CORE_KBD.into(),
        xkb::MapPart::KEY_SYMS,
        Default::default(),
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        Default::default(),
        0,
        0,
        0,
        0,
        0,
        0,
    )?
    .reply()?;
    let first = map.first_key_sym;
    let rows = map.map.syms_rtrn.context("missing XKB symbols")?;
    ensure!(
        rows.len() + usize::from(first) <= 256,
        "invalid XKB keycode range"
    );
    Ok(rows.into_iter().enumerate().map(move |(index, row)| {
        let levels = group_symbols(&row, group);
        (
            first + index as u8,
            std::array::from_fn(|i| levels.get(i).copied().unwrap_or_default()),
        )
    }))
}

// A key with fewer groups than the desktop can wrap, clamp, or redirect an
// out-of-range group. A modifier is often defined only in its first group.
fn group_symbols(row: &xkb::KeySymMap, group: u8) -> &[u32] {
    let count = row.group_info & 0x0f;
    if count == 0 {
        return &[];
    }
    let group = if group < count {
        group
    } else {
        match row.group_info & 0xc0 {
            0x40 => count - 1,
            0x80 => {
                let redirect = (row.group_info >> 4) & 3;
                if redirect < count { redirect } else { 0 }
            }
            _ => group % count,
        }
    };
    let width = row.width as usize;
    let start = group as usize * width;
    row.syms.get(start..start + width).unwrap_or_default()
}

impl Layout {
    fn insert(&mut self, code: u8, row: &[u32]) {
        for (level, &sym) in row.iter().take(2).enumerate() {
            self.keys[level][usize::from(code)] = sym;
        }
    }

    fn key(&self, sym: u32) -> Option<(u8, bool)> {
        // Zero means NoSymbol, including unassigned codes. Preserve
        // duplicate resolution in ascending map order: the last plain
        // binding wins, or the first shifted one if there is no plain key.
        if sym == 0 {
            return None;
        }
        let [plain, shifted] = &*self.keys;
        plain
            .iter()
            .rposition(|&v| v == sym)
            .map(|i| (i as u8, false))
            .or_else(|| {
                shifted
                    .iter()
                    .position(|&v| v == sym)
                    .map(|i| (i as u8, true))
            })
    }

    fn text_batch(&self, symbols: impl Iterator<Item = u32>) -> Result<TextBatch> {
        // Reserve only empty rows needed in the first 64 characters.
        // Continue using them across ordinary keys, e.g. digits between
        // repeated words. Don't hold global mappings for an ordinary
        // suffix or a long gap, even when the same word occurs later.
        const WINDOW: usize = 64;
        let mut free = self.spare.iter().rev().take(16);
        let mut rows = Vec::new();
        let mut strokes = Vec::new();
        let mut end = 0;
        for (i, sym) in symbols.take(256).enumerate() {
            if i - end >= WINDOW {
                break;
            }
            let code = if let Some(&(code, _)) = rows.iter().find(|&&(_, s)| s == sym) {
                code
            } else if let Some(key) = self.key(sym) {
                strokes.push(key);
                continue;
            } else {
                if i >= WINDOW {
                    break;
                }
                let Some(&code) = free.next() else { break };
                rows.push((code, sym));
                code
            };
            strokes.push((code, false));
            end = strokes.len();
        }
        ensure!(!rows.is_empty(), "no empty X11 keycode for text");
        strokes.truncate(end);
        Ok(TextBatch { rows, strokes })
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
        self.key(sym)
            .filter(|(_, shift)| !*shift)
            .map(|(key, _)| key)
            .context("unknown X11 key or missing shift modifier")
    }
}

// X11 keyboard mappings are global. A dropped future must restore its rows
// before another gesture can acquire the desktop. Only clear a row that is
// still ours, preserving any replacement installed by a layout switch.
struct TemporaryKeys<'a> {
    native: &'a Native,
    rows: Vec<(u8, u32)>,
}
impl TemporaryKeys<'_> {
    fn change(&mut self, rows: &[(u8, u32)], columns: u8, grab: TextGrab<'_>) -> Result<()> {
        // Request only the individual rows we own, never the intervening
        // symbols. A single barrier covers the whole batch. Record every
        // successful install even if a different request failed, so the
        // guard can still release exactly those rows on an early return.
        let mut row = vec![0; columns as usize];
        let mut changes = Vec::with_capacity(rows.len());
        for &(code, sym) in rows {
            // An absent second level lets XKB synthesize an uppercase
            // partner (é -> É). Set both levels to the same symbol.
            row[..usize::from(columns.min(2))].fill(sym);
            changes.push(
                self.native
                    .conn
                    .change_keyboard_mapping(1, code, columns, &row),
            );
        }
        drop(grab);
        let mut result = Ok(());
        for (&(code, sym), change) in rows.iter().zip(changes) {
            let applied = change
                .map_err(anyhow::Error::from)
                .and_then(|c| Ok(c.check()?));
            if applied.is_ok() && sym != 0 {
                self.rows.push((code, sym));
            }
            result = result.and(applied);
        }
        result?;
        self.native.check_mapping(rows)
    }
    fn clear(&mut self, mut rows: Vec<(u8, u32)>) -> Result<()> {
        // A layout switch may have reclaimed some borrowed rows. Protect
        // the comparison and clears together, skipping only those that
        // another client replaced. Report the conflict after cleanup.
        let (grab, request) = TextGrab::begin(&self.native.conn)?;
        let map = self.native.keymap()?.reply()?;
        request.check()?;
        let width = usize::from(map.keysyms_per_keycode);
        let count = rows.len();
        rows.retain_mut(|(code, sym)| {
            let start = usize::from(*code - self.native.conn.setup().min_keycode) * width;
            let Some(row) = map.keysyms.get(start..start + width) else {
                return false;
            };
            let owned = row.first() == Some(sym) && row.iter().all(|s| *s == *sym || *s == 0);
            *sym = 0;
            owned
        });
        self.change(&rows, map.keysyms_per_keycode, grab)?;
        ensure!(rows.len() == count, "keyboard layout changed");
        Ok(())
    }
    fn restore(&mut self) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let rows = std::mem::take(&mut self.rows);
        self.clear(rows)
            .inspect_err(|e| ReleaseErrors::note(&self.native.releases.layout, e))
    }
}
impl Drop for TemporaryKeys<'_> {
    fn drop(&mut self) {
        let _ = self.restore();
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
    fn layout_preserves_key_preferences_and_skips_empty_levels() -> Result<()> {
        let mut layout = Layout {
            group: 0,
            keys: Box::new([[0; 256]; 2]),
            spare: Vec::new(),
            columns: 3,
        };
        // Distinct keys may share either level. A key name must never
        // silently acquire Shift, even when text could use that binding.
        layout.insert(8, &[97, 65, 0xff1b]);
        layout.insert(9, &[0, 65]);
        assert_eq!(layout.key(65), Some((8, true)));
        assert!(layout.resolve("A").is_err());
        assert!(layout.resolve("esc").is_err());
        layout.insert(20, &[65]);
        layout.insert(255, &[65, 97]);
        assert_eq!(layout.resolve("A")?, 255);
        assert_eq!(layout.resolve("a")?, 8);
        assert_eq!(layout.key(0), None);
        assert_eq!(layout.key(0x01004e2d), None);
        Ok(())
    }

    #[test]
    fn mixed_strokes_reuse_only_nearby_spare_keys() -> Result<()> {
        let mut layout = Layout {
            group: 0,
            keys: Box::new([[0; 256]; 2]),
            spare: (200..=220).collect(),
            columns: 2,
        };
        layout.insert(8, &[97, 65]);
        let symbol = keysym('中');
        let run = "中aA".repeat(80);
        let batch = layout.text_batch(run.chars().map(keysym))?;
        assert_eq!(batch.rows, [(220, symbol)]);
        assert_eq!(batch.strokes.len(), 238);
        assert_eq!(
            batch.strokes[..4],
            [(220, false), (8, false), (8, true), (220, false)]
        );

        // Stop before the first new symbol beyond the lookahead, an
        // intervening all-native run, or the hard limit for borrowed rows.
        let batch = layout.text_batch(format!("{run}文").chars().map(keysym))?;
        assert_eq!(batch.rows, [(220, symbol)]);
        assert_eq!(batch.strokes.len(), 238);
        let gap = format!("中{}中", "a".repeat(64));
        assert_eq!(layout.text_batch(gap.chars().map(keysym))?.strokes.len(), 1);
        let batch = layout.text_batch(std::iter::repeat(symbol))?;
        assert_eq!(batch.strokes.len(), 256);
        let batch = layout.text_batch(symbol..)?;
        assert_eq!((batch.rows.len(), batch.strokes.len()), (16, 16));
        layout.spare.clear();
        assert!(layout.text_batch([symbol].into_iter()).is_err());
        Ok(())
    }

    #[test]
    fn active_group_wraps_clamps_or_redirects_per_key() {
        let mut row = xkb::KeySymMap {
            width: 2,
            group_info: 2,
            syms: vec![1, 2, 3, 4],
            ..Default::default()
        };
        assert_eq!(group_symbols(&row, 1), &[3, 4]);
        assert_eq!(group_symbols(&row, 2), &[1, 2]);
        row.group_info = 0x42;
        assert_eq!(group_symbols(&row, 2), &[3, 4]);
        row.group_info = 0x92;
        assert_eq!(group_symbols(&row, 2), &[3, 4]);
        row.group_info = 0xb2;
        assert_eq!(group_symbols(&row, 3), &[1, 2]);
        row.group_info = 0;
        assert!(group_symbols(&row, 0).is_empty());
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
        // A full 1600x900 frame exceeds the spare mapping budget. The
        // first detail view reuses it, two successive views give it up.
        let mut stream = ScreenCapture::open()?;
        let full = stream.region;
        let small = Region {
            at: full.at,
            size: [31, 17],
        };
        for area in [small, full, small] {
            stream.resize(area)?;
            stream.frame()?;
            if let Some(frame) = &stream.shared {
                assert_eq!(frame.len, 1600 * 900 * 4);
            }
        }
        assert_eq!(stream.frame()?.len(), 31 * 17 * 4);
        if let Some(frame) = &stream.shared {
            assert_eq!(frame.len, 31 * 17 * 4);
        }
        drop(stream);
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
        // Paint a known corner of the nonzero-origin primary on the
        // disposable root. Each returned Vec must survive a later read
        // through the same shared mapping or plain GetImage connection.
        let gc = conn.generate_id()?;
        conn.create_gc(gc, root, &CreateGCAux::new())?.check()?;
        let paint = |color| -> Result<()> {
            conn.change_gc(gc, &ChangeGCAux::new().foreground(color))?
                .check()?;
            let tile = Rectangle {
                x: 900,
                y: 40,
                width: 8,
                height: 8,
            };
            conn.poly_fill_rectangle(root, gc, &[tile])?.check()?;
            Ok(())
        };
        paint(0x123456)?;
        let first = desktop.pixels()?;
        paint(0xaabbcc)?;
        let second = desktop.pixels()?;
        assert_eq!(first.len(), 700 * 600 * 4);
        assert_eq!(&first[..3], &[0x56, 0x34, 0x12]);
        assert_eq!(&second[..3], &[0xcc, 0xbb, 0xaa]);
        // Rebind the same X11 reader to rectangles with different row
        // strides. The last pixel of each short row is still in the tile.
        // A smaller image may never expose the tail of the larger mapping.
        let target = desktop.capture_display();
        let mut tile = ScreenCapture::for_region(
            target,
            Region {
                at: target.origin,
                size: [1, 1],
            },
        )?;
        let segment = tile.shared.as_ref().map(|s| s.id);
        for size in [[7, 5], [5, 7], target.size(), [3, 5]] {
            tile.resize(Region {
                at: target.origin,
                size,
            })?;
            assert_eq!(tile.shared.as_ref().map(|s| s.id), segment);
            let pixels = tile.frame()?;
            assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
            for row in pixels.chunks_exact(size[0] as usize * 4).take(5) {
                let x = (size[0].min(7) as usize - 1) * 4;
                assert_eq!(&row[x..x + 3], &[0xcc, 0xbb, 0xaa]);
            }
        }
        drop(tile);
        conn.free_gc(gc)?.check()?;
        // Change the binding while the pixel reader is warm, then restore
        // it before exercising the independent JPEG worker. Two concurrent
        // readers would cause the second to retire its surface immediately.
        let mut moved = right.clone();
        moved.y += 8;
        conn.randr_delete_monitor(root, right.name)?.check()?;
        conn.randr_set_monitor(root, moved)?.check()?;
        assert!(desktop.pixels().is_err());
        conn.randr_delete_monitor(root, right.name)?.check()?;
        conn.randr_set_monitor(root, right.clone())?.check()?;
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
            // Changing crop dimensions must not rebind a stale selection.
            let crop = if change_origin {
                Region {
                    at: target.origin,
                    size: [17, 3],
                }
            } else {
                target.bounds()
            };
            assert!(desktop.capture_jpeg(&target, crop).await.is_err());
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
