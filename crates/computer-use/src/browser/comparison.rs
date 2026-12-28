//! Perceptual screenshot comparison. Keep input decoding and all pixel
//! work in Rust. No renderer or script can ask the library to open a
//! file. The host decides whether to publish a diagnostic PNG.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use tiny_skia::{Pixmap, PremultipliedColorU8};

pub(super) mod expect;
mod ssim;

/// Pixelmatch uses a per-color YIQ threshold. SSIM-CIE94 uses the
/// just-noticeable color difference and a local structural comparison.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum ScreenshotComparator {
    #[default]
    #[serde(rename = "pixelmatch")]
    Pixelmatch,
    #[serde(rename = "ssim-cie94")]
    SsimCie94,
}

/// Color threshold in normalized YIQ distance. When both an absolute and
/// a relative limit are set, the comparison must satisfy both limits.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PixelTolerance {
    pub threshold: Option<f64>,
    pub max_diff_pixels: Option<u64>,
    pub max_diff_pixel_ratio: Option<f64>,
}

/// Frame sizes are [width, height]. Only failed comparisons requested
/// with diagnostics enabled include a difference image.
#[derive(Debug)]
pub struct ScreenshotDifference {
    pub matches: bool,
    pub expected: [u32; 2],
    pub actual: [u32; 2],
    pub pixels: u64,
    pub ratio: f64,
    pub png: Option<Vec<u8>>,
}

// A malicious file may have a tiny compressed payload and an enormous
// canvas. Bound the *combined* display dimensions as well as the inputs.
const MAX_PIXELS: u64 = 32_000_000;
fn dimensions(w: u32, h: u32) -> Result<()> {
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "snapshot comparison exceeds 32 megapixels"
    );
    Ok(())
}
fn decode(bytes: &[u8]) -> Result<Pixmap> {
    if bytes.starts_with(b"\x89PNG") && bytes.len() >= 24 {
        dimensions(
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
        )?;
        return super::capture::decode_png(bytes);
    }
    let (w, h, mut raw) = if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let mut webp = image_webp::WebPDecoder::new(Cursor::new(bytes))?;
        webp.set_memory_limit(256 << 20);
        let (w, h) = webp.dimensions();
        dimensions(w, h)?;
        let n = webp
            .output_buffer_size()
            .context("invalid WebP dimensions")?;
        let mut raw = vec![0; n];
        webp.read_image(&mut raw)?;
        if !webp.has_alpha() {
            // Widen backwards so unread RGB triples are never overwritten.
            let count = w as usize * h as usize;
            ensure!(raw.len() == 3 * count, "invalid WebP channels");
            raw.resize(4 * count, 255);
            for i in (0..count).rev() {
                raw.copy_within(3 * i..3 * i + 3, 4 * i);
                raw[4 * i + 3] = 255;
            }
        }
        (w, h, raw)
    } else if bytes.starts_with(&[255, 216]) {
        let header = turbojpeg::read_header(bytes)?;
        dimensions(header.width.try_into()?, header.height.try_into()?)?;
        let frame = turbojpeg::decompress(bytes, turbojpeg::PixelFormat::RGBA)?;
        (
            frame.width.try_into()?,
            frame.height.try_into()?,
            frame.pixels,
        )
    } else {
        bail!("expected a PNG, WebP or JPEG snapshot")
    };
    for pixel in raw.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha < 255 {
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * alpha + 127) / 255) as u8;
            }
        }
    }
    let size = tiny_skia::IntSize::from_wh(w, h).context("invalid screenshot dimensions")?;
    Pixmap::from_vec(raw, size).context("invalid snapshot pixels")
}

type Pixel = PremultipliedColorU8;

// The pixmap already uses premultiplied channels. Compositing onto a
// white background therefore requires only the uncovered fraction.
fn rgb(p: Pixel) -> [f64; 3] {
    let background = f64::from(255 - p.alpha());
    [p.red(), p.green(), p.blue()].map(|v| f64::from(v) + background)
}

fn luma([r, g, b]: [f64; 3]) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

