//! Harness owns the microphone. Device I/O, the in-memory PCM and its
//! envelope all live on one worker. The UI reads only a clock and levels.
//! Nothing here opens a file, an HTTP client or a model session.

use anyhow::{Result, ensure};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};
use zeroize::Zeroize;

#[cfg(target_os = "linux")]
#[path = "audio/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "audio/windows.rs"]
mod platform;

// The system audio engine converts the default capture endpoint into one
// signed 16-bit voice channel. Limit a take to ten minutes (19.2 MB). The
// vector reserves once on the worker and touches pages only as they fill.
const RATE: usize = 16_000;
const LIMIT: usize = RATE * 600;
const BLOCK: usize = RATE / 100;
pub const BARS: usize = 32;
const HISTORY: usize = 128;

struct Meter {
    samples: AtomicUsize,
    failed: AtomicBool,
    // Pack a 10 ms RMS and peak into one word. A slow renderer can skip
    // snapshots without stretching time or holding up the audio thread.
    levels: [AtomicU32; HISTORY],
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            samples: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            levels: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

impl Meter {
    fn levels(&self, samples: usize) -> [f32; BARS] {
        let mut bars = [0.; BARS];
        let end = samples / BLOCK;
        let mut envelope: f32 = 0.;
        // Three 10 ms windows per bar. Integrate a short release tail
        // before the first visible bar so motion stays sample-aligned.
        for i in end.saturating_sub(HISTORY - 1)..end {
            let value = self.levels[i % HISTORY].load(Ordering::Relaxed);
            let peak = (value >> 16) as f32;
            let rms = (value & 0xffff) as f32;
            let amplitude = (rms * 0.72 + peak * 0.28) / 32768.;
            let gain = ((amplitude.max(0.0001).log10() + 3.15) / 2.7).clamp(0., 1.);
            envelope = gain.max(envelope * 0.86);
            let age = (end - 1 - i) / 3;
            if age < BARS {
                let bar = &mut bars[BARS - 1 - age];
                *bar = f32::max(*bar, envelope);
            }
        }
        bars
    }
}

struct Take {
    pcm: Vec<i16>,
    meter: Arc<Meter>,
}

impl Drop for Take {
    fn drop(&mut self) {
        // The buffer never shrinks or reallocates. No samples have ever
        // occupied the spare capacity, so do not fault those pages in.
        self.pcm.as_mut_slice().zeroize();
    }
}

impl Take {
    fn new(meter: Arc<Meter>) -> Result<Self> {
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(LIMIT)?;
        Ok(Self { pcm, meter })
    }

    // A device may split or combine blocks arbitrarily. Complete a
    // partially filled block after resume without adding a silent gap.
    fn append(&mut self, packet: Option<&[i16]>, frames: usize) {
        let start = self.pcm.len();
        let count = frames.min(LIMIT - start);
        match packet {
            Some(samples) => self.pcm.extend_from_slice(&samples[..count]),
            None => self.pcm.resize(start + count, 0),
        }
        for index in start / BLOCK..self.pcm.len() / BLOCK {
            let block = &self.pcm[index * BLOCK..(index + 1) * BLOCK];
            let mut energy = 0u64;
            let mut peak = 0u16;
            for &sample in block {
                let magnitude = sample.unsigned_abs();
                peak = peak.max(magnitude);
                energy += u64::from(magnitude) * u64::from(magnitude);
            }
            let rms = (energy as f64 / BLOCK as f64).sqrt() as u32;
            self.meter.levels[index % HISTORY]
                .store(u32::from(peak) << 16 | rms, Ordering::Relaxed);
        }
        self.meter.samples.store(self.pcm.len(), Ordering::Release);
    }

    fn full(&self) -> bool {
        self.pcm.len() == LIMIT
    }
}

// The signal belongs to exactly one uninterrupted recording interval.
// Resuming cannot clear a cancellation still in flight on the old device.
struct Interval {
    meter: Arc<Meter>,
    stopped: AtomicBool,
    #[cfg(windows)]
    stop: platform::Event,
}

impl Interval {
    fn new(meter: Arc<Meter>) -> Result<Self> {
        Ok(Self {
            meter,
            stopped: AtomicBool::new(false),
            #[cfg(windows)]
            stop: platform::Event::new()?,
        })
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        #[cfg(windows)]
        self.stop.signal();
    }
}

enum Request {
    Listen(Arc<Interval>),
    Discard,
    Exit,
}

// Coalesce fast changes while a device is being opened. A single
// pending slot avoids both an unbounded queue and overlapping streams.
#[derive(Default)]
struct Inbox {
    pending: Mutex<Option<Request>>,
    ready: Condvar,
}

impl Inbox {
    fn put(&self, next: Request) {
        *self.pending.lock().unwrap() = Some(next);
        self.ready.notify_one();
    }

