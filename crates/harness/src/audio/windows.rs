//! Shared-mode WASAPI capture. The default input endpoint performs format
//! conversion. The UI thread never waits for COM or an audio packet.
use super::{Interval, RATE, Take};
use anyhow::{Result, ensure};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
    },
    System::{
        Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
        Threading::{CreateEventW, SetEvent, WaitForMultipleObjects},
    },
};

pub(super) struct Event(OwnedHandle);

impl Event {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: The unnamed, auto-reset event is newly owned and valid
        // until its sole OwnedHandle is dropped.
        let handle = unsafe { CreateEventW(None, false, false, None)? };
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub(super) fn signal(&self) {
        // SAFETY: The borrow keeps the event alive across the call.
        let _ = unsafe { SetEvent(self.raw()) };
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Initialized once on this worker, after which all COM
        // interfaces are scoped inside its lifetime.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn capture(interval: &Interval, take: &mut Take) -> Result<()> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: (RATE * 2) as u32,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: COM, the endpoint and both audio interfaces stay on the
    // recording thread. Drop the client before closing its event handle.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let packet = Event::new()?;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        if interval.stopped() {
            return Ok(());
        }
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            0,
            0,
            &format,
            None,
        )?;
        client.SetEventHandle(packet.raw())?;
        let source: IAudioCaptureClient = client.GetService()?;
        if interval.stopped() {
            return Ok(());
        }
        client.Start()?;
        let result = drain(interval, take, &source, &packet);
        client.Stop()?;
        result
    }
}

fn drain(
    interval: &Interval,
    take: &mut Take,
    source: &IAudioCaptureClient,
    packet: &Event,
) -> Result<()> {
    let handles = [interval.stop.raw(), packet.raw()];
    while !interval.stopped() && !take.full() {
        // SAFETY: Both events outlive the wait. The stop event has priority
        // even if the device has data ready at the same instant.
        let result = unsafe { WaitForMultipleObjects(&handles, false, 3000) };
        if result == WAIT_OBJECT_0 {
            break;
        }
        ensure!(
            result.0 == WAIT_OBJECT_0.0 + 1,
            "audio endpoint stopped responding"
        );
        // SAFETY: One frame is one i16. Non-silent buffer data is valid
        // until ReleaseBuffer. Silent packets may have no data pointer.
        unsafe {
            while !interval.stopped() && !take.full() && source.GetNextPacketSize()? != 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0, 0);
                source.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if frames == 0 {
                    break;
                }
                let pcm = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0)
                    .then(|| std::slice::from_raw_parts(data.cast::<i16>(), frames as usize));
                if !interval.stopped() {
                    take.append(pcm, frames as usize);
                }
                source.ReleaseBuffer(frames)?;
            }
        }
    }
    Ok(())
}
