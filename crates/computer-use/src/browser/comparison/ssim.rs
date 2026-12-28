//! Compare local structure only where colors differ perceptibly.
//! A summed-area table for a full screenshot would require fifteen
//! accumulators per pixel. Instead build one small tile at a time,
//! including a border so a tile edge never changes the score.
use super::{Pixel, Pixmap, rgb};
use std::sync::LazyLock;

const BLOCK: u32 = 128;
const RADIUS: u32 = 15;
const SIDE: usize = (BLOCK + 2 * RADIUS + 1) as usize;
// Every sum fits in u32, including the products of two channels.
const _: () = assert!(SIDE * SIDE * 255 * 255 < u32::MAX as usize);
type Color = [u8; 3];
type Moments = [[u32; 5]; 3];

static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let c = i as f64 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    })
});

// sRGB to Lab with a D65 white point. Below the CIELAB transition
// use the tangent of the cube-root curve to keep black well defined.
fn lab(color: Color) -> [f64; 3] {
    let [r, g, b] = color.map(|c| LINEAR[c as usize]);
    let transfer = |v: f64| {
        let t: f64 = 6. / 29.;
        if v > t.powi(3) {
            v.cbrt()
        } else {
            v / (3. * t * t) + 4. / 29.
        }
    };
    let x = transfer((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.950489);
    let y = transfer(0.2126 * r + 0.7152 * g + 0.0722 * b);
    let z = transfer((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.088840);
    [116. * y - 16., 500. * (x - y), 200. * (y - z)]
}

// CIE94 is directional. Use the captured color for the graphic-arts
// chroma and hue weights. Compare squared distances at one JND.
fn perceptible(actual: Color, expected: Color) -> bool {
    let [l, a, b] = lab(actual);
    let [m, c, d] = lab(expected);
    let chroma = a.hypot(b);
    let dc = chroma - c.hypot(d);
    let dh2 = ((a - c).powi(2) + (b - d).powi(2) - dc * dc).max(0.);
    (l - m).powi(2) + (dc / (1. + 0.045 * chroma)).powi(2) + dh2 / (1. + 0.015 * chroma).powi(2)
        > 1.
}

fn color(p: &Pixmap, x: u32, y: u32) -> Color {
    if x >= p.width() || y >= p.height() {
        return [255; 3];
    }
    rgb(p.pixels()[(y * p.width() + x) as usize]).map(|v| v as u8)
}

struct Pair<'a> {
    expected: &'a Pixmap,
    actual: &'a Pixmap,
    w: u32,
    h: u32,
}

impl Pair<'_> {
    // The alternating border has identical statistics in both inputs
    // and keeps edge windows the same size as interior windows.
    fn samples(&self, x: u32, y: u32) -> (Color, Color) {
        if x >= self.w || y >= self.h {
            let mark = if (x ^ y) & 1 == 0 {
                [255, 0, 255]
            } else {
                [0, 255, 0]
            };
            (mark, mark)
        } else {
            (color(self.actual, x, y), color(self.expected, x, y))
        }
    }

    fn fill(&self, table: &mut Vec<Moments>, x: u32, y: u32) {
        table.resize(SIDE * SIDE, [[0; 5]; 3]);
        let width = BLOCK.min(self.w - x) + 2 * RADIUS;
        let height = BLOCK.min(self.h - y) + 2 * RADIUS;
        for v in 0..height {
            let mut row = [[0; 5]; 3];
            for u in 0..width {
                let (a, b) =
                    self.samples((x + u).wrapping_sub(RADIUS), (y + v).wrapping_sub(RADIUS));
                let cell = (v as usize + 1) * SIDE + u as usize + 1;
                let above = table[cell - SIDE];
                for k in 0..3 {
                    let (a, b) = (u32::from(a[k]), u32::from(b[k]));
                    for (j, value) in [a, b, a * a, b * b, a * b].into_iter().enumerate() {
                        row[k][j] += value;
                        table[cell][k][j] = row[k][j] + above[k][j];
                    }
                }
            }
        }
    }
}

fn region(table: &[Moments], x: u32, y: u32, radius: u32) -> Moments {
    let start = (y + RADIUS - radius) as usize * SIDE + (x + RADIUS - radius) as usize;
    let size = (2 * radius + 1) as usize;
    let bottom = start + size * SIDE;
    std::array::from_fn(|c| {
        std::array::from_fn(|j| {
            let at = |i: usize| table[i][c][j];
            (at(bottom + size) - at(bottom)) - (at(start + size) - at(start))
        })
    })
}

fn smooth(table: &[Moments], x: u32, y: u32) -> bool {
    // For nine samples, 9*sum(v²) == sum(v)² iff all are identical.
    // A solid patch in either image makes this a real color change.
    let patch = region(table, x, y, 1);
    if (0..2).any(|i| patch.iter().all(|v| 9 * v[i + 2] == v[i] * v[i])) {
        return false;
    }
    let n = f64::from((2 * RADIUS + 1).pow(2));
    let score = region(table, x, y, RADIUS).map(|values| {
        let [a, b, aa, bb, ab] = values.map(|v| f64::from(v) / n);
        let brightness = (2. * a * b + 2.55_f64.powi(2)) / (a * a + b * b + 2.55_f64.powi(2));
        let structure =
            (2. * (ab - a * b) + 7.65_f64.powi(2)) / (aa - a * a + bb - b * b + 7.65_f64.powi(2));
        brightness * structure
    });
    score.iter().sum::<f64>() >= 3. * 0.99
}

