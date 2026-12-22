//! Generate a Windows shortcut icon in OUT_DIR. This module also compiles
//! directly with rustc so a release can build the icon independently.
use std::{env, fs, path::PathBuf};

const SIZES: [usize; 10] = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];

fn pointer(x: f32, y: f32) -> f32 {
    // Fold the arrow along its tilted stem. Rounding the tip, shoulders
    // and tail by the same small radius keeps the notches open at 16 px.
    let u = (0.855 * x - 0.519 * y).abs();
    let v = 0.519 * x + 0.855 * y;
    let segment = |(ax, ay): (f32, f32), (bx, by): (f32, f32)| {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((u - ax) * dx + (v - ay) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (u - ax - t * dx).powi(2) + (v - ay - t * dy).powi(2)
    };
    let tip = (0., -10.8);
    let wing = (7.2, 4.8);
    let notch = (1.75, 2.8);
    let tail = (1.75, 9.8);
    let head = (v - tip.1) * wing.0 >= u * (wing.1 - tip.1)
        && v <= notch.1 + (u - notch.0).max(0.) * (wing.1 - notch.1) / (wing.0 - notch.0);
    let stem = u <= tail.0 && (notch.1..=tail.1).contains(&v);
    if head || stem {
        return -1.;
    }
    segment(tip, wing)
        .min(segment(wing, notch))
        .min(segment(notch, tail))
        .min(segment(tail, (0., tail.1)))
        .sqrt()
        - 0.8
}

// Rasterize each size independently in a 32-unit square. Only the one-pixel
// coverage ramps at the edges blend the black pointer and ice-blue tile.
fn pixel(x: usize, y: usize, size: usize) -> [u8; 4] {
    let scale = size as f32 / 32.;
    let x = (x as f32 + 0.5) / scale - 16.;
    let y = (y as f32 + 0.5) / scale - 16.;
    let edge = (x.powi(4) + y.powi(4)).sqrt().sqrt() - 16.;
    let alpha = ((0.5 - edge * scale) * 255.).round() as u8;
    if alpha == 0 {
        return [0; 4];
    }
    let blue = (0.5 + pointer(x + 0.7, y + 0.3) * scale).clamp(0., 1.);
    // Windows stores straight-alpha BGRA with blue in the low byte.
    let [b, g, r] = [255., 222., 141.].map(|v| (v * blue).round() as u8);
    [b, g, r, alpha]
}

pub fn main() {
    let mut bytes = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut offset = 6 + 16 * SIZES.len();
    for size in SIZES {
        // An ICO directory entry uses zero to encode a 256-pixel dimension.
        // The one-bit transparency mask starts each row on a DWORD boundary.
        let length = 40 + size * (4 * size + 4 * size.div_ceil(32));
        bytes.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        bytes.extend((length as u32).to_le_bytes());
        bytes.extend((offset as u32).to_le_bytes());
        offset += length;
    }
    for size in SIZES {
        // BITMAPINFOHEADER counts both the colour bitmap and the mask in
        // its height. Both planes are stored bottom-up, with MSB-first bits
        // in the mask for readers that ignore the alpha channel.
        bytes.extend(40u32.to_le_bytes());
        bytes.extend((size as u32).to_le_bytes());
        bytes.extend((2 * size as u32).to_le_bytes());
        bytes.extend([1, 0, 32, 0]);
        bytes.extend([0; 24]);
        let stride = 4 * size.div_ceil(32);
        let mut mask = vec![0u8; stride * size];
        for row in 0..size {
            for x in 0..size {
                let bgra = pixel(x, size - 1 - row, size);
                if bgra[3] == 0 {
                    mask[row * stride + x / 8] |= 0x80 >> (x % 8);
                }
                bytes.extend(bgra);
            }
        }
        bytes.extend(mask);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("CyberHand.ico"), bytes).expect("write CyberHand.ico");
}
