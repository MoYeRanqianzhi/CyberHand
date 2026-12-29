//! The lens samples only its own desktop rectangle. Raw pixels are borrowed
//! during reduction. Neither the draft nor a screenshot file holds a copy.
use anyhow::{Context, Result};
use cyberhand_computer_use::desktop::{Region, ScreenCapture, displays};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    window::Window,
};

#[cfg(windows)]
mod windows;

/// A narrow voice strip can use the center of the pre-map sample. A drag
/// or monitor change must never stretch a patch of the previous desktop
/// over the new position, even for the first frame after a resize.
#[derive(Default)]
pub struct Lens {
    origin: [i32; 2],
    sample: Option<Region>,
    #[cfg(windows)]
    refresh: windows::Refresh,
}

impl Lens {
    pub fn prepare(
        &mut self,
        position: PhysicalPosition<i32>,
        full: Region,
        scale: f32,
    ) -> Backdrop {
        self.moved(position);
        // The Mac window owns a live, self-excluding crop. A pre-map
        // synchronous screenshot here would stall every wake and could
        // capture a sibling panel still leaving the desktop.
        if crate::wayland() || cfg!(target_os = "macos") {
            self.sample = None;
            return Backdrop::empty();
        }
        let [w, h] = full.size;
        match Backdrop::sample(full.at, w as u32, h as u32, scale) {
            Ok(bg) => {
                self.sample = Some(full);
                bg
            }
            Err(error) => {
                self.sample = None;
                Backdrop::unavailable(error)
            }
        }
    }

    pub fn moved(&mut self, position: PhysicalPosition<i32>) {
        self.origin = [position.x, position.y];
    }

    pub fn suspend(&mut self) {
        self.sample = None;
        #[cfg(windows)]
        self.refresh.suspend();
    }

    /// A returned fraction is the centered range of the texture the
    /// shader can use. The integer midpoint matches Placement::for_mode
    /// even for odd physical widths and negative desktop coordinates.
    pub fn fraction(&self, size: PhysicalSize<u32>) -> Option<f32> {
        let Region {
            at: [x, y],
            size: [w, h],
        } = self.sample?;
        (self.origin[1] == y
            && size.height as i32 == h
            && size.width as i32 <= w
            && self.origin[0] + size.width as i32 / 2 == x + w / 2)
            .then_some(size.width as f32 / w as f32)
    }

    #[cfg(windows)]
    pub fn refresh(
        &mut self,
        window: &Window,
        size: PhysicalSize<u32>,
        scale: f32,
    ) -> Option<std::sync::Arc<Backdrop>> {
        let region = Region {
            at: self.origin,
            size: [size.width as i32, size.height as i32],
        };
        match self.refresh.poll(window, region, scale) {
            windows::Update::Waiting => None,
            windows::Update::Unavailable => {
                self.sample = None;
                None
            }
            windows::Update::Ready(bg) => {
                self.sample = Some(region);
                Some(bg)
            }
        }
    }
}

#[derive(PartialEq)]
pub struct Backdrop {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Backdrop {
    // A window may be drawable even when desktop reads are denied. Use
    // the shader's neutral luminance for contrast and never reuse pixels
    // from another window. The GPU still needs a nonempty texture.
    fn unavailable(error: anyhow::Error) -> Self {
        eprintln!("Desktop refraction unavailable: {error:#}");
        Self {
            width: 1,
            height: 1,
            rgba: vec![128, 128, 128, 255],
        }
    }

    // A transparent texel satisfies the shader binding without storing
    // desktop content when the compositor owns placement and blending.
    pub(crate) fn empty() -> Self {
        Self {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }
    }

    /// Read before mapping the window. An already visible surface would feed
    /// the lettering and the highlights back through the blur. Only this
    /// decorative layer is optional, independent of any image on the card.
    pub fn behind(window: &Window, scale: f32) -> Self {
        if crate::wayland() || cfg!(target_os = "macos") {
            return Self::empty();
        }
        let size = window.inner_size();
        window
            .inner_position()
            .map_err(anyhow::Error::from)
            .and_then(|p| Self::sample([p.x, p.y], size.width, size.height, scale))
            .unwrap_or_else(Self::unavailable)
    }

