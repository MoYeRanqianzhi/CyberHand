//! One outbound screen track and one ordered, negotiated DataChannel.
//! A local CyberHand session outlives the remote RTC connection.
use super::{Finish, Turn, commands::Commands, memory, video};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;
use webrtc::{
    api::{
        APIBuilder,
        interceptor_registry::register_default_interceptors,
        media_engine::{MIME_TYPE_H264, MediaEngine},
    },
    data_channel::{RTCDataChannel, data_channel_init::RTCDataChannelInit},
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::{
        RTCRtpTransceiverInit,
        rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::track_local::track_local_static_rtp::TrackLocalStaticRTP,
};

const STARTUP: Duration = Duration::from_secs(25);
const MAX_EVENT: usize = 65536;

async fn negotiate(turn: &Turn<'_>, pc: &RTCPeerConnection) -> Result<String> {
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(pc.create_offer(None).await?)
        .await?;
    gathered.recv().await;
    let local = pc.local_description().await.context("no local SDP offer")?;
    // Skydive speaks computer commands, not Chat Completions functions.
    // Reserve an annotation channel so a note cannot become keyboard input.
    let context = format!(
        "{}\nFor task memory only, send a computer.label whose text starts with @memory followed by a space and one JSON object. The client consumes this label privately. Never type a memory call into an app. Read the command output or use computer.inspect to see the last memory result.\n{}",
        memory::GUIDE,
        memory::EXAMPLES
    );
    let answer=turn.request.client.signal(&turn.session.id, json!({
        "session":{"type":"skydive","model":turn.request.client.model(),"context":context,
            "computer":{"platform":std::env::consts::OS,"command_extensions":["hangup"],"inspect":true}},
        "transport":{"type":"webrtc","dcid":0,"sdp":local.sdp}
    })).await?;
    let remote = answer["session"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing Skydive session ID")?;
    ensure!(
        answer["transport"]["type"] == "answer",
        "unexpected Skydive answer type"
    );
    let sdp = answer["transport"]["sdp"]
        .as_str()
        .context("missing answer SDP")?;
    pc.set_remote_description(RTCSessionDescription::answer(sdp.to_owned())?)
        .await
        .context("SDP negotiation failed")?;
    Ok(remote.into())
}

async fn send(dc: &RTCDataChannel, mut v: Value) -> Result<()> {
    v["event_id"] = json!(Uuid::new_v4().to_string());
    let data = v.to_string();
    ensure!(data.len() <= MAX_EVENT, "Skydive event exceeds 64 KiB");
    timeout(Duration::from_secs(15), dc.send_text(data))
        .await
        .context("Skydive send timed out")??;
    Ok(())
}

async fn receive(rx: &mut mpsc::Receiver<Vec<u8>>) -> Result<Value> {
    let data = rx.recv().await.context("Skydive channel closed")?;
    let v: Value = serde_json::from_slice(&data).context("malformed Skydive event")?;
    ensure!(v["type"].is_string(), "missing Skydive event type");
    Ok(v)
}

async fn events(
    turn: &mut Turn<'_>,
    rx: &mut mpsc::Receiver<Vec<u8>>,
    dc: &RTCDataChannel,
    track: &TrackLocalStaticRTP,
    remote: &str,
) -> Result<Finish> {
    timeout(STARTUP, async {
        loop {
            let v = receive(rx).await?;
            match v["type"].as_str().unwrap() {
                "session.created" => {
                    ensure!(
                        v["session"]["id"] == remote,
                        "unexpected Skydive session ID"
                    );
                    return Ok::<_, anyhow::Error>(());
                }
                "computer.commands" | "computer.safety.started" | "session.closed" | "error" => {
                    bail!("Skydive failed before session creation")
                }
                _ => (),
            }
        }
    })
    .await
    .context("Skydive session did not become ready")??;
    let display = turn.operator.desktop()?.capture_display().clone();
    let frames = turn.frames;
    let commands = async {
        send(
            dc,
            json!({"type":"input.text.append","text":turn.prompt,"source":"typed",
            "submission_id":Uuid::new_v4().to_string()}),
        )
        .await?;
        let mut state = Commands::default();
        loop {
            let v = receive(rx).await?;
            match v["type"].as_str().unwrap() {
                "session.created" => bail!("duplicate Skydive session creation"),
                "computer.commands" => {
                    let (results, finish) = state.apply(turn, &v["updates"]).await?;
                    if !results.is_empty() {
                        send(
                            dc,
                            json!({"type":"computer.command.results","results":results}),
                        )
                        .await?;
                    }
                    if let Some(result) = finish {
                        return Ok(result);
                    }
                }
                "computer.safety.started" => state.paused = true,
                "computer.safety.finished" => {
                    ensure!(v["outcome"] == "allowed", "desktop action was not approved");
                    state.paused = false;
                }
                "error" | "session.closed" => bail!("Skydive session ended before completion"),
                _ => (),
            }
        }
    };
    // Video keeps flowing while an acknowledged action awaits its timer.
    // Cancellation releases held input and closes the capture request queue.
    tokio::select! {
        r=video::stream(display,track,frames)=>r,
        r=commands=>r,
    }
}

async fn connect(
    turn: &mut Turn<'_>,
    pc: &RTCPeerConnection,
    track: Arc<TrackLocalStaticRTP>,
) -> Result<Finish> {
    let tr = pc
        .add_transceiver_from_track(
            track.clone(),
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Sendonly,
                send_encodings: vec![],
            }),
        )
        .await?;
    let sender = tr.sender().await;
    // Drain RTCP so the interceptors can handle feedback even during waits.
    tokio::spawn(async move { while sender.read_rtcp().await.is_ok() {} });
    let dc = pc
        .create_data_channel(
            "",
            Some(RTCDataChannelInit {
                ordered: Some(true),
                negotiated: Some(0),
                ..Default::default()
            }),
        )
        .await?;
    let (tx, mut rx) = mpsc::channel(64);
    let (failed, mut failure) = mpsc::channel(1);
    let closed = failed.clone();
    dc.on_close(Box::new(move || {
        let _ = closed.try_send("Skydive command channel closed");
        Box::pin(async {})
    }));
    let lost = failed.clone();
    pc.on_peer_connection_state_change(Box::new(move |state| {
        if matches!(
            state,
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Disconnected
        ) {
            let _ = lost.try_send("Skydive connection lost");
        }
        Box::pin(async {})
    }));
    dc.on_message(Box::new(move |m| {
        if m.data.len() > MAX_EVENT {
            let _ = failed.try_send("oversized Skydive command event");
        } else if tx.try_send(m.data.to_vec()).is_err() {
            let _ = failed.try_send("Skydive command queue overflow");
        }
        Box::pin(async {})
    }));
    let finish = tokio::select! {
        biased;
        error=failure.recv()=>bail!("{}",error.unwrap_or("Skydive disconnected")),
        result=async {
            let remote=timeout(STARTUP,negotiate(turn,pc)).await.context("Skydive signaling timed out")??;
            events(turn,&mut rx,&dc,&track,&remote).await
        } => result
    }?;
    // send_text queues SCTP data. Closing the peer immediately can discard
    // the completion receipt before the writer runs. No more frames or input
    // are produced here. Register before checking, so a drain cannot be lost.
    let drained = Arc::new(tokio::sync::Notify::new());
    let signal = drained.clone();
    dc.on_buffered_amount_low(Box::new(move || {
        signal.notify_one();
        Box::pin(async {})
    }))
    .await;
    if dc.buffered_amount().await != 0 {
        tokio::select! {
            // The peer can close as soon as it receives the receipt, even
            // before sending the final transport acknowledgement.
            _ = failure.recv() => (),
            result = timeout(Duration::from_secs(3), drained.notified()) => {
                result.context("timed out flushing the Skydive completion receipt")?;
            }
        }
    }
    Ok(finish)
}

pub(super) async fn run(turn: &mut Turn<'_>) -> Result<Finish> {
    // Register only the packetization mode produced by the screen encoder.
    let codec = RTCRtpCodecCapability {
        mime_type: MIME_TYPE_H264.into(),
        clock_rate: 90000,
        sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
            .into(),
        ..Default::default()
    };
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters {
            capability: codec.clone(),
            payload_type: 102,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .build();
    let pc = api.new_peer_connection(Default::default()).await?;
    let track = Arc::new(TrackLocalStaticRTP::new(
        codec,
        "screen".into(),
        "skydive".into(),
    ));
    let outcome = connect(turn, &pc, track).await;
    let _ = pc.close().await;
    outcome
}