    fn receive(&self) -> Request {
        let pending = self.pending.lock().unwrap();
        self.ready
            .wait_while(pending, |v| v.is_none())
            .unwrap()
            .take()
            .unwrap()
    }

    fn run(&self) {
        let mut take = None;
        loop {
            match self.receive() {
                Request::Exit => return,
                Request::Discard => take = None,
                Request::Listen(interval) => {
                    if let Err(error) = listen(&mut take, &interval)
                        && !interval.stopped()
                    {
                        take = None;
                        eprintln!("Microphone unavailable: {error:#}");
                        interval.meter.failed.store(true, Ordering::Release);
                    }
                }
            }
        }
    }
}

fn listen(take: &mut Option<Take>, interval: &Interval) -> Result<()> {
    if take
        .as_ref()
        .is_none_or(|t| !Arc::ptr_eq(&t.meter, &interval.meter))
    {
        // Free and wipe the previous allocation before reserving another.
        *take = None;
        if interval.stopped() {
            return Ok(());
        }
        *take = Some(Take::new(interval.meter.clone())?);
    }
    let take = take.as_mut().unwrap();
    if !interval.stopped() && !take.full() {
        platform::capture(interval, take)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Listening,
    Paused,
}

#[derive(Default)]
pub struct Recorder {
    inbox: Option<Arc<Inbox>>,
    worker: Option<std::thread::JoinHandle<()>>,
    meter: Option<Arc<Meter>>,
    active: Option<Arc<Interval>>,
}

impl Recorder {
    pub fn discard(&mut self) {
        if let Some(active) = self.active.take() {
            active.cancel();
        }
        if self.meter.take().is_some()
            && let Some(inbox) = &self.inbox
        {
            inbox.put(Request::Discard);
        }
    }

    // Only explicit recording gestures start a worker. One worker serializes
    // endpoints across hide/wake cycles and sleeps with no device while idle.
    // A paused take owns PCM, never a live endpoint.
    pub fn set(&mut self, state: State) -> Result<()> {
        if state == State::Off {
            self.discard();
            return Ok(());
        }
        if state == State::Paused {
            if let Some(active) = self.active.take() {
                active.cancel();
            }
            return Ok(());
        }
        if self.active.is_some() {
            return Ok(());
        }
        let meter = self.meter.get_or_insert_with(Arc::default);
        ensure!(
            meter.samples.load(Ordering::Acquire) < LIMIT,
            "recording limit reached"
        );
        let interval = Arc::new(Interval::new(meter.clone())?);
        if self.inbox.is_none() {
            let inbox = Arc::<Inbox>::default();
            let worker = inbox.clone();
            self.worker = Some(
                std::thread::Builder::new()
                    .name("microphone".into())
                    .spawn(move || worker.run())?,
            );
            self.inbox = Some(inbox);
        }
        self.inbox
            .as_ref()
            .unwrap()
            .put(Request::Listen(interval.clone()));
        self.active = Some(interval);
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        let Some(meter) = &self.meter else {
            return Snapshot::default();
        };
        let samples = meter.samples.load(Ordering::Acquire);
        Snapshot {
            failed: meter.failed.load(Ordering::Acquire),
            full: samples == LIMIT,
            ready: samples != 0,
            seconds: (samples / RATE) as u64,
            bars: if self.active.is_some() {
                meter.levels(samples)
            } else {
                [0.; BARS]
            },
        }
    }
}

#[derive(Default)]
pub struct Snapshot {
    pub failed: bool,
    pub full: bool,
    pub ready: bool,
    pub seconds: u64,
    pub bars: [f32; BARS],
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(interval) = &self.active {
            interval.cancel();
        }
        if let Some(inbox) = &self.inbox {
            inbox.put(Request::Exit);
        }
        // At process exit, finish wiping the last take before returning.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Feed the GPU test through the actual meter without accessing a device
// or making an ambient sound level a condition for passing the test.
#[cfg(test)]
pub fn test_bars() -> [f32; BARS] {
    let mut take = Take::new(Arc::default()).unwrap();
    for index in 0..BARS {
        let block = [([0, 500, 2200, 16000, 300, 80, 20, 0])[index % 8]; BLOCK * 3];
        take.append(Some(&block), block.len());
    }
    take.meter.levels(take.pcm.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_and_gaps_have_no_peaks_and_a_pulse_moves_left() -> Result<()> {
        let meter = Arc::<Meter>::default();
        let mut take = Take::new(meter.clone())?;
        let levels = || meter.levels(meter.samples.load(Ordering::Acquire));
        take.append(None, BLOCK * HISTORY);
        assert_eq!(levels(), [0.; BARS]);
        take.append(Some(&[i16::MIN; BLOCK]), BLOCK);
        assert_eq!(levels()[BARS - 1], 1.);
        take.append(None, BLOCK * 3);
        let bars = levels();
        assert_eq!(bars[BARS - 2], 1.);
        assert!((0.7..1.).contains(&bars[BARS - 1]));
        take.append(Some(&[0; BLOCK * HISTORY]), BLOCK * HISTORY);
        assert_eq!(levels(), [0.; BARS]);
        Ok(())
    }

    #[test]
    fn meter_tracks_rising_levels_after_many_skipped_frames() -> Result<()> {
        let mut take = Take::new(Arc::default())?;
        let mut previous = 0.;
        for value in [80, 400, 1200, 3600, 9600, 24000] {
            let block = [value; BLOCK];
            for _ in 0..HISTORY * 2 {
                take.append(Some(&block), BLOCK);
            }
            let bars = take.meter.levels(take.pcm.len());
            assert!(bars[0] > previous);
            assert!(bars.iter().all(|&height| height == bars[0] && height <= 1.));
            previous = bars[0];
        }
        Ok(())
    }

    #[test]
    fn packet_boundaries_and_resume_preserve_fractional_seconds() -> Result<()> {
        let meter = Arc::<Meter>::default();
        let mut take = Take::new(meter.clone())?;
        let mut recorder = Recorder {
            meter: Some(meter.clone()),
            inbox: None,
            worker: None,
            active: None,
        };
        take.append(None, RATE - 1);
        let old = Arc::new(Interval::new(meter.clone())?);
        recorder.active = Some(old.clone());
        recorder.set(State::Paused)?;
        assert!(old.stopped());
        assert_eq!(recorder.snapshot().seconds, 0);
        recorder.active = Some(Arc::new(Interval::new(meter)?));
        assert!(!recorder.active.as_ref().unwrap().stopped());
        take.append(Some(&[i16::MAX]), 1);
        let snapshot = recorder.snapshot();
        assert!(snapshot.ready && !snapshot.full && !snapshot.failed);
        assert_eq!(snapshot.seconds, 1);
        assert!(snapshot.bars[BARS - 1] > 0.8);
        recorder.discard();
        assert!(!recorder.snapshot().ready);
        assert!(old.stopped());
        Ok(())
    }

    #[test]
    fn take_stops_at_limit_without_growing_or_copying_its_buffer() -> Result<()> {
        let mut take = Take::new(Arc::default())?;
        let allocation = take.pcm.as_ptr();
        take.append(None, LIMIT - 1);
        take.append(Some(&[11, 12, 13]), 3);
        take.append(None, 10);
        assert!(take.full());
        assert_eq!(take.pcm.last(), Some(&11));
        assert_eq!(take.pcm.as_ptr(), allocation);
        assert_eq!(take.meter.samples.load(Ordering::Acquire), LIMIT);
        Ok(())
    }

    #[test]
    fn cancelling_an_unopened_retake_still_discards_old_pcm() -> Result<()> {
        let mut take = Some(Take::new(Arc::default())?);
        take.as_mut().unwrap().append(Some(&[1, 2]), 2);
        let next = Interval::new(Arc::default())?;
        next.cancel();
        listen(&mut take, &next)?;
        assert!(take.is_none());
        Ok(())
    }
}
