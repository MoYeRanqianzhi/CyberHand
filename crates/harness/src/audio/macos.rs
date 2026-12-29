//! Work on the existing recorder/speaker threads. Core Audio callbacks
//! never call an async runtime, serialize JSON or borrow Rust buffers.
use super::{Inputs, Interval, Speaker, Take};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::NonNull,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

unsafe extern "C" {
    fn ch_audio_devices() -> *mut c_char;
    fn ch_audio_permission(request: bool) -> i32;
    fn ch_record_open(device: *const c_char, error: *mut i32) -> *mut c_void;
    fn ch_record_read(queue: *mut c_void, block: *mut i16) -> i32;
    fn ch_record_close(queue: *mut c_void);
    fn ch_play_open(rate: u32, error: *mut i32) -> *mut c_void;
    fn ch_play_write(queue: *mut c_void, pcm: *const u8, bytes: usize) -> i32;
    fn ch_play_position(queue: *mut c_void) -> u64;
    fn ch_play_close(queue: *mut c_void);
}

pub fn inputs() -> Result<Inputs> {
    // SAFETY: device enumeration does not activate the microphone. The
    // returned JSON string is a NUL-terminated malloc allocation.
    let raw = unsafe { ch_audio_devices() };
    ensure!(!raw.is_null(), "Core Audio device enumeration failed");
    let result = serde_json::from_slice(unsafe { CStr::from_ptr(raw) }.to_bytes());
    unsafe { libc::free(raw.cast()) };
    Ok(result?)
}

struct Recording(NonNull<c_void>);
impl Drop for Recording {
    fn drop(&mut self) {
        // SAFETY: stop callbacks and wipe the native ring before releasing it.
        unsafe { ch_record_close(self.0.as_ptr()) }
    }
}
pub(super) fn capture(interval: &Interval, take: &mut Take) -> Result<()> {
    let list = inputs()?;
    let id = interval
        .device
        .as_deref()
        .or(list.default.as_deref())
        .context("no default microphone")?;
    ensure!(
        list.devices.iter().any(|d| d.id == id),
        "selected microphone is offline"
    );
    let name = CString::new(id)?;
    let mut request = true;
    while !interval.stopped() {
        // SAFETY: permission prompt completion retains no worker data.
        match unsafe { ch_audio_permission(request) } {
            1 => break,
            0 => {
                request = false;
                thread::sleep(Duration::from_millis(40));
            }
            _ => bail!(
                "allow microphone access in System Settings > Privacy & Security > Microphone"
            ),
        }
    }
    if interval.stopped() {
        return Ok(());
    }
    let mut error = 0;
    // SAFETY: AudioQueue copies the requested device UID during creation.
    let queue = NonNull::new(unsafe { ch_record_open(name.as_ptr(), &mut error) })
        .map(Recording)
        .with_context(|| format!("cannot open the selected macOS microphone (code {error})"))?;
    let mut buffer = Zeroizing::new([0i16; 320]);
    let mut progress = Instant::now();
    while !interval.stopped() && !take.full() {
        // SAFETY: one queue block is at most 320 mono 16-bit samples.
        let count = unsafe { ch_record_read(queue.0.as_ptr(), buffer.as_mut_ptr()) };
        ensure!(
            count >= 0,
            "Core Audio capture interrupted. Start a new recording"
        );
        if count > 0 {
            progress = Instant::now();
            take.append(Some(&buffer[..count as usize]), count as usize);
        } else {
            ensure!(
                progress.elapsed() < Duration::from_secs(3),
                "macOS microphone stopped delivering audio"
            );
        }
    }
    Ok(())
}

struct Playback(NonNull<c_void>);
impl Drop for Playback {
    fn drop(&mut self) {
        // SAFETY: each output queue belongs exclusively to one speech task.
        unsafe { ch_play_close(self.0.as_ptr()) }
    }
}
pub(super) fn play(audio: &mut Speaker) -> Result<()> {
    let mut error = 0;
    // SAFETY: the worker owns the returned queue until cancellation or drain.
    let queue = NonNull::new(unsafe { ch_play_open(audio.rate, &mut error) })
        .map(Playback)
        .with_context(|| format!("cannot open macOS playback (code {error})"))?;
    let mut submitted = 0usize;
    let mut progress = Instant::now();
    let mut rendered = 0;
    while !audio.stopped() {
        let data = audio.available();
        let used = if !data.is_empty() {
            // SAFETY: the bridge copies at most one block before return.
            unsafe { ch_play_write(queue.0.as_ptr(), data.as_ptr(), data.len()) }
        } else {
            0
        };
        ensure!(used >= 0, "Core Audio rejected a speech buffer");
        if used > 0 {
            submitted += used as usize / 2;
            audio.consumed(used as usize);
            progress = Instant::now();
        }
        // Playback position, not network arrival or queue acceptance,
        // determines duplex interruption and retained speech history.
        let now = (unsafe { ch_play_position(queue.0.as_ptr()) } as usize).min(submitted);
        if now > rendered {
            rendered = now;
            progress = Instant::now();
            if let Some(n) = &audio.rendered {
                n.store(rendered, Ordering::Release);
            }
        }
        if audio.ended && rendered == submitted {
            break;
        }
        if rendered != submitted {
            ensure!(
                progress.elapsed() < Duration::from_secs(3),
                "macOS playback stopped responding"
            );
        }
        if used == 0 {
            thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}
