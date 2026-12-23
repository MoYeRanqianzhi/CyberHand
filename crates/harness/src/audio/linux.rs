//! Use the local desktop's PulseAudio or PipeWire-Pulse service. A
//! synchronous recording API could block forever after device loss, so the
//! worker drives the asynchronous interface with a bounded poll instead.
use super::{BLOCK, Device, Inputs, Interval, RATE, Take};
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

// The public PulseAudio ABI uses native-endian signed PCM. A fragment is
// 20 ms. All playback-only buffer sizes are left at the server defaults.
#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

const PA_CONTEXT_NOAUTOSPAWN: u32 = 1;
const PA_STREAM_ADJUST_LATENCY: u32 = 0x2000;
const PA_STREAM_INTERPOLATE_TIMING: u32 = 0x0002;
const PA_STREAM_AUTO_TIMING_UPDATE: u32 = 0x0008;
const PA_STREAM_DONT_MOVE: u32 = 0x0200;
const PA_CONTEXT_READY: c_int = 4;
const PA_STREAM_READY: c_int = 2;

type Handle = *mut c_void;

// Prefixes of the public pa_source_info and pa_server_info structures.
// Both channel arrays use PA_CHANNELS_MAX entries. Only read fields
// initialized by the server, never copy a whole foreign structure.
#[repr(C)]
struct SourceInfo {
    name: *const c_char,
    index: u32,
    description: *const c_char,
    spec: SampleSpec,
    channels: u8,
    positions: [c_int; 32],
    owner: u32,
    volume_channels: u8,
    volumes: [u32; 32],
    mute: c_int,
    monitor_of_sink: u32,
    monitor_of_sink_name: *const c_char,
}

#[repr(C)]
struct ServerInfo {
    identity: [*const c_char; 4],
    spec: SampleSpec,
    sink: *const c_char,
    source: *const c_char,
}

// Public pa_timing_info prefix through the server's byte read position.
// The local write position advances on submission, so it cannot establish
// which samples have actually left a prebuffered playback stream.
#[repr(C)]
struct TimingInfo {
    timestamp: libc::timeval,
    synchronized_clocks: c_int,
    sink_usec: u64,
    source_usec: u64,
    transport_usec: u64,
    playing: c_int,
    write_index_corrupt: c_int,
    write_index: i64,
    read_index_corrupt: c_int,
    read_index: i64,
}

type SourceCallback = unsafe extern "C" fn(Handle, *const SourceInfo, c_int, Handle);
type ServerCallback = unsafe extern "C" fn(Handle, *const ServerInfo, Handle);

// Bind only the public C functions used by a recording. Keep the library
// alive for the full lifetime of its function pointers and opaque handles.
macro_rules! pulse {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)+) => {
        struct Pulse {
            _lib: Library,
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
        }
        impl Pulse {
            fn load() -> Result<Self> {
                // SAFETY: These signatures match libpulse.so.0's mainloop,
                // context and stream headers. No symbol survives dlclose.
                unsafe {
                    let lib = Library::new("libpulse.so.0")?;
                    Ok(Self {
                        $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)+
                        _lib: lib,
                    })
                }
            }
        }
    };
}

