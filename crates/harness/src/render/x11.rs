//! Present the glass to the same 32-bit window that owns focus and input.
//! X11 releases the graphics context with this connection.
use super::{DesktopBlend, Frame, Renderer, offscreen::Offscreen, region::Band};
use anyhow::{Result, ensure};
use std::sync::Arc;
use wgpu::TextureFormat;
use winit::{dpi::PhysicalSize, window::Window};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        shape::{ConnectionExt as _, SK, SO},
        xproto::{
            ClipOrdering, ConnectionExt, CreateGCAux, EventMask, ImageFormat, ImageOrder, Rectangle,
        },
    },
    rust_connection::RustConnection,
};

pub(super) struct Display {
    conn: Arc<RustConnection>,
    root: u32,
    pub alpha: bool,
    managed: bool,
}

pub(super) struct ArgbWindow {
    conn: Arc<RustConnection>,
    window: u32,
    gc: u32,
    width: u16,
    band: usize,
    layer: Offscreen,
}

impl Display {
    // A 32-bit visual alone says nothing about the compositor. Recheck
    // its owner on each open, including when the graphics device is warm.
    pub fn open() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let name = format!("_NET_WM_CM_S{screen}");
        let root = conn.setup().roots[screen].root;
        let attributes = conn.get_window_attributes(root)?;
        let selection = conn.intern_atom(true, name.as_bytes())?.reply()?.atom;
        let alpha = selection != x11rb::NONE
            && conn.get_selection_owner(selection)?.reply()?.owner != x11rb::NONE;
        let managed = attributes
            .reply()?
            .all_event_masks
            .contains(EventMask::SUBSTRUCTURE_REDIRECT);
        Ok(Self {
            conn: Arc::new(conn),
            root,
            alpha,
            managed,
        })
    }

    pub fn work_area(&self) -> Option<[i32; 4]> {
        crate::placement::x11_work_area(&self.conn, self.root)
    }

    // Query the actual client in the same request stream as its resize.
    // X gives us local pixel coordinates directly, with no desktop
    // enumeration or round trip to translate the client's new origin.
    pub fn pointer(&self, window: &Window) -> Option<[i32; 2]> {
        let id = crate::placement::x11_id(window).ok()?;
        let p = self.conn.query_pointer(id).ok()?.reply().ok()?;
        p.same_screen.then(|| [p.win_x.into(), p.win_y.into()])
    }

    pub fn place_editor(
        &self,
        window: &Window,
        layout: &crate::placement::Placement,
    ) -> Result<()> {
        use x11rb::{properties::WmSizeHints, protocol::xproto::ConfigureWindowAux};
        let id = crate::placement::x11_id(window)?;
        let size = layout.size;
        let conn = self.conn.as_ref();
        // The window is fixed-size in each mode. Preserve the toolkit's
        // remaining hints, including gravity, when updating both limits.
        // A window manager can reject the request if the old limits remain.
        if self.managed {
            let mut hints = WmSizeHints::get_normal_hints(conn, id)?
                .reply()?
                .unwrap_or_default();
            hints.min_size = Some((size.width as i32, size.height as i32));
            hints.max_size = hints.min_size;
            hints.set_normal_hints(conn, id)?.check()?;
        }
        conn.configure_window(
            id,
            &ConfigureWindowAux::new()
                .x(layout.position.x)
                .y(layout.position.y)
                .width(size.width)
                .height(size.height),
        )?
        .check()?;
        Ok(())
    }

    pub fn clips(&self, popup: bool) -> bool {
        // Reparenting window managers can keep a rectangular frame above
        // the desktop even when its client has an empty input margin. They
        // mirror the client's bounding shape. Override-redirect popups and
        // unmanaged composited windows can keep their full painted shadows.
        !self.alpha || (self.managed && !popup)
    }

    pub fn shape(&self, window: &Window, popup: bool, bands: &[Band]) -> Result<()> {
        let kind = if self.clips(popup) {
            SK::BOUNDING
        } else {
            SK::INPUT
        };
        let rectangles = bands
            .iter()
            .map(|&[left, top, right, bottom]| Rectangle {
                x: left as i16,
                y: top as i16,
                width: (right - left) as u16,
                height: (bottom - top) as u16,
            })
            .collect::<Vec<_>>();
        self.conn
            .shape_rectangles(
                SO::SET,
                kind,
                ClipOrdering::Y_SORTED,
                crate::placement::x11_id(window)?,
                0,
                0,
                &rectangles,
            )?
            .check()?;
        Ok(())
    }

    pub fn attach(
        &self,
        window: &Window,
        renderer: &Renderer,
        frame: &mut Frame,
    ) -> Result<ArgbWindow> {
        let size = window.inner_size();
        let window = crate::placement::x11_id(window)?;
        let conn = self.conn.clone();
        if !self.alpha {
            frame.blend = DesktopBlend::Shaped;
        }
        ensure!(
            conn.get_geometry(window)?.reply()?.depth == 32
                && conn.setup().image_byte_order == ImageOrder::LSB_FIRST,
            "a little-endian X11 ARGB window is required"
        );
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new())?.check()?;
        let (width, band, layer) = ArgbWindow::target(&conn, size, renderer)?;
        Ok(ArgbWindow {
            conn,
            window,
            gc,
            width,
            band,
            layer,
        })
    }
}

impl ArgbWindow {
    pub fn resize(&mut self, size: PhysicalSize<u32>, renderer: &Renderer) -> Result<()> {
        (self.width, self.band, self.layer) = Self::target(&self.conn, size, renderer)?;
        Ok(())
    }

    fn target(
        conn: &RustConnection,
        size: PhysicalSize<u32>,
        renderer: &Renderer,
    ) -> Result<(u16, usize, Offscreen)> {
        // Leave space for the PutImage header and big-request length.
        // Servers without BIG-REQUESTS may need several bands at high DPI.
        let band = (conn.maximum_request_bytes() - 28) / (size.width as usize * 4);
        ensure!(band > 0, "X11 cannot fit one scanline");
        let layer = Offscreen::new(
            &renderer.gpu.device,
            size.width,
            size.height,
            TextureFormat::Bgra8Unorm,
        );
        Ok((size.width.try_into()?, band, layer))
    }

    pub fn draw(
        &mut self,
        renderer: &Renderer,
        frame: &Frame,
        rows: Option<[u32; 2]>,
    ) -> Result<()> {
        // An expose can require every visible pixel again. Send the
        // complete shape, including cards, at its actual client offset.
        let top = rows.map_or(0, |bounds| bounds[0] as usize);
        let pixels = if frame.popup() {
            self.layer.draw_menu(renderer, frame)?
        } else {
            self.layer.draw_rows(renderer, frame, rows)?
        };
        let row = usize::from(self.width) * 4;
        for (i, bytes) in pixels.chunks(self.band * row).enumerate() {
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                self.width,
                (bytes.len() / row) as u16,
                0,
                (top + i * self.band) as i16,
                0,
                32,
                bytes,
            )?;
        }
        self.conn.flush()?;
        Ok(())
    }
}
