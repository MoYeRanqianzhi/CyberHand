//! The encoder borrows a native screen surface directly. The RTC writer
//! requests one access unit at a time, so a slow peer cannot build a queue
//! of stale frames or force a reference frame to be discarded mid-stream.
use crate::desktop::{Display, Point, ScreenCapture};
use anyhow::{Context, Result, ensure};
use openh264::{
    OpenH264API, Timestamp,
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile,
        RateControlMode, UsageType,
    },
};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::MissedTickBehavior,
};
use webrtc::{
    media::Sample, track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

const FPS: u32 = 15;
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);

#[cfg(test)]
mod benchmark;
mod i420;
use i420::I420;

struct Video {
    encoder: Encoder,
    yuv: I420,
}

impl Video {
    fn new([w, h]: Point) -> Result<Self> {
        // Never silently resize a desktop. Absolute command coordinates
        // and inspect results must continue to refer to its physical pixels.
        ensure!(
            w.min(h) >= 16 && w.max(h) <= 3840 && w.min(h) <= 2160,
            "Skydive requires a desktop between 16×16 and 3840×2160 (or portrait). Use single or on-demand screenshots for this display"
        );
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .bitrate(BitRate::from_bps(2_500_000))
            .max_frame_rate(FrameRate::from_hz(FPS as f32))
            .rate_control_mode(RateControlMode::Bitrate)
            .profile(Profile::Baseline)
            .complexity(Complexity::Low)
            .adaptive_quantization(false)
            .background_detection(false)
            .num_threads(1)
            .skip_frames(true)
            .intra_frame_period(IntraFramePeriod::from_num_frames(FPS));
        Ok(Self {
            encoder: Encoder::with_api_config(OpenH264API::from_source(), config)?,
            yuv: I420::new(w as usize, h as usize),
        })
    }

    fn encode(&mut self, pixels: &[u8], elapsed: Duration) -> Result<Vec<u8>> {
        let frame = self.yuv.convert(pixels)?;
        let timestamp = Timestamp::from_millis(elapsed.as_millis() as u64);
        // OpenH264 already groups parameter sets and slices by picture.
        // A rate-control skip is an empty access unit, never an RTP sample.
        Ok(self.encoder.encode_at(&frame, timestamp)?.to_vec())
    }
}

