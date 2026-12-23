//! The encoder borrows a native screen surface directly. The RTC writer
//! requests one access unit at a time, so a slow peer cannot build a queue
//! of stale frames or force a reference frame to be discarded mid-stream.
use crate::desktop::{CaptureSource, Point};
use anyhow::{Context, Result, ensure};
use openh264::{
    OpenH264API, Timestamp,
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
        Profile, RateControlMode, UsageType,
    },
};
use rtc::rtp::{
    packetizer::{Packetizer, new_packetizer},
    sequence::new_random_sequencer,
};
use std::{
    cell::Cell,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::MissedTickBehavior,
};
use webrtc::media_stream::{
    MediaStreamTrack, Track,
    track_local::{TrackLocal, static_rtp::TrackLocalStaticRTP},
};

pub(super) const PAYLOAD_TYPE: u8 = 102;

const FPS: u32 = 15;
const BITRATE: u32 = 2_500_000;
const BACKUP_REFRESH: Duration = Duration::from_secs(4);
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FPS as u64);
// A dense desktop keyframe can overflow a UDP receive queue in a single
// burst. Bound the burst independently of the encoder's average bitrate.
// Small updates go out immediately, with no timer or background sender.
const RTP_MTU: usize = 1200;
const BURST_PACKETS: usize = 12;
const BURST_INTERVAL: Duration = Duration::from_micros(1500);

#[cfg(test)]
mod benchmark;
mod feedback;
mod i420;
use feedback::Refresh;
use i420::I420;

// The RTP track and its loss feedback survive a display change. Each
// capture worker starts with a new encoder and an independent first IDR.
pub(super) struct Screen {
    pub(super) track: Arc<TrackLocalStaticRTP>,
    refresh: Arc<Refresh>,
}

impl Screen {
    pub(super) fn new(track: MediaStreamTrack) -> Self {
        Self {
            track: Arc::new(TrackLocalStaticRTP::new(track)),
            refresh: Arc::default(),
        }
    }

    pub(super) fn register(
        &self,
        registry: rtc::interceptor::Registry,
    ) -> rtc::interceptor::Registry {
        self.refresh.register(registry)
    }
}

// Reserve half the target bitrate for deltas when a receiver keeps
// requesting costly repairs. Small refreshes can repeat once a second.
// A full-screen refresh never postpones the periodic safety net.
fn repair_interval(bytes: usize) -> Duration {
    Duration::from_secs_f64(bytes as f64 * 8.0 / (f64::from(BITRATE) / 2.0))
        .clamp(Duration::from_secs(1), BACKUP_REFRESH)
}

struct Video {
    encoder: Encoder,
    yuv: I420,
    refresh: Arc<Refresh>,
    last_idr: Duration,
    next_repair: Duration,
}

impl Video {
    fn new([w, h]: Point, refresh: Arc<Refresh>) -> Result<Self> {
        // Never silently resize a desktop. Absolute command coordinates
        // and inspect results must continue to refer to its physical pixels.
        ensure!(
            w.min(h) >= 16 && w.max(h) <= 3840 && w.min(h) <= 2160,
            "Skydive requires a desktop between 16×16 and 3840×2160 (or portrait). Use single or on-demand screenshots for this display"
        );
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .bitrate(BitRate::from_bps(BITRATE))
            .max_frame_rate(FrameRate::from_hz(FPS as f32))
            .rate_control_mode(RateControlMode::Bitrate)
            .profile(Profile::Baseline)
            .complexity(Complexity::Low)
            .adaptive_quantization(false)
            .background_detection(false)
            .num_threads(1)
            .skip_frames(true)
            // On a dense display one IDR can exceed a full second's
            // bitrate budget. A receiver with PLI can ask immediately
            // for repair. Keep the original one-per-15-picture fallback
            // when the answer did not negotiate that feedback.
            .intra_frame_period(IntraFramePeriod::from_num_frames(if refresh.negotiated() {
                0
            } else {
                FPS
            }));
        Ok(Self {
            encoder: Encoder::with_api_config(OpenH264API::from_source(), config)?,
            yuv: I420::new(w as usize, h as usize),
            refresh,
            last_idr: Duration::ZERO,
            next_repair: Duration::ZERO,
        })
    }

    fn encode(&mut self, pixels: &[u8], elapsed: Duration) -> Result<Vec<u8>> {
        let frame = self.yuv.convert(pixels)?;
        let timestamp = Timestamp::from_millis(elapsed.as_millis() as u64);
        // Repair the first reported loss on the next capture. A lost PLI
        // must not strand the decoder either. Measure the fallback in
        // time, since skipped pictures do not advance the frame counter.
        let feedback = self.refresh.negotiated();
        let requested = feedback && elapsed >= self.next_repair && self.refresh.take();
        if feedback && (requested || elapsed - self.last_idr >= BACKUP_REFRESH) {
            self.encoder.force_intra_frame();
        }
        // A rate-control skip is an empty access unit, never an RTP
        // sample. Only an actual decoder refresh resets the deadline.
        let picture = self.encoder.encode_at(&frame, timestamp)?;
        let bytes = picture.to_vec();
        if matches!(picture.frame_type(), FrameType::IDR) {
            self.last_idr = elapsed;
            if requested {
                self.next_repair = elapsed + repair_interval(bytes.len());
            }
        } else if requested {
            self.refresh.request();
        }
        Ok(bytes)
    }
}

