use super::render::bgra;
use crate::desktop::{
    Point,
    x11::{Monitor, open_monitors, refresh_monitors},
};
use anyhow::{Result, ensure};
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use std::{os::fd::OwnedFd, rc::Rc, time::Instant};
use tiny_skia::Pixmap;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        Event,
        composite::{ConnectionExt as _, Redirect},
        render::{ConnectionExt as _, PictType},
        shape::{self, ConnectionExt as _, SK, SO},
        xfixes::ConnectionExt as _,
        xinput::{self, ConnectionExt as _},
        xproto::*,
    },
    rust_connection::RustConnection,
};

/// An event counter coalesces wakeups. No timer or socket traffic is
/// needed while the pointer and the command stream are both stationary.
pub(super) struct Wake(pub(super) OwnedFd);

impl Wake {
    pub fn new() -> Result<Self> {
        Ok(Self(eventfd(
            0,
            EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
        )?))
    }

    pub fn notify(&self) {
        while rustix::io::write(&self.0, &1u64.to_ne_bytes()) == Err(rustix::io::Errno::INTR) {}
    }
}

// Each retained pixmap belongs to one window's connection. The wrapper
// sends FreePixmap on eviction, while X keeps its own reference to the
// current background for Expose events on a non-composited desktop.
pub(super) struct Image {
    bitmap: PixmapWrapper<Rc<RustConnection>>,
    spans: Box<[Rectangle]>,
    size: [u16; 2],
}

impl Image {
    pub fn bytes(&self) -> usize {
        let [w, h] = self.size;
        w as usize * h as usize * 4 + std::mem::size_of_val(&*self.spans)
    }
}

pub struct Window {
    pub(super) click: super::annotations::Click,
    conn: Rc<RustConnection>,
    root: u32,
    id: u32,
    gc: u32,
    depth: u8,
    alpha: bool,
    compositor_changed: bool,
    size: Point,
    outputs: Vec<Monitor>,
    edge: Point,
    pub scale: f32,
    // The negotiated version belongs to this X connection, not to a task.
    // Semantic-only overlays never need to touch the XFixes extension.
    xfixes_ready: bool,
    replaced: bool,
    tracking: bool,
    screen_index: usize,
    needs_backing: Option<bool>,
    backed: u32,
}

// A 32-bit pixmap alone does not imply transparent windows. Verify the
// compositor selection and the exact direct color format used by XRender
// before uploading premultiplied BGRA. A plain X server keeps SHAPE.
fn alpha_visual(conn: &RustConnection, screen: usize) -> Result<Option<Visualid>> {
    use x11rb::protocol::xfixes::SelectionEventMask as Mask;
    let root = conn.setup().roots[screen].root;
    let selection = format!("_NET_WM_CM_S{screen}");
    let version = conn.xfixes_query_version(4, 0)?;
    let atom = conn.intern_atom(false, selection.as_bytes())?.reply()?.atom;
    ensure!(
        version.reply()?.major_version >= 4,
        "coordinate cursor requires XFixes 4"
    );
    let watch = conn.xfixes_select_selection_input(
        root,
        atom,
        Mask::SET_SELECTION_OWNER | Mask::SELECTION_WINDOW_DESTROY | Mask::SELECTION_CLIENT_CLOSE,
    )?;
    let owner = conn.get_selection_owner(atom)?.reply()?.owner;
    watch.check()?;
    if owner == x11rb::NONE {
        return Ok(None);
    }
    let Ok(query) = conn.render_query_pict_formats() else {
        return Ok(None);
    };
    let Ok(formats) = query.reply() else {
        return Ok(None);
    };
    let visual = formats
        .screens
        .get(screen)
        .into_iter()
        .flat_map(|s| &s.depths)
        .filter(|depth| depth.depth == 32)
        .flat_map(|depth| &depth.visuals)
        .find(|visual| {
            formats.formats.iter().any(|entry| {
                let d = entry.direct;
                entry.id == visual.format
                    && entry.type_ == PictType::DIRECT
                    && [d.red_shift, d.green_shift, d.blue_shift, d.alpha_shift] == [16, 8, 0, 24]
                    && [d.red_mask, d.green_mask, d.blue_mask, d.alpha_mask] == [255; 4]
            })
        });
    Ok(visual.map(|v| v.visual))
}

