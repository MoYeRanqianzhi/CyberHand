//! The peer may send an audio_clear while a command is waiting on the
//! desktop. Keep both audio directions independent of the command consumer.
//! A single generation counter invalidates packets queued before a clear.
use super::opus;
use crate::agent::{
    duplex::Device,
    skydive::{Event, Host, SystemAudio},
};
use anyhow::{Context, Result, bail, ensure};
use rtc::{
    peer_connection::configuration::media_engine::{MIME_TYPE_OPUS, MediaEngine},
    rtp::Packet,
    rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind},
};
use std::{future::poll_fn, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until, timeout_at},
};
use webrtc::{
    media_stream::{
        Track, track_local::static_sample::TrackLocalStaticSample, track_remote::TrackRemoteEvent,
    },
    peer_connection::PeerConnection,
    rtp_transceiver::{
        RTCRtpTransceiverDirection::{Inactive, Sendonly, Sendrecv},
        RTCRtpTransceiverInit, RtpTransceiver,
    },
};

type Incoming = (u64, Packet);
type Block = [u8; 1280];

struct Secondary {
    track: Arc<TrackLocalStaticSample>,
    transceiver: Arc<dyn RtpTransceiver>,
}

pub(super) struct Loopback {
    device: Box<dyn SystemAudio>,
    enabled: watch::Receiver<bool>,
    host: Host,
    running: Option<bool>,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        if self.running == Some(true) {
            self.device.stop();
        }
    }
}

impl Loopback {
    pub fn new(device: Box<dyn SystemAudio>, enabled: watch::Receiver<bool>, host: Host) -> Self {
        Self {
            device,
            enabled,
            host,
            running: None,
        }
    }

    fn refresh(&mut self, mixed: bool) -> Result<bool> {
        let active = *self.enabled.borrow_and_update();
        // A failed start can still own a native capture handle.
        // Arm cleanup before opening, just as for the primary mic.
        let previous = self.running.replace(active);
        if previous != Some(active) {
            if active {
                self.device
                    .start()
                    .context("Skydive system audio unavailable")?;
            } else if previous == Some(true) {
                self.device.stop();
            }
            self.host.notify(Event::SystemAudio { active, mixed })?;
        }
        Ok(active)
    }

    // An independent encoder and packet clock keep mute transitions on
    // one track from dropping speech or cutting off the other track.
    async fn stream(mut self, track: Arc<TrackLocalStaticSample>) -> Result<super::Finish> {
        loop {
            if !self.refresh(false)? {
                self.enabled
                    .changed()
                    .await
                    .context("Skydive controls closed")?;
                continue;
            }
            let (tx, rx) = mpsc::channel(8);
            tokio::select! {
                biased;
                changed=self.enabled.changed()=>changed.context("Skydive controls closed")?,
                r=capture(self.device.as_mut(),tx)=>return r,
                r=async{transmit(track.clone(),rx,opus::Microphone::new()?).await}=>{r?;bail!("Skydive system track ended")},
            }
        }
    }
}

async fn capture(device: &mut dyn SystemAudio, tx: mpsc::Sender<Block>) -> Result<super::Finish> {
    loop {
        let pcm = poll_fn(|cx| device.poll(cx)).await?;
        tx.try_send(pcm)
            .ok()
            .context("Skydive system audio queue full")?;
    }
}

// Only used after explicit desktop audio consent when the answer
// disables the second m-line. Widen before summing to avoid signed
// wraparound. With the mic off, send desktop samples unchanged.
fn mix(voice: &mut Block, system: &Block) {
    for (v, s) in voice
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(system.as_chunks::<2>().0)
    {
        let sum = i32::from(i16::from_le_bytes(*v)) + i32::from(i16::from_le_bytes(*s));
        *v = ((sum / 2) as i16).to_le_bytes();
    }
}

// Adjacent UDP packets may trade places. Give a missing predecessor one
// 20 ms interval to arrive before Opus conceals the gap. Keep the packet
// and its original deadline across microphone and playback wakeups. In
// order packets, including the first word, never wait for a successor.
struct Playout {
    incoming: mpsc::Receiver<Incoming>,
    held: Option<(Instant, Incoming)>,
}