pub(super) async fn stream(
    mut sources: watch::Receiver<CaptureSource>,
    screen: &Screen,
    frames: &Cell<usize>,
    latest: watch::Sender<Option<Instant>>,
) -> Result<super::Finish> {
    // One packetizer per track preserves the H.264 parameter sets and RTP
    // sequence across frames. Use the same SSRC as the physical track
    // in the offer, even if the user switches screens mid-stream.
    let track = &screen.track;
    let ssrc = track.ssrcs().await[0];
    let codec = track.codec(ssrc).await.context("missing H.264 encoding")?;
    let mut packetizer = new_packetizer(
        Instant::now(),
        RTP_MTU,
        PAYLOAD_TYPE,
        ssrc,
        codec.payloader()?,
        Box::new(new_random_sequencer()),
        codec.clock_rate,
    );
    let mut clock = tokio::time::interval(PERIOD);
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let epoch = Instant::now();
    let mut previous = 0u32;
    loop {
        let source = sources.borrow_and_update().clone();
        let (request, mut work) = mpsc::channel::<oneshot::Sender<Vec<u8>>>(1);
        let refresh = screen.refresh.clone();
        let worker = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut screen = source.open()?;
            #[cfg(windows)]
            screen.prepare_stream();
            let mut video = Video::new(screen.size(), refresh)?;
            let start = Instant::now();
            // Platform capture state stays on one thread. Dropping the stream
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
        // Keep one RTP sequence and clock across displays. Give a new
        // selection priority over any old fragment, including the
        // result of a native read that completed while switching.
        let writing = async {
            'frames: loop {
                clock.tick().await;
                if !track.enabled().await {
                    continue;
                }
                let requested = Instant::now();
                let timestamp =
                    (epoch.elapsed().as_micros() * u128::from(codec.clock_rate) / 1_000_000) as u32;
                let (reply, frame) = oneshot::channel();
                if request.send(reply).await.is_err() {
                    break;
                }
                let Ok(data) = frame.await else { break };
                if data.is_empty() || !track.enabled().await {
                    continue;
                }
                // Advance before packetizing so skips and slow reads are reflected
                // in this picture's timestamp. The RTP clock wraps modulo 2^32.
                packetizer.skip_samples(timestamp.wrapping_sub(previous));
                previous = timestamp;
                let packets = packetizer.packetize(requested, &data.into(), 0)?;
                if packets.is_empty() {
                    continue;
                }
                let mut next = tokio::time::Instant::now();
                let mut packets = packets.into_iter();
                while !packets.as_slice().is_empty() {
                    if next > tokio::time::Instant::now() {
                        tokio::time::sleep_until(next).await;
                    }
                    // Charge time spent writing to the current burst. A delayed
                    // wakeup must not flush all overdue fragments back-to-back.
                    next = tokio::time::Instant::now() + BURST_INTERVAL;
                    if !track.enabled().await {
                        continue 'frames;
                    }
                    for packet in packets.by_ref().take(BURST_PACKETS) {
                        track.write_rtp(packet).await?;
                    }
                }
                frames.set(frames.get() + 1);
                // Only a complete, written access unit can establish freshness.
                // A slow capture counts against the age of this observation.
                latest.send_replace(Some(requested));
            }
            Ok::<_, anyhow::Error>(())
        };
        let changed = tokio::select! {
            biased;
            result=sources.changed()=>{result.context("Skydive capture owner closed")?;true}
            result=writing=>{result?;false}
        };
        drop(request);
        worker.await.context("screen encoder thread failed")??;
        ensure!(changed, "screen encoder disconnected");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::{
        decoder::Decoder,
        formats::{YUVBuffer, YUVSource},
    };

    #[test]
    fn repeated_repairs_leave_bandwidth_for_screen_changes() {
        assert_eq!(repair_interval(8_000), Duration::from_secs(1));
        assert_eq!(repair_interval(390_625), Duration::from_millis(2500));
        assert_eq!(repair_interval(1_000_000), BACKUP_REFRESH);
    }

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
        let bytes =
            Video::new([w as i32, h as i32], Arc::default())?.encode(&pixels, Duration::ZERO)?;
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
            let mut video = Video::new([w, h], Arc::default())?;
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
            assert!(Video::new(size, Arc::default()).is_err());
        }
        assert!(
            Video::new([64, 64], Arc::default())?
                .encode(&[0; 16], PERIOD)
                .is_err()
        );
        Ok(())
    }
}
