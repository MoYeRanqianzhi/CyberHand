//! The encoder borrows a native screen surface directly. The RTC writer
//! requests one access unit at a time, so a slow peer cannot build a queue
//! of stale frames or force a reference frame to be discarded mid-stream.
use crate::desktop::{Point, ScreenCapture};
use anyhow::{Context, Result, ensure};
use openh264::{
    OpenH264API, Timestamp,
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile,
        RateControlMode, UsageType,
    },
    formats::{BgraSliceU8, YUVBuffer},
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

struct Video {
    encoder: Encoder,
    source: (usize, usize),
    yuv: YUVBuffer,
    padding: Vec<u8>,
}

impl Video {
    fn new([w, h]: Point) -> Result<Self> {
        // Never silently resize a desktop. Absolute command coordinates
        // and inspect results must continue to refer to its physical pixels.
        ensure!(
            w.min(h) >= 16 && w.max(h) <= 3840 && w.min(h) <= 2160,
            "Skydive requires a desktop between 16×16 and 3840×2160 (or portrait). Use single or on-demand screenshots for this display"
        );
        let (w, h) = (w as usize, h as usize);
        let (width, height) = (w.next_multiple_of(2), h.next_multiple_of(2));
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
            source: (w, h),
            yuv: YUVBuffer::new(width, height),
            padding: if (width, height) == (w, h) {
                Vec::new()
            } else {
                vec![0; width * height * 4]
            },
        })
    }

    fn encode(&mut self, pixels: &[u8], elapsed: Duration) -> Result<Vec<u8>> {
        let (w, h) = self.source;
        ensure!(pixels.len() == w * h * 4, "unexpected screen buffer size");
        let (width, height) = (w.next_multiple_of(2), h.next_multiple_of(2));
        let bgra = if self.padding.is_empty() {
            pixels
        } else {
            // I420 shares chroma over 2x2 blocks. Repeat the last column
            // and row only on odd displays, keeping the top-left unchanged.
            let stride = width * 4;
            for (src, dst) in pixels
                .chunks_exact(w * 4)
                .zip(self.padding.chunks_exact_mut(stride))
            {
                dst[..src.len()].copy_from_slice(src);
                if w != width {
                    dst[src.len()..].copy_from_slice(&src[src.len() - 4..]);
                }
            }
            if h != height {
                self.padding
                    .copy_within((h - 1) * stride..h * stride, h * stride);
            }
            &self.padding
        };
        self.yuv.read_bgra8(BgraSliceU8::new(bgra, (width, height)));
        let timestamp = Timestamp::from_millis(elapsed.as_millis() as u64);
        // OpenH264 already groups parameter sets and slices by picture.
        // A rate-control skip is an empty access unit, never an RTP sample.
        Ok(self.encoder.encode_at(&self.yuv, timestamp)?.to_vec())
    }
}

pub(super) async fn stream(
    size: Point,
    track: &TrackLocalStaticSample,
    frames: &Cell<usize>,
) -> Result<super::Finish> {
    let (request, mut work) = mpsc::channel::<oneshot::Sender<Vec<u8>>>(1);
    let worker = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut screen = ScreenCapture::open()?;
        ensure!(screen.size() == size, "display changed before streaming");
        let mut video = Video::new(size)?;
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
    use openh264::{decoder::Decoder, formats::YUVSource};

    #[test]
    fn decodes_bgra_in_order_and_pads_only_the_far_edges() -> Result<()> {
        for (w, h) in [(96, 64), (95, 64), (96, 63), (95, 63)] {
            let mut video = Video::new([w, h])?;
            assert_eq!(video.padding.is_empty(), w == 96 && h == 64);
            let mut input = vec![0u8; (w * h * 4) as usize];
            for (i, pixel) in input.chunks_exact_mut(4).enumerate() {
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