impl Playout {
    async fn recv(&mut self, speaker: &opus::Speaker) -> Option<Incoming> {
        let delay = Duration::from_millis(20);
        if self.held.is_none() {
            let next = self.incoming.recv().await?;
            self.held = Some((Instant::now() + delay, next));
        }
        while let Some((deadline, (epoch, packet))) = &self.held {
            let h = &packet.header;
            if !speaker.missing_one(h.sequence_number, h.timestamp) || Instant::now() >= *deadline {
                break;
            }
            let Ok(Some(next)) = timeout_at(*deadline, self.incoming.recv()).await else {
                break;
            };
            if next.0 != *epoch {
                self.held = None;
                return Some(next);
            }
            let other = &next.1.header;
            if other.sequence_number == h.sequence_number {
                continue;
            }
            // An even older duplicate will be rejected by the decoder.
            // It must not displace the packet still waiting for its pair.
            if other.timestamp.wrapping_sub(h.timestamp) > i32::MAX as u32 {
                return Some(next);
            }
            // The stream has already moved on. Submit the earlier packet
            // now and evaluate the successor against the updated decoder.
            return self
                .held
                .replace((Instant::now() + delay, next))
                .map(|p| p.1);
        }
        self.held.take().map(|p| p.1)
    }
}

pub(super) struct Audio {
    track: Arc<TrackLocalStaticSample>,
    transceiver: Arc<dyn RtpTransceiver>,
    secondary: Option<Secondary>,
    incoming: mpsc::Receiver<Incoming>,
    clear: watch::Receiver<u64>,
}

const PAYLOAD_TYPE: u8 = 111;

fn codec() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        ..Default::default()
    }
}

pub(super) fn register(media: &mut MediaEngine) -> Result<()> {
    media.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: codec(),
            payload_type: PAYLOAD_TYPE,
        },
        RtpCodecKind::Audio,
    )?;
    Ok(())
}

fn source(name: &str) -> Result<Arc<TrackLocalStaticSample>> {
    Ok(Arc::new(TrackLocalStaticSample::new(
        std::time::Instant::now(),
        super::media_track(name, RtpCodecKind::Audio, codec()),
    )?))
}

impl Audio {
    pub async fn offer(
        pc: &dyn PeerConnection,
        remote: tokio::sync::oneshot::Receiver<super::Remote>,
        system: bool,
        clear: watch::Receiver<u64>,
        failed: mpsc::Sender<&'static str>,
    ) -> Result<Self> {
        let track = source("microphone")?;
        let transceiver = pc
            .add_transceiver_from_track(
                track.clone(),
                Some(RTCRtpTransceiverInit {
                    direction: Sendrecv,
                    ..Default::default()
                }),
            )
            .await?;
        let secondary = if system {
            let track = source("system-audio")?;
            let transceiver = pc
                .add_transceiver_from_track(
                    track.clone(),
                    Some(RTCRtpTransceiverInit {
                        direction: Sendonly,
                        ..Default::default()
                    }),
                )
                .await?;
            Some(Secondary { track, transceiver })
        } else {
            None
        };

        // Drain on a separate bounded path. A peer can reply entirely in
        // ink without ever announcing a microphone track or sending RTP.
        let (output, incoming) = mpsc::channel(16);
        let epoch = clear.clone();
        tokio::spawn(async move {
            let Ok(track) = (tokio::select! {
                _ = output.closed() => return,
                track = remote => track,
            }) else {
                return;
            };
            if track.kind().await != RtpCodecKind::Audio {
                let _ = failed.try_send("unexpected Skydive media");
                return;
            }
            loop {
                let event = tokio::select! {
                    _ = output.closed() => return,
                    packet = track.poll() => packet,
                };
                match event {
                    Some(TrackRemoteEvent::OnRtpPacket(packet)) => {
                        if packet.header.payload_type != PAYLOAD_TYPE {
                            let _ = failed.try_send("unexpected Skydive codec");
                            return;
                        }
                        if output.try_send((*epoch.borrow(), packet)).is_err() {
                            let _ = failed.try_send("Skydive speaker queue full");
                            return;
                        }
                    }
                    None | Some(TrackRemoteEvent::OnEnded | TrackRemoteEvent::OnError) => return,
                    _ => (),
                }
            }
        });
        Ok(Self {
            track,
            transceiver,
            secondary,
            incoming,
            clear,
        })
    }

    pub async fn accepted(&self) -> Result<bool> {
        Ok(self.transceiver.current_direction().await? == Sendrecv)
    }

    pub async fn stream(
        mut self,
        device: &mut dyn Device,
        microphone: watch::Receiver<bool>,
        ui: Option<Host>,
        system: Option<Loopback>,
    ) -> Result<super::Finish> {
        if let Some(secondary) = self.secondary.take() {
            let direction = secondary.transceiver.current_direction().await?;
            if direction == Sendonly {
                let source = system.context("missing desktop audio grant")?;
                return tokio::select! {
                    r=source.stream(secondary.track)=>r,
                    r=self.primary(device,microphone,ui,None)=>r,
                };
            }
            ensure!(
                direction == Inactive,
                "invalid Skydive system audio direction"
            );
        }
        self.primary(device, microphone, ui, system).await
    }