// Transform a single RGB difference vector, not the two entire frames.
// Normalize by the maximum distance between RGB cube vertices.
fn distance(a: Pixel, b: Pixel) -> f64 {
    let a = rgb(a);
    let b = rgb(b);
    let [r, g, b] = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let y = luma([r, g, b]);
    let i = 0.596 * r - 0.274 * g - 0.322 * b;
    let q = 0.211 * r - 0.523 * g + 0.312 * b;
    0.5053 * y * y + 0.299 * i * i + 0.1957 * q * q
}

// A changed edge sample is not necessarily a changed glyph. Only ignore
// it when two unchanged colors nearby bracket its luminance, and both
// have a local run of identical pixels in both frames. A single changed
// pixel on a flat fill or a shifted solid boundary remains a difference.
fn edge(a: &Pixmap, b: &Pixmap, x: u32, y: u32) -> bool {
    if a.width() != b.width() || a.height() != b.height() {
        return false;
    }
    let at = |p: &Pixmap, x: u32, y: u32| p.pixels()[(y * p.width() + x) as usize];
    let here = at(a, x, y);
    let center = luma(rgb(here));
    let mut equal = 0;
    let mut lower = false;
    let mut higher = false;
    for row in y.saturating_sub(1)..=(y + 1).min(a.height() - 1) {
        for col in x.saturating_sub(1)..=(x + 1).min(a.width() - 1) {
            if row == y && col == x {
                continue;
            }
            let neighbor = at(a, col, row);
            if neighbor == here {
                equal += 1;
                if equal >= 3 {
                    return false;
                }
                continue;
            }
            if neighbor != at(b, col, row) {
                continue;
            }
            let intensity = luma(rgb(neighbor));
            if intensity == center || intensity < center && lower || intensity > center && higher {
                continue;
            }
            let mut run = 0;
            for yy in row.saturating_sub(1)..=(row + 1).min(a.height() - 1) {
                for xx in col.saturating_sub(1)..=(col + 1).min(a.width() - 1) {
                    if at(a, xx, yy) == neighbor && at(b, xx, yy) == neighbor {
                        run += 1;
                    }
                }
            }
            if run >= 4 {
                lower |= intensity < center;
                higher |= intensity > center;
            }
        }
    }
    lower && higher
}

fn pixelmatch(a: &Pixmap, b: &Pixmap, threshold: f64, mut diff: Option<&mut Pixmap>) -> u64 {
    let threshold = threshold.powi(2) * 35201.146;
    let w = a.width().max(b.width());
    let h = a.height().max(b.height());
    let mut pixels = 0;
    for y in 0..h {
        for x in 0..w {
            let left = if x < a.width() { a.pixel(x, y) } else { None };
            let right = if x < b.width() { b.pixel(x, y) } else { None };
            let mut smooth = false;
            let changed = match (left, right) {
                (Some(first), Some(second))
                    if first != second && distance(first, second) > threshold =>
                {
                    smooth = edge(a, b, x, y) || edge(b, a, x, y);
                    !smooth
                }
                (None, Some(_)) | (Some(_), None) => true,
                _ => false,
            };
            if changed {
                pixels += 1;
            }
            if let Some(out) = &mut diff {
                let [r, g, b] = if changed {
                    [255, 0, 0]
                } else if smooth {
                    [255, 210, 0]
                } else {
                    let tone = left.or(right).map_or(255., |v| luma(rgb(v)));
                    [(230. + tone * 25. / 255.).round() as u8; 3]
                };
                out.pixels_mut()[(y * w + x) as usize] = Pixel::from_rgba(r, g, b, 255).unwrap();
            }
        }
    }
    pixels
}

impl PixelTolerance {
    pub fn validate(self) -> Result<()> {
        for ratio in [self.threshold, self.max_diff_pixel_ratio]
            .into_iter()
            .flatten()
        {
            ensure!(
                (0.0..=1.0).contains(&ratio),
                "threshold and maxDiffPixelRatio must be between 0 and 1"
            )
        }
        Ok(())
    }

    /// Compare two encoded still images. Different canvas dimensions
    /// always fail even if both images are completely transparent.
    pub fn compare(
        self,
        expected: &[u8],
        actual: &[u8],
        diagnostics: bool,
    ) -> Result<ScreenshotDifference> {
        self.compare_with(
            ScreenshotComparator::Pixelmatch,
            expected,
            actual,
            diagnostics,
        )
    }