pub(super) async fn stream(
    display: Display,
    track: &TrackLocalStaticSample,
    frames: &Cell<usize>,
) -> Result<super::Finish> {
    let (request, mut work) = mpsc::channel::<oneshot::Sender<Vec<u8>>>(1);
    let worker = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut screen = ScreenCapture::for_display(&display)?;
        let mut video = Video::new(screen.size())?;
        let start = Instant::now();
        // COM/GDI and X11 state stay on one thread. Dropping the stream
        // wakes blocking_recv immediately and cancels any unsent request.
        while let Some(reply) = work.blocking_recv() {
            if reply.is_closed() {
                break;
            }
            let data = video.encode(screen.frame()?, start.elapsed())?;
            if reply.send(data).is_err() {
                break;
            }
        }
        Ok(())
    });
    let mut clock = tokio::time::interval(PERIOD);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last = None;
    loop {
        clock.tick().await;
        let (reply, frame) = oneshot::channel();
        if request.send(reply).await.is_err() {
            break;
        }
        let Ok(data) = frame.await else { break };
        if data.is_empty() {
            continue;
        }
        let now = Instant::now();
        let duration = last.replace(now).map_or(PERIOD, |t| now.duration_since(t));
        track
            .write_sample(&Sample {
                data: data.into(),
                duration,
                ..Default::default()
            })
            .await?;
        frames.set(frames.get() + 1);
    }
    worker.await.context("screen encoder thread failed")??;
    anyhow::bail!("screen encoder disconnected")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::{
        decoder::Decoder,
        formats::{YUVBuffer, YUVSource},
    };

    #[test]
    fn exact_planes_across_vector_boundaries_and_unaligned_rows() -> Result<()> {
        // Changing the offset and stride exercises unaligned rows. Prefixes
        // below one vector run the scalar path even on machines with AVX2.
        let mut state = 0x7682_b7d1u32;
        for w in 1usize..=65 {
            for h in [1, 2, 3, 4, 17] {
                let offset = (w + h * 7) % 32;
                let mut storage = vec![0; offset + 4 * w * h];
                let pixels = &mut storage[offset..];
                let mut scratch = vec![0; w.next_multiple_of(2) * h.next_multiple_of(2) * 4];
                let mut image = I420::new(w, h);
                for _ in 0..2 {
                    for byte in &mut *pixels {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        *byte = state as u8;
                    }
                    let expected =
                        YUVBuffer::from_bgra8_source(benchmark::padded(pixels, w, h, &mut scratch));
                    let actual = image.convert(pixels)?;
                    assert_eq!(actual.dimensions(), expected.dimensions());
                    assert_eq!(actual.strides(), expected.strides());
                    assert_eq!(actual.y(), expected.y(), "Y at {w}×{h}");
                    assert_eq!(actual.u(), expected.u(), "U at {w}×{h}");
                    assert_eq!(actual.v(), expected.v(), "V at {w}×{h}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn solid_colors_use_limited_range_and_ignore_alpha() -> Result<()> {
        let mut frame = I420::new(33, 3);
        for (bgr, y, u, v) in [
            ([0, 0, 0], 16, 128, 128),
            ([255, 255, 255], 235, 128, 128),
            ([255, 0, 0], 40, 239, 110),
            ([0, 255, 0], 144, 54, 34),
            ([0, 0, 255], 81, 90, 239),
        ] {
            let mut pixels = [0u8; 33 * 3 * 4];
            for (i, px) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[..3].copy_from_slice(&bgr);
                px[3] = if i.is_multiple_of(2) { 0 } else { 255 };
            }
            let image = frame.convert(&pixels)?;
            assert!(image.y().iter().all(|&p| p == y));
            assert!(image.u().iter().all(|&p| p == u));
            assert!(image.v().iter().all(|&p| p == v));
        }
        Ok(())
    }

    #[test]
    fn single_pixel_glyphs_survive_encoding_across_block_boundaries() -> Result<()> {
        // Place the stem and crossbars of a 5×7 E over SIMD and codec block
        // boundaries. Check the counters and the background as well as ink.
        let (w, h) = (319usize, 179usize);
        let mut pixels = vec![255; w * h * 4];
        let glyph = [0b11111, 1, 1, 0b01111, 1, 1, 0b11111];
        for start in [13, 31, 157, 313] {
            for (row, mask) in glyph.into_iter().enumerate() {
                for col in 0..5 {
                    if mask & (1 << col) != 0 {
                        let i = ((row + 15) * w + start + col) * 4;
                        pixels[i..i + 3].fill(0);
                    }
                }
            }
        }
        let mut decoder = Decoder::new()?;
        let bytes = Video::new([w as i32, h as i32])?.encode(&pixels, Duration::ZERO)?;
        let image = decoder.decode(&bytes)?.context("missing glyph frame")?;
        for row in 14..23 {
            for col in 0..w {
                let sample = image.y()[row * image.strides().0 + col];
                let ink = pixels[4 * (row * w + col)] == 0;
                assert!(
                    if ink { sample < 80 } else { sample > 175 },
                    "at ({col}, {row}): {sample}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn decodes_bgra_in_order_and_pads_only_the_far_edges() -> Result<()> {
        for (w, h) in [(96, 64), (95, 64), (96, 63), (95, 63)] {
            let mut video = Video::new([w, h])?;
            let mut input = vec![0u8; (w * h * 4) as usize];
            for (i, pixel) in input.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                pixel[if i < (w * h / 2) as usize { 2 } else { 0 }] = 255;
            }
            let bytes = video.encode(&input, Duration::ZERO)?;
            let mut decoder = Decoder::new()?;
            let image = decoder.decode(&bytes)?.context("missing keyframe")?;
            assert_eq!(image.dimensions(), (96, 64));
            let mut rgb = vec![0; 96 * 64 * 3];
            image.write_rgb8(&mut rgb);
            assert!(rgb[0] > 180 && rgb[2] < 50);
            let end = rgb.len();
            assert!(rgb[end - 1] > 180 && rgb[end - 3] < 50);
        }
        Ok(())
    }

    #[test]
    fn refuses_unmapped_dimensions_and_short_frames() -> Result<()> {
        for size in [[0, 10], [-1, 64], [3841, 2160], [2161, 2161]] {
            assert!(Video::new(size).is_err());
        }
        assert!(Video::new([64, 64])?.encode(&[0; 16], PERIOD).is_err());
        Ok(())
    }
}