impl Window {
    pub fn new(custom: bool) -> Result<Self> {
        let (conn, i) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[i];
        let root = screen.root;
        let depth = screen.root_depth;
        ensure!(
            matches!(depth, 24 | 32) && conn.setup().image_byte_order == ImageOrder::LSB_FIRST,
            "expected little-endian X11 true color"
        );
        let size = [
            screen.width_in_pixels.into(),
            screen.height_in_pixels.into(),
        ];
        // SHAPE is needed for the empty input region. Discover its
        // opcode with RandR before creating the window.
        conn.prefetch_extension_information(shape::X11_EXTENSION_NAME)?;
        let outputs = open_monitors(&conn, root, size, true)?;
        let (id, gc) = (conn.generate_id()?, conn.generate_id()?);
        let visual = if custom {
            alpha_visual(&conn, i)?
        } else {
            None
        };
        let mut attributes = CreateWindowAux::new().override_redirect(1);
        let depth = if let Some(visual) = visual {
            // A child with a depth different from its parent cannot inherit
            // the parent's border pixmap or colormap. All resources belong
            // to this private connection and are released on disconnect.
            let map = conn.generate_id()?;
            conn.create_colormap(ColormapAlloc::NONE, map, root, visual)?
                .check()?;
            attributes = attributes.colormap(map).border_pixel(0).background_pixel(0);
            32
        } else {
            depth
        };
        let window = conn.create_window(
            depth,
            id,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual.unwrap_or(screen.root_visual),
            &attributes,
        )?;
        // A zero input region is independent of the visible bounding shape.
        // Neither a user's click nor the agent's can hit the cursor itself.
        let input =
            conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, id, 0, 0, &[])?;
        let graphics = conn.create_gc(gc, id, &CreateGCAux::new())?;
        // X11 executes these in order. Check all three before the first
        // map, but issue a single synchronization for the pending batch.
        window.check()?;
        input.check()?;
        graphics.check()?;
        Ok(Self {
            click: Default::default(),
            conn: Rc::new(conn),
            root,
            id,
            gc,
            depth,
            alpha: visual.is_some(),
            compositor_changed: false,
            size,
            outputs,
            edge: size,
            scale: 1.,
            xfixes_ready: custom,
            replaced: false,
            tracking: false,
            screen_index: i,
            needs_backing: visual.map(|_| false),
            backed: x11rb::NONE,
        })
    }
    pub(super) fn enable_button(&mut self, icon: &Pixmap) -> Result<()> {
        // Only the close symbol's visible disk accepts the left button.
        // The separate ink surface never acquires an X11 input region.
        let mut rows = Vec::new();
        for (y, row) in icon
            .pixels()
            .chunks_exact(icon.width() as usize)
            .enumerate()
        {
            let Some(left) = row.iter().position(|p| p.alpha() >= 128) else {
                continue;
            };
            let right = row.iter().rposition(|p| p.alpha() >= 128).unwrap();
            rows.push(Rectangle {
                x: left as i16,
                y: y as i16,
                width: (right + 1 - left) as u16,
                height: 1,
            });
        }
        self.conn
            .shape_rectangles(
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                self.id,
                0,
                0,
                &rows,
            )?
            .check()?;
        self.conn
            .change_window_attributes(
                self.id,
                &ChangeWindowAttributesAux::new().event_mask(
                    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::LEAVE_WINDOW,
                ),
            )?
            .check()?;
        self.track(true)
    }

    pub fn alpha(&self) -> bool {
        self.alpha
    }
    pub fn compositor_changed(&mut self) -> Result<bool> {
        self.events()?;
        Ok(self.compositor_changed)
    }
    pub fn point(&mut self, connected: bool, refresh: bool) -> Result<Point> {
        if self.tracking {
            self.events()?;
        }
        // SetMonitor can change the edges without a RandR event or a
        // root resize. On resume, request the pointer and the layout on
        // the same connection before waiting for either reply.
        let pending = self.conn.query_pointer(self.root)?;
        if refresh && self.replaced {
            Self::refresh(&self.conn, self.root, &mut self.outputs, &mut self.size)?;
        }
        let p = pending.reply()?;
        if connected && p.child != self.id && p.child != self.backed {
            self.back_window(p.child)?;
        }
        Ok([p.root_x.into(), p.root_y.into()])
    }

    // On a bare X server, unmapping a badge exposes background pixels
    // until the application processes Expose. A client waiting for its own
    // screenshot cannot repaint yet. Let X keep drawing the covered window
    // into its backing pixmap. Never redirect the whole desktop, or request
    // additional backing when a compositor already owns the screen.
    fn back_window(&mut self, child: u32) -> Result<()> {
        let c = &self.conn;
        if self.needs_backing.is_none() {
            let selection = format!("_NET_WM_CM_S{}", self.screen_index);
            let atom = c.intern_atom(true, selection.as_bytes())?.reply()?.atom;
            let managed =
                atom != x11rb::NONE && c.get_selection_owner(atom)?.reply()?.owner != x11rb::NONE;
            self.needs_backing = Some(
                !managed
                    && c.composite_query_version(0, 4)
                        .is_ok_and(|v| v.reply().is_ok()),
            );
        }
        if self.needs_backing != Some(true) {
            return Ok(());
        }
        // The target can disappear at any time. The server also releases
        // this client's automatic redirection when its connection closes.
        if self.backed != x11rb::NONE {
            c.composite_unredirect_window(self.backed, Redirect::AUTOMATIC)?
                .ignore_error();
            self.backed = x11rb::NONE;
        }
        if child != x11rb::NONE
            && c.composite_redirect_window(child, Redirect::AUTOMATIC)?
                .check()
                .is_ok()
        {
            self.backed = child;
        }
        Ok(())
    }
    pub fn current(&mut self) -> Result<bool> {
        // The X window survives a layout change. Refresh its monitor edges
        // before presenting the cached bitmap, even without a RandR event.
        Self::refresh(&self.conn, self.root, &mut self.outputs, &mut self.size)?;
        Ok(true)
    }
    fn refresh(
        conn: &RustConnection,
        root: u32,
        outputs: &mut Vec<Monitor>,
        size: &mut Point,
    ) -> Result<()> {
        if refresh_monitors(conn, root, outputs)? {
            let geometry = conn.get_geometry(root)?.reply()?;
            *size = [geometry.width.into(), geometry.height.into()];
        }
        Ok(())
    }
    pub fn edge(&self) -> Point {
        self.edge
    }
    // Drain before querying position. A synchronous X reply can also read
    // later motion into x11rb's queue, invisible to the socket's next poll.
    fn events(&mut self) -> Result<bool> {
        let mut changed = false;
        let mut received = false;
        for _ in 0..256 {
            let Some(event) = self.conn.poll_for_event()? else {
                break;
            };
            received = true;
            // Only a dedicated annotation button subscribes to clicks.
            // X11 can deliver a release outside after an implicit grab.
            match &event {
                Event::ButtonPress(e) if e.detail == 1 && e.event == self.id => self.click.press(),
                Event::ButtonRelease(e) if e.detail == 1 && e.event == self.id => {
                    self.click.release(e.same_screen)
                }
                Event::LeaveNotify(e) if e.event == self.id => self.click.reset(),
                _ => (),
            }
            self.compositor_changed |= matches!(event, Event::XfixesSelectionNotify(_));
            changed |= matches!(
                event,
                Event::RandrNotify(_) | Event::RandrScreenChangeNotify(_)
            );
        }
        if changed {
            self.current()?;
        }
        Ok(received)
    }
    pub fn layout(&mut self, at: Point, _refresh: bool) -> Result<bool> {
        // A label beside a seam or a shorter display must turn inward even
        // when the root still has room. With motion tracking, the queue
        // has already been drained before the pointer query.
        if !self.tracking {
            self.events()?;
        }
        let previous = self.edge;
        self.edge = self
            .outputs
            .iter()
            .map(|m| &m.display)
            .find(|d| d.contains(at))
            .map_or(self.size, |d| {
                [d.origin[0] + d.width, d.origin[1] + d.height]
            });
        Ok(self.edge != previous)
    }
    pub fn reposition(&self, at: Point) -> Result<()> {
        // The window keeps its background pixmap and input/bounding shapes.
        self.conn
            .configure_window(
                self.id,
                &ConfigureWindowAux::new()
                    .x(at[0])
                    .y(at[1])
                    .stack_mode(StackMode::ABOVE),
            )?
            .check()?;
        Ok(())
    }
    pub fn pump(&self) {}
    pub fn track(&mut self, enabled: bool) -> Result<()> {
        // Subscribe only once per connected surface. XInput events are
        // asynchronous, so unlike a synchronous mouse hook this subscription
        // can stay live through gestures without holding up injected input.
        if self.tracking || !enabled {
            return Ok(());
        }
        self.conn.xinput_xi_query_version(2, 1)?.reply()?;
        self.conn
            .xinput_xi_select_events(
                self.root,
                &[xinput::EventMask {
                    deviceid: xinput::Device::ALL_MASTER.into(),
                    mask: vec![xinput::XIEventMask::RAW_MOTION],
                }],
            )?
            .check()?;
        self.tracking = true;
        Ok(())
    }

    pub fn wait(&mut self, wake: &Wake, deadline: Option<Instant>) -> Result<()> {
        if self.events()? {
            return Ok(());
        }
        let mut fds = [
            PollFd::new(&wake.0, PollFlags::IN),
            PollFd::new(self.conn.stream(), PollFlags::IN),
        ];
        loop {
            let timeout = deadline
                .map(|end| end.saturating_duration_since(Instant::now()).try_into())
                .transpose()?;
            match poll(&mut fds, timeout.as_ref()) {
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                    break;
                }
            }
        }
        if fds[0].revents().contains(PollFlags::IN) {
            rustix::io::read(&wake.0, &mut [0u8; 8])?;
        }
        ensure!(
            !fds[1].revents().intersects(PollFlags::HUP | PollFlags::ERR),
            "cursor display disconnected"
        );
        Ok(())
    }
    pub fn hide(&mut self, _for_capture: bool) -> Result<()> {
        self.conn.unmap_window(self.id)?.check()?;
        Ok(())
    }
    pub fn upload(&self, pix: Pixmap, at: Point) -> Result<Image> {
        let c = &self.conn;
        let (w, h) = (pix.width() as u16, pix.height() as u16);
        // The X shape depends on the alpha mask alone. Compute it once
        // before consuming the RGBA buffer, keeping transparent gaps intact.
        let mut spans = Vec::new();
        if !self.alpha {
            for (y, row) in pix.pixels().chunks_exact(w as usize).enumerate() {
                let mut start = None;
                for x in 0..=w {
                    if x < w && row[x as usize].alpha() >= 128 {
                        start.get_or_insert(x);
                    } else if let Some(a) = start.take() {
                        spans.push(Rectangle {
                            x: a as i16,
                            y: y as i16,
                            width: x - a,
                            height: 1,
                        });
                    }
                }
            }
        }
        let bitmap = c.generate_id()?;
        let create = c.create_pixmap(self.depth, bitmap, self.id, w, h)?;
        let image = Image {
            bitmap: PixmapWrapper::for_pixmap(c.clone(), bitmap),
            spans: spans.into(),
            size: [w, h],
        };
        // A short pointer sprite fits a core request. A screen-sized
        // annotation may exceed even BIG-REQUESTS, so split at scanlines
        // while keeping a single server pixmap and one presentation.
        let bytes = bgra(pix);
        let stride = w as usize * 4;
        let limit = payload_limit(c, bytes.len());
        let rows = limit / stride;
        ensure!(rows > 0, "display cannot accept one row of pixels");
        let mut uploads = Vec::new();
        for (n, part) in bytes.chunks(rows * stride).enumerate() {
            uploads.push(c.put_image(
                ImageFormat::Z_PIXMAP,
                bitmap,
                self.gc,
                w,
                (part.len() / stride) as u16,
                0,
                (n * rows).try_into()?,
                0,
                self.depth,
                part,
            )?);
        }
        // Queue the paint before waiting. Its replies cover the preceding
        // upload as well. Check both operations before revealing a window.
        let painted = self.paint(&image, at);
        create.check()?;
        for upload in uploads {
            upload.check()?;
        }
        painted?;
        Ok(image)
    }
    pub fn paint(&self, image: &Image, at: Point) -> Result<()> {
        let c = &self.conn;
        let [w, h] = image.size;
        let attach = c.change_window_attributes(
            self.id,
            &ChangeWindowAttributesAux::new().background_pixmap(image.bitmap.pixmap()),
        )?;
        let position = c.configure_window(
            self.id,
            &ConfigureWindowAux::new()
                .x(at[0])
                .y(at[1])
                .width(w as u32)
                .height(h as u32)
                .stack_mode(StackMode::ABOVE),
        )?;
        // A bounding shape would discard partially transparent pixels.
        // The separate empty input shape remains in force on both paths.
        let mut shapes = Vec::new();
        if !self.alpha {
            // SET with an empty list really clears the previous shape.
            // Large sparse drawings can require additional UNION packets.
            let limit = payload_limit(c, image.spans.len() * 8) / 8;
            let mut spans = &*image.spans;
            loop {
                let (chunk, rest) = spans.split_at(limit.min(spans.len()));
                let op = if shapes.is_empty() {
                    SO::SET
                } else {
                    SO::UNION
                };
                shapes.push(c.shape_rectangles(
                    op,
                    SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    self.id,
                    0,
                    0,
                    chunk,
                )?);
                if rest.is_empty() {
                    break;
                }
                spans = rest;
            }
        }
        let paint = c.clear_area(false, self.id, 0, 0, w, h)?;
        // A protocol error still aborts presentation of the new surface.
        for request in [attach, position].into_iter().chain(shapes).chain([paint]) {
            request.check()?;
        }
        Ok(())
    }
    pub fn reveal(&mut self, follow: bool) -> Result<()> {
        let c = &self.conn;
        if follow && !self.xfixes_ready {
            let version = c.xfixes_query_version(4, 0)?.reply()?;
            ensure!(
                version.major_version >= 4,
                "coordinate cursor requires XFixes 4"
            );
            self.xfixes_ready = true;
        }
        let mapped = c.map_window(self.id)?;
        if follow && !self.replaced {
            // If mapping fails after the hide succeeds, Drop still knows
            // to restore the real cursor before closing this connection.
            c.xfixes_hide_cursor(self.root)?.check()?;
            self.replaced = true;
        }
        mapped.check()?;
        Ok(())
    }
    pub fn park(&mut self) -> Result<()> {
        let unmap = self.conn.unmap_window(self.id)?;
        if self.replaced {
            self.conn.xfixes_show_cursor(self.root)?.check()?;
            self.replaced = false;
        }
        unmap.check()?;
        Ok(())
    }
}

fn payload_limit(c: &RustConnection, len: usize) -> usize {
    // Avoid negotiating BIG-REQUESTS on the small, latency-sensitive path.
    // Both request headers, padding and extended length fit in 32 bytes.
    let core = usize::from(c.setup().maximum_request_length) * 4;
    if len + 32 <= core {
        core - 32
    } else {
        c.maximum_request_bytes() - 32
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // Expose the backed pixels before the connection tears down its
        // redirection, including when the next action hides the cursor.
        if self.backed != x11rb::NONE {
            let _ = self.hide(false);
        }
        // XFixes also releases a hide request when its connection disappears.
        if self.replaced
            && let Ok(cookie) = self.conn.xfixes_show_cursor(self.root)
        {
            let _ = cookie.check();
        }
    }
}
