//! Release-only, model-free measurements on a repeatable in-memory desktop.
//! There is no capture, screen input or network traffic in this benchmark.
#[cfg(not(debug_assertions))]
use super::*;
use openh264::formats::BgraSliceU8;
#[cfg(not(debug_assertions))]
use openh264::formats::{YUVBuffer, YUVSource};
#[cfg(not(debug_assertions))]
use std::hint::black_box;

// The codec accepts even dimensions. This uses a reusable padded BGRA image
// so the library converter remains an independent reference on odd displays.
pub(super) fn padded<'a>(
    pixels: &'a [u8],
    w: usize,
    h: usize,
    scratch: &'a mut [u8],
) -> BgraSliceU8<'a> {
    if w.is_multiple_of(2) && h.is_multiple_of(2) {
        return BgraSliceU8::new(pixels, (w, h));
    }
    let width = w.next_multiple_of(2);
    let stride = width * 4;
    for (src, dst) in pixels
        .chunks_exact(w * 4)
        .zip(scratch.chunks_exact_mut(stride))
    {
        dst[..src.len()].copy_from_slice(src);
        if width != w {
            dst[src.len()..].copy_from_slice(&src[src.len() - 4..]);
        }
    }
    if !h.is_multiple_of(2) {
        scratch.copy_within((h - 1) * stride..h * stride, h * stride);
    }
    BgraSliceU8::new(scratch, (width, h.next_multiple_of(2)))
}

#[cfg(not(debug_assertions))]
fn report(label: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1e3;
    eprintln!(
        "{label} n={} p50={:.3}ms p95={:.3}ms",
        samples.len(),
        percentile(50),
        percentile(95)
    );
}

#[cfg(not(debug_assertions))]
#[test]
#[ignore = "run with cargo test --release -p cyberhand-cli --lib video::benchmark -- --ignored --nocapture"]
fn bgra_to_i420() {
    for (w, h, content) in [
        (1920usize, 1080usize, "mixed"),
        (2560, 1600, "mixed"),
        (3840, 2160, "mixed"),
        (1919, 1079, "mixed"),
        (1920, 1080, "editor"),
        (3840, 2160, "editor"),
    ] {
        let (width, height) = (w.next_multiple_of(2), h.next_multiple_of(2));
        let mut pixels: Vec<u8> = (0..w * h * 4).map(|i| (i ^ (i >> 9)) as u8).collect();
        if content == "editor" {
            // A flat toolbar and sidebar, with short and long rows of thin
            // strokes separated by blank space in the editing surface.
            for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % w, i / w);
                *pixel = if x < w / 6 || y < h / 12 {
                    [48, 38, 37, 255]
                } else if (y % 24) < 14
                    && (x % 9) < 7
                    && x < w / 3 + (y / 24 * 853) % (w / 2)
                    && ((x * 73 + y * 19) % 7) < 2
                {
                    [230, 215, 200, 255]
                } else {
                    [27, 22, 20, 255]
                };
            }
        }
        let mut scratch = vec![
            0u8;
            if w == width && h == height {
                0
            } else {
                width * height * 4
            }
        ];
        let mut reference = YUVBuffer::new(width, height);
        let mut image = I420::new(w, h);
        let mut timings = [Vec::new(), Vec::new()];
        for i in 0..52 {
            // Switch the order each time to balance cache state and clock
            // changes. Exclude initialization and the first four passes.
            for method in [i % 2, 1 - i % 2] {
                let start = Instant::now();
                if method == 0 {
                    reference.read_bgra8(padded(black_box(&pixels), w, h, &mut scratch));
                    black_box((reference.y(), reference.u(), reference.v()));
                } else {
                    let output = image.convert(black_box(&pixels)).unwrap();
                    black_box((output.y(), output.u(), output.v()));
                }
                let duration = start.elapsed();
                if i >= 4 {
                    timings[method].push(duration);
                }
            }
        }
        let output = image.convert(&pixels).unwrap();
        assert!(
            reference.y() == output.y()
                && reference.u() == output.u()
                && reference.v() == output.v()
        );
        for (label, times) in ["library", "native"].into_iter().zip(timings) {
            report(&format!("{w}x{h} {content} {label}"), times);
        }
    }
}
