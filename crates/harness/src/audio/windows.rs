//! Shared-mode WASAPI capture. The selected input endpoint performs format
//! conversion. The UI thread never waits for COM or an audio packet.
use super::{Device, Inputs, Interval, RATE, Take};
use anyhow::{Result, ensure};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::{
    Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
    Foundation::{HANDLE, WAIT_OBJECT_0},
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        DEVICE_STATE_ACTIVE, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
        IMMEndpoint, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
    },
    System::{
        Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize, STGM_READ,
        },
        Threading::{CreateEventW, SetEvent, WaitForMultipleObjects},
    },
};
use windows::core::{HSTRING, Interface};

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

// GetId returns a COM allocation even if UTF-16 conversion subsequently
// fails. Copy the opaque ID before releasing it on the same worker.
fn id(device: &IMMDevice) -> Result<String> {
    // SAFETY: GetId lends a terminated string until CoTaskMemFree.
    unsafe {
        let raw = device.GetId()?;
        let value = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(value?)
    }
}

pub fn inputs() -> Result<Inputs> {
    // SAFETY: This worker owns its COM apartment. Listing endpoints and
    // reading their properties does not activate a microphone or stream.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let default = devices
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .ok()
            .and_then(|d| id(&d).ok());
        let endpoints = devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut inputs = Inputs {
            default,
            devices: Vec::new(),
        };
        for index in 0..endpoints.GetCount()? {
            // One USB endpoint may vanish mid-enumeration. Keep all the
            // others, including those with a temporarily missing label.
            let Ok(device) = endpoints.Item(index) else {
                continue;
            };
            let Ok(id) = id(&device) else { continue };
            let name = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_default();
            inputs.devices.push(Device { id, name });
        }
        Ok(inputs)
    }
}

fn endpoint(devices: &IMMDeviceEnumerator, selected: Option<&str>) -> Result<IMMDevice> {
    // SAFETY: The ID string stays alive for the call. A manually edited
    // ID could refer to a speaker or a disconnected device. Never route
    // an explicit selection to the default input after a failure.
    unsafe {
        let Some(id) = selected else {
            return Ok(devices.GetDefaultAudioEndpoint(eCapture, eConsole)?);
        };
        let device = devices.GetDevice(&HSTRING::from(id))?;
        ensure!(
            device.cast::<IMMEndpoint>()?.GetDataFlow()? == eCapture
                && device.GetState()? == DEVICE_STATE_ACTIVE,
            "selected input is unavailable"
        );
        Ok(device)
    }
}

/// Use the endpoint's communications processing when available. An
/// endpoint without acoustic echo cancellation can still use a headset.
fn communications(client: &IAudioClient) -> Result<()> {
    use windows::Win32::Media::Audio::{
        AudioCategory_Communications, AudioClientProperties, IAudioClient2,
    };
    let properties = AudioClientProperties {
        cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
        eCategory: AudioCategory_Communications,
        ..Default::default()
    };
    // SAFETY: The client has not been initialized yet. WASAPI copies the
    // complete value synchronously on the owning COM thread.
    unsafe {
        client
            .cast::<IAudioClient2>()?
            .SetClientProperties(&properties)?;
    }
    Ok(())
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
        use windows::Win32::Media::Audio::{AUDCLNT_STREAMFLAGS_LOOPBACK, eRender};
        // WASAPI loopback is a capture client on a render endpoint.
        // Never interpret a configured microphone identifier as output.
        let (device, flags) = match &interval.source {
            super::Source::Microphone(selected) => (endpoint(&devices, selected.as_deref())?, 0),
            super::Source::System => (
                devices.GetDefaultAudioEndpoint(eRender, eConsole)?,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
            ),
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        if interval.communications {
            communications(&client)?;
        }
        if interval.stopped() {
            return Ok(());
        }
        // Give the shared capture engine room for short scheduling delays.
        // The event period remains device-driven. A minimum-size buffer
        // can repeatedly reset WASAPI's resampler and return short packets.
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            1_000_000,
            0,
            &format,
            None,
        )?;
        client.SetEventHandle(packet.raw())?;
        let source: IAudioCaptureClient = client.GetService()?;
        // The capture position counts native device frames even when the
        // engine converts the returned samples to our 16 kHz format.
        let device_rate = if interval.communications {
            let mix = client.GetMixFormat()?;
            let rate = (*mix).nSamplesPerSec;
            CoTaskMemFree(Some(mix.cast()));
            ensure!(rate != 0, "missing microphone clock");
            Some(rate)
        } else {
            None
        };
        if interval.stopped() {
            return Ok(());
        }
        client.Start()?;
        let result = drain(interval, take, &source, &packet, device_rate);
        client.Stop()?;
        result
    }
}