    async fn primary(
        self,
        device: &mut dyn Device,
        mut microphone: watch::Receiver<bool>,
        ui: Option<Host>,
        mut system: Option<Loopback>,
    ) -> Result<super::Finish> {
        let mut active = Active(device);
        let mut output = Output {
            speaker: opus::Speaker::new()?,
            playout: Playout {
                incoming: self.incoming,
                held: None,
            },
            clear: self.clear,
            finish: None,
            draining: false,
        };
        let mut opened = None;
        loop {
            // Each uninterrupted capture interval owns its encoder and
            // at most 320 ms of PCM. Drop both (including the half packet
            // awaiting its deadline) on mute. Output survives unchanged.
            let live = *microphone.borrow_and_update();
            if opened != Some(live) {
                if live {
                    active.0.start().context("Skydive microphone unavailable")?;
                } else if opened == Some(true) {
                    active.0.mute();
                }
                opened = Some(live);
                if let Some(host) = &ui {
                    host.notify(Event::Microphone(live))?;
                }
            }
            let shared = system
                .as_mut()
                .map(|s| s.refresh(true))
                .transpose()?
                .unwrap_or(false);
            let (signal, playback) = match system.as_mut() {
                Some(source) => (
                    Some(&mut source.enabled),
                    shared.then_some(source.device.as_mut()),
                ),
                None => (None, None),
            };
            let (tx, rx) = mpsc::channel(8);
            tokio::select! {
                biased;
                changed = microphone.changed() => changed.context("Skydive controls closed")?,
                changed = async { signal.unwrap().changed().await }, if signal.is_some()=>changed.context("Skydive controls closed")?,
                result = active.listen(&mut output,live,playback,tx) => {
                    result?;
                    bail!("Skydive audio ended unexpectedly");
                },
                result = async {transmit(self.track.clone(),rx,opus::Microphone::new()?).await}, if live || shared => {
                    result?;
                    bail!("Skydive microphone ended unexpectedly");
                },
            }
        }
    }
}

// The stream can be dropped on takeover, a failed capture or a remote
// hangup. Close the devices before waiting for any SCTP receipt or SDP.
struct Active<'a>(&'a mut dyn Device);

