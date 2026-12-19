//! Live coordinate pointer. Use the same silhouette and optical profile as
//! the glass preview, with the native compositor providing the background.
//! No desktop sample, GPU initialization or window belongs to this painter.
use cyberhand_computer_use::cursor::PointerFrame;
use std::cell::RefCell;

type Color = [f32; 3];
const CYAN: Color = [20., 237., 255.];
const LILAC: Color = [204., 143., 255.];
const PEARL: Color = [245., 255., 255.];

fn bell(x: f32) -> f32 {
    (-x * x).exp2()
}

fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn rgba([r, g, b]: Color, coverage: f32) -> [u8; 4] {
    [r as u8, g as u8, b as u8, (255. * coverage).round() as u8]
}

// Reflect the arrow about its local axis. A rounded join at each vertex
// leaves the tip centered on the physical pixel at every DPI scale.
fn distance(x: f32, y: f32) -> f32 {
    let x = x.abs();
    let segment = |a: f32, b: f32, dx: f32, dy: f32| {
        let (u, v) = (x - a, y - b);
        let t = ((u * dx + v * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        let (u, v) = (u - dx * t, v - dy * t);
        u * u + v * v
    };
    let head = segment(0., -12., 8.2, 17.5).min(segment(8.2, 5.5, -6.3, -2.25));
    let stem = segment(1.9, 3.25, 0., 7.95).min(segment(1.9, 11.2, -1.9, 0.));
    let inside = (y + 12.) * 8.2 >= x * 17.5 && (y - 3.25) * 6.3 <= (x - 1.9).max(0.) * 2.25
        || x <= 1.9 && (3.25..=11.2).contains(&y);
    let length = head.min(stem).sqrt();
    (if inside { -length } else { length }) - 1.35
}

struct Sample {
    at: [i32; 2],
    outline: u8,
    cover: f32,
    tint: f32,
    edge: f32,
    specular: f32,
    wave: (f32, f32),
    scan: f32,
}

#[derive(Default)]
struct Shape {
    scale: f32,
    samples: Vec<Sample>,
}

impl Shape {
    // Cache just one monitor scale on this pointer's thread. Most pixels
    // in the 64 x 64 logical canvas are fully transparent. Discard them and
    // precompute the bevel, facets and spatial phase once per scale.
    fn build(scale: f32) -> Self {
        let mut samples = Vec::with_capacity((540. * scale * scale) as usize);
        let bound = |n: f32| (scale * n).ceil() as i32;
        for j in -bound(6.)..bound(31.) {
            for i in -bound(7.)..bound(25.) {
                let (u, v) = (i as f32 / scale, j as f32 / scale);
                let (x, y) = (u * 0.8660254 - v * 0.5, u * 0.5 + v * 0.8660254 - 13.35);
                let d = distance(x, y);
                let cover = smooth(0.5 - d * scale / 1.3);
                let shade = distance(x + 0.45, y - 1.45).max(0.);
                let shadow = 0.33 * bell(shade / 1.95);
                let rim = 0.77 * smooth(0.5 - (d - 0.88) * scale / 1.3);
                let outline = (255. * (rim + shadow * (1. - rim)) * (1. - cover)).round() as u8;
                if outline == 0 && cover == 0. {
                    continue;
                }
                let facet = x + 0.13 * y;
                samples.push(Sample {
                    at: [i, j],
                    outline,
                    cover,
                    tint: 0.22 + 0.32 * smooth((facet + 0.8) / 1.4),
                    edge: 0.22 + 0.49 * bell((d + 1.9) / 1.4),
                    specular: 0.32 * bell((facet + 0.54) / 0.68) + 0.84 * bell((d + 0.54) / 0.72),
                    wave: (0.24 * y + 0.19 * x).sin_cos(),
                    scan: y + 0.61 * x,
                });
            }
        }
        Self { scale, samples }
    }

    fn draw(&self, seconds: f32, mut blend: impl FnMut([i32; 2], [u8; 4])) {
        let (sin, cos) = (2.4 * seconds).sin_cos();
        let glint = 14. * (1.65 * seconds).sin();
        for p in &self.samples {
            if p.outline != 0 {
                blend(p.at, [8, 19, 70, p.outline]);
            }
            if p.cover == 0. {
                continue;
            }
            let wave = 0.5 + 0.5 * (p.wave.0 * cos - p.wave.1 * sin);
            let glass = mix(CYAN, LILAC, wave);
            let light = (p.specular + 0.36 * bell((p.scan - glint) / 2.6)).min(1.);
            // Factor the unknown backdrop out of the nested color mixes.
            // Its weight becomes transmission. Divide out opacity for the
            // straight-alpha interface so bright edges stay clear on black.
            let blue = p.tint * (1. - p.edge) * (1. - light);
            let color = p.edge * (1. - light);
            let opacity = blue + color + light;
            let face = std::array::from_fn(|i| {
                ([36., 79., 212.][i] * blue + glass[i] * color + PEARL[i] * light) / opacity
            });
            blend(p.at, rgba(face, p.cover * opacity));
        }
        blend([0, 0], rgba(PEARL, 1.));
    }
}

thread_local! {
    static SHAPE: RefCell<Shape> = RefCell::default();
}

pub fn paint(frame: &mut PointerFrame<'_>) {
    let scale = frame.scale;
    if let Some(([x, y], age)) = frame.press {
        let remaining = 1. - age.as_secs_f32() / 0.55;
        let r = 2. + 23. * (1. - remaining * remaining);
        let radius = ((r + 6.) * scale).ceil() as i32;
        let color = mix(CYAN, LILAC, 0.5 + 0.5 * (0.18 * r).sin());
        // Anchor the ring on the click. If the pointer has already left
        // the effect's bounds, skip the offscreen scan entirely.
        let limit = (32. * scale) as i32;
        for j in (y - radius).max(-limit)..=(y + radius).min(limit - 1) {
            for i in (x - radius).max(-limit)..=(x + radius).min(limit - 1) {
                let (u, v) = ((i - x) as f32, (j - y) as f32);
                let d = (u * u + v * v).sqrt() / scale - r;
                if d.abs() > 6. {
                    continue;
                }
                let glow = 0.43 * bell(d / 3.6) + 0.35 * smooth(0.5 - (d.abs() - 1.) * scale / 1.3);
                let rim = 0.91 * smooth(0.5 - ((d + 0.35).abs() - 0.56) * scale / 1.3);
                frame.blend(
                    [i, j],
                    rgba(
                        mix(color, PEARL, rim),
                        remaining * (glow + (1. - glow) * rim),
                    ),
                );
            }
        }
    }
    SHAPE.with_borrow_mut(|shape| {
        if scale != shape.scale {
            *shape = Shape::build(scale);
        }
        shape.draw(frame.elapsed.as_secs_f32(), |at, rgba| {
            frame.blend(at, rgba)
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowing_highlights_keep_a_fixed_opaque_contact_and_translucent_facets() {
        for scale in [1., 1.25, 1.5, 1.75, 2., 3.] {
            let shape = Shape::build(scale);
            let draw = |time| {
                let mut pixels = Vec::new();
                shape.draw(time, |at, rgba| pixels.push((at, rgba)));
                pixels
            };
            let a = draw(0.);
            let b = draw(0.65);
            assert_eq!(a.last(), Some(&([0, 0], [245, 255, 255, 255])));
            assert_eq!(a.last(), b.last());
            assert_eq!(a.len(), b.len());
            assert!(a.iter().zip(&b).all(|(a, b)| a.0 == b.0));
            assert!(a.iter().zip(&b).filter(|(a, b)| a.1 != b.1).count() > 80);
            assert!(
                a.iter()
                    .filter(|(_, p)| (90..200).contains(&p[3]) && p[2] > 170)
                    .count()
                    > 25
            );
            assert!(shape.samples.len() < (900. * scale * scale) as usize);
        }
    }
}
