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
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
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

    pub fn draw(&mut self, renderer: &Renderer, frame: &Frame) -> Result<&mut [u8]> {
        // Submit the render and its copy together. Only one frame is in
        // flight, so slow software devices cannot accumulate pending work.
        let encoder = renderer.encode(&self.target, frame);
        #[cfg(all(test, target_os = "macos"))]
        let encoder = if frame.blend == DesktopBlend::AppKitInk {
            // In the test binary only, reuse the color target to inspect
            // coverage after the draw. Production never reads it back.
            renderer.encode_ink(encoder, &self.target)
        } else {
            encoder
        };
        let mut encoder = encoder;
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(self.stride),
                    ..Default::default()
                },
            },
            self.target.size(),
        );
        renderer.gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.staging
            .slice(..)
            .map_async(MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        renderer.gpu.device.poll(PollType::wait_indefinitely())?;
        rx.recv()??;
        {
            // GPU row pitch includes alignment padding. X11 and PNG both
            // expect consecutive scanlines with exactly four bytes per pixel.
            let src = self.staging.slice(..).get_mapped_range();
            let row = self.target.width() as usize * 4;
            for (dst, bytes) in self
                .pixels
                .chunks_exact_mut(row)
                .zip(src.chunks_exact(self.stride as usize))
            {
                dst.copy_from_slice(&bytes[..row]);
            }
        }
        self.staging.unmap();
        Ok(&mut self.pixels)
    }
}
