//! Prepare only the part of the desktop below the floating lens. The original
//! pixels are borrowed until the reduction finishes. No screenshot file, model
//! session, input device, or continuously running capture stream is involved.
use anyhow::{Context, Result};
use cyberhand_computer_use::desktop::{Region, ScreenCapture, displays};
use winit::window::Window;

pub struct Backdrop {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Backdrop {
    /// Read before mapping the window. An already visible surface would feed
    /// the lettering and the highlights back through the blur.
    pub fn behind(window: &Window, scale: f32) -> Result<Self> {
        let origin = window.inner_position()?;
        let size = window.inner_size();
        Self::sample([origin.x, origin.y], size.width, size.height, scale)
    }

    // The central voice strip may expand into the full text editor.
    // Sample that full extent once while both are still invisible.
    pub fn sample(at: [i32; 2], width: u32, height: u32, scale: f32) -> Result<Self> {
        let display = displays()?
            .into_iter()
            .find(|d| d.contains(at))
            .context("input window outside the desktop")?;
        let mut capture = ScreenCapture::for_region(
            &display,
            Region {
                at,
                size: [width as i32, height as i32],
            },
        )?;
        Ok(Self::blur(capture.frame()?, width, height, scale))
    }

    /// Average four logical pixels per side before applying a separable
    /// binomial filter. Blur radius stays stable across monitor scales and
    /// only a small, already defocused color field reaches the GPU.
    pub fn blur(bgra: &[u8], width: u32, height: u32, scale: f32) -> Self {
        let block = (4. * scale).round().max(1.) as usize;
        let (w, h) = (width as usize, height as usize);
        let (cols, rows) = (w.div_ceil(block), h.div_ceil(block));
        let mut pixels = vec![[0u8; 4]; cols * rows];
        for (y, band) in bgra.chunks(block * w * 4).enumerate() {
            for x in 0..cols {
                let mut sum = [0u32; 3];
                let start = x * block;
                let end = (start + block).min(w);
                for row in band.chunks_exact(w * 4) {
                    for p in row[start * 4..end * 4].as_chunks::<4>().0 {
                        sum[0] += p[2] as u32;
                        sum[1] += p[1] as u32;
                        sum[2] += p[0] as u32;
                    }
                }
                let n = ((end - start) * (band.len() / (w * 4))) as u32;
                pixels[y * cols + x] =
                    [0, 1, 2, 3].map(|i| if i == 3 { 255 } else { (sum[i] / n) as u8 });
            }
        }
        let mut scratch = pixels.clone();
        for stride in [1, cols] {
            let length = if stride == 1 { cols } else { rows };
            for (i, dst) in scratch.iter_mut().enumerate() {
                let pos = (i / stride) % length;
                for channel in 0..3 {
                    let sample = |offset: isize| {
                        let at = pos.saturating_add_signed(offset).min(length - 1);
                        pixels[i - pos * stride + at * stride][channel] as u16
                    };
                    dst[channel] = ((sample(-2)
                        + 4 * sample(-1)
                        + 6 * sample(0)
                        + 4 * sample(1)
                        + sample(2)
                        + 8)
                        >> 4) as u8;
                }
            }
            std::mem::swap(&mut pixels, &mut scratch);
        }
        Self {
            width: cols as u32,
            height: rows as u32,
            rgba: bytemuck::cast_slice(&pixels).to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_blocks_preserve_bgra_color_and_blur_does_not_wrap_rows() {
        let mut data = [12, 34, 56, 0].repeat(53 * 21);
        let uniform = Backdrop::blur(&data, 53, 21, 1.5);
        assert_eq!((uniform.width, uniform.height), (9, 4));
        assert_eq!(uniform.rgba, [56, 34, 12, 255].repeat(36));
        for row in data.as_chunks_mut::<{ 53 * 4 }>().0 {
            row[..6 * 4].fill(255);
        }
        let image = Backdrop::blur(&data, 53, 21, 1.5);
        for row in image.rgba.as_chunks::<{ 9 * 4 }>().0 {
            assert!(row[0] > row[4] && row[4] > row[8] && row[8] > 56);
            assert_eq!(&row[32..], &[56, 34, 12, 255]);
        }
    }
}
