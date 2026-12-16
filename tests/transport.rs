//! Opt-in desktop integration. The CLI sends a real screen only to a local
//! mock peer. It can issue a timed wait, never a click or keystroke.
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{env, fs, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};
use webrtc::{
    api::{APIBuilder, media_engine::MediaEngine},
    data_channel::data_channel_init::RTCDataChannelInit,
    peer_connection::sdp::session_description::RTCSessionDescription,
};

async fn launch(home: &Path, model: Value, vision: Option<&str>) -> Result<Value> {
    let profile = json!({"default":"test","models":{"test":model}});
    fs::write(home.join("config.json"), profile.to_string())?;
    let exe = env::var_os("CYBERHAND_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
    let mut cmd = Command::new(exe);
    cmd.env_remove("CYBERHAND_SESSION")
        .env("CYBERHAND_HOME", home)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .args(["exec", "--no-cursor"])
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    if let Some(v) = vision {
        cmd.args(["--vision", v]);
    }
    let out = cmd.arg("inspect test desktop").output().await?;
    let data: Value = serde_json::from_slice(&out.stdout).context("expected CLI JSON")?;
    ensure!(out.status.success(), "CLI returned {data}");
    // A user taking over the desktop ends the CLI successfully, possibly
    // before it contacts the loopback peer. Stop waiting for frames then.
    ensure!(data["status"] == "done", "loopback ended early: {data}");
    Ok(data)
}

// Accept one loopback HTTP/1 request per connection. Production signaling
// emits a JSON body with a known length. No screen data enters diagnostics.
async fn request(server: &TcpListener) -> Result<(TcpStream, Value)> {
    let (socket, _) = server.accept().await?;
    let mut reader = BufReader::new(socket);
    let mut n = 0;
    loop {
        let mut line = String::new();
        ensure!(
            reader.read_line(&mut line).await? > 0,
            "truncated HTTP request"
        );
        if line == "\r\n" {
            break;
        }
        if let Some(s) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            n = s.trim().parse::<usize>()?;
        }
    }
    ensure!((1..64 << 20).contains(&n), "unexpected body length");
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes).await?;
    Ok((reader.into_inner(), serde_json::from_slice(&bytes)?))
}

async fn respond(socket: &mut TcpStream, value: Value) -> Result<()> {
    let text = value.to_string();
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",text.len()).as_bytes()).await?;
    Ok(())
}