pulse! {
    pa_mainloop_new() -> Handle;
    pa_mainloop_get_api(Handle) -> Handle;
    pa_mainloop_free(Handle);
    pa_mainloop_prepare(Handle, c_int) -> c_int;
    pa_mainloop_poll(Handle) -> c_int;
    pa_mainloop_dispatch(Handle) -> c_int;
    pa_context_new(Handle, *const c_char) -> Handle;
    pa_context_connect(Handle, *const c_char, u32, *const c_void) -> c_int;
    pa_context_get_state(Handle) -> c_int;
    pa_context_disconnect(Handle);
    pa_context_unref(Handle);
    pa_context_get_source_info_list(Handle, SourceCallback, Handle) -> Handle;
    pa_context_get_server_info(Handle, ServerCallback, Handle) -> Handle;
    pa_operation_cancel(Handle);
    pa_operation_unref(Handle);
    pa_stream_new(Handle, *const c_char, *const SampleSpec, *const c_void) -> Handle;
    pa_stream_connect_record(Handle, *const c_char, *const BufferAttr, u32) -> c_int;
    pa_stream_connect_playback(Handle, *const c_char, *const BufferAttr, u32, *const c_void, Handle) -> c_int;
    pa_stream_writable_size(Handle) -> usize;
    pa_stream_get_latency(Handle, *mut u64, *mut c_int) -> c_int;
    pa_stream_get_timing_info(Handle) -> *const TimingInfo;
    pa_stream_update_timing_info(Handle, Option<unsafe extern "C" fn(Handle, c_int, Handle)>, Handle) -> Handle;
    pa_stream_get_underflow_index(Handle) -> i64;
    pa_stream_is_suspended(Handle) -> c_int;
    pa_stream_write(Handle, *const c_void, usize, Option<unsafe extern "C" fn(Handle)>, i64, c_int) -> c_int;
    pa_stream_drain(Handle, unsafe extern "C" fn(Handle, c_int, Handle), Handle) -> Handle;
    pa_stream_get_state(Handle) -> c_int;
    pa_stream_get_device_name(Handle) -> *const c_char;
    pa_stream_peek(Handle, *mut *const c_void, *mut usize) -> c_int;
    pa_stream_drop(Handle) -> c_int;
    pa_stream_disconnect(Handle) -> c_int;
    pa_stream_unref(Handle);
}

struct Session {
    pulse: Pulse,
    mainloop: Handle,
    context: Handle,
    stream: Handle,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: Each non-null handle owns one reference. The stream
        // depends on the context and the context depends on the mainloop.
        let p = &self.pulse;
        unsafe {
            if !self.stream.is_null() {
                (p.pa_stream_disconnect)(self.stream);
                (p.pa_stream_unref)(self.stream);
            }
            if !self.context.is_null() {
                (p.pa_context_disconnect)(self.context);
                (p.pa_context_unref)(self.context);
            }
            (p.pa_mainloop_free)(self.mainloop);
        }
    }
}

fn local_socket(address: &str) -> Result<CString> {
    let path = address.strip_prefix("unix:").unwrap_or(address);
    // The server parameter accepts a whitespace-separated fallback list.
    // Restrict it to exactly one filesystem socket, including on WSLg.
    ensure!(
        path.starts_with('/') && !path.contains(char::is_whitespace),
        "expected a local audio socket"
    );
    Ok(CString::new(format!("unix:{path}"))?)
}

fn server() -> Result<CString> {
    if let Ok(address) = std::env::var("PULSE_SERVER") {
        return local_socket(&address);
    }
    let runtime = std::env::var("PULSE_RUNTIME_PATH").unwrap_or_else(|_| {
        let base = std::env::var("XDG_RUNTIME_DIR")
            // SAFETY: getuid takes no pointers and cannot fail.
            .unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
        format!("{base}/pulse")
    });
    local_socket(&format!("{runtime}/native"))
}

#[derive(Default)]
struct Query {
    inputs: Inputs,
    sink: Option<String>,
    monitors: Vec<(String, String)>,
    sources_done: c_int,
    server_done: bool,
}

unsafe extern "C" fn source_info(_: Handle, info: *const SourceInfo, end: c_int, data: Handle) {
    // SAFETY: Only dispatch on the querying thread can call this function.
    // Pulse lends the source and its strings for this callback only.
    unsafe {
        let query = &mut *data.cast::<Query>();
        if end != 0 {
            query.sources_done = end;
            return;
        }
        // Hardware and virtual inputs have PA_INVALID_INDEX here. A sink
        // monitor would record desktop playback, even if named like a mic.
        if info.is_null() || (*info).name.is_null() {
            return;
        }
        let Ok(id) = CStr::from_ptr((*info).name).to_str() else {
            return;
        };
        if (*info).monitor_of_sink != u32::MAX {
            let owner = (*info).monitor_of_sink_name;
            if !owner.is_null()
                && let Ok(sink) = CStr::from_ptr(owner).to_str()
            {
                query.monitors.push((sink.into(), id.into()));
            }
            return;
        }
        let name = if (*info).description.is_null() {
            String::new()
        } else {
            CStr::from_ptr((*info).description)
                .to_string_lossy()
                .into_owned()
        };
        query.inputs.devices.push(Device {
            id: id.into(),
            name,
        });
    }
}

