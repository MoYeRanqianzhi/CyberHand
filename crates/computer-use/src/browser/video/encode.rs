//! Encoders and the browser transport do not share an executor. Only a
//! bounded number of JPEG frames may wait for a slow codec. Use elapsed
//! time, not frame count, for duration and the positions of later frames.
use super::{Config, Event, Movie, Sample};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusty_vp9::{Vp9Encoder, Vp9EncoderConfig};
use std::sync::mpsc::Receiver;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

fn resize(input: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let header = turbojpeg::read_header(input)?;
    ensure!(
        header.width <= 16384
            && header.height <= 16384
            && header.width * header.height <= 16_777_216,
        "screencast frame too large"
    );
    let image = turbojpeg::decompress(input, turbojpeg::PixelFormat::RGBA)?;
    if image.width == width && image.height == height {
        return Ok(image.pixels);
    }
    // Fit without distorting the viewport. Device scale and the visible
    // viewport can change during recording while the track size is fixed.
    let w = image.width as f32;
    let h = image.height as f32;
    let scale = (width as f32 / w).min(height as f32 / h);
    let data = tiny_skia::PixmapRef::from_bytes(&image.pixels, w as u32, h as u32)
        .context("invalid image")?;
    let mut pixmap =
        Pixmap::new(width as u32, height as u32).context("invalid video dimensions")?;
    pixmap.fill(tiny_skia::Color::BLACK);
    let transform = Transform::from_scale(scale, scale).post_translate(
        (width as f32 - w * scale) * 0.5,
        (height as f32 - h * scale) * 0.5,
    );
    pixmap.draw_pixmap(
        0,
        0,
        data,
        &PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        },
        transform,
        None,
    );
    Ok(pixmap.take())
}

// Both encoders take 8-bit, limited-range I420. Compute one chroma
// sample for the average of each 2×2 block using BT.601 coefficients.
fn i420(rgba: &[u8], width: usize, height: usize) -> [Vec<u8>; 3] {
    let size = width * height;
    let mut y = vec![0; size];
    let mut u = vec![0; size / 4];
    let mut v = vec![0; size / 4];
    for row in (0..height).step_by(2) {
        for col in (0..width).step_by(2) {
            let offset = row * width + col;
            let mut cb = 0;
            let mut cr = 0;
            for index in [offset, offset + 1, offset + width, offset + width + 1] {
                let p = &rgba[index * 4..][..3];
                let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                y[index] = (16 + ((66 * r + 129 * g + 25 * b + 128) >> 8)) as u8;
                cb += -38 * r - 74 * g + 112 * b;
                cr += 112 * r - 94 * g - 18 * b;
            }
            let idx = row / 2 * (width / 2) + col / 2;
            u[idx] = (128 + ((cb + 512) >> 10)) as u8;
            v[idx] = (128 + ((cr + 512) >> 10)) as u8;
        }
    }
    [y, u, v]
}

pub(super) fn encode(cfg: Config, rx: Receiver<Event>) -> Result<Movie> {
    let Config {
        width, height, fps, ..
    } = cfg;
    let mut av1 = cfg
        .mp4
        .then(|| super::av1::Encoder::new(&cfg))
        .transpose()?;
    let mut vp9 = Vp9Encoder::default();
    if !cfg.mp4 {
        vp9.configure(&Vp9EncoderConfig {
            crf: Some(25),
            speed: Some(6),
            lag: Some(0),
            fps: Some(fps as f64),
            keyframe_interval: Some(fps * 5),
            ..Default::default()
        })?;
    }
    let mut movie = Movie {
        width,
        height,
        fps,
        samples: vec![],
        duration: 0,
    };
    let mut bytes = 0;
    let mut previous = String::new();
    let mut last = 0;
    while let Ok(event) = rx.recv() {
        let (ms, frame) = match event {
            Event::Frame { ms, jpeg } => (ms, jpeg),
            Event::Finish(ms) => {
                ensure!(
                    !movie.samples.is_empty(),
                    "the browser produced no video frames"
                );
                movie.duration = ms.max(last + (1000 / fps) as u64);
                return Ok(movie);
            }
        };
        if !movie.samples.is_empty() && (ms <= last || frame == previous) {
            continue;
        }
        let jpeg = STANDARD.decode(&frame)?;
        previous = frame;
        let rgba = resize(&jpeg, width, height)?;
        let planes = i420(&rgba, width, height);
        last = if movie.samples.is_empty() { 0 } else { ms };
        let sample = if let Some(av1) = &mut av1 {
            av1.frame(last, planes)?
        } else {
            let [y, u, v] = planes;
            vp9.push_frame(
                [&y, &u, &v],
                [width, width / 2, width / 2],
                width as u32,
                height as u32,
            )?;
            let packet = vp9.next_packet().context("VP9 encoder produced no frame")?;
            Sample {
                ms: last,
                key: packet.keyframe,
                data: packet.data,
            }
        };
        bytes += sample.data.len();
        ensure!(
            bytes <= 60 << 20 && movie.samples.len() < 216_000,
            "video exceeds the recording limit"
        );
        movie.samples.push(sample);
    }
    anyhow::bail!("video recording cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limited_range_and_chroma() {
        let solid = |c: [u8; 4]| i420(&c.repeat(4), 2, 2);
        assert_eq!(solid([0, 0, 0, 255]), [vec![16; 4], vec![128], vec![128]]);
        assert_eq!(solid([255; 4]), [vec![235; 4], vec![128], vec![128]]);
        assert_eq!(solid([255, 0, 0, 255]), [vec![82; 4], vec![90], vec![240]]);
    }
}