// Some drivers mark a glitch even when the next packet starts at the
// expected position. Allow a single converted sample of rounding at the
// boundary. Never splice non-contiguous device intervals into one phrase.
fn contiguous(previous: (u64, u32), position: u64, rate: u32) -> bool {
    let (start, frames) = previous;
    let Some(elapsed) = position.checked_sub(start) else {
        return false;
    };
    elapsed
        .saturating_mul(RATE as u64)
        .abs_diff(u64::from(frames) * u64::from(rate))
        <= u64::from(rate)
}

#[test]
fn duplex_checks_glitches_against_the_native_clock() {
    assert!(contiguous((70119, 160), 70560, 44100));
    assert!(contiguous((0, 160), 481, 48000));
    assert!(!contiguous((0, 160), 882, 44100));
    assert!(!contiguous((441, 160), 0, 44100));
}

fn drain(
    interval: &Interval,
    take: &mut Take,
    source: &IAudioCaptureClient,
    packet: &Event,
    device_rate: Option<u32>,
) -> Result<()> {
    let handles = [interval.stop.raw(), packet.raw()];
    let mut previous = None;
    while !interval.stopped() && !take.full() {
        // SAFETY: Both events outlive the wait. The stop event has priority
        // even if the device has data ready at the same instant.
        let result = unsafe { WaitForMultipleObjects(&handles, false, 3000) };
        if result == WAIT_OBJECT_0 {
            break;
        }
        // A healthy render endpoint can stop issuing loopback events
        // during silence. Probe for invalidation without opening a mic
        // or injecting sound into the user's speakers.
        if result == windows::Win32::Foundation::WAIT_TIMEOUT
            && matches!(interval.source, super::Source::System)
        {
            // SAFETY: The recording thread still owns this active client.
            unsafe {
                source.GetNextPacketSize()?;
            }
            continue;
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
                let mut position = 0;
                source.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut position),
                    None,
                )?;
                if frames == 0 {
                    break;
                }
                // The first buffer has no predecessor to compare. A
                // timestamp error makes a reported glitch unverifiable.
                use windows::Win32::Media::Audio::{
                    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
                };
                if let (Some(rate), Some(last)) = (device_rate, previous)
                    && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0
                    && (flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0
                        || !contiguous(last, position, rate))
                {
                    source.ReleaseBuffer(frames)?;
                    anyhow::bail!("discontinuous microphone stream")
                }
                previous = Some((position, frames));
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

/// An event-driven shared-mode renderer lets WASAPI resample mono speech
/// to the default device. At most one endpoint buffer has left our queue.
pub(super) fn play(audio: &mut super::Speaker) -> Result<()> {
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::WAIT_TIMEOUT,
        Media::Audio::{IAudioRenderClient, eRender},
        System::Threading::WaitForSingleObject,
    };
    let rate = audio.rate;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: One apartment owns the interfaces for this utterance. The
    // event handle outlives the client. Copy only whole frames reserved by
    // GetBuffer, releasing the exact number of frames before the next call.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let ready = Event::new()?;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        if audio.communications {
            communications(&client)?;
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
        client.SetEventHandle(ready.raw())?;
        let sink: IAudioRenderClient = client.GetService()?;
        let capacity = client.GetBufferSize()?;
        let mut submitted = 0usize;
        client.Start()?;
        let mut progress = Instant::now();
        while !audio.stopped() {
            let padding = client.GetCurrentPadding()?;
            if let Some(rendered) = &audio.rendered {
                // Shared-mode padding counts unconsumed frames in the
                // client format, including frames waiting for resampling.
                rendered.store(
                    submitted.saturating_sub(padding as usize),
                    std::sync::atomic::Ordering::Release,
                );
            }
            let mut free = capacity.saturating_sub(padding);
            while free > 0 && !audio.stopped() {
                let slice = audio.available();
                let frames = free.min((slice.len() / 2) as u32);
                if frames == 0 {
                    break;
                }
                let buffer = sink.GetBuffer(frames)?;
                let bytes = frames as usize * 2;
                std::ptr::copy_nonoverlapping(slice.as_ptr(), buffer, bytes);
                sink.ReleaseBuffer(frames, 0)?;
                submitted += frames as usize;
                free -= frames;
                audio.consumed(bytes);
            }
            if audio.ended && free == capacity {
                break;
            }
            let state = WaitForSingleObject(ready.raw(), 30);
            if state == WAIT_OBJECT_0 {
                progress = Instant::now();
            } else {
                ensure!(
                    state == WAIT_TIMEOUT && progress.elapsed() < Duration::from_secs(3),
                    "speaker stopped responding"
                );
            }
        }
        client.Stop()?;
        client.Reset()?;
    }
    Ok(())
}