struct Output {
    speaker: opus::Speaker,
    playout: Playout,
    clear: watch::Receiver<u64>,
    finish: Option<Instant>,
    draining: bool,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Active<'_> {
    async fn listen(
        &mut self,
        output: &mut Output,
        live: bool,
        mut system: Option<&mut (dyn SystemAudio + 'static)>,
        tx: mpsc::Sender<Block>,
    ) -> Result<()> {
        // A peer need not send audio at all. Do not open an output
        // device or arm periodic timers until the first decoded sample.
        let Output {
            speaker,
            playout,
            clear,
            finish,
            draining,
        } = output;
        let mut latest = None;
        loop {
            tokio::select! {
                biased;
                changed = clear.changed() => {
                    changed.context("Skydive control channel ended")?;
                    self.0.interrupt();
                    speaker.clear()?;
                    playout.held = None;
                    *finish = None;
                    *draining = false;
                }
                packet = poll_fn(|cx| if live {
                    self.0.poll(cx)
                } else {
                    self.0.poll_output(cx).map_ok(|_|None)
                }) => {
                    if let Some(mut pcm) = packet? {
                        if let Some(other)=latest.take(){mix(&mut pcm,&other);}
                        tx.try_send(pcm).ok().context("Skydive microphone queue full")?;
                    } else {
                        *draining = false;
                    }
                }
                packet = poll_fn(|cx|system.as_mut().unwrap().poll(cx)), if system.is_some() => {
                    // Independent device clocks can drift or stop during
                    // silence. Never wait for the desktop before sending
                    // speech. Retain at most the latest 40 ms block.
                    let pcm=packet?;
                    if live { latest=Some(pcm); } else {
                        tx.try_send(pcm).ok().context("Skydive system audio queue full")?;
                    }
                }
                event = playout.recv(speaker) => {
                    let (epoch, packet) = event.context("Skydive audio track ended")?;
                    if epoch != *clear.borrow() {
                        continue;
                    }
                    let pcm = speaker.decode(packet.header.sequence_number,
                        packet.header.timestamp, &packet.payload)?;
                    if !pcm.is_empty() {
                        // A new talkspurt can race the native drain callback.
                        // Never enqueue it on a sender that has already closed.
                        if *draining {
                            self.0.interrupt();
                            *draining = false;
                        }
                        self.0.play(pcm)?;
                        *finish = Some(Instant::now() + Duration::from_millis(250));
                    }
                }
                _ = async { sleep_until(finish.unwrap()).await }, if finish.is_some() => {
                    self.0.finish();
                    *finish = None;
                    *draining = true;
                }
            }
        }
    }
}

async fn transmit(
    track: Arc<TrackLocalStaticSample>,
    mut rx: mpsc::Receiver<[u8; 1280]>,
    mut encoder: opus::Microphone,
) -> Result<()> {
    let ssrc = track.ssrcs().await[0];
    while let Some(pcm) = rx.recv().await {
        // Capture delivers two frames per callback. Space them on the
        // wire and let the RTP packetizer advance by 960 ticks per frame.
        let deadline = Instant::now() + Duration::from_millis(20);
        let [first, second] = pcm.as_chunks::<640>().0 else {
            unreachable!()
        };
        track
            .write_sample(ssrc, PAYLOAD_TYPE, &encoder.encode(first)?, &[])
            .await?;
        sleep_until(deadline).await;
        track
            .write_sample(ssrc, PAYLOAD_TYPE, &encoder.encode(second)?, &[])
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[test]
    fn failed_system_audio_start_releases_partial_device_without_announcing_it() {
        use crate::agent::skydive::Interface;
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Unavailable(Arc<AtomicUsize>);
        impl SystemAudio for Unavailable {
            fn start(&mut self) -> Result<()> {
                self.0.fetch_add(1, Ordering::Relaxed);
                bail!("endpoint disappeared")
            }
            fn poll(&mut self, _: &mut std::task::Context<'_>) -> std::task::Poll<Result<Block>> {
                panic!("read from a failed output capture")
            }
            fn stop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let active = Arc::new(AtomicUsize::new(0));
        let (_control, ui) = Interface::new(false, |_| panic!("announced an inactive source"));
        let mut source = Loopback::new(Box::new(Unavailable(active.clone())), ui.system, ui.host);
        assert!(source.refresh(false).is_err());
        drop(source);
        assert_eq!(active.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn restore_an_adjacent_pair_across_wrap_and_bound_the_last_gap() -> Result<()> {
        let mut mic = opus::Microphone::new()?;
        let data = mic.encode(&[0; 640])?.data;
        let packet = |seq, ts| {
            let mut p = Packet::default();
            p.header.sequence_number = seq;
            p.header.timestamp = ts;
            p.payload = data.clone();
            (0, p)
        };
        let (tx, incoming) = mpsc::channel(8);
        let mut playout = Playout {
            incoming,
            held: None,
        };
        let mut decoder = opus::Speaker::new()?;
        let play = |decoder: &mut opus::Speaker, p: Packet| {
            decoder.decode(p.header.sequence_number, p.header.timestamp, &p.payload)
        };
        let t = u32::MAX - 1919;
        tx.send(packet(65534, t)).await?;
        let (_, p) = playout
            .recv(&decoder)
            .now_or_never()
            .flatten()
            .context("first packet delayed")?;
        assert_eq!(play(&mut decoder, p)?.len(), 960);

        // A microphone wake drops this receive future after it has
        // consumed the first out-of-order packet. Its deadline survives.
        tx.send(packet(0, 0)).await?;
        assert!(playout.recv(&decoder).now_or_never().is_none());
        let deadline = playout.held.as_ref().unwrap().0;
        tx.send(packet(0, 0)).await?;
        tx.send(packet(65535, t + 960)).await?;
        let (_, earlier) = playout.recv(&decoder).await.unwrap();
        assert_eq!(earlier.header.sequence_number, 65535);
        assert_eq!(play(&mut decoder, earlier)?.len(), 960);
        assert_eq!(playout.held.as_ref().unwrap().0, deadline);
        let (_, later) = playout.recv(&decoder).await.unwrap();
        assert_eq!(later.header.sequence_number, 0);
        assert_eq!(play(&mut decoder, later)?.len(), 960);

        // A lost packet at the end of a reply must not strand its tail.
        tx.send(packet(2, 1920)).await?;
        let (_, last) = tokio::time::timeout(Duration::from_secs(1), playout.recv(&decoder))
            .await?
            .unwrap();
        assert_eq!(play(&mut decoder, last)?.len(), 1920);
        decoder.clear()?;
        tx.send(packet(4, 3840)).await?;
        assert!(playout.recv(&decoder).now_or_never().flatten().is_some());
        Ok(())
    }
}