unsafe extern "C" fn server_info(_: Handle, info: *const ServerInfo, data: Handle) {
    // SAFETY: The query lives until both operations have been cancelled.
    // The default is a symbolic source name, never a numeric source index.
    unsafe {
        let query = &mut *data.cast::<Query>();
        if !info.is_null() && !(*info).sink.is_null() {
            query.sink = CStr::from_ptr((*info).sink)
                .to_str()
                .ok()
                .map(str::to_owned);
        }
        if !info.is_null() && !(*info).source.is_null() {
            query.inputs.default = CStr::from_ptr((*info).source)
                .to_str()
                .ok()
                .map(str::to_owned);
        }
        query.server_done = true;
    }
}

impl Session {
    fn connect() -> Result<Self> {
        let address = server()?;
        let pulse = Pulse::load()?;
        // SAFETY: The worker exclusively drives the mainloop. Session
        // releases any partially initialized handles on error.
        unsafe {
            let mainloop = (pulse.pa_mainloop_new)();
            ensure!(!mainloop.is_null(), "cannot allocate audio loop");
            let mut session = Self {
                pulse,
                mainloop,
                context: null_mut(),
                stream: null_mut(),
            };
            let p = &session.pulse;
            session.context = (p.pa_context_new)(
                (p.pa_mainloop_get_api)(mainloop),
                c"CyberHand Harness".as_ptr(),
            );
            ensure!(!session.context.is_null(), "cannot create audio context");
            ensure!(
                (p.pa_context_connect)(
                    session.context,
                    address.as_ptr(),
                    PA_CONTEXT_NOAUTOSPAWN,
                    null()
                ) >= 0,
                "cannot connect to desktop audio"
            );
            Ok(session)
        }
    }

    fn poll(&self, progress: Instant) -> Result<bool> {
        ensure!(
            progress.elapsed() < Duration::from_secs(3),
            "audio service stopped responding"
        );
        // SAFETY: All dispatches and callbacks run on this thread.
        // The timeout is in microseconds so cancellation is bounded
        // even if the server sends neither a reply nor an audio packet.
        let p = &self.pulse;
        unsafe {
            ensure!(
                (p.pa_mainloop_prepare)(self.mainloop, 20_000) >= 0
                    && (p.pa_mainloop_poll)(self.mainloop) >= 0
                    && (p.pa_mainloop_dispatch)(self.mainloop) >= 0,
                "audio dispatch failed"
            );
            match (p.pa_context_get_state)(self.context) {
                1..=3 => Ok(false),
                PA_CONTEXT_READY => Ok(true),
                _ => bail!("desktop audio unavailable"),
            }
        }
    }

    fn devices(&self, stopped: impl Fn() -> bool) -> Result<Query> {
        let start = Instant::now();
        while !self.poll(start)? {
            ensure!(!stopped(), "microphone selection cancelled");
        }
        let mut query = Query::default();
        let data = (&raw mut query).cast();
        let p = &self.pulse;
        // SAFETY: Issue both requests together. The stack slot stays put
        // through dispatch. Cancel both operations on every return path
        // before their callbacks could observe a dangling pointer.
        unsafe {
            let sources = (p.pa_context_get_source_info_list)(self.context, source_info, data);
            let server = (p.pa_context_get_server_info)(self.context, server_info, data);
            let result = loop {
                if sources.is_null() || server.is_null() {
                    break Err(anyhow::anyhow!("cannot list audio inputs"));
                }
                if query.sources_done != 0 && query.server_done {
                    break Ok(());
                }
                if stopped() {
                    break Err(anyhow::anyhow!("microphone selection cancelled"));
                }
                if let Err(error) = self.poll(start) {
                    break Err(error);
                }
            };
            for op in [sources, server] {
                if !op.is_null() {
                    (p.pa_operation_cancel)(op);
                    (p.pa_operation_unref)(op);
                }
            }
            result?;
        }
        ensure!(query.sources_done > 0, "audio input enumeration failed");
        Ok(query)
    }
}