async fn rtc(server: &TcpListener) -> Result<()> {
    let mut media = MediaEngine::default();
    media.register_default_codecs()?;
    let pc = APIBuilder::new()
        .with_media_engine(media)
        .build()
        .new_peer_connection(Default::default())
        .await?;
    let dc = pc
        .create_data_channel(
            "",
            Some(RTCDataChannelInit {
                negotiated: Some(0),
                ordered: Some(true),
                ..Default::default()
            }),
        )
        .await?;
    let weak = Arc::downgrade(&dc);
    dc.on_open(Box::new(move || {
        Box::pin(async move {
            if let Some(dc) = weak.upgrade() {
                dc.send_text(r#"{"type":"session.created","session":{"id":"loop"}}"#)
                    .await
                    .unwrap();
            }
        })
    }));
    let (events, mut rx) = mpsc::channel(16);
    dc.on_message(Box::new(move |msg| {
        let _ = events.try_send(serde_json::from_slice::<Value>(&msg.data).unwrap());
        Box::pin(async {})
    }));
    let (frames, mut video) = mpsc::channel(8);
    pc.on_track(Box::new(move |track, _, _| {
        let frames = frames.clone();
        Box::pin(async move {
            let codec = track.codec().capability.mime_type;
            while let Ok((packet, _)) = track.read_rtp().await {
                if packet.header.marker && !packet.payload.is_empty() {
                    let _ = frames.try_send((codec.clone(), packet.header.timestamp));
                }
            }
        })
    }));
    let (mut socket, offer) = request(server).await?;
    ensure!(
        offer["session"]["type"] == "skydive"
            && offer["session"]["model"] == "gpt-6.1-terra"
            && offer["transport"]["dcid"] == 0,
        "wrong bootstrap"
    );
    let sdp = offer["transport"]["sdp"].as_str().unwrap();
    ensure!(
        sdp.contains("a=sendonly") && sdp.contains("H264/90000") && !sdp.contains("m=audio"),
        "wrong media"
    );
    pc.set_remote_description(RTCSessionDescription::offer(sdp.into())?)
        .await?;
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(pc.create_answer(None).await?)
        .await?;
    gathered.recv().await;
    let local = pc.local_description().await.unwrap();
    respond(
        &mut socket,
        json!({"session":{"id":"loop"},"transport":{"type":"answer","sdp":local.sdp}}),
    )
    .await?;
    let prompt = rx.recv().await.context("no task")?;
    ensure!(
        prompt["type"] == "input.text.append" && prompt["text"] == "inspect test desktop",
        "missing typed task"
    );
    let (codec, t1) = video.recv().await.context("no first frame")?;
    let (_, t2) = video.recv().await.context("no second frame")?;
    ensure!(
        codec.eq_ignore_ascii_case("video/H264") && t1 != t2,
        "invalid video timestamps or codec"
    );
    let ready =
        json!({"op":"ready","command_id":"same","command":{"type":"computer.sleep","ms":230}});
    let rejected =
        json!({"op":"ready","id":"cancelled","command":{"type":"computer.sleep","ms":1}});
    for _ in 0..2 {
        let updates = json!([{"op":"begin","id":"same"},{"op":"delta","id":"same"},ready,{"op":"cancelled","id":"cancelled"},rejected]);
        dc.send_text(json!({"type":"computer.commands","updates":updates}).to_string())
            .await?;
        let result = rx.recv().await.context("no command acknowledgement")?;
        ensure!(
            result["type"] == "computer.command.results"
                && result["results"][0]["status"] == "succeeded"
                && result["results"][1]["code"] == "cancelled",
            "missing acknowledgements"
        );
    }
    dc.send_text(
        json!({"type":"computer.commands","updates":[
            {"id":"end","op":"ready","command":{"type":"computer.task.finish","text":"verified"}},
            {"id":"late","op":"ready","command":{"type":"computer.sleep","ms":5}}
        ]})
        .to_string(),
    )
    .await?;
    // The connection may go away immediately after finish. A missing final
    // acknowledgement must be distinguishable from a negotiation timeout.
    let last = timeout(Duration::from_secs(5), rx.recv())
        .await
        .context("timed out waiting for the completion receipt")?
        .context("no completion receipt")?;
    ensure!(
        last["results"].as_array().unwrap().len() == 1 && last["results"][0]["command_id"] == "end",
        "action after finish"
    );
    pc.close().await?;
    Ok(())
}

async fn live_jpeg(server: &TcpListener) -> Result<()> {
    let mut ws = accept_async(server.accept().await?.0).await?;
    let mut images = 0;
    let mut creates = 0;
    let mut deleted = false;
    loop {
        let data = ws.next().await.context("JPEG socket closed")??;
        let item: Value = serde_json::from_slice(&data.into_data())?;
        match item["type"].as_str() {
            Some("conversation.item.create")
                if item["item"]["content"][0]["type"] == "input_image" =>
            {
                ensure!(
                    item["item"]["content"][0]["image_url"]
                        .as_str()
                        .unwrap()
                        .starts_with("data:image/jpeg;base64,/9j/"),
                    "invalid JPEG"
                );
                images += 1;
            }
            Some("response.create") => creates += 1,
            Some("conversation.item.delete") => deleted = true,
            _ => (),
        }
        if images >= 2 && deleted {
            break;
        }
    }
    ensure!(
        creates == 1,
        "should keep sending frames during a single response"
    );
    for event in [
        json!({"type":"response.output_text.delta","delta":"{\"type\":\"done\",\"text\":\"streamed\"}"}),
        json!({"type":"response.done","response":{"status":"completed"}}),
    ] {
        ws.send(Message::Text(event.to_string().into())).await?;
    }
    Ok(())
}

// Serialize all desktop consumers in this test to exercise the real exclusive
// lock without introducing contention between independent test cases.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "captures the real screen, requires FFmpeg and an idle desktop"]
async fn video_and_jpeg_loopback() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let addr = server.local_addr()?;
    let model = json!({"model":"gpt-6.1-terra","supports_skydive":true,"skydive_url":format!("http://{addr}/rtc")});
    let (result, ()) = timeout(Duration::from_secs(40), async {
        tokio::try_join!(launch(home.path(), model, None), rtc(&server))
    })
    .await
    .context("RTC timeout")??;
    println!("RTC {result}");
    ensure!(
        result["transport"] == "skydive"
            && result["status"] == "done"
            && result["actions"] == 1
            && result["frames"].as_u64().unwrap() >= 2,
        "unexpected RTC outcome"
    );
    let model = json!({"model":"test","jpeg_stream_url":format!("ws://{addr}/realtime")});
    let (jpeg, ()) = timeout(Duration::from_secs(20), async {
        tokio::try_join!(launch(home.path(), model, None), live_jpeg(&server))
    })
    .await
    .context("JPEG timeout")??;
    println!("JPEG {jpeg}");
    ensure!(
        jpeg["transport"] == "jpeg"
            && jpeg["message"] == "streamed"
            && jpeg["frames"].as_u64().unwrap() >= 2,
        "unexpected JPEG outcome"
    );
    Ok(())
}
