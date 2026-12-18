//! Use the local desktop's PulseAudio or PipeWire-Pulse service. A
//! synchronous recording API could block forever after device loss, so the
//! worker drives the asynchronous interface with a bounded poll instead.
use super::{BLOCK, Interval, RATE, Take};
use anyhow::{Result, bail, ensure};
use libloading::Library;
use std::{
    ffi::{CString, c_char, c_int, c_void},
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
const PA_CONTEXT_READY: c_int = 4;
const PA_STREAM_READY: c_int = 2;

type Handle = *mut c_void;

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
    pa_stream_new(Handle, *const c_char, *const SampleSpec, *const c_void) -> Handle;
    pa_stream_connect_record(Handle, *const c_char, *const BufferAttr, u32) -> c_int;
    pa_stream_get_state(Handle) -> c_int;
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
    let address = server()?;
    let pulse = Pulse::load()?;
    // SAFETY: The worker exclusively owns the mainloop and all handles
    // derived from it. No callbacks or borrowed data outlive this session.
    unsafe {
        let mainloop = (pulse.pa_mainloop_new)();
        ensure!(!mainloop.is_null(), "cannot allocate audio loop");
        let mut session = Session {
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
        let context = session.context;
        ensure!(
            (p.pa_context_connect)(context, address.as_ptr(), PA_CONTEXT_NOAUTOSPAWN, null()) >= 0,
            "cannot connect to desktop audio"
        );
        let mut progress = Instant::now();
        let mut startup = Startup::new();
        while !interval.stopped() && !take.full() {
            ensure!(
                progress.elapsed() < Duration::from_secs(3),
                "audio service stopped responding"
            );
            // pa_mainloop_prepare takes microseconds. Stop is observed even
            // if no microphone packet or connection event ever arrives.
            ensure!(
                (p.pa_mainloop_prepare)(mainloop, 20_000) >= 0
                    && (p.pa_mainloop_poll)(mainloop) >= 0
                    && (p.pa_mainloop_dispatch)(mainloop) >= 0,
                "audio dispatch failed"
            );
            if interval.stopped() {
                break;
            }
            match (p.pa_context_get_state)(context) {
                1..=3 => continue,
                PA_CONTEXT_READY => {}
                _ => bail!("desktop audio unavailable"),
            }
            if session.stream.is_null() {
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
                session.stream = (p.pa_stream_new)(context, c"Voice input".as_ptr(), &spec, null());
                ensure!(!session.stream.is_null(), "cannot create recording stream");
                ensure!(
                    (p.pa_stream_connect_record)(
                        session.stream,
                        null(),
                        &attr,
                        PA_STREAM_ADJUST_LATENCY
                    ) >= 0,
                    "cannot open default input"
                );
            }
            let stream = session.stream;
            match (p.pa_stream_get_state)(stream) {
                1 => continue,
                PA_STREAM_READY => {}
                _ => bail!("microphone disconnected"),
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

#[cfg(test)]
mod tests {
    use super::*;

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