pub fn inputs() -> Result<Inputs> {
    Ok(Session::connect()?.devices(|| false)?.inputs)
}

impl Query {
    fn select(&self, source_kind: &super::Source) -> Result<CString> {
        match source_kind {
            super::Source::Microphone(device) => source(&self.inputs, device.as_deref()),
            super::Source::System => {
                // Names are opaque. Resolve through the owning sink,
                // never by appending a suffix to a user-supplied ID.
                let sink = self.sink.as_ref().context("missing default audio output")?;
                let (_, name) = self
                    .monitors
                    .iter()
                    .find(|(owner, _)| owner == sink)
                    .context("no monitor for the default audio output")?;
                Ok(CString::new(name.as_str())?)
            }
        }
    }
}

// Resolve the default afresh on every start. A name from a config file
// must exactly match a source, never a server alias, index or monitor.
fn source(inputs: &Inputs, device: Option<&str>) -> Result<CString> {
    let id = device
        .or(inputs.default.as_deref())
        .context("no default microphone")?;
    ensure!(
        inputs.devices.iter().any(|item| item.id == id),
        "selected microphone unavailable"
    );
    Ok(CString::new(id)?)
}

// The server may group multiple 20 ms periods into a single fragment.
// Bound the initial fragment by the same half-second queue we request.
const MAX_FRAGMENT: usize = RATE / 2;
const WINDOW: usize = 4 * BLOCK;

// Some desktop bridges replay buffered device packets at many times the
// sample rate when a source is reopened. Such packets can predate the
// gesture, including speech during a pause. Do not publish the initial
// samples until the source follows its clock. Keep normal onsets intact.
struct Startup {
    opened: Instant,
    first: Option<(Instant, usize)>,
    prefix: Zeroizing<[i16; MAX_FRAGMENT + WINDOW]>,
    len: usize,
    draining: bool,
    live: bool,
}

impl Startup {
    fn new() -> Self {
        Self {
            opened: Instant::now(),
            first: None,
            prefix: Zeroizing::new([0; MAX_FRAGMENT + WINDOW]),
            len: 0,
            draining: false,
            live: false,
        }
    }

    fn push(&mut self, now: Instant, take: &mut Take, pcm: Option<&[i16]>, frames: usize) {
        if self.live {
            take.append(pcm, frames);
            return;
        }
        // The first fragment was already complete at the first timestamp.
        // Only the following samples measure elapsed time. Allow one 10 ms
        // period of jitter and reject data older than the device opening.
        let (first, initial) = *self.first.get_or_insert((now, frames));
        let following = self.len + frames - initial;
        let ahead = |since, count: usize| {
            now.duration_since(since).as_micros() * (RATE as u128)
                < count.saturating_sub(BLOCK) as u128 * 1_000_000
        };
        if (self.len == 0 && (frames > MAX_FRAGMENT || ahead(self.opened, frames)))
            || (following >= WINDOW && ahead(first, following))
        {
            // During a burst count packets without copying their contents.
            if !self.draining {
                self.prefix[..self.len].zeroize();
            }
            self.draining = true;
            self.first = Some((now, frames));
            self.len = frames;
        } else if following < WINDOW {
            if !self.draining
                && let Some(data) = pcm
            {
                self.prefix[self.len..self.len + frames].copy_from_slice(data);
            }
            self.len += frames;
        } else {
            if !self.draining {
                take.append(Some(&self.prefix[..self.len]), self.len);
                self.prefix[..self.len].zeroize();
            }
            self.live = true;
            take.append(pcm, frames);
        }
    }
}