pub(super) fn compare(expected: &Pixmap, actual: &Pixmap, mut output: Option<&mut Pixmap>) -> u64 {
    let w = actual.width().max(expected.width());
    let h = actual.height().max(expected.height());
    let images = Pair {
        expected,
        actual,
        w,
        h,
    };
    let mut table = Vec::new();
    let mut differences = 0;
    for y0 in (0..h).step_by(BLOCK as usize) {
        for x0 in (0..w).step_by(BLOCK as usize) {
            let mut ready = false;
            for y in y0..(y0 + BLOCK).min(h) {
                for x in x0..(x0 + BLOCK).min(w) {
                    let (a, b) = images.samples(x, y);
                    let ink = if a == b || !perceptible(a, b) {
                        if output.is_none() {
                            continue;
                        }
                        let [r, g, b] = a.map(u32::from);
                        let gray = (77 * r + 150 * g + 29 * b + 128) >> 8;
                        [((2295 + gray) / 10) as u8; 3]
                    } else {
                        if !ready {
                            images.fill(&mut table, x0, y0);
                            ready = true;
                        }
                        if smooth(&table, x - x0, y - y0) {
                            [255, 255, 0]
                        } else {
                            differences += 1;
                            [255, 0, 0]
                        }
                    };
                    if let Some(out) = &mut output {
                        let [r, g, b] = ink;
                        out.pixels_mut()[(y * w + x) as usize] =
                            Pixel::from_rgba(r, g, b, 255).unwrap();
                    }
                }
            }
        }
    }
    differences
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{PixelTolerance, ScreenshotComparator};

    #[test]
    fn structure_and_color_across_tile_boundaries() -> anyhow::Result<()> {
        let mode = ScreenshotComparator::SsimCie94;
        let mut ref_image = Pixmap::new(273, 262).unwrap();
        let gray = |n| Pixel::from_rgba(n, n, n, 255).unwrap();
        // A sharp checkerboard has a large local variance, so changing
        // one sample by a few levels does not change its structure.
        for (i, pixel) in ref_image.pixels_mut().iter_mut().enumerate() {
            *pixel = if i % 2 == 0 { gray(15) } else { gray(240) };
        }
        let baseline = ref_image.encode_png()?;
        let mut changed = ref_image.clone();
        for i in [0, 127, 128, 129, 255, 256, 261] {
            changed.pixels_mut()[i * 273 + i] = gray(35);
        }
        let t = PixelTolerance {
            threshold: Some(0.),
            ..Default::default()
        };
        assert!(
            t.compare_with(mode, &baseline, &changed.encode_png()?, true)?
                .matches
        );
        assert!(!t.compare(&baseline, &changed.encode_png()?, false)?.matches);
        // Change a square spanning the horizontal and vertical tile
        // boundaries. The complete output must agree with a crop that
        // moves the same square to the interior of a tile.
        for y in 112..145 {
            for x in 112..145 {
                changed.pixels_mut()[y * 273 + x] = gray(100);
            }
        }
        let result = t.compare_with(mode, &baseline, &changed.encode_png()?, true)?;
        let crop = tiny_skia::IntRect::from_xywh(80, 80, 96, 96).unwrap();
        let cropped = t.compare_with(
            mode,
            &ref_image.clone_rect(crop).unwrap().encode_png()?,
            &changed.clone_rect(crop).unwrap().encode_png()?,
            false,
        )?;
        assert_eq!(result.pixels, cropped.pixels);
        assert_eq!(result.pixels, 33 * 33);
        let diff = Pixmap::decode_png(&result.png.unwrap())?;
        assert_eq!(diff.pixel(127, 127).unwrap().green(), 0);
        assert_eq!(diff.pixel(256, 256).unwrap().green(), 255);
        assert_eq!(diff.pixel(256, 256).unwrap().blue(), 0);
        Ok(())
    }

    #[test]
    fn perceptual_cutoff_and_solid_regions() -> anyhow::Result<()> {
        let mode = ScreenshotComparator::SsimCie94;
        let mut canvas = Pixmap::new(160, 160).unwrap();
        let image = |p: &mut Pixmap, n| {
            p.fill(tiny_skia::Color::from_rgba8(n, n, n, 255));
            p.encode_png()
        };
        let white = image(&mut canvas, 255)?;
        let near = image(&mut canvas, 254)?;
        let gray = image(&mut canvas, 245)?;
        let t = PixelTolerance::default();
        assert!(t.compare_with(mode, &white, &near, false)?.matches);
        assert!(t.compare(&white, &gray, false)?.matches);
        let comparison = t.compare_with(mode, &white, &gray, false)?;
        assert!(!comparison.matches);
        assert_eq!(comparison.pixels, 158 * 158);
        assert!(
            PixelTolerance {
                max_diff_pixel_ratio: Some(1.),
                ..t
            }
            .compare_with(mode, &white, &gray, false)?
            .matches
        );
        Ok(())
    }
}
