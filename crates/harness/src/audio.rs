//! Harness owns the microphone. Device I/O, the in-memory PCM and its
//! envelope all live on one worker. The UI reads only a clock and levels.
//! A manual take may publish packets to a separate network worker. Only
//! the capture thread touches the device, and it never waits for a socket.

pub mod duplex;
mod microphone;
pub use microphone::{Route, Spoken};

use anyhow::{Context, Result, ensure};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};
use tokio::sync::{mpsc, oneshot};
use zeroize::{Zeroize, Zeroizing};

#[cfg(target_os = "linux")]
#[path = "audio/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "audio/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "audio/windows.rs"]
mod platform;

/// Endpoint IDs are opaque and scoped to the local audio service. Labels
/// can change or collide and must never be used to route a recording.
#[derive(Debug, Default)]
#[cfg_attr(target_os = "macos", derive(serde::Deserialize))]
pub struct Inputs {
    pub default: Option<String>,
    pub devices: Vec<Device>,
}

#[derive(Debug)]
#[cfg_attr(target_os = "macos", derive(serde::Deserialize))]
pub struct Device {
    pub id: String,
    pub name: String,
}

pub use platform::inputs;

/// A single synthesis can be interrupted before the end of its network
/// stream. Keep only PCM accepted by the audio device, at its original
/// sample rate. Taking a snapshot moves the buffer without copying it.
#[derive(Clone, Default)]
pub struct Narration(Arc<Mutex<(u32, Vec<u8>)>>);