    /// Apply the requested image metric. Both modes obey the same
    /// absolute and proportional limits. The YIQ threshold has no effect
    /// on SSIM-CIE94's perceptual cutoff.
    pub fn compare_with(
        self,
        comparator: ScreenshotComparator,
        expected: &[u8],
        actual: &[u8],
        diagnostics: bool,
    ) -> Result<ScreenshotDifference> {
        self.validate()?;
        let a = decode(expected).context("cannot decode expected snapshot")?;
        if expected == actual {
            let size = [a.width(), a.height()];
            return Ok(ScreenshotDifference {
                matches: true,
                expected: size,
                actual: size,
                pixels: 0,
                ratio: 0.,
                png: None,
            });
        }
        let b = decode(actual).context("cannot decode actual snapshot")?;
        let w = a.width().max(b.width());
        let h = a.height().max(b.height());
        dimensions(w, h)?;
        let total = u64::from(w) * u64::from(h);
        let mut diff = if diagnostics {
            Some(Pixmap::new(w, h).context("invalid difference image size")?)
        } else {
            None
        };
        let pixels = match comparator {
            ScreenshotComparator::SsimCie94 => ssim::compare(&a, &b, diff.as_mut()),
            ScreenshotComparator::Pixelmatch => {
                pixelmatch(&a, &b, self.threshold.unwrap_or(0.2), diff.as_mut())
            }
        };
        let ratio = pixels as f64 / total as f64;
        let allowed = self
            .max_diff_pixels
            .unwrap_or(if self.max_diff_pixel_ratio.is_none() {
                0
            } else {
                total
            });
        let matches = a.width() == b.width()
            && a.height() == b.height()
            && pixels <= allowed
            && ratio <= self.max_diff_pixel_ratio.unwrap_or(1.);
        let png = if !matches {
            diff.map(|p| p.encode_png()).transpose()?
        } else {
            None
        };
        Ok(ScreenshotDifference {
            matches,
            expected: [a.width(), a.height()],
            actual: [b.width(), b.height()],
            pixels,
            ratio,
            png,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Color;

    #[test]
    fn thresholds_and_combined_limits() -> Result<()> {
        let mut image = Pixmap::new(10, 10).unwrap();
        image.fill(Color::WHITE);
        let base = image.encode_png()?;
        image.pixels_mut()[2] = Pixel::from_rgba(255, 0, 0, 255).unwrap();
        image.pixels_mut()[4] = Pixel::from_rgba(254, 254, 254, 255).unwrap();
        let changed = image.encode_png()?;
        let mut tolerance = PixelTolerance::default();
        let summary = tolerance.compare(&base, &changed, true)?;
        assert!(!summary.matches);
        assert_eq!(summary.pixels, 1);
        assert_eq!(summary.ratio, 0.01);
        let diff = decode(summary.png.as_ref().unwrap())?;
        assert_eq!(diff.pixels()[2], image.pixels()[2]);
        tolerance.max_diff_pixel_ratio = Some(0.01);
        assert!(tolerance.compare(&base, &changed, false)?.matches);
        tolerance.max_diff_pixels = Some(0);
        assert!(!tolerance.compare(&base, &changed, false)?.matches);
        tolerance.threshold = Some(0.);
        assert_eq!(tolerance.compare(&base, &changed, false)?.pixels, 2);
        tolerance.threshold = Some(1.01);
        assert!(tolerance.compare(&base, &base, false).is_err());
        Ok(())
    }

    #[test]
    fn format_and_bounds() -> Result<()> {
        let mut p = Pixmap::new(12, 5).unwrap();
        p.fill(Color::from_rgba8(80, 160, 10, 255));
        let png = p.encode_png()?;
        let mut webp = vec![];
        image_webp::WebPEncoder::new(&mut webp).encode(
            p.data(),
            12,
            5,
            image_webp::ColorType::Rgba8,
        )?;
        let tolerance = PixelTolerance::default();
        assert!(tolerance.compare(&png, &webp, true)?.matches);
        let other = Pixmap::new(12, 6).unwrap().encode_png()?;
        let diff = tolerance.compare(&png, &other, true)?;
        assert!(!diff.matches);
        assert_eq!(diff.actual, [12, 6]);
        assert!(tolerance.compare(&png, b"invalid", false).is_err());
        let mut giant = png;
        giant[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(tolerance.compare(&giant, &giant, false).is_err());
        Ok(())
    }
}