    // The central voice strip may expand into the full text editor.
    // Sample that full extent once while both are still invisible.
    fn sample(at: [i32; 2], width: u32, height: u32, scale: f32) -> Result<Self> {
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

    /// Reduce the desktop before applying a separable binomial filter.
    /// A narrow kernel keeps silhouettes legible through the lens.
    /// Distribute partial blocks across the texture so the last texel
    /// stays aligned with the desktop at fractional monitor scales.
    pub fn blur(bgra: &[u8], width: u32, height: u32, scale: f32) -> Self {
        Self::blur_strided(bgra, width, height, width as usize * 4, scale)
    }

    // Core Video may align each BGRA scanline. Borrow its locked image
    // only for the shared reduction, skipping all trailing row padding.
    // Packed Windows and X11 sources keep the same reduction and kernel.
    pub(crate) fn blur_strided(
        bgra: &[u8],
        width: u32,
        height: u32,
        stride: usize,
        scale: f32,
    ) -> Self {
        let block = (2.5 * scale).round().max(1.) as usize;
        let (w, h) = (width as usize, height as usize);
        let (cols, rows) = (w.div_ceil(block), h.div_ceil(block));
        let mut rgba = vec![255; cols * rows * 4];
        let mut scratch = vec![[255; 4]; cols * rows];
        let mut pixels = rgba.as_chunks_mut::<4>().0;
        let mut scratch = scratch.as_mut_slice();
        for y in 0..rows {
            let top = (y * h + rows / 2) / rows;
            let bottom = ((y + 1) * h + rows / 2) / rows;
            let band = &bgra[top * stride..bottom * stride];
            let mut start = 0;
            for x in 0..cols {
                let mut sum = [0u32; 3];
                let end = ((x + 1) * w + cols / 2) / cols;
                for row in band.chunks_exact(stride) {
                    for p in row[start * 4..end * 4].as_chunks::<4>().0 {
                        sum[0] += p[2] as u32;
                        sum[1] += p[1] as u32;
                        sum[2] += p[0] as u32;
                    }
                }
                let n = ((end - start) * (bottom - top)) as u32;
                pixels[y * cols + x][..3].copy_from_slice(&sum.map(|v| ((v + n / 2) / n) as u8));
                start = end;
            }
        }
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
            rgba,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_row_padding_never_enters_the_glass() {
        let (w, h, stride) = (53, 21, 256);
        let packed: Vec<_> = (0u8..=254).cycle().take(w * h * 4).collect();
        let mut padded = vec![255; stride * h];
        for (src, dst) in packed
            .chunks_exact(w * 4)
            .zip(padded.chunks_exact_mut(stride))
        {
            dst[..src.len()].copy_from_slice(src);
        }
        for scale in [1., 1.5, 2.] {
            let expected = Backdrop::blur(&packed, w as u32, h as u32, scale);
            let actual = Backdrop::blur_strided(&padded, w as u32, h as u32, stride, scale);
            assert!(expected == actual);
        }
    }

    #[test]
    fn only_use_a_centered_crop_from_the_same_desktop_region() {
        let mut lens = Lens {
            sample: Some(Region {
                at: [-1890, 1200],
                size: [781, 160],
            }),
            ..Lens::default()
        };
        lens.moved(PhysicalPosition::new(-1890, 1200));
        let full = PhysicalSize::new(781, 160);
        let compact = PhysicalSize::new(520, 160);
        assert_eq!(lens.fraction(full), Some(1.));
        assert_eq!(lens.fraction(compact), None);
        lens.moved(PhysicalPosition::new(-1760, 1200));
        assert_eq!(lens.fraction(compact), Some(520. / 781.));
        assert_eq!(lens.fraction(PhysicalSize::new(520, 161)), None);
        lens.moved(PhysicalPosition::new(-1760, 1199));
        assert_eq!(lens.fraction(compact), None);
        lens.moved(PhysicalPosition::new(-1890, 1200));
        lens.suspend();
        assert_eq!(lens.fraction(full), None);
    }

    #[test]
    fn partial_blocks_preserve_bgra_color_and_blur_does_not_wrap_rows() {
        let mut data = [12, 34, 56, 0].repeat(53 * 21);
        let uniform = Backdrop::blur(&data, 53, 21, 1.5);
        assert_eq!((uniform.width, uniform.height), (14, 6));
        assert_eq!(uniform.rgba, [56, 34, 12, 255].repeat(84));
        for row in data.as_chunks_mut::<{ 53 * 4 }>().0 {
            row[..4 * 4].fill(255);
        }
        let image = Backdrop::blur(&data, 53, 21, 1.5);
        for row in image.rgba.as_chunks::<{ 14 * 4 }>().0 {
            assert!(row[0] > row[4] && row[4] > row[8] && row[8] > 56);
            assert_eq!(&row[52..], &[56, 34, 12, 255]);
        }
    }
}