pub(super) fn capture(interval: &Interval, take: &mut Take) -> Result<()> {
    let mut session = Session::connect()?;
    let devices = session.devices(|| interval.stopped())?;
    let selected = devices.select(&interval.source)?;
    let system = matches!(interval.source, super::Source::System);
    if interval.stopped() {
        return Ok(());
    }
    let spec = SampleSpec {
        format: if cfg!(target_endian = "little") { 3 } else { 4 },
        rate: RATE as u32,
        channels: 1,
    };
    let attr = BufferAttr {
        maxlength: (MAX_FRAGMENT * 2) as u32,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: (RATE / 50 * 2) as u32,
    };
    // SAFETY: The worker exclusively owns the mainloop and stream. Pin
    // this interval to one input, including when the server changes its
    // default or attempts to rescue streams from an unplugged device.
    unsafe {
        let p = &session.pulse;
        let name = if system {
            c"Skydive system audio"
        } else {
            c"Voice input"
        };
        let stream = (p.pa_stream_new)(session.context, name.as_ptr(), &spec, null());
        ensure!(!stream.is_null(), "cannot create recording stream");
        session.stream = stream;
        ensure!(
            (p.pa_stream_connect_record)(
                stream,
                selected.as_ptr(),
                &attr,
                PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE,
            ) >= 0,
            "cannot open audio source"
        );
        let mut progress = Instant::now();
        let mut startup = Startup::new();
        while !interval.stopped() && !take.full() {
            if !session.poll(progress)? || interval.stopped() {
                continue;
            }
            match (p.pa_stream_get_state)(stream) {
                1 => continue,
                PA_STREAM_READY => {}
                _ => bail!("microphone disconnected"),
            }
            let actual = (p.pa_stream_get_device_name)(stream);
            ensure!(
                !actual.is_null() && CStr::from_ptr(actual) == selected.as_c_str(),
                "audio source changed unexpectedly"
            );
            // A suspended output can legitimately produce no fragments.
            // Its state and exact endpoint must still be checked.
            if system {
                progress = Instant::now();
            }
            while !interval.stopped() && !take.full() {
                let mut data = null();
                let mut bytes = 0;
                ensure!(
                    (p.pa_stream_peek)(stream, &mut data, &mut bytes) == 0,
                    "cannot read microphone"
                );
                if bytes == 0 {
                    break;
                }
                // A gap has length but no pointer. It advances the sample
                // clock like silence and, unlike an empty peek, needs drop.
                let frames = bytes / 2;
                ensure!(
                    bytes.is_multiple_of(2)
                        && bytes <= isize::MAX as usize
                        && data.cast::<i16>().is_aligned(),
                    "invalid microphone fragment"
                );
                let pcm = (!data.is_null())
                    .then(|| std::slice::from_raw_parts(data.cast::<i16>(), frames));
                let now = Instant::now();
                startup.push(now, take, pcm, frames);
                ensure!(
                    (p.pa_stream_drop)(stream) == 0,
                    "cannot release microphone fragment"
                );
                if startup.live {
                    progress = now;
                }
            }
        }
    }
    Ok(())
}

unsafe extern "C" fn drained(_: Handle, success: c_int, data: Handle) {
    // SAFETY: Dispatch runs on the speaker thread. The completion slot
    // stays alive until the drain operation is cancelled and released.
    unsafe { *data.cast::<i32>() = if success == 0 { -1 } else { 1 } };
}

// At an underrun Pulse stops interpolating the stream clock, even though
// the sink can still be playing the last fragment. A drain acknowledgement
// likewise describes the server queue, not the hardware buffer. Count down
// the measured latency only after the server consumed this exact prefix.
#[derive(Default)]
struct PlaybackTail {
    last: Option<(usize, Instant, Duration)>,
}

impl PlaybackTail {
    fn position(
        &mut self,
        submitted: usize,
        rate: u32,
        latency_us: Option<u64>,
        consumed: usize,
        now: Instant,
    ) -> Option<usize> {
        let previous = self.last.take();
        // A suspension or missing timing sample breaks the running clock.
        // Never credit that elapsed time to either this or a later burst.
        let mut pending = Duration::from_micros(latency_us?);
        if consumed >= submitted {
            if let Some((end, then, left)) = previous
                && end == submitted
            {
                pending = pending.min(left.saturating_sub(now.duration_since(then)));
            }
            self.last = Some((submitted, now, pending));
        }
        let frames = (pending.as_nanos() * u128::from(rate)).div_ceil(1_000_000_000);
        // PipeWire can hold a partial processing block until more data
        // or a drain arrives. Interpolation may already say zero latency
        // before the underrun notification, so cap every published value.
        Some(consumed.min((submitted as u128).saturating_sub(frames) as usize))
    }
}

