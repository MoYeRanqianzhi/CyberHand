//! Present the glass to the same 32-bit window that owns focus and input.
//! X11 releases the graphics context with this connection.
use super::{DesktopBlend, Frame, Renderer, offscreen::Offscreen};
use anyhow::{Result, ensure};
use wgpu::TextureFormat;
use winit::{dpi::PhysicalSize, window::Window};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        shape::{ConnectionExt as _, SK, SO},
        xproto::{ClipOrdering, ConnectionExt, CreateGCAux, ImageFormat, ImageOrder, Rectangle},
    },
    rust_connection::RustConnection,
};

pub(super) struct Display {
    conn: RustConnection,
    pub alpha: bool,
}

pub(super) struct ArgbWindow {
    conn: RustConnection,
    window: u32,
    gc: u32,
    width: u16,
    band: usize,
    layer: Offscreen,
    outline: Outline,
}

impl Display {
    // A 32-bit visual alone says nothing about the compositor. Recheck
    // its owner on each open, including when the graphics device is warm.
    pub fn open() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let name = format!("_NET_WM_CM_S{screen}");
        let selection = conn.intern_atom(true, name.as_bytes())?.reply()?.atom;
        let alpha = selection != x11rb::NONE
            && conn.get_selection_owner(selection)?.reply()?.owner != x11rb::NONE;
        Ok(Self { conn, alpha })
    }

    pub fn attach(
        self,
        window: &Window,
        renderer: &Renderer,
        frame: &mut Frame,
    ) -> Result<ArgbWindow> {
        let size = window.inner_size();
        let window = crate::placement::x11_id(window)?;
        let Self { conn, alpha } = self;
        if !alpha {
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
            outline: Outline::default(),
        })
    }
}

impl ArgbWindow {
    pub fn resize(&mut self, size: PhysicalSize<u32>, renderer: &Renderer) -> Result<()> {
        (self.width, self.band, self.layer) = Self::target(&self.conn, size, renderer)?;
        self.outline = Outline::default();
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

    pub fn draw(&mut self, renderer: &Renderer, frame: &Frame) -> Result<()> {
        let pixels = self.layer.draw(renderer, frame)?;
        let row = usize::from(self.width) * 4;
        if frame.blend == DesktopBlend::Shaped && self.outline.changed(frame) {
            self.outline.trace(pixels, row);
            self.conn
                .shape_rectangles(
                    SO::SET,
                    SK::BOUNDING,
                    ClipOrdering::Y_SORTED,
                    self.window,
                    0,
                    0,
                    &self.outline.spans,
                )?
                .check()?;
        }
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

// The glass is translucent even in the middle. Its shader exports
// geometric coverage in the unused alpha channel so the outline follows
// the exact capsule, tilted cards and rounded popups at fractional DPI.
#[derive(Default)]
struct Outline {
    scale: f32,
    cards: Vec<[f32; 4]>,
    spans: Vec<Rectangle>,
}

impl Outline {
    // A blinking caret, moving highlight or animated waveform cannot
    // change the silhouette. Skip the scan and X round trip on such frames.
    fn changed(&mut self, frame: &Frame) -> bool {
        let cards = frame.cards.iter().map(|c| [c.x, c.y, c.angle, c.lift]);
        if self.scale == frame.scale && self.cards.iter().copied().eq(cards.clone()) {
            return false;
        }
        self.scale = frame.scale;
        self.cards.clear();
        self.cards.extend(cards);
        true
    }

    fn trace(&mut self, pixels: &[u8], stride: usize) {
        self.spans.clear();
        for (y, row) in pixels.chunks_exact(stride).enumerate() {
            let row = row.as_chunks::<4>().0;
            let mut x = 0;
            while x < row.len() {
                if row[x][3] < 128 {
                    x += 1;
                    continue;
                }
                let left = x;
                while x < row.len() && row[x][3] >= 128 {
                    x += 1;
                }
                let width = (x - left) as u16;
                if let Some(prev) = self.spans.last_mut()
                    && prev.x == left as i16
                    && prev.width == width
                    && prev.y as usize + usize::from(prev.height) == y
                {
                    prev.height += 1;
                } else {
                    self.spans.push(Rectangle {
                        x: left as i16,
                        y: y as i16,
                        width,
                        height: 1,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{input::Kind, placement::Card};

    #[test]
    fn shape_keeps_gaps_and_only_tracks_geometry() {
        let mut frame = Frame {
            scale: 1.25,
            ..Default::default()
        };
        let mut outline = Outline::default();
        assert!(outline.changed(&frame));
        frame.seconds = 4.;
        frame.stale = true;
        assert!(!outline.changed(&frame));
        frame.cards.push(Card::new(0, 0, 1, Kind::Photo, false));
        assert!(outline.changed(&frame));
        frame.cards[0].lift = 0.8;
        assert!(outline.changed(&frame));
        assert!(!outline.changed(&frame));
        frame.cards.clear();
        assert!(outline.changed(&frame));

        let pixels = [0, 128, 255, 0, 0, 255, 255, 0, 255, 127, 0, 128]
            .into_iter()
            .flat_map(|a| [0, 0, 0, a])
            .collect::<Vec<_>>();
        outline.trace(&pixels, 16);
        let bounds = outline
            .spans
            .iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect::<Vec<_>>();
        assert_eq!(bounds, [(1, 0, 2, 2), (0, 2, 1, 1), (3, 2, 1, 1)]);
    }
}
