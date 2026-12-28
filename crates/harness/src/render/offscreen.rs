//! Reuse a single render target and staging buffer on displays that
//! cannot present an alpha swap chain. The native path never maps pixels.
use super::*;

pub(super) struct Offscreen {
    target: Texture,
    staging: Buffer,
    stride: u32,
    pixels: Vec<u8>,
}

impl Offscreen {
    pub fn new(device: &Device, width: u32, height: u32, format: TextureFormat) -> Self {
        let target = device.create_texture(&TextureDescriptor {
            label: Some("Glass layer"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            format,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | if cfg!(test) {
                    TextureUsages::COPY_DST
                } else {
                    TextureUsages::empty()
                },
            view_formats: &[],
        });
        let stride = (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = device.create_buffer(&BufferDescriptor {
            label: Some("Glass readback"),
            size: u64::from(stride) * u64::from(height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            target,
            staging,
            stride,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    #[cfg(test)]
    pub fn draw(&mut self, renderer: &Renderer, frame: &Frame) -> Result<&mut [u8]> {
        self.draw_rows(renderer, frame, None)
    }

    /// X11 exposes can coincide with navigation. Keep all the last
    /// visible scanlines in the existing CPU image, even when the GPU
    /// only paints and reads back the band around the moving highlight.
    /// A repeated expose then needs no submission or GPU wait at all.
    pub fn draw_menu(&mut self, renderer: &Renderer, frame: &Frame) -> Result<&[u8]> {
        debug_assert!(frame.popup() && !frame.live());
        match frame.menu_damage {
            MenuDamage::Full => {
                self.draw_rows(renderer, frame, None)?;
            }
            MenuDamage::Rows(area) => {
                self.draw_rows(renderer, frame, Some(area))?;
            }
            MenuDamage::Unchanged => {}
        }
        let size = renderer.ink_size;
        Ok(&self.pixels[..(size.width * size.height * 4) as usize])
    }

    pub fn draw_rows(
        &mut self,
        renderer: &Renderer,
        frame: &Frame,
        rows: Option<[u32; 2]>,
    ) -> Result<&mut [u8]> {
        // Submit the render and its copy together. Only one frame is in
        // flight, so slow software devices cannot accumulate pending work.
        let encoder = renderer.encode(&self.target, frame, rows);
        // A shrinking X11 picker keeps its original allocation. Copy,
        // map and send only the rows that the window can actually show.
        // Offscreen tests of live composition also inspect the unused
        // tail of the swap chain, including the second coverage strip.
        let mut extent = self.target.size();
        let mut top = 0;
        if !frame.live() {
            if let Some([start, end]) = rows {
                top = start;
                extent.height = end - start;
            } else if frame.popup() {
                extent.height = renderer.ink_size.height;
            }
        }
        self.read(renderer, encoder, extent, top)
    }

    #[cfg(test)]
    pub fn composed(
        &mut self,
        editor: &Renderer,
        frame: &Frame,
        menu: &Renderer,
        popup: &Frame,
        layer: Option<(&Texture, bool)>,
    ) -> Result<&mut [u8]> {
        editor.compose(&self.target, frame, menu, popup, layer);
        let encoder = editor
            .gpu
            .device
            .create_command_encoder(&Default::default());
        self.read(editor, encoder, self.target.size(), 0)
    }

    fn read(
        &mut self,
        renderer: &Renderer,
        mut encoder: CommandEncoder,
        extent: Extent3d,
        top: u32,
    ) -> Result<&mut [u8]> {
        let mut source = self.target.as_image_copy();
        source.origin.y = top;
        encoder.copy_texture_to_buffer(
            source,
            TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(self.stride),
                    ..Default::default()
                },
            },
            extent,
        );
        renderer.gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let rows = self
            .staging
            .slice(..u64::from(self.stride) * u64::from(extent.height));
        rows.map_async(MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        renderer.gpu.device.poll(PollType::wait_indefinitely())?;
        rx.recv()??;
        let row = self.target.width() as usize * 4;
        let range = top as usize * row..(top + extent.height) as usize * row;
        {
            // GPU row pitch includes alignment padding. X11 and PNG both
            // expect consecutive scanlines with exactly four bytes per
            // pixel. Keep the original y coordinate in the CPU image so
            // an incremental menu update leaves both outer spans intact.
            let src = rows.get_mapped_range();
            for (dst, bytes) in self.pixels[range.clone()]
                .chunks_exact_mut(row)
                .zip(src.chunks_exact(self.stride as usize))
            {
                dst.copy_from_slice(&bytes[..row]);
            }
        }
        self.staging.unmap();
        Ok(&mut self.pixels[range])
    }
}
