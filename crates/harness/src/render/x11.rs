//! Present premultiplied BGRA pixels to the same 32-bit window that owns
//! focus and input. X11 releases the graphics context with this connection.
use super::{Frame, Renderer, offscreen::Offscreen};
use anyhow::{Result, bail, ensure};
use wgpu::TextureFormat;
use winit::{
    dpi::PhysicalSize,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::xproto::{ConnectionExt, CreateGCAux, ImageFormat, ImageOrder},
    rust_connection::RustConnection,
};

pub(super) struct ArgbWindow {
    conn: RustConnection,
    window: u32,
    gc: u32,
    width: u16,
    band: usize,
    layer: Offscreen,
}

impl ArgbWindow {
    pub fn new(window: &Window, renderer: &Renderer) -> Result<Self> {
        let size = window.inner_size();
        let window = match window.window_handle()?.as_raw() {
            RawWindowHandle::Xlib(handle) => handle.window as u32,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => bail!("expected an X11 window"),
        };
        let (conn, _) = x11rb::connect(None)?;
        ensure!(
            conn.get_geometry(window)?.reply()?.depth == 32
                && conn.setup().image_byte_order == ImageOrder::LSB_FIRST,
            "a little-endian X11 ARGB window is required"
        );
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new())?.check()?;
        let (width, band, layer) = Self::target(&conn, size, renderer)?;
        Ok(Self {
            conn,
            window,
            gc,
            width,
            band,
            layer,
        })
    }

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
            &renderer.device,
            size.width,
            size.height,
            TextureFormat::Bgra8Unorm,
        );
        Ok((size.width.try_into()?, band, layer))
    }

    pub fn draw(&mut self, renderer: &Renderer, frame: &Frame) -> Result<()> {
        let pixels = self.layer.draw(renderer, frame)?;
        let row = usize::from(self.width) * 4;
        for (i, bytes) in pixels.chunks(self.band * row).enumerate() {
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                self.width,
                (bytes.len() / row) as u16,
                0,
                (i * self.band) as i16,
                0,
                32,
                bytes,
            )?;
        }
        self.conn.flush()?;
        Ok(())
    }
}
