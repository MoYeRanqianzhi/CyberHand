//! A loopback peer exercises actual WebSocket upgrades and manual turn
//! boundaries. No credentials, devices or cloud account are required.
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::{Modality, Model};
use cyberhand_model_api::{
    Client, Event, Exchange, Microphone, Part, Prompt, Speech, Tool, speech::Transcriber,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

type Peer = WebSocketStream<TcpStream>;

async fn fixture() -> Result<(TcpListener, Model)> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let model = serde_json::from_value(
        json!({"id":"region/omni&v","type":"omni","api":"qwen-realtime",
        "base_url":format!("ws://{}/gateway/realtime",server.local_addr()?),"tools":true,
        "input":["text","image","audio","live_video"],"output":["text","live_audio"]}),
    )?;
    Ok((server, model))
}

async fn send(ws: &mut Peer, data: Value) -> Result<()> {
    ws.send(Message::Text(data.to_string().into())).await?;
    Ok(())
}

async fn read(ws: &mut Peer) -> Result<Value> {
    let data = ws.next().await.unwrap()?;
    let event: Value = serde_json::from_str(data.to_text()?)?;
    assert!(event["event_id"].is_string());
    Ok(event)
}

async fn accept(server: &TcpListener) -> Result<(Peer, Value)> {
    let mut ws = accept_hdr_async(server.accept().await?.0, |req: &Request, r: Response| {
        assert_eq!(
            req.uri().to_string(),
            "/gateway/realtime?model=region%2Fomni%26v"
        );
        assert_eq!(req.headers()["authorization"], "Bearer test");
        Ok(r)
    })
    .await?;
    send(&mut ws, json!({"type":"session.created"})).await?;
    let settings = update(&mut ws).await?;
    Ok((ws, settings))
}

async fn update(ws: &mut Peer) -> Result<Value> {
    let update = read(ws).await?;
    assert_eq!(update["type"], "session.update");
    let s = &update["session"];
    for name in ["input_audio_transcription", "turn_detection"] {
        assert_eq!(s.get(name), Some(&Value::Null));
    }
    send(ws, json!({"type":"session.updated","session":s})).await?;
    Ok(s.clone())
}

async fn generate(ws: &mut Peer) -> Result<()> {
    assert_eq!(read(ws).await?["type"], "response.create");
    send(ws, json!({"type":"response.created","response":{"id":"r"}})).await
}

fn done(item: Value) -> Value {
    json!({"type":"response.done","response":{"id":"r","status":"completed","output":[item],
        "usage":{"input_tokens":103,"output_tokens":7,"input_tokens_details":{"cached_tokens":18}}}})
}

fn message(kind: &str) -> Value {
    json!({"type":"message","status":"completed","role":"assistant","content":[{"type":kind,"text":"原文"}]})
}

fn call() -> Value {
    json!({"type":"function_call","status":"completed","name":"show","call_id":"c1","arguments":"{}"})
}

fn clip() -> Vec<u8> {
    let mut wav=b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0".to_vec();
    wav.extend([1, 2, 3, 4]);
    wav
}

#[tokio::test]
async fn live_media_and_file_capabilities_are_independent() -> Result<()> {
    use Modality::*;
    let (_, mut model) = fixture().await?;
    assert!(model.supports_input(LiveVideo));
    assert_eq!(Part::supported_input(&model), [Text, Image, Audio]);
    assert!(Part::check_input(&model, 0, LiveVideo, "video/mp4").is_err());
    assert!(Part::check_input(&model, 0, Video, "video/mp4").is_err());
    Speech::validate(&model, "Tina")?;

    // A live output says nothing about microphone access. A recording
    // still needs audio input, even on a full-duplex wire protocol.
    assert!(!model.supports_input(LiveAudio));
    model.input = vec![Text, LiveAudio, Video];
    assert!(model.supports_input(LiveAudio));
    assert_eq!(Part::supported_input(&model), [Text]);
    assert!(Part::check_input(&model, 0, LiveAudio, "audio/wav").is_err());
    assert!(Transcriber::new(&model).is_err());
    assert!(Part::check_input(&model, 0, Audio, "audio/wav").is_err());
    assert!(
        Client::new(&model, None, None)?
            .live_observation("s")
            .is_err()
    );
    model.output = vec![Text, Audio];
    assert!(Speech::validate(&model, "Tina").is_err());

    // File-capable protocols keep their regular input and speech tokens.
    model.api = cyberhand_config::Api::Language(cyberhand_config::LanguageApi::OpenaiCompletions);
    model.base_url = "https://example.invalid/v1".into();
    model.input.push(LiveVideo);
    assert!(!model.supports_input(LiveAudio));
    assert!(!model.supports_input(LiveVideo));
    Part::check_input(&model, 0, Video, "video/mp4")?;
    Speech::validate(&model, "Tina")?;
    model.output = vec![Text, LiveAudio];
    assert!(Speech::validate(&model, "Tina").is_err());
    Ok(())
}