/// The Pulse server receives little-endian speech in small blocks. A stop
/// disconnects immediately. Only an ordinary end waits for audible drain.
pub(super) fn play(audio: &mut super::Speaker) -> Result<()> {
    let mut session = Session::connect()?;
    let mut progress = Instant::now();
    while !session.poll(progress)? {
        if audio.stopped() {
            return Ok(());
        }
    }
    let rate = audio.rate;
    let spec = SampleSpec {
        format: 3,
        rate,
        channels: 1,
    };
    let attr = BufferAttr {
        maxlength: rate / 4,
        tlength: rate / 5,
        minreq: rate / 25,
        // Preserve the first syllable after opening or an HTTP gap.
        // With prebuf=0 the server advances its read index over silence
        // even before any samples arrive. Start with one complete sample.
        prebuf: 2,
        fragsize: u32::MAX,
    };
    // SAFETY: Null device selects the local default output. The server
    // copies each input buffer synchronously when free_cb is null. Stream
    // state and callbacks remain on this session's dispatch thread.
    unsafe {
        let p = &session.pulse;
        let stream = (p.pa_stream_new)(session.context, c"Speech".as_ptr(), &spec, null());
        ensure!(!stream.is_null(), "cannot create playback stream");
        session.stream = stream;
        let mut flags = PA_STREAM_ADJUST_LATENCY;
        if audio.rendered.is_some() {
            flags |= PA_STREAM_AUTO_TIMING_UPDATE | PA_STREAM_INTERPOLATE_TIMING;
        }
        let mut submitted = 0usize;
        let mut tail = PlaybackTail::default();
        let mut next_refresh = Instant::now();
        let mut publish = |audio: &super::Speaker, submitted: usize, drained: bool| {
            let Some(rendered) = &audio.rendered else {
                return true;
            };
            let mut us = 0;
            let mut negative = 0;
            let running = (p.pa_stream_is_suspended)(stream) == 0
                && (p.pa_stream_get_latency)(stream, &mut us, &mut negative) == 0
                && negative == 0;
            // Both indices are byte offsets in the same sequential mono
            // PCM16 stream. A fresh underrun can precede its timing update.
            let now = Instant::now();
            let mut read = (p.pa_stream_get_underflow_index)(stream).max(0);
            let info = (p.pa_stream_get_timing_info)(stream);
            if !info.is_null() && (*info).read_index_corrupt == 0 {
                read = read.max((*info).read_index);
                // Automatic updates back off on long answers. Refresh at
                // most once per poll interval while samples are moving.
                // No callback or application data outlives this dispatch.
                if running && !drained && (*info).playing != 0 && now >= next_refresh {
                    next_refresh = now + Duration::from_millis(20);
                    let op = (p.pa_stream_update_timing_info)(stream, None, null_mut());
                    if !op.is_null() {
                        (p.pa_operation_unref)(op);
                    }
                }
            }
            let consumed = if drained {
                submitted
            } else {
                read as usize / 2
            };
            let Some(frames) = tail.position(submitted, rate, running.then_some(us), consumed, now)
            else {
                return false;
            };
            rendered.fetch_max(frames, std::sync::atomic::Ordering::Release);
            frames == submitted
        };
        ensure!(
            (p.pa_stream_connect_playback)(stream, null(), &attr, flags, null(), null_mut()) >= 0,
            "cannot open speaker"
        );
        while !audio.stopped() {
            if !session.poll(progress)? {
                continue;
            }
            match (p.pa_stream_get_state)(stream) {
                1 => continue,
                PA_STREAM_READY => {}
                _ => bail!("speaker disconnected"),
            }
            publish(audio, submitted, false);
            let mut free = (p.pa_stream_writable_size)(stream);
            ensure!(free != usize::MAX, "speaker buffer unavailable");
            while free >= 2 && !audio.stopped() {
                let block = audio.available();
                let bytes = block.len().min(free & !1);
                progress = Instant::now();
                if bytes == 0 {
                    break;
                }
                ensure!(
                    (p.pa_stream_write)(stream, block.as_ptr().cast(), bytes, None, 0, 0) >= 0,
                    "speaker write failed"
                );
                free -= bytes;
                audio.consumed(bytes);
                submitted += bytes / 2;
            }
            if audio.ended {
                let mut done = 0i32;
                let op = (p.pa_stream_drain)(stream, drained, (&raw mut done).cast());
                ensure!(!op.is_null(), "cannot drain speaker");
                let result = loop {
                    let played = publish(audio, submitted, done > 0);
                    if done < 0 || (done > 0 && played) || audio.stopped() {
                        break Ok(());
                    }
                    if let Err(error) = session.poll(progress) {
                        break Err(error);
                    }
                };
                (p.pa_operation_cancel)(op);
                (p.pa_operation_unref)(op);
                result?;
                ensure!(done > 0 || audio.stopped(), "speaker failed");
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underrun_drains_only_the_confirmed_prefix_on_a_running_sink() {
        let mut tail = PlaybackTail::default();
        let start = Instant::now();
        let mut played = |ms, frames, latency, consumed| {
            tail.position(
                frames,
                24_000,
                latency,
                consumed,
                start + Duration::from_millis(ms),
            )
        };
        // A 240 ms response stalls with 30 ms left in the output device.
        // A stable latency while the server still has data is not a drain.
        assert_eq!(played(0, 5760, Some(30_000), 5280), Some(5040));
        assert_eq!(played(50, 5760, Some(30_000), 5760), Some(5040));
        assert_eq!(played(60, 5760, Some(30_000), 5760), Some(5280));
        assert_eq!(played(80, 5760, Some(30_000), 5760), Some(5760));
        // A new burst can underrun between two polls. Its own latency
        // must run down independently, excluding a device suspension.
        assert_eq!(played(120, 7200, Some(30_000), 7200), Some(6480));
        assert_eq!(played(130, 7200, None, 7200), None);
        assert_eq!(played(980, 7200, Some(20_000), 7200), Some(6720));
        assert_eq!(played(1000, 7200, Some(20_000), 7200), Some(7200));
    }

    #[test]
    fn zero_latency_does_not_publish_an_unconsumed_partial_block() {
        let mut tail = PlaybackTail::default();
        let start = Instant::now();
        // At 24 kHz a 240 ms burst contains 5760 frames. With 512-frame
        // blocks the server can retain 128 frames across a long gap.
        let mut played = |ms, submitted, consumed| {
            tail.position(
                submitted,
                24_000,
                Some(0),
                consumed,
                start + Duration::from_millis(ms),
            )
        };
        assert_eq!(played(1, 128, 0), Some(0));
        assert_eq!(played(240, 5760, 5632), Some(5632));
        assert_eq!(played(800, 5760, 5632), Some(5632));
        assert_eq!(played(840, 11520, 6144), Some(6144));
        assert_eq!(played(1080, 11520, 11264), Some(11264));
        assert_eq!(played(1100, 11520, 11520), Some(11520));
    }

    #[test]
    fn desktop_audio_selects_only_the_monitor_owned_by_the_default_output() -> Result<()> {
        use super::super::Source;
        let mut query = Query {
            sink: Some("output".into()),
            monitors: vec![("other".into(), "another".into())],
            ..Default::default()
        };
        assert!(query.select(&Source::System).is_err());
        query.monitors.push(("output".into(), "opaque".into()));
        query.inputs.default = Some("opaque".into());
        assert!(query.select(&Source::Microphone(None)).is_err());
        assert!(
            query
                .select(&Source::Microphone(Some("opaque".into())))
                .is_err()
        );
        assert_eq!(query.select(&Source::System)?.as_c_str(), c"opaque");
        Ok(())
    }

    #[test]
    fn capture_requires_an_exact_input_even_when_the_server_offers_a_fallback() -> Result<()> {
        let mut inputs = Inputs {
            default: Some("headset".into()),
            devices: vec![
                Device {
                    id: "desk".into(),
                    name: "USB".into(),
                },
                Device {
                    id: "headset".into(),
                    name: "USB".into(),
                },
            ],
        };
        assert_eq!(source(&inputs, None)?.as_bytes(), b"headset");
        assert_eq!(source(&inputs, Some("desk"))?.as_bytes(), b"desk");
        for invalid in ["", "2", "USB", "missing", "@DEFAULT_SOURCE@", "desk\0usb"] {
            assert!(source(&inputs, Some(invalid)).is_err());
        }
        inputs.default = Some("speaker.monitor".into());
        assert!(source(&inputs, None).is_err());
        inputs.default = None;
        assert!(source(&inputs, None).is_err());
        assert_eq!(source(&inputs, Some("desk"))?.as_bytes(), b"desk");
        Ok(())
    }

    #[test]
    fn buffered_startup_cannot_enter_a_resumed_take() -> Result<()> {
        let mut take = Take::new(Default::default())?;
        take.append(Some(&[7]), 1);
        let mut start = Startup::new();
        let mut now = Instant::now();
        for _ in 0..185 {
            start.push(now, &mut take, Some(&[1; BLOCK]), BLOCK);
            now += Duration::from_millis(1);
        }
        assert_eq!(take.pcm, [7]);
        for _ in 0..10 {
            now += Duration::from_millis(10);
            start.push(now, &mut take, Some(&[2; BLOCK]), BLOCK);
        }
        assert!(take.pcm.len() > BLOCK * 4);
        assert!(take.pcm[1..].iter().all(|&v| v == 2));
        Ok(())
    }

    #[test]
    fn ordinary_input_preserves_its_first_samples_and_silence() -> Result<()> {
        let mut take = Take::new(Default::default())?;
        let mut start = Startup::new();
        let mut now = start.opened + Duration::from_millis(20);
        for index in 0..5 {
            let data = [index; BLOCK * 2];
            start.push(
                now,
                &mut take,
                (index != 0).then_some(data.as_slice()),
                data.len(),
            );
            now += Duration::from_millis(20);
        }
        assert_eq!(take.pcm.len(), BLOCK * 10);
        assert_eq!(take.pcm[0], 0);
        assert_eq!(take.pcm[BLOCK * 2], 1);
        assert_eq!(take.pcm.last(), Some(&4));
        Ok(())
    }

    #[test]
    fn a_large_first_fragment_does_not_clip_the_start_of_a_word() -> Result<()> {
        // A delayed first callback can combine several periods. Later
        // packets still arrive at the real sample rate.
        let mut take = Take::new(Default::default())?;
        let mut start = Startup::new();
        let now = start.opened + Duration::from_millis(60);
        let onset = [17; 6 * BLOCK];
        start.push(now, &mut take, Some(&onset), onset.len());
        for delay in [20, 40, 60, 80] {
            start.push(
                now + Duration::from_millis(delay),
                &mut take,
                None,
                2 * BLOCK,
            );
        }
        assert_eq!(take.pcm.len(), BLOCK * 14);
        assert_eq!(&take.pcm[..onset.len()], &onset);
        Ok(())
    }

    #[test]
    fn a_fragment_older_than_the_recording_is_discarded_even_if_the_rest_is_live() -> Result<()> {
        let mut take = Take::new(Default::default())?;
        let mut start = Startup::new();
        let now = start.opened + Duration::from_millis(5);
        let stale = [1; 6 * BLOCK];
        start.push(now, &mut take, Some(&stale), stale.len());
        for delay in [20, 40, 60, 80] {
            start.push(
                now + Duration::from_millis(delay),
                &mut take,
                Some(&[2; BLOCK * 2]),
                BLOCK * 2,
            );
        }
        assert!(!take.pcm.is_empty() && take.pcm.iter().all(|&s| s == 2));
        Ok(())
    }

    #[test]
    fn microphone_requires_one_local_audio_socket() {
        assert!(local_socket("unix:/run/user/1000/pulse/native").is_ok());
        assert!(local_socket("/mnt/wslg/PulseServer").is_ok());
        for value in [
            "",
            "tcp:example.org",
            "unix:relative",
            "unix:/tmp/server tcp:other",
        ] {
            assert!(local_socket(value).is_err());
        }
    }
}