impl Narration {
    pub fn take(&self) -> (u32, Vec<u8>) {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// The audio worker pulls bounded PCM blocks from the network thread.
/// Empty means a temporary underrun until the sender closes. A stop drops
/// buffered data immediately instead of playing the rest of the queue.
pub struct Speaker {
    #[cfg(windows)]
    communications: bool,
    pub narration: Option<Narration>,
    rate: u32,
    receiver: tokio::sync::mpsc::Receiver<Vec<u8>>,
    block: Vec<u8>,
    offset: usize,
    ended: bool,
    cancel: Arc<AtomicBool>,
    // Only duplex playback publishes a position. Bytes received from the
    // network and even frames written to a device can still be inaudible.
    rendered: Option<Arc<AtomicUsize>>,
}

impl Speaker {
    pub fn new(
        receiver: tokio::sync::mpsc::Receiver<Vec<u8>>,
        cancel: Arc<AtomicBool>,
        rate: u32,
    ) -> Self {
        Self {
            narration: None,
            rate,
            #[cfg(windows)]
            communications: false,
            receiver,
            cancel,
            rendered: None,
            block: Vec::new(),
            offset: 0,
            ended: false,
        }
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn consumed(&mut self, bytes: usize) {
        let end = self.offset + bytes;
        if let Some(narration) = &self.narration {
            let mut audio = narration.0.lock().unwrap();
            audio.0 = self.rate;
            audio.1.extend_from_slice(&self.block[self.offset..end]);
        }
        self.offset = end;
    }

    fn available(&mut self) -> &[u8] {
        use tokio::sync::mpsc::error::TryRecvError;
        if self.offset == self.block.len() && !self.ended {
            match self.receiver.try_recv() {
                Ok(block) => {
                    self.block = block;
                    self.offset = 0;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.ended = true,
            }
        }
        &self.block[self.offset..]
    }

    pub fn play(mut self) -> Result<()> {
        // Device activation is deferred until synthesis has produced
        // playable data. Aborting a pending HTTP request drops the sender.
        if let Some(first) = self.receiver.blocking_recv()
            && !self.stopped()
        {
            self.block = first;
            platform::play(&mut self)?;
        }
        Ok(())
    }
}

// The system audio engine converts the selected capture endpoint into one
// signed 16-bit voice channel. Limit a chat take to ten minutes (19.2 MB). The
// vector reserves once on the worker and touches pages only as they fill.
pub const RATE: usize = 16_000;
const LIMIT: usize = RATE * 600;
// A local reference has no chat or wake timeout. The 32-bit RIFF length
// includes the remaining 36 header bytes and two bytes per sample.
const WAV_SAMPLES: usize = (u32::MAX as usize - 36) / 2;
const BLOCK: usize = RATE / 100;
pub const BARS: usize = 32;
const HISTORY: usize = 128;

struct Meter {
    samples: AtomicUsize,
    limit: usize,
    exhausted: AtomicBool,
    // Only explicitly configured live dictation has an audio consumer.
    // The PCM itself remains authoritative for retry and export.
    dictation: Option<mpsc::Sender<(usize, Packet)>>,
    // Pack a 10 ms RMS and peak into one word. A slow renderer can skip
    // snapshots without stretching time or holding up the audio thread.
    levels: [AtomicU32; HISTORY],
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            samples: AtomicUsize::new(0),
            limit: LIMIT,
            exhausted: AtomicBool::new(false),
            dictation: None,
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
    stream: Option<(mpsc::Sender<Packet>, Arc<Interval>)>,
    upload: Option<microphone::Sender>,
}

impl Drop for Take {
    fn drop(&mut self) {
        // Only the initialized region has held samples. Avoid faulting in
        // spare pages just to clear them.
        self.pcm.as_mut_slice().zeroize();
    }
}

impl Take {
    fn new(meter: Arc<Meter>) -> Result<Self> {
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(if meter.limit == LIMIT {
            LIMIT
        } else {
            RATE * 30
        })?;
        Ok(Self {
            pcm,
            meter,
            stream: None,
            upload: None,
        })
    }

    // A pause releases the connection. Replay only complete packets
    // before reopening the device, leaving the last fraction for append.
    fn bind(&mut self, interval: &Interval) {
        self.upload.clone_from(&interval.upload);
        if let Some(upload) = &self.upload
            && self.pcm.len() >= PACKET
        {
            let end = self.pcm.len() / PACKET * PACKET;
            microphone::publish(upload, 0, &self.pcm[..end]);
        }
    }

    // A device may split or combine blocks arbitrarily. Complete a
    // partially filled block after resume without adding a silent gap.
    fn append(&mut self, packet: Option<&[i16]>, frames: usize) {
        if let Some((tx, interval)) = &self.stream {
            // Continuous listening never accumulates a take or a waveform
            // history. Stop on a stalled consumer instead of splicing two
            // unrelated pieces of speech across a missing packet.
            let mut sent = 0;
            while sent < frames && !interval.stopped() {
                let n = (PACKET - self.pcm.len()).min(frames - sent);
                match packet {
                    Some(src) => self.pcm.extend_from_slice(&src[sent..sent + n]),
                    None => self.pcm.resize(self.pcm.len() + n, 0),
                }
                sent += n;
                if self.pcm.len() == PACKET {
                    let mut frame = Zeroizing::new([0; PACKET]);
                    frame.copy_from_slice(&self.pcm);
                    self.pcm.as_mut_slice().zeroize();
                    self.pcm.clear();
                    if tx.try_send(frame).is_err() {
                        interval.cancel();
                    }
                }
            }
            return;
        }
        let start = self.pcm.len();
        let count = frames.min(self.meter.limit - start);
        if self.meter.limit == WAV_SAMPLES && start + count > self.pcm.capacity() {
            // Explicitly wipe each old allocation on growth. Allocation
            // failure stops capture instead of silently dropping packets.
            let capacity = self
                .pcm
                .capacity()
                .saturating_mul(2)
                .max(start + count)
                .min(WAV_SAMPLES);
            let mut grown = Vec::new();
            if grown.try_reserve_exact(capacity).is_err() {
                self.meter.exhausted.store(true, Ordering::Release);
                return;
            }
            grown.extend_from_slice(&self.pcm);
            self.pcm.as_mut_slice().zeroize();
            self.pcm = grown;
        }
        match packet {
            Some(samples) => self.pcm.extend_from_slice(&samples[..count]),
            None => self.pcm.resize(start + count, 0),
        }
        if let Some(upload) = &self.upload {
            for index in start / PACKET..self.pcm.len() / PACKET {
                microphone::publish(
                    upload,
                    index * PACKET,
                    &self.pcm.as_chunks::<PACKET>().0[index],
                );
            }
        } else if let Some(sender) = &self.meter.dictation {
            for index in start / PACKET..self.pcm.len() / PACKET {
                // The stream checks this sequence number and the final
                // sample count. Backpressure cannot block the audio device
                // or cause a truncated transcript to be accepted.
                if let Ok(slot) = sender.try_reserve() {
                    slot.send((
                        index,
                        Zeroizing::new(self.pcm.as_chunks::<PACKET>().0[index]),
                    ));
                }
            }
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
        self.pcm.len() == self.meter.limit || self.meter.exhausted.load(Ordering::Acquire)
    }
}

// The signal belongs to exactly one uninterrupted recording interval.
// Resuming cannot clear a cancellation still in flight on the old device.
struct Interval {
    #[cfg(windows)]
    communications: bool,
    meter: Arc<Meter>,
    device: Option<String>,
    upload: Option<microphone::Sender>,
    failed: AtomicBool,
    stopped: AtomicBool,
    #[cfg(windows)]
    stop: platform::Event,
}

impl Interval {
    fn new(meter: Arc<Meter>, device: Option<String>) -> Result<Self> {
        Ok(Self {
            meter,
            device,
            #[cfg(windows)]
            communications: false,
            upload: None,
            failed: AtomicBool::new(false),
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

/// All recordings use this fixed PCM layout. A dictation service can receive
/// a shorter range of the same samples, with its own RIFF and data sizes.
pub const WAV_HEADER: usize = 44;

pub fn write_wav_header(bytes: &mut Vec<u8>, pcm_bytes: usize) {
    let n = pcm_bytes as u32;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + n).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend_from_slice(&(RATE as u32).to_le_bytes());
    bytes.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    bytes.extend_from_slice(b"\x02\0\x10\0data");
    bytes.extend_from_slice(&n.to_le_bytes());
}

/// Uncompressed little-endian PCM works for both native audio requests and
/// transcription. No temporary file, capture-device format or path is sent.
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let n = std::mem::size_of_val(samples);
    let mut bytes = Vec::with_capacity(n + WAV_HEADER);
    write_wav_header(&mut bytes, n);
    #[cfg(target_endian = "little")]
    bytes.extend_from_slice(bytemuck::cast_slice(samples));
    #[cfg(target_endian = "big")]
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

pub type Recording = oneshot::Receiver<Vec<u8>>;

/// The wake service accepts 40 ms PCM packets. This channel is separate
/// from the editor's resumable take, so standby audio cannot be exported
/// with a typed request or a manual recording.
pub const PACKET: usize = RATE / 25;
pub const TURN_LIMIT: usize = RATE * 30;
pub type Packet = Zeroizing<[i16; PACKET]>;

/// The detector already owns the open device. After a hit it writes only
/// post-keyword samples here, publishing the same meter as a manual take.
/// Painting reads atomics. The lock is shared only by the turn worker and
/// a one-time transfer to manual control (pause or early submission).
#[derive(Clone)]
pub struct WakeTake {
    meter: Arc<Meter>,
    take: Arc<Mutex<Option<Take>>>,
}

impl WakeTake {
    pub fn new() -> Self {
        let meter = Arc::<Meter>::default();
        let take = Take {
            pcm: Vec::with_capacity(TURN_LIMIT),
            meter: meter.clone(),
            stream: None,
            upload: None,
        };
        Self {
            meter,
            take: Arc::new(Mutex::new(Some(take))),
        }
    }

    pub fn append(&self, packet: &[i16; PACKET]) -> bool {
        let mut guard = self.take.lock().unwrap();
        let Some(take) = guard.as_mut() else {
            return false;
        };
        take.append(Some(packet), PACKET);
        true
    }

    pub fn wav(&self, end: usize) -> Option<Vec<u8>> {
        let guard = self.take.lock().unwrap();
        Some(wav(&guard.as_ref()?.pcm[..end]))
    }

    // Only the final accepted pause fixes the endpoint. Earlier checks
    // may be superseded by more speech. A manual ASR retry must replay the
    // exact accepted utterance, excluding audio collected while waiting
    // for the turn decision. Keep the same PCM allocation for the editor.
    pub fn accepted(&self, end: usize) -> Option<Vec<u8>> {
        let mut guard = self.take.lock().unwrap();
        let take = guard.as_mut()?;
        take.pcm.get_mut(end..)?.zeroize();
        take.pcm.truncate(end);
        take.meter.samples.store(end, Ordering::Release);
        Some(wav(&take.pcm))
    }
}

pub struct Stream {
    interval: Arc<Interval>,
    worker: Option<std::thread::JoinHandle<()>>,
    pub packets: mpsc::Receiver<Packet>,
}

impl Stream {
    pub fn start(device: Option<String>) -> Result<Self> {
        Self::open(device, false)
    }

    fn open(device: Option<String>, duplex: bool) -> Result<Self> {
        let meter = Arc::<Meter>::default();
        let interval = Interval::new(meter.clone(), device)?;
        #[cfg(windows)]
        let interval = Interval {
            communications: duplex,
            ..interval
        };
        let interval = Arc::new(interval);
        // A standby connection can be parked during quiet periods.
        // Bound the microphone backlog while a new handshake is in
        // flight (two seconds plus a margin for device callbacks).
        let (tx, packets) = mpsc::channel(64);
        let active = interval.clone();
        let worker = std::thread::Builder::new()
            .name(
                if duplex {
                    "duplex-microphone"
                } else {
                    "wake-microphone"
                }
                .into(),
            )
            .spawn(move || {
                let mut take = Take {
                    pcm: Vec::with_capacity(PACKET),
                    meter,
                    stream: Some((tx, active.clone())),
                    upload: None,
                };
                if !active.stopped()
                    && let Err(error) = platform::capture(&active, &mut take)
                {
                    eprintln!("Microphone unavailable: {error:#}");
                }
            })?;
        Ok(Self {
            interval,
            worker: Some(worker),
            packets,
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.interval.cancel();
        // This stream lives on the detector thread. Wait here, away from
        // the event loop, so a completed take never races the next wake
        // connection for a microphone that is still being released.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Request {
    Listen(Arc<Interval>),
    Export(Arc<Meter>, oneshot::Sender<Vec<u8>>),
    Discard,
    Exit,
}

// Coalesce endpoint changes, but always deliver an admitted take before
// processing a discard or starting the next interval. A new recording
// cannot accidentally satisfy a request for an older meter.
#[derive(Default)]
struct Pending {
    control: Option<Request>,
    export: Option<Request>,
}

#[derive(Default)]
struct Inbox {
    pending: Mutex<Pending>,
    ready: Condvar,
}

impl Inbox {
    fn put(&self, next: Request) {
        let mut pending = self.pending.lock().unwrap();
        if matches!(next, Request::Export(..)) {
            pending.export = Some(next);
        } else {
            pending.control = Some(next);
        }
        self.ready.notify_one();
    }

    fn receive(&self) -> Request {
        let pending = self.pending.lock().unwrap();
        let mut pending = self
            .ready
            .wait_while(pending, |v| v.control.is_none() && v.export.is_none())
            .unwrap();
        pending
            .export
            .take()
            .or_else(|| pending.control.take())
            .unwrap()
    }

    fn run(&self, mut take: Option<Take>) {
        loop {
            match self.receive() {
                Request::Export(meter, tx) => {
                    if !tx.is_closed()
                        && let Some(t) = &take
                        && Arc::ptr_eq(&t.meter, &meter)
                        && !t.pcm.is_empty()
                        && let Err(mut unused) = tx.send(wav(&t.pcm))
                    {
                        unused.as_mut_slice().zeroize();
                    }
                }
                Request::Exit => return,
                Request::Discard => take = None,
                Request::Listen(interval) => {
                    if let Err(error) = listen(&mut take, &interval)
                        && !interval.stopped()
                    {
                        // A disconnected endpoint ends this interval only.
                        // The user can still send or resume an earlier take.
                        eprintln!("Microphone unavailable: {error:#}");
                        interval.failed.store(true, Ordering::Release);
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
        // A wake recording only reserves its shorter automatic limit.
        // Extend it on the first manual resume, wiping the old allocation
        // instead of leaving a copy behind after a Vec reallocation.
        if take.meter.limit == LIMIT && take.pcm.capacity() < LIMIT {
            let mut longer = Take::new(take.meter.clone())?;
            longer.pcm.extend_from_slice(&take.pcm);
            *take = longer;
        }
        take.bind(interval);
        let result = platform::capture(interval, take);
        take.upload = None;
        result?;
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
    device: Option<String>,
    reference: bool,
    inbox: Option<Arc<Inbox>>,
    worker: Option<std::thread::JoinHandle<()>>,
    meter: Option<Arc<Meter>>,
    active: Option<Arc<Interval>>,
    wake: Option<WakeTake>,
    online: Option<crate::transcription::Online>,
    pub live: Option<crate::transcription::Live>,
    route: Option<Route>,
    upload: Option<microphone::Upload>,
    // A wake take stays local until the user or the turn service accepts it.
    pub defer: bool,
    sharing: bool,
}

impl Recorder {
    /// A reference is only exported to local storage. Do not initialize
    /// a live upload, a wake detector or a transcription route here.
    pub fn reference(device: Option<String>) -> Self {
        let mut recorder = Self::default();
        recorder.device = device;
        recorder.reference = true;
        recorder
    }

    pub fn from_wake(take: WakeTake, device: Option<&str>) -> Self {
        Self {
            reference: false,
            device: device.map(str::to_owned),
            meter: Some(take.meter.clone()),
            wake: Some(take),
            defer: true,
            online: None,
            live: None,
            route: None,
            upload: None,
            sharing: false,
            active: None,
            inbox: None,
            worker: None,
        }
    }

    pub fn configure(&mut self, controls: &crate::Controls, sharing: bool) {
        if self.reference {
            return;
        }
        self.select(controls.app.microphone.as_deref());
        self.online = controls.streaming_asr();
        self.route = controls.live_audio();
        // A running display stream already owns Qwen's append buffer.
        // Deliver spoken corrections separately at the next tool boundary.
        self.sharing = sharing;
    }

    pub fn automatic(&self) -> bool {
        self.wake.is_some()
    }

    pub fn live_audio(&self) -> bool {
        self.upload.as_ref().is_some_and(microphone::Upload::active)
    }

    /// Export and hand off the socket as a unit. All other ways to pause
    /// end the remote connection immediately, keeping only local samples.
    pub fn submit(&mut self) -> Result<Spoken> {
        ensure!(self.snapshot().ready, "no microphone samples");
        let upload = self.upload.take();
        let recording = self.export()?;
        Ok(Spoken::new(recording, self.route.as_ref(), upload))
    }

    // Selection alone never starts capture. End the old interval before
    // the next state update, retaining its PCM and sample clock. The same
    // worker closes one device before opening the next, even on rapid edits.
    pub fn select(&mut self, device: Option<&str>) {
        if self.device.as_deref() != device {
            self.upload = None;
            if let Some(active) = self.active.take() {
                active.cancel();
            }
            self.device = device.map(str::to_owned);
        }
    }

    pub fn discard(&mut self) {
        self.wake = None;
        self.live = None;
        self.upload = None;
        self.defer = false;
        if let Some(active) = self.active.take() {
            active.cancel();
        }
        if self.meter.take().is_some()
            && let Some(inbox) = &self.inbox
        {
            inbox.put(Request::Discard);
        }
    }

    fn start_worker(&mut self, take: Option<Take>) -> Result<()> {
        let inbox = Arc::<Inbox>::default();
        let worker = inbox.clone();
        self.worker = Some(
            std::thread::Builder::new()
                .name("microphone".into())
                .spawn(move || worker.run(take))?,
        );
        self.inbox = Some(inbox);
        Ok(())
    }

    // Only a live take needs a device. Waiting for the next reply leaves
    // the worker asleep, and a paused take retains only its PCM. A single
    // worker serializes endpoint changes across hide and wake cycles.
    pub fn set(&mut self, state: State) -> Result<()> {
        if state == State::Off {
            self.discard();
            return Ok(());
        }
        if state == State::Paused {
            self.upload = None;
            if let Some(wake) = self.wake.take() {
                // The same PCM can now be exported or resumed, but no
                // pending turn decision can append to or submit it.
                let take = wake.take.lock().unwrap().take();
                self.start_worker(take)?;
            }
            if let Some(active) = self.active.take() {
                active.cancel();
            }
            return Ok(());
        }
        if self.active.is_some() || self.automatic() {
            return Ok(());
        }
        if self.meter.is_none() {
            let mut meter = Meter::default();
            if self.reference {
                meter.limit = WAV_SAMPLES;
            }
            if let Some(service) = &self.online {
                let (tx, live) = service.start()?;
                meter.dictation = Some(tx);
                self.live = Some(live);
            }
            self.meter = Some(Arc::new(meter));
        }
        let meter = self.meter.as_ref().unwrap();
        ensure!(
            meter.samples.load(Ordering::Acquire) < meter.limit
                && !meter.exhausted.load(Ordering::Acquire),
            "recording limit reached"
        );
        let mut interval = Interval::new(meter.clone(), self.device.clone())?;
        if !self.defer
            && !self.sharing
            && let Some(route) = &self.route
        {
            let (sender, upload) = route.start()?;
            interval.upload = Some(sender);
            self.upload = Some(upload);
        }
        let interval = Arc::new(interval);
        if self.inbox.is_none() {
            self.start_worker(None)?;
        }
        self.inbox
            .as_ref()
            .unwrap()
            .put(Request::Listen(interval.clone()));
        self.active = Some(interval);
        Ok(())
    }

    /// Pause at the packet boundary. Keep the original take until its
    /// destination accepts it, allowing a failed submission to be retried.
    pub fn export(&mut self) -> Result<Recording> {
        ensure!(self.snapshot().ready, "no microphone samples");
        self.set(State::Paused)?;
        let (tx, rx) = oneshot::channel();
        let meter = self.meter.clone().context("recording missing")?;
        self.inbox
            .as_ref()
            .context("microphone unavailable")?
            .put(Request::Export(meter, tx));
        Ok(rx)
    }

    pub fn snapshot(&self) -> Snapshot {
        let Some(meter) = &self.meter else {
            return Snapshot::default();
        };
        let failed = self
            .active
            .as_ref()
            .is_some_and(|i| i.failed.load(Ordering::Acquire));
        let samples = meter.samples.load(Ordering::Acquire);
        Snapshot {
            failed,
            full: samples == meter.limit || meter.exhausted.load(Ordering::Acquire),
            ready: samples != 0,
            seconds: (samples / RATE) as u64,
            bars: if self.active.is_some() || self.automatic() {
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
        self.upload = None;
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
    fn wake_meter_and_manual_take_share_only_post_keyword_audio() -> Result<()> {
        let take = WakeTake::new();
        let mut recorder = Recorder::from_wake(take.clone(), Some("virtual"));
        recorder.set(State::Listening)?;
        assert!(recorder.automatic() && recorder.active.is_none() && recorder.worker.is_none());
        assert!(!recorder.snapshot().ready);
        for _ in 0..RATE / PACKET {
            assert!(take.append(&[4096; PACKET]));
        }
        let live = recorder.snapshot();
        assert_eq!(live.seconds, 1);
        assert!(live.ready && live.bars[BARS - 1] > 0.5);
        let expected = take.wav(RATE).unwrap();
        recorder.set(State::Paused)?;
        assert!(!recorder.automatic());
        assert_eq!(recorder.snapshot().bars, [0.; BARS]);
        assert!(!take.append(&[123; PACKET]));
        assert!(take.wav(RATE).is_none());
        let export = recorder.export()?;
        recorder.discard();
        assert_eq!(export.blocking_recv()?, expected);
        Ok(())
    }

    #[test]
    fn retrying_accepted_speech_excludes_the_detectors_wait_time() -> Result<()> {
        let take = WakeTake::new();
        let mut recorder = Recorder::from_wake(take.clone(), None);
        assert!(take.append(&[41; PACKET]));
        let expected = take.wav(PACKET).unwrap();
        assert!(take.append(&[0; PACKET]));
        assert_eq!(take.accepted(PACKET).unwrap(), expected);
        recorder.set(State::Paused)?;
        assert!(!recorder.automatic());
        for _ in 0..2 {
            assert_eq!(recorder.export()?.blocking_recv()?, expected);
        }
        Ok(())
    }

    #[test]
    fn early_send_claims_a_wake_recording_once() -> Result<()> {
        let take = WakeTake::new();
        let mut recorder = Recorder::from_wake(take.clone(), None);
        assert!(recorder.export().is_err());
        assert!(take.append(&[302; PACKET]));
        let export = recorder.export()?;
        assert!(!take.append(&[399; PACKET]));
        assert_eq!(export.blocking_recv()?, wav(&[302; PACKET]));
        Ok(())
    }

    #[test]
    fn listening_reblocks_fragmented_device_input_and_stops_on_backpressure() -> Result<()> {
        let meter = Arc::<Meter>::default();
        let interval = Arc::new(Interval::new(meter.clone(), None)?);
        let (tx, mut rx) = mpsc::channel(1);
        let mut take = Take {
            pcm: Vec::with_capacity(PACKET),
            meter,
            stream: Some((tx, interval.clone())),
            upload: None,
        };
        take.append(Some(&[42; 127]), 127);
        take.append(None, PACKET - 127 + 1);
        let packet = rx.try_recv().unwrap();
        assert!(packet[..127].iter().all(|v| *v == 42));
        assert!(packet[127..].iter().all(|v| *v == 0));
        assert_eq!(take.pcm, [0]);
        assert!(!interval.stopped());
        take.append(None, 3 * PACKET);
        assert!(interval.stopped());
        assert_eq!(take.meter.samples.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn playback_queue_distinguishes_a_network_gap_from_end_of_stream() {
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut sound = Speaker::new(rx, cancel.clone(), 24_000);
        let narration = Narration::default();
        sound.narration = Some(narration.clone());
        assert!(sound.available().is_empty() && !sound.ended);
        tx.try_send(vec![1, 2, 3, 4]).unwrap();
        assert_eq!(sound.available(), [1, 2, 3, 4]);
        sound.consumed(2);
        drop(tx);
        assert_eq!(sound.available(), [3, 4]);
        assert!(!sound.ended);
        sound.consumed(2);
        assert!(sound.available().is_empty() && sound.ended);
        assert_eq!(narration.take(), (24_000, vec![1, 2, 3, 4]));
        cancel.store(true, Ordering::Release);
        assert!(sound.stopped());
    }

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
            reference: false,
            meter: Some(meter.clone()),
            wake: None,
            live: None,
            route: None,
            upload: None,
            defer: false,
            sharing: false,
            online: None,
            device: None,
            inbox: None,
            worker: None,
            active: None,
        };
        take.append(None, RATE - 1);
        let old = Arc::new(Interval::new(meter.clone(), None)?);
        recorder.active = Some(old.clone());
        recorder.set(State::Paused)?;
        assert!(old.stopped());
        assert_eq!(recorder.snapshot().seconds, 0);
        recorder.active = Some(Arc::new(Interval::new(meter, None)?));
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
    fn switching_serializes_intervals_and_preserves_audio_through_device_loss() -> Result<()> {
        // Inspect the worker's control mailbox without opening a
        // microphone. Selection, pause and cancellation must never post
        // an unsolicited Listen or clear a partially recorded take.
        let inbox = Arc::<Inbox>::default();
        let mut recorder = Recorder {
            reference: false,
            device: None,
            wake: None,
            live: None,
            route: None,
            upload: None,
            defer: false,
            sharing: false,
            online: None,
            meter: None,
            active: None,
            worker: None,
            inbox: Some(inbox.clone()),
        };
        let next = || {
            inbox
                .pending
                .lock()
                .unwrap()
                .control
                .take()
                .expect("missing recording request")
        };
        recorder.select(Some("first"));
        assert!(inbox.pending.lock().unwrap().control.is_none());
        recorder.set(State::Listening)?;
        let Request::Listen(first) = next() else {
            panic!()
        };
        assert_eq!(first.device.as_deref(), Some("first"));
        let mut take = Take::new(first.meter.clone())?;
        take.append(None, RATE);
        recorder.select(Some("first"));
        recorder.set(State::Listening)?;
        assert!(!first.stopped() && inbox.pending.lock().unwrap().control.is_none());
        recorder.select(Some("second"));
        assert!(first.stopped());
        recorder.set(State::Listening)?;
        let Request::Listen(second) = next() else {
            panic!()
        };
        assert_eq!(second.device.as_deref(), Some("second"));
        assert!(Arc::ptr_eq(&first.meter, &second.meter));
        first.failed.store(true, Ordering::Release);
        assert!(!recorder.snapshot().failed);
        second.failed.store(true, Ordering::Release);
        assert!(recorder.snapshot().failed && recorder.snapshot().ready);
        recorder.set(State::Paused)?;
        recorder.select(None);
        assert!(second.stopped() && !recorder.snapshot().failed);
        assert!(inbox.pending.lock().unwrap().control.is_none());
        assert_eq!(recorder.snapshot().seconds, 1);
        recorder.set(State::Listening)?;
        let Request::Listen(default) = next() else {
            panic!()
        };
        assert!(default.device.is_none() && Arc::ptr_eq(&take.meter, &default.meter));
        take.append(None, RATE);
        assert_eq!(recorder.snapshot().seconds, 2);
        recorder.discard();
        assert!(matches!(next(), Request::Discard));
        assert!(default.stopped() && !recorder.snapshot().ready);
        Ok(())
    }

    #[test]
    fn export_survives_an_immediate_discard_and_has_an_exact_wav_header() -> Result<()> {
        let inbox = Arc::<Inbox>::default();
        let meter = Arc::<Meter>::default();
        let mut take = Take::new(meter.clone())?;
        take.append(Some(&[1, -2, i16::MAX]), 3);
        let mut recorder = Recorder {
            reference: false,
            meter: Some(meter.clone()),
            wake: None,
            live: None,
            route: None,
            upload: None,
            defer: false,
            sharing: false,
            online: None,
            inbox: Some(inbox.clone()),
            device: None,
            worker: None,
            active: None,
        };
        let rx = recorder.export()?;
        recorder.discard();
        let Request::Export(which, tx) = inbox.receive() else {
            panic!()
        };
        assert!(Arc::ptr_eq(&meter, &which));
        tx.send(wav(&take.pcm)).unwrap();
        assert!(matches!(inbox.receive(), Request::Discard));
        let data = rx.blocking_recv()?;
        assert_eq!(&data[..12], b"RIFF\x2a\0\0\0WAVE");
        assert_eq!(&data[24..28], &16000u32.to_le_bytes());
        assert_eq!(&data[36..], b"data\x06\0\0\0\x01\0\xfe\xff\xff\x7f");
        Ok(())
    }

    #[test]
    fn local_reference_grows_past_chat_limit_without_attaching_a_service() -> Result<()> {
        let meter = Arc::new(Meter {
            limit: WAV_SAMPLES,
            ..Meter::default()
        });
        let mut take = Take::new(meter)?;
        take.append(Some(&[11]), 1);
        take.append(None, LIMIT);
        take.append(Some(&[22]), 1);
        assert!(!take.full());
        assert_eq!((take.pcm[0], take.pcm[LIMIT + 1]), (11, 22));
        assert_eq!(take.meter.samples.load(Ordering::Acquire), LIMIT + 2);
        assert!(take.upload.is_none() && take.meter.dictation.is_none());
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
        let next = Interval::new(Arc::default(), None)?;
        next.cancel();
        listen(&mut take, &next)?;
        assert!(take.is_none());
        Ok(())
    }
}
