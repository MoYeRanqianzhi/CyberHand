use super::render::bgra;
use crate::desktop::{
    Point,
    linux::{Monitor, open_monitors, refresh_monitors},
};
use anyhow::{Result, ensure};
use tiny_skia::Pixmap;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        shape::{ConnectionExt as _, SK, SO},
        xfixes::ConnectionExt as _,
        xproto::*,
    },
    rust_connection::RustConnection,
};

pub struct Window {
    conn: RustConnection,
    root: u32,
    id: u32,
    gc: u32,
    depth: u8,
    size: Point,
    outputs: Vec<Monitor>,
    edge: Point,
    pub scale: f32,
    // The negotiated version belongs to this X connection, not to a task.
    // Semantic-only overlays never need to touch the XFixes extension.
    xfixes_ready: bool,
    replaced: bool,
}

impl Window {
    pub fn new() -> Result<Self> {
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
        let outputs = open_monitors(&conn, root, size, true)?;
        let (id, gc) = (conn.generate_id()?, conn.generate_id()?);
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
            screen.root_visual,
            &CreateWindowAux::new().override_redirect(1),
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
            conn,
            root,
            id,
            gc,
            depth,
            size,
            outputs,
            edge: size,
            scale: 1.,
            xfixes_ready: false,
            replaced: false,
        })
    }
    pub fn point(&self) -> Result<Point> {
        let p = self.conn.query_pointer(self.root)?.reply()?;
        Ok([p.root_x.into(), p.root_y.into()])
    }
    pub fn current(&mut self) -> Result<bool> {
        // The X window survives a layout change. Refresh its monitor edges
        // before presenting the cached bitmap, even without a RandR event.
        if refresh_monitors(&self.conn, self.root, &mut self.outputs)? {
            let geometry = self.conn.get_geometry(self.root)?.reply()?;
            self.size = [geometry.width.into(), geometry.height.into()];
        }
        Ok(true)
    }
    pub fn edge(&self) -> Point {
        self.edge
    }
    pub fn layout(&mut self, at: Point, _refresh: bool) -> Result<bool> {
        // A label beside a seam or a shorter display must turn inward even
        // when the root still has room. During a gesture, drain notifications
        // without polling the entire layout at the pointer refresh rate.
        let mut changed = false;
        while let Some(event) = self.conn.poll_for_event()? {
            changed |= matches!(
                event,
                Event::RandrNotify(_) | Event::RandrScreenChangeNotify(_)
            );
        }
        if changed {
            self.current()?;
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
    pub fn reposition(&mut self, at: Point, follow: bool, remap: bool) -> Result<()> {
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
        if remap {
            self.reveal(follow)?;
        }
        Ok(())
    }
    pub fn pump(&self) {}
    pub fn hide(&mut self, _for_capture: bool) -> Result<()> {
        self.conn.unmap_window(self.id)?.check()?;
        Ok(())
    }
    pub fn show(&mut self, pix: &Pixmap, at: Point, follow: bool) -> Result<()> {
        let c = &self.conn;
        let (w, h) = (pix.width() as u16, pix.height() as u16);
        let bitmap = c.generate_id()?;
        // A backing pixmap lets X11 repaint exposed areas on a non-composited
        // desktop or Xvfb. Run-length shapes preserve the transparent gaps.
        let create = c.create_pixmap(self.depth, bitmap, self.id, w, h)?;
        let upload = c.put_image(
            ImageFormat::Z_PIXMAP,
            bitmap,
            self.gc,
            w,
            h,
            0,
            0,
            0,
            self.depth,
            &bgra(pix),
        )?;
        let attach = c.change_window_attributes(
            self.id,
            &ChangeWindowAttributesAux::new().background_pixmap(bitmap),
        )?;
        let free = c.free_pixmap(bitmap)?;
        let mut spans = Vec::new();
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
        let position = c.configure_window(
            self.id,
            &ConfigureWindowAux::new()
                .x(at[0])
                .y(at[1])
                .width(w as u32)
                .height(h as u32)
                .stack_mode(StackMode::ABOVE),
        )?;
        let shape = c.shape_rectangles(
            SO::SET,
            SK::BOUNDING,
            ClipOrdering::UNSORTED,
            self.id,
            0,
            0,
            &spans,
        )?;
        let paint = c.clear_area(false, self.id, 0, 0, w, h)?;
        // Even the release of the backing pixmap is queued before waiting.
        // A protocol error still aborts presentation of the new surface.
        for request in [create, upload, attach, free, position, shape, paint] {
            request.check()?;
        }
        self.reveal(follow)
    }
    fn reveal(&mut self, follow: bool) -> Result<()> {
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

impl Drop for Window {
    fn drop(&mut self) {
        // XFixes also releases a hide request when its connection disappears.
        if self.replaced
            && let Ok(cookie) = self.conn.xfixes_show_cursor(self.root)
        {
            let _ = cookie.check();
        }
    }
}
