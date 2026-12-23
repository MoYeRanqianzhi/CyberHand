//! The peer may send an audio_clear while a command is waiting on the
//! desktop. Keep both audio directions independent of the command consumer.
//! A single generation counter invalidates packets queued before a clear.
use super::opus;
use crate::agent::{
    duplex::Device,
    skydive::{Event, Host},
};
use anyhow::{Context, Result, bail};
use std::{future::poll_fn, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until, timeout_at},
};
use webrtc::{
    api::media_engine::{MIME_TYPE_OPUS, MediaEngine},
    peer_connection::RTCPeerConnection,
    rtp::packet::Packet,
    rtp_transceiver::{
        RTCRtpTransceiver, RTCRtpTransceiverInit,
        rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
        rtp_transceiver_direction::RTCRtpTransceiverDirection::Sendrecv,
    },
    track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

type Incoming = (u64, Packet);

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
    transceiver: Arc<RTCRtpTransceiver>,
    incoming: mpsc::Receiver<Incoming>,
    clear: watch::Receiver<u64>,
}

pub(super) fn register(media: &mut MediaEngine) -> Result<Arc<TrackLocalStaticSample>> {
    let codec = RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        ..Default::default()
    };
    media.register_codec(
        RTCRtpCodecParameters {
            capability: codec.clone(),
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;
    Ok(Arc::new(TrackLocalStaticSample::new(
        codec,
        "microphone".into(),
        "skydive".into(),
    )))
}

impl Audio {
    pub async fn offer(
        pc: &RTCPeerConnection,
        track: Arc<TrackLocalStaticSample>,
        clear: watch::Receiver<u64>,
        failed: mpsc::Sender<&'static str>,
    ) -> Result<Self> {
        let transceiver = pc
            .add_transceiver_from_track(
                track.clone(),
                Some(RTCRtpTransceiverInit {
                    direction: Sendrecv,
                    send_encodings: vec![],
                }),
            )
            .await?;
        let sender = transceiver.sender().await;
        tokio::spawn(async move { while sender.read_rtcp().await.is_ok() {} });

        // Neither the RTP callback nor an overloaded speaker can stall
        // signaling. Only one incoming Opus source belongs to this call.
        let (output, incoming) = mpsc::channel(16);
        let mut source = Some((output, clear.clone()));
        pc.on_track(Box::new(move |remote, _, _| {
            let first = source.take();
            let failed = failed.clone();
            // webrtc-rs serializes track callbacks until their futures
            // return. A reader must not block detection of another track.
            tokio::spawn(async move {
                let Some((output, epoch)) = first else {
                    let _ = failed.try_send("unexpected second Skydive track");
                    return;
                };
                if remote.kind() != RTPCodecType::Audio
                    || !remote
                        .codec()
                        .capability
                        .mime_type
                        .eq_ignore_ascii_case(MIME_TYPE_OPUS)
                {
                    let _ = failed.try_send("unexpected Skydive codec");
                    return;
                }
                while let Ok((packet, _)) = tokio::select! {
                    _ = output.closed() => return,
                    packet = remote.read_rtp() => packet,
                } {
                    if output.try_send((*epoch.borrow(), packet)).is_err() {
                        let _ = failed.try_send("Skydive speaker queue full");
                        return;
                    }
                }
            });
            Box::pin(async {})
        }));
        Ok(Self {
            track,
            transceiver,
            incoming,
            clear,
        })
    }

    pub fn accepted(&self) -> bool {
        self.transceiver.current_direction() == Sendrecv
    }

    pub async fn stream(
        self,
        device: &mut dyn Device,
        mut microphone: watch::Receiver<bool>,
        ui: Option<Host>,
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
        loop {
            // Each uninterrupted capture interval owns its encoder and
            // at most 320 ms of PCM. Drop both (including the half packet
            // awaiting its deadline) on mute. Output survives unchanged.
            let live = *microphone.borrow_and_update();
            if live {
                active.0.start()?;
            }
            if let Some(host) = &ui {
                host.notify(Event::Microphone(live))?;
            }
            let (tx, rx) = mpsc::channel(8);
            tokio::select! {
                biased;
                changed = microphone.changed() => changed.context("Skydive controls closed")?,
                result = active.listen(&mut output, live.then_some(tx)) => {
                    result?;
                    bail!("Skydive audio ended unexpectedly");
                },
                result = async {transmit(self.track.clone(),rx,opus::Microphone::new()?).await}, if live => {
                    result?;
                    bail!("Skydive microphone ended unexpectedly");
                },
            }
            if live {
                active.0.mute();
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
        mic: Option<mpsc::Sender<[u8; 1280]>>,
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
                packet = poll_fn(|cx| if mic.is_some() {
                    self.0.poll(cx)
                } else {
                    self.0.poll_output(cx).map_ok(|_|None)
                }) => {
                    if let Some(pcm) = packet? {
                        mic.as_ref().unwrap().try_send(pcm).ok().context("Skydive microphone queue full")?;
                    } else {
                        *draining = false;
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
    while let Some(pcm) = rx.recv().await {
        // Capture delivers two frames per callback. Space them on the
        // wire and let the RTP packetizer advance by 960 ticks per frame.
        let deadline = Instant::now() + Duration::from_millis(20);
        let [first, second] = pcm.as_chunks::<640>().0 else {
            unreachable!()
        };
        track.write_sample(&encoder.encode(first)?).await?;
        sleep_until(deadline).await;
        track.write_sample(&encoder.encode(second)?).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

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