#[tokio::test]
async fn microphone_arrives_before_send_and_commits_in_order_only_once() -> Result<()> {
    let (server, mut model) = fixture().await?;
    model.input = vec![Modality::Text, Modality::LiveAudio, Modality::LiveVideo];
    let tools = [Tool {
        name: "show".into(),
        description: "Show".into(),
        parameters: json!({}),
    }];
    let old = Arc::new(Part::Microphone(Microphone::new(
        "s".into(),
        model.base_url.clone(),
        clip(),
        None,
    )));
    let history = [Exchange::user(vec![old])];
    let prompt = Prompt {
        instructions: "Active",
        tools: &tools,
        user: "Request",
        history: &history,
        exchanges: &VecDeque::new(),
        observation: None,
    };
    let (heard, recorded) = tokio::sync::oneshot::channel();
    let user = async {
        let route = Client::new(&model, None, Some("test"))?;
        let live = route.live_audio("s", "Active", &tools, Some(512)).await?;
        let mut live = live.append(0, &[1, 2]).await?;
        // The peer must already have heard the first sample before the
        // host exports the WAV and gives the turn to the main agent.
        recorded.await?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let closed = live.closed();
        assert!(tx.send(live).is_ok());
        let take = Microphone::new("s".into(), model.base_url.clone(), clip(), Some(rx));
        let mut client = Client::for_agent(
            &model,
            None,
            Some("test"),
            vec![Part::Microphone(take)],
            false,
        )?;
        let observation = client.live_observation("s")?;
        let summary = Prompt {
            instructions: "Summary",
            tools: &[],
            history: &[],
            observation: None,
            ..prompt
        };
        let mut stream = client.stream("s", &summary).await?;
        assert!(matches!(stream.next().await?, Event::Text(_)));
        assert!(matches!(stream.next().await?, Event::Done { .. }));
        for _ in 0..2 {
            let mut stream = client.stream_with_limit("s", &prompt, Some(1024)).await?;
            assert!(matches!(stream.next().await?, Event::Done { .. }));
            observation.begin()?;
        }
        assert!(closed.await.is_err());
        anyhow::Ok(())
    };
    let peer = async {
        let (mut live, config) = accept(&server).await?;
        assert_eq!(config["instructions"], "Active");
        assert_eq!(config["max_tokens"], 512);
        assert!(config.get("max_response_output_tokens").is_none());
        assert_eq!(config["tools"][0]["name"], "show");
        assert_eq!(read(&mut live).await?["audio"], "AQI=");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(40), live.next())
                .await
                .is_err()
        );
        heard.send(()).unwrap();
        let (mut summary, config) = accept(&server).await?;
        assert_eq!(config["instructions"], "Summary");
        assert_eq!(
            read(&mut summary).await?["type"],
            "conversation.item.create"
        );
        generate(&mut summary).await?;
        send(&mut summary, done(message("text"))).await?;
        assert_eq!(
            read(&mut live).await?["item"]["content"][0]["text"],
            "Request"
        );
        let earlier = read(&mut live).await?;
        assert_eq!(
            earlier["item"]["content"][0],
            json!({"type":"input_audio","audio":"AQIDBA=="})
        );
        assert_eq!(read(&mut live).await?["audio"], "AwQ=");
        assert_eq!(read(&mut live).await?["type"], "input_audio_buffer.commit");
        generate(&mut live).await?;
        send(&mut live, done(call())).await?;
        let (mut retry, _) = accept(&server).await?;
        assert_eq!(read(&mut retry).await?["type"], "conversation.item.create");
        for _ in 0..2 {
            assert_eq!(read(&mut retry).await?["audio"], "AQIDBA==");
            assert_eq!(read(&mut retry).await?["type"], "input_audio_buffer.commit");
        }
        generate(&mut retry).await?;
        send(&mut retry, done(call())).await
    };
    tokio::time::timeout(std::time::Duration::from_secs(6), async {
        tokio::try_join!(peer, user)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn microphone_discards_cancelled_corrupt_and_stale_uploads_without_generation() -> Result<()>
{
    let (server, mut model) = fixture().await?;
    let client = Client::new(&model, None, Some("test"))?;
    let tools = [Tool {
        name: "show".into(),
        description: "Show".into(),
        parameters: json!({}),
    }];
    assert!(
        client
            .live_audio("s", "Active", &tools, None)
            .await
            .is_err()
    );
    model.input.push(Modality::LiveAudio);
    assert!(
        serde_json::from_value::<Part>(json!({"type":"microphone","data":"AQIDBA=="})).is_err()
    );
    for case in [
        "cancel",
        "gap",
        "disconnected",
        "corrupt",
        "settings",
        "budget",
        "destination",
    ] {
        let user = async {
            let route = Client::new(&model, None, Some("test"))?;
            let live = route.live_audio("s", "Active", &tools, Some(512)).await?;
            let data = if case == "corrupt" { [2, 1] } else { [1, 2] };
            let live = live.append(0, &data).await?;
            if case == "gap" {
                assert!(live.append(4, &data).await.is_err());
            } else if case != "cancel" {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if case == "disconnected" {
                    drop(live);
                    drop(tx);
                } else {
                    assert!(tx.send(live).is_ok());
                }
                let take = Microphone::new("s".into(), model.base_url.clone(), clip(), Some(rx));
                let key = if case == "destination" {
                    "changed"
                } else {
                    "test"
                };
                let client = Client::for_agent(
                    &model,
                    None,
                    Some(key),
                    vec![Part::Microphone(take)],
                    false,
                )?;
                let prompt = Prompt {
                    instructions: if case == "settings" {
                        "Changed"
                    } else {
                        "Active"
                    },
                    tools: &tools,
                    user: "Request",
                    history: &[],
                    exchanges: &VecDeque::new(),
                    observation: None,
                };
                let limit = if case == "budget" { 128 } else { 512 };
                let result = client.stream_with_limit("s", &prompt, Some(limit)).await;
                if case == "destination" {
                    assert!(result.is_err());
                } else {
                    assert!(matches!(result?.next().await?, Event::Done { .. }));
                }
            }
            anyhow::Ok(())
        };
        let peer = async {
            let (mut ws, _) = accept(&server).await?;
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
            assert!(!matches!(
                ws.next().await,
                Some(Ok(Message::Text(_) | Message::Binary(_)))
            ));
            if matches!(case, "corrupt" | "settings" | "budget" | "disconnected") {
                let (mut fresh, settings) = accept(&server).await?;
                assert_eq!(
                    settings["max_tokens"],
                    if case == "budget" { 128 } else { 512 }
                );
                assert_eq!(read(&mut fresh).await?["type"], "conversation.item.create");
                assert_eq!(read(&mut fresh).await?["audio"], "AQIDBA==");
                assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.commit");
                generate(&mut fresh).await?;
                send(&mut fresh, done(call())).await?;
            }
            anyhow::Ok(())
        };
        tokio::time::timeout(std::time::Duration::from_secs(6), async {
            tokio::try_join!(user, peer)
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn speech_stays_separate_and_requires_both_terminal_events() -> Result<()> {
    let (server, m) = fixture().await?;
    for complete in [true, false] {
        let peer = async {
            let (mut ws, s) = accept(&server).await?;
            assert_eq!(s["modalities"], json!(["text", "audio"]));
            assert_eq!(s["voice"], "Tina");
            assert_eq!(s["output_audio_format"], "pcm");
            assert!(s.get("tools").is_none());
            assert_eq!(
                read(&mut ws).await?["item"]["content"][0]["text"],
                "蓝色列车"
            );
            generate(&mut ws).await?;
            send(&mut ws,json!({"type":"response.audio_transcript.delta","response_id":"r","delta":"ignored"})).await?;
            for data in [vec![1], vec![2, 3, 4]] {
                send(&mut ws,json!({"type":"response.audio.delta","response_id":"r","delta":STANDARD.encode(data)})).await?;
            }
            if complete {
                send(
                    &mut ws,
                    json!({"type":"response.audio.done","response_id":"r"}),
                )
                .await?;
            }
            send(&mut ws, done(message("audio"))).await
        };
        let user = async {
            let mut pcm = Speech::start(&m, Some("test"), "Tina", "蓝色列车").await?;
            assert_eq!(pcm.sample_rate(), 24000);
            assert_eq!(pcm.next_pcm().await?, Some(vec![1, 2, 3, 4]));
            let end = pcm.next_pcm().await;
            if complete {
                assert!(end?.is_none())
            } else {
                assert!(end.is_err())
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(peer, user)?;
    }
    Ok(())
}

#[tokio::test]
async fn dictation_never_inserts_partial_refused_or_unrelated_results() -> Result<()> {
    let (server, m) = fixture().await?;
    let t = Transcriber::new(&m)?;
    let mut mismatch = done(message("text"));
    mismatch["response"]["id"] = json!("wrong");
    let mut interrupted = done(message("text"));
    interrupted["response"]["status"] = json!("cancelled");
    for (n, end) in [
        done(message("text")),
        done(call()),
        done(message("refusal")),
        mismatch,
        interrupted,
        json!({"type":"error","error":{"message":"private recording"}}),
    ]
    .into_iter()
    .enumerate()
    {
        let peer = async {
            let (mut ws, s) = accept(&server).await?;
            assert_eq!(s["modalities"], json!(["text"]));
            assert!(s.get("tools").is_none());
            assert_eq!(read(&mut ws).await?["audio"], "AQIDBA==");
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.commit");
            generate(&mut ws).await?;
            send(
                &mut ws,
                json!({"type":"response.text.delta","response_id":"r","delta":"原文"}),
            )
            .await?;
            send(&mut ws, end).await
        };
        let clip = clip();
        let (r, result) = tokio::join!(peer, t.transcribe(Some("test"), &clip));
        r?;
        if n == 0 {
            assert_eq!(result?, "原文");
        } else {
            assert!(!result.unwrap_err().to_string().contains("private"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn native_turns_retain_recordings_and_completed_pairs_without_replaying_actions() -> Result<()>
{
    let (server, m) = fixture().await?;
    let client = Client::for_agent(
        &m,
        None,
        Some("test"),
        vec![Part::Audio {
            mime: "audio/wav".into(),
            data: clip(),
        }],
        false,
    )?;
    let tools = [Tool {
        name: "show".into(),
        description: "Display".into(),
        parameters: json!({"type":"object"}),
    }];
    let mut exchanges = VecDeque::new();
    for second in [false, true] {
        let peer = async {
            let (mut ws, s) = accept(&server).await?;
            assert_eq!(s["modalities"], json!(["text"]));
            assert_eq!(s["tools"][0]["name"], "show");
            assert_eq!(s["max_tokens"], 512);
            assert_eq!(
                read(&mut ws).await?["item"]["content"][0]["text"],
                "Question"
            );
            assert_eq!(read(&mut ws).await?["audio"], "AQIDBA==");
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.commit");
            if second {
                let record = read(&mut ws).await?;
                assert_eq!(record["item"]["role"], "assistant");
                let pair: Value =
                    serde_json::from_str(record["item"]["content"][0]["text"].as_str().unwrap())?;
                assert_eq!(pair["function_call"]["call_id"], "c1");
                assert_eq!(pair["function_call_output"]["output"], "delivered");
            }
            generate(&mut ws).await?;
            send(&mut ws,json!({"type":"response.function_call_arguments.done","response_id":"r","arguments":"ignored"})).await?;
            send(&mut ws, done(if second { message("text") } else { call() })).await
        };
        let prompt = Prompt {
            instructions: "Read",
            user: "Question",
            history: &[],
            exchanges: &exchanges,
            observation: None,
            tools: &tools,
        };
        let user = async {
            let mut stream = client.stream_with_limit("s", &prompt, Some(512)).await?;
            if second {
                assert!(matches!(stream.next().await?,Event::Text(t) if t=="原文"));
            }
            let Event::Done { batch, usage } = stream.next().await? else {
                panic!()
            };
            assert_eq!((usage.input_tokens, usage.cached_input_tokens), (103, 18));
            assert_eq!(batch.calls.len(), usize::from(!second));
            Ok::<_, anyhow::Error>(batch)
        };
        let (_, batch) = tokio::try_join!(peer, user)?;
        exchanges.push_back(Exchange::new(
            batch,
            String::new(),
            vec!["delivered".into()],
        )?);
    }
    Ok(())
}

#[tokio::test]
async fn live_screen_is_ordered_task_scoped_and_cancelled_with_the_turn() -> Result<()> {
    use std::time::Duration;
    let (server, m) = fixture().await?;
    let mut client = Client::new(&m, None, Some("test"))?;
    let mut video = client.live_screen("active")?;
    assert!(client.live_screen("another").is_err());
    let tools = [Tool {
        name: "show".into(),
        description: "Display".into(),
        parameters: json!({"type":"object"}),
    }];
    let prompt = Prompt {
        instructions: "Read",
        user: "What changed?",
        history: &[],
        exchanges: &VecDeque::new(),
        observation: None,
        tools: &tools,
    };
    assert!(client.stream("another", &prompt).await.is_err());
    let mut n = 0u8;
    let peer = async {
        let (mut ws, initial) = accept(&server).await?;
        assert_eq!(initial["tools"][0]["name"], "show");
        assert!(
            initial["instructions"]
                .as_str()
                .unwrap()
                .starts_with("Read")
        );
        let start = tokio::time::Instant::now();
        for index in 1..=2u8 {
            let audio = read(&mut ws).await?;
            assert_eq!(audio["type"], "input_audio_buffer.append");
            assert_eq!(
                STANDARD.decode(audio["audio"].as_str().unwrap())?,
                vec![0; 32_000]
            );
            let frame = read(&mut ws).await?;
            assert_eq!(frame["type"], "input_image_buffer.append");
            assert_eq!(frame["image"], STANDARD.encode([index]));
        }
        assert!(start.elapsed() >= Duration::from_millis(900));
        assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.commit");
        send(&mut ws, json!({"type":"input_audio_buffer.committed"})).await?;
        send(&mut ws, json!({"type":"conversation.item.created"})).await?;
        assert_eq!(
            read(&mut ws).await?["item"]["content"][0]["text"],
            "What changed?"
        );
        generate(&mut ws).await?;
        // While inference is pending, the next frame must enter a fresh
        // buffer rather than changing a generation already in progress.
        let (mut future, settings) = accept(&server).await?;
        assert_eq!(settings, initial);
        // The reference and previous final frame bridge the two sockets.
        for index in [1u8, 2, 3] {
            assert_eq!(
                read(&mut future).await?["type"],
                "input_audio_buffer.append"
            );
            assert_eq!(read(&mut future).await?["image"], STANDARD.encode([index]));
        }
        send(&mut ws, done(call())).await?;
        Ok::<_, anyhow::Error>(future)
    };
    let user = async {
        let mut stream = client.stream("active", &prompt).await?;
        assert!(matches!(stream.next().await?, Event::Done { .. }));
        Ok::<_, anyhow::Error>(())
    };
    let mut buffered = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = async { tokio::try_join!(peer, user) } => Ok::<_,anyhow::Error>(result?.0),
            result = video.run(async || {n+=1;Ok(vec![n])}) => {
                result?;
                panic!("video ended before turn")
            }
        }
    })
    .await??;
    assert_eq!(n, 3);
    assert!(!matches!(
        tokio::time::timeout(Duration::from_secs(2), buffered.next()).await?,
        Some(Ok(Message::Text(_)))
    ));
    Ok(())
}

#[tokio::test]
async fn live_screen_requires_a_declared_capability_and_stops_on_capture_failure() -> Result<()> {
    let (server, mut m) = fixture().await?;
    let mut client = Client::new(&m, None, Some("test"))?;
    m.input.retain(|kind| *kind != Modality::LiveVideo);
    m.input.push(Modality::Video);
    assert!(Client::new(&m, None, None)?.live_screen("s").is_err());
    let mut video = client.live_screen("s")?;
    let prompt = Prompt {
        instructions: "Read",
        user: "Question",
        history: &[],
        exchanges: &VecDeque::new(),
        observation: None,
        tools: &[Tool {
            name: "show".into(),
            description: "Display".into(),
            parameters: json!({}),
        }],
    };
    // A failed first capture should not even open a provider connection.
    let fail = async {
        let err = video
            .run(async || anyhow::bail!("capture failed"))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "capture failed");
        Ok::<_, anyhow::Error>(())
    };
    let turn = async {
        assert!(client.stream("s", &prompt).await.is_err());
        Ok::<_, anyhow::Error>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::try_join!(fail, turn)
    })
    .await??;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), server.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn live_observation_survives_a_summary_and_retry_but_stays_out_of_other_turns() -> Result<()>
{
    let (server, mut model) = fixture().await?;
    model.context_window = Some(16_384);
    let mut client = Client::new(&model, None, Some("test"))?;
    let video = client.live_observation("s")?;
    assert!(video.begin().is_err());
    assert!(client.live_screen("s").is_err());
    let tools = [Tool {
        name: "show".into(),
        description: "Display".into(),
        parameters: json!({"type":"object"}),
    }];
    let user = async {
        let infer = async |summary: bool, limit: u32| {
            let prompt = Prompt {
                instructions: if summary { "Summarize" } else { "Read" },
                user: "Question",
                history: &[],
                exchanges: &VecDeque::new(),
                observation: None,
                tools: if summary { &[] } else { &tools },
            };
            let mut stream = client.stream_with_limit("s", &prompt, Some(limit)).await?;
            if summary {
                assert!(matches!(stream.next().await?, Event::Text(_)));
            }
            assert!(matches!(stream.next().await?, Event::Done { .. }));
            Ok::<_, anyhow::Error>(())
        };
        assert_eq!(client.live_screen_tokens(), 0);
        infer(false, 512).await?;
        let mut batch = video.begin()?;
        batch.sample(vec![1]).await?;
        batch.sample(vec![2]).await?;
        assert_eq!(video.frames(), 0);
        batch.finish(vec![3]).await?;
        assert_eq!(client.live_screen_tokens(), 3600);
        assert!(video.begin().is_err());
        infer(true, 128).await?;
        infer(false, 512).await?;
        // Until the host acknowledges a response an overflow can request
        // the same observation again with a different generation budget.
        infer(false, 256).await?;
        video.clear();
        assert_eq!(client.live_screen_tokens(), 0);
        infer(false, 256).await?;
        Ok::<_, anyhow::Error>(())
    };
    let peer = async {
        let end = async |ws: &mut Peer, summary: bool| {
            assert_eq!(read(ws).await?["item"]["content"][0]["text"], "Question");
            generate(ws).await?;
            send(ws, done(if summary { message("text") } else { call() })).await
        };
        let (mut initial, _) = accept(&server).await?;
        end(&mut initial, false).await?;
        for limit in [512, 256] {
            let (mut ws, settings) = accept(&server).await?;
            assert_eq!(settings["max_tokens"], limit);
            assert_eq!(settings["tools"][0]["name"], "show");
            for i in 1..=3u8 {
                assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
                assert_eq!(read(&mut ws).await?["image"], STANDARD.encode([i]));
            }
            if limit == 512 {
                let (mut summary, settings) = accept(&server).await?;
                assert_eq!(settings["instructions"], "Summarize");
                assert!(settings.get("tools").is_none());
                end(&mut summary, true).await?;
            }
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.commit");
            end(&mut ws, false).await?;
        }
        let (mut plain, settings) = accept(&server).await?;
        assert_eq!(settings["instructions"], "Read");
        end(&mut plain, false).await
    };
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::try_join!(peer, user)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn reject_insecure_routes_and_unrepresentable_media_offline() -> Result<()> {
    let (_, mut m) = fixture().await?;
    assert!(!m.supports_input(Modality::Video));
    assert!(
        Part::validate(
            &[Part::Audio {
                mime: "audio/wav".into(),
                data: vec![1]
            }],
            &m
        )
        .is_err()
    );
    for url in [
        "ws://example.com/v1",
        "https://example.com",
        "wss://x:y@example.com/",
        "wss://example.com/?model=other",
    ] {
        m.base_url = url.into();
        assert!(Client::new(&m, None, None).is_err());
        assert!(Transcriber::new(&m).is_err());
        assert!(Speech::validate(&m, "Tina").is_err());
    }
    Ok(())
}
