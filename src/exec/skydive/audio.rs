//! The peer may send an audio_clear while a command is waiting on the
//! desktop. Keep both audio directions independent of the command consumer.
//! A single generation counter invalidates packets queued before a clear.
use super::opus;
use crate::agent::duplex::Device;
use anyhow::{Context, Result, bail};
use std::{future::poll_fn, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until},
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

    pub async fn stream(self, device: &mut dyn Device) -> Result<super::Finish> {
        // Queue at most 320 ms of capture under backpressure. Overflow is
        // a failed call, never an undetectable discontinuity in a request.
        let (tx, rx) = mpsc::channel(8);
        let mut speaker = opus::Speaker::new()?;
        let mic = opus::Microphone::new()?;
        device.start()?;
        let mut active = Active(device);
        tokio::select! {
            result = active.listen(self.incoming, self.clear, tx, &mut speaker) => result?,
            result = transmit(self.track, rx, mic) => result?,
        }
        bail!("Skydive audio ended unexpectedly")
    }
}

// The stream can be dropped on takeover, a failed capture or a remote
// hangup. Close the devices before waiting for any SCTP receipt or SDP.
struct Active<'a>(&'a mut dyn Device);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Active<'_> {
    async fn listen(
        &mut self,
        mut incoming: mpsc::Receiver<Incoming>,
        mut clear: watch::Receiver<u64>,
        mic: mpsc::Sender<[u8; 1280]>,
        speaker: &mut opus::Speaker,
    ) -> Result<()> {
        // A peer need not send audio at all. Do not open an output
        // device or arm periodic timers until the first decoded sample.
        let mut finish = None;
        let mut draining = false;
        loop {
            tokio::select! {
                biased;
                changed = clear.changed() => {
                    changed.context("Skydive control channel ended")?;
                    self.0.interrupt();
                    speaker.clear()?;
                    finish = None;
                    draining = false;
                }
                packet = poll_fn(|cx| self.0.poll(cx)) => {
                    if let Some(pcm) = packet? {
                        mic.try_send(pcm).ok().context("Skydive microphone queue full")?;
                    } else {
                        draining = false;
                    }
                }
                event = incoming.recv() => {
                    let (epoch, packet) = event.context("Skydive audio track ended")?;
                    if epoch != *clear.borrow() {
                        continue;
                    }
                    let pcm = speaker.decode(packet.header.sequence_number,
                        packet.header.timestamp, &packet.payload)?;
                    if !pcm.is_empty() {
                        // A new talkspurt can race the native drain callback.
                        // Never enqueue it on a sender that has already closed.
                        if draining {
                            self.0.interrupt();
                            draining = false;
                        }
                        self.0.play(pcm)?;
                        finish = Some(Instant::now() + Duration::from_millis(250));
                    }
                }
                _ = async { sleep_until(finish.unwrap()).await }, if finish.is_some() => {
                    self.0.finish();
                    finish = None;
                    draining = true;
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
