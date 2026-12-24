//! Real HTTP peers verify that models under the same arbitrary provider
//! independently select an endpoint, authentication and audio representation.
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::{Config, Modality, Model};
use cyberhand_model_api::{Speech, speech::Transcriber};
use serde_json::{Value, json};
use std::fs;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

fn model(server: &TcpListener, kind: &str, api: &str) -> Result<Model> {
    let dir = tempfile::tempdir()?;
    let models = json!({"providers":{"gateway":{
        "base_url":format!("http://{}/gateway/v1/", server.local_addr()?),
        "api":"anthropic-messages",
        "models":[{"type":kind,"id":"team/audio","api":api,
            "input":["text","audio"],"output":["text","audio"]}]
    }}});
    fs::write(dir.path().join("models.json"), models.to_string())?;
    Ok(Config::read(dir.path())?
        .models
        .remove("gateway/team/audio")
        .unwrap())
}

async fn read_request(server: &TcpListener) -> Result<(TcpStream, String, Vec<u8>)> {
    let (socket, _) = server.accept().await?;
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).await? > 0);
    }
    let headers = headers.to_ascii_lowercase();
    let len = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap();
    let mut bytes = vec![0; len.parse()?];
    reader.read_exact(&mut bytes).await?;
    Ok((reader.into_inner(), headers, bytes))
}

async fn respond(socket: &mut TcpStream, mime: &str, data: &[u8]) -> Result<()> {
    socket
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                data.len()
            )
            .as_bytes(),
        )
        .await?;
    socket.write_all(data).await?;
    Ok(())
}

fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let len = std::mem::size_of_val(samples) as u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + len).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend((channels * 2).to_le_bytes());
    bytes.extend(b"\x10\0data");
    bytes.extend(len.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
    bytes
}

#[tokio::test]
async fn selected_asr_protocol_owns_path_auth_and_model_field() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let clip = wav(16_000, 1, &[11, -33]);
    for (api, path, field, header) in [
        (
            "openai-asr",
            "audio/transcriptions",
            "model",
            "authorization: bearer",
        ),
        (
            "elevenlabs-asr",
            "speech-to-text",
            "model_id",
            "xi-api-key:",
        ),
        ("deepseek-asr", "tools/asr", "", "authorization: bearer"),
        ("openai-asr", "audio/transcriptions", "model", ""),
        ("url", "listen?language=en", "", "authorization: bearer"),
    ] {
        let service = if api == "url" {
            Transcriber::file_endpoint(&format!(
                "http://{}/gateway/v1/{path}",
                server.local_addr()?
            ))?
        } else {
            Transcriber::new(&model(&server, "asr", api)?)?
        };
        let peer = async {
            let (mut socket, headers, body) = read_request(&server).await?;
            assert!(headers.starts_with(&format!("post /gateway/v1/{path} ")));
            assert!(headers.contains("multipart/form-data; boundary="));
            assert_eq!(
                headers.contains("authorization:"),
                header.starts_with("authorization:")
            );
            assert_eq!(headers.contains("xi-api-key:"), header == "xi-api-key:");
            if !header.is_empty() {
                assert!(headers.contains(&format!("{header} fixture\r\n")));
            }
            let form = String::from_utf8_lossy(&body);
            assert!(form.contains("name=\"file\"; filename=\"voice.wav\""));
            assert_eq!(
                form.contains("name=\"timestamps_granularity\"\r\n\r\nnone\r\n"),
                api == "elevenlabs-asr"
            );
            assert!(body.windows(clip.len()).any(|part| part == clip));
            if field.is_empty() {
                assert!(!form.contains("team/audio"));
            } else {
                assert!(form.contains(&format!("name=\"{field}\"\r\n\r\nteam/audio\r\n")));
            }
            respond(&mut socket, "application/json", br#"{"text":"ready"}"#).await
        };
        let key = (!header.is_empty()).then_some("fixture");
        let (text, ()) = tokio::try_join!(service.transcribe(key, &clip), peer)?;
        assert_eq!(text, "ready");
    }
    Ok(())
}

#[tokio::test]
async fn omni_dictation_sends_only_audio_and_rejects_incomplete_or_invalid_text() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let clip = wav(16_000, 1, &[42, 0, 8]);
    let service = Transcriber::new(&model(&server, "omni", "openai-completions")?)?;
    for response in [
        json!({"choices":[{"message":{"content":"heard","tool_calls":[]},"finish_reason":"stop"}]}),
        json!({"choices":[{"message":{"content":"private"},"finish_reason":"length"}]}),
        json!({"choices":[{"message":{"content":"private"}}]}),
        json!({"choices":[{"message":{"content":"private","refusal":"declined"},"finish_reason":"stop"}]}),
        json!({"choices":[{"message":{"content":"private","tool_calls":[{"type":"function"}]},"finish_reason":"stop"}]}),
        json!({"choices":[]}),
        json!(null),
    ] {
        let peer = async {
            let (mut socket, headers, body) = read_request(&server).await?;
            assert!(headers.starts_with("post /gateway/v1/chat/completions "));
            let req: Value = serde_json::from_slice(&body)?;
            assert!(req.get("tools").is_none() && req.get("audio").is_none());
            assert_eq!(req["modalities"], json!(["text"]));
            assert_eq!(req["stream"], true);
            assert_eq!(req["model"], "team/audio");
            assert_eq!(req["messages"].as_array().unwrap().len(), 2);
            assert_eq!(
                req["messages"][1]["content"][0]["input_audio"],
                json!({"format":"wav","data":STANDARD.encode(&clip)})
            );
            respond(
                &mut socket,
                "application/json",
                &serde_json::to_vec(&response)?,
            )
            .await
        };
        let (text, reply) = tokio::join!(service.transcribe(None, &clip), peer);
        reply?;
        if response["choices"][0]["message"]["content"] == "heard" {
            assert_eq!(text?, "heard");
        } else {
            assert!(!text.unwrap_err().to_string().contains("private"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn refusal_after_a_partial_transcript_cannot_commit_an_edit() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let clip = wav(16_000, 1, &[4, 5]);
    for (api, delta, refusal, end) in [
        (
            "openai-completions",
            json!({"choices":[{"delta":{"content":"partial"}}]}),
            json!({"choices":[{"delta":{"refusal":"private"},"finish_reason":"stop"}]}),
            "[DONE]".to_string(),
        ),
        (
            "openai-responses",
            json!({"type":"response.output_text.delta","delta":"partial"}),
            json!({"type":"response.refusal.delta","delta":"private"}),
            json!({"type":"response.completed","response":{"status":"completed"}}).to_string(),
        ),
    ] {
        let service = Transcriber::new(&model(&server, "omni", api)?)?;
        let peer = async {
            let (mut socket, _, _) = read_request(&server).await?;
            let body = format!("data: {delta}\n\ndata: {refusal}\n\ndata: {end}\n\n");
            respond(&mut socket, "text/event-stream", body.as_bytes()).await
        };
        let (text, sent) = tokio::join!(service.transcribe(None, &clip), peer);
        sent?;
        let err = text.unwrap_err().to_string();
        assert!(!err.contains("private") && !err.contains("partial"));
    }
    Ok(())
}

#[tokio::test]
async fn dictation_uses_the_declared_audio_schema_and_discards_incomplete_streams() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let clip = wav(16_000, 1, &[1, 2]);
    for api in ["openai-responses", "openai-completions"] {
        let deployment = model(&server, "omni", api)?;
        let service = Transcriber::new(&deployment)?;
        if api == "openai-responses" {
            assert!(Speech::validate(&deployment, "voice").is_err());
        }
        for complete in [true, false] {
            let peer = async {
                let (mut socket, headers, body) = read_request(&server).await?;
                let req: Value = serde_json::from_slice(&body)?;
                assert_eq!(req["stream"], true);
                assert!(req.get("tools").is_none() && req.get("audio").is_none());
                let (delta, end) = if api == "openai-responses" {
                    assert!(headers.starts_with("post /gateway/v1/responses "));
                    assert_eq!(req["store"], false);
                    assert_eq!(
                        req["input"][0]["content"][0],
                        json!({
                            "type":"input_audio","audio_url":format!("data:audio/wav;base64,{}", STANDARD.encode(&clip))
                        })
                    );
                    (
                        json!({"type":"response.output_text.delta","delta":"你好"}),
                        json!({"type":"response.completed","response":{"status":"completed"}})
                            .to_string(),
                    )
                } else {
                    assert!(headers.starts_with("post /gateway/v1/chat/completions "));
                    assert_eq!(
                        req["messages"][1]["content"][0]["input_audio"]["data"],
                        STANDARD.encode(&clip)
                    );
                    (
                        json!({"choices":[{"delta":{"content":"你好","reasoning_content":"ignored"}}]}),
                        "[DONE]".to_owned(),
                    )
                };
                let mut sse = format!("data: {delta}\n\n");
                if complete {
                    sse.push_str(&format!("data: {end}\n\n"));
                }
                respond(&mut socket, "text/event-stream", sse.as_bytes()).await
            };
            let (result, sent) = tokio::join!(service.transcribe(None, &clip), peer);
            sent?;
            if complete {
                assert_eq!(result?, "你好");
            } else {
                assert!(result.is_err());
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn invalid_recording_is_rejected_before_opening_a_connection() -> Result<()> {
    let service = Transcriber::file_endpoint("http://localhost:1/listen")?;
    let mut extra = wav(16_000, 1, &[1, 2]);
    extra.extend_from_slice(b"extra data");
    for clip in [
        extra,
        wav(8_000, 1, &[1]),
        wav(16_000, 2, &[1, 2]),
        wav(16_000, 1, &[]),
    ] {
        let err = service.transcribe(None, &clip).await.unwrap_err();
        // A local format diagnostic distinguishes rejection before upload
        // from a connection failure at the intentionally unused endpoint.
        assert_eq!(
            err.to_string(),
            "expected a nonempty 16 kHz mono PCM16 WAV recording"
        );
    }
    Ok(())
}

async fn collect(mut stream: Speech) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    while let Some(bytes) = stream.next_pcm().await? {
        assert!(!bytes.is_empty() && bytes.len().is_multiple_of(2));
        result.extend(bytes);
    }
    Ok(result)
}

#[tokio::test]
async fn elevenlabs_accepts_a_service_root_for_both_speech_directions() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut asr = model(&server, "asr", "elevenlabs-asr")?;
    let mut tts = model(&server, "tts", "elevenlabs-tts")?;
    // Use the same root for both requests to catch a version segment added
    // by only one adapter. A reverse proxy prefix must survive both requests.
    for prefix in ["", "/gateway/"] {
        let base = format!("http://{}{prefix}", server.local_addr()?);
        asr.base_url.clone_from(&base);
        tts.base_url = base;
        let root = prefix.trim_end_matches('/');
        let peer = async {
            let (mut socket, headers, _) = read_request(&server).await?;
            assert!(headers.starts_with(&format!("post {root}/v1/speech-to-text ")));
            respond(&mut socket, "application/json", br#"{"text":"hello"}"#).await?;
            let (mut socket, headers, _) = read_request(&server).await?;
            assert!(headers.starts_with(&format!(
                "post {root}/v1/text-to-speech/voice/stream?output_format=pcm_24000 "
            )));
            respond(&mut socket, "audio/pcm", &[42, 0]).await
        };
        let request = async {
            let clip = wav(16_000, 1, &[12, -3]);
            let text = Transcriber::new(&asr)?
                .transcribe(Some("fixture"), &clip)
                .await?;
            assert_eq!(text, "hello");
            let stream = Speech::start(&tts, Some("fixture"), "voice", &text).await?;
            assert_eq!(collect(stream).await?, [42, 0]);
            anyhow::Ok(())
        };
        tokio::try_join!(request, peer)?;
    }
    Ok(())
}

#[tokio::test]
async fn elevenlabs_uses_its_own_header_and_a_single_voice_segment() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let deployment = model(&server, "tts", "elevenlabs-tts")?;
    for invalid in [".", "../voices", "key?other=1", "%2f"] {
        assert!(Speech::validate(&deployment, invalid).is_err());
    }
    let peer = async {
        let (mut socket, headers, body) = read_request(&server).await?;
        assert!(
            headers
                .starts_with("post /gateway/v1/text-to-speech/v_1/stream?output_format=pcm_24000 ")
        );
        assert!(headers.contains("xi-api-key: fixture\r\n"));
        assert!(!headers.contains("authorization:"));
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({"model_id":"team/audio","text":"hello"})
        );
        respond(
            &mut socket,
            "audio/pcm; rate=16000; channels=2",
            &[20, 0, 30, 0],
        )
        .await
    };
    let (stream, ()) = tokio::try_join!(
        Speech::start(&deployment, Some("fixture"), "V_1", "hello"),
        peer
    )?;
    assert_eq!(stream.sample_rate(), 16000);
    assert_eq!(collect(stream).await?, [25, 0]);
    Ok(())
}

async fn chunk(socket: &mut TcpStream, data: &[u8]) -> Result<()> {
    socket
        .write_all(format!("{:x}\r\n", data.len()).as_bytes())
        .await?;
    socket.write_all(data).await?;
    socket.write_all(b"\r\n").await?;
    Ok(())
}

#[tokio::test]
async fn streaming_wave_keeps_sample_rate_skips_chunks_and_never_plays_metadata() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let deployment = model(&server, "tts", "openai-tts")?;
    let mut data = wav(44_100, 2, &[i16::MIN, i16::MIN, 60, 120]);
    data.splice(36..36, b"JUNK\x03\0\0\0abc\0".iter().copied());
    data.extend(b"LIST\x04\0\0\0meta");
    let len = (data.len() - 8) as u32;
    data[4..8].copy_from_slice(&len.to_le_bytes());
    let peer = async {
        let (mut socket, _, _) = read_request(&server).await?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n").await?;
        for block in data[..61].chunks(3) {
            chunk(&mut socket, block).await?;
        }
        anyhow::Ok(socket)
    };
    let (mut audio, mut socket) =
        tokio::try_join!(Speech::start(&deployment, None, "voice", "hello"), peer)?;
    assert_eq!(audio.sample_rate(), 44_100);
    // One sample is ready with three bytes of a stereo frame still missing.
    assert_eq!(audio.next_pcm().await?.unwrap(), i16::MIN.to_le_bytes());
    chunk(&mut socket, &data[61..]).await?;
    chunk(&mut socket, &[]).await?;
    assert_eq!(collect(audio).await?, 90i16.to_le_bytes());
    Ok(())
}

#[tokio::test]
async fn malformed_or_truncated_wave_never_reports_success() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let deployment = model(&server, "tts", "openai-tts")?;
    let mut truncated = wav(16_000, 1, &[1, 2]);
    truncated.pop();
    let mut invalid = wav(16_000, 1, &[1, 2]);
    invalid[20] = 3; // IEEE float is not PCM16.
    let mut metadata = wav(16_000, 1, &[1, 2]);
    metadata[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    for data in [
        truncated,
        invalid,
        metadata,
        wav(1, 1, &[1]),
        wav(16_000, 3, &[1, 2, 3]),
    ] {
        let peer = async {
            let (mut socket, _, _) = read_request(&server).await?;
            respond(&mut socket, "audio/wav", &data).await
        };
        let play =
            async { collect(Speech::start(&deployment, None, "voice", "hello").await?).await };
        let (result, sent) = tokio::join!(play, peer);
        sent?;
        assert!(result.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn omni_speech_reads_only_audio_and_requires_success() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let deployment = model(&server, "omni", "openai-completions")?;
    for stream in [true, false] {
        let peer = async {
            let (mut socket, headers, body) = read_request(&server).await?;
            assert!(headers.starts_with("post /gateway/v1/chat/completions "));
            let req = serde_json::from_slice::<Value>(&body)?;
            assert_eq!(req["messages"].as_array().unwrap().len(), 2);
            assert_eq!(
                req["messages"][1],
                json!({"role":"user","content":"exact phrase"})
            );
            assert_eq!(req["modalities"], json!(["text", "audio"]));
            assert_eq!(req["audio"], json!({"voice":"coral","format":"pcm16"}));
            assert!(req.get("tools").is_none());
            if stream {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").await?;
                let data = json!({"choices":[{"delta":{"audio":{"data":STANDARD.encode([1,2,3]),"transcript":"ignored"}}}]});
                for block in format!("data: {data}\r\n\r\n").as_bytes().chunks(7) {
                    chunk(&mut socket, block).await?;
                }
            } else {
                let message = json!({"choices":[{"message":{"audio":{"data":STANDARD.encode([1,2,3,4])}},"finish_reason":"stop"}]});
                respond(
                    &mut socket,
                    "application/json",
                    &serde_json::to_vec(&message)?,
                )
                .await?;
            }
            anyhow::Ok(socket)
        };
        let (mut audio, mut socket) = tokio::try_join!(
            Speech::start(&deployment, None, "coral", "exact phrase"),
            peer
        )?;
        if stream {
            assert_eq!(audio.next_pcm().await?.unwrap(), [1, 2]);
            let data = json!({"choices":[{"delta":{"audio":{"data":STANDARD.encode([4])}},"finish_reason":"stop"}]});
            chunk(
                &mut socket,
                format!("data: {data}\n\ndata: [DONE]\n\n").as_bytes(),
            )
            .await?;
            chunk(&mut socket, &[]).await?;
            assert_eq!(collect(audio).await?, [3, 4]);
        } else {
            assert_eq!(collect(audio).await?, [1, 2, 3, 4]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn audio_only_chat_can_stream_a_wave_of_unknown_length() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut deployment = model(&server, "chat", "openai-completions")?;
    deployment.output = vec![Modality::Audio];
    let peer = async {
        let (mut socket, _, body) = read_request(&server).await?;
        let req: Value = serde_json::from_slice(&body)?;
        assert_eq!(req["modalities"], json!(["audio"]));
        let mut wave = wav(22_050, 1, &[42, 52]);
        wave[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        wave[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        let transcript =
            json!({"choices":[{"delta":{"audio":{"data":null,"transcript":"ignored"}}}]});
        let mut sse = format!("data: {transcript}\n\n");
        for part in wave.chunks(3) {
            let delta = json!({"choices":[{"delta":{"audio":{"data":STANDARD.encode(part)}}}]});
            sse.push_str(&format!("data: {delta}\n\n"));
        }
        sse.push_str("data: [DONE]\n\n");
        respond(&mut socket, "text/event-stream", sse.as_bytes()).await
    };
    let (audio, ()) =
        tokio::try_join!(Speech::start(&deployment, None, "voice", "say this"), peer)?;
    assert_eq!(audio.sample_rate(), 22_050);
    assert_eq!(collect(audio).await?, [42, 0, 52, 0]);
    Ok(())
}

#[tokio::test]
async fn omni_interrupted_audio_fails_without_retry_or_disclosing_content() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let deployment = model(&server, "omni", "openai-completions")?;
    for data in [
        json!({"choices":[{"delta":{"audio":{"data":"private!"}}}]}),
        json!({"choices":[{"delta":{"audio":{"data":"AQI="}}}]}),
        json!({"choices":[{"delta":{"content":"private"},"finish_reason":"stop"}]}),
        json!({"choices":[{"delta":{"audio":{"data":"AQI="}},"finish_reason":"length"}]}),
        json!({"error":{"message":"private"}}),
    ] {
        let peer = async {
            let (mut socket, _, _) = read_request(&server).await?;
            respond(
                &mut socket,
                "text/event-stream",
                format!("data: {data}\n\n").as_bytes(),
            )
            .await
        };
        let play =
            async { collect(Speech::start(&deployment, None, "voice", "private").await?).await };
        let (result, sent) = tokio::join!(play, peer);
        sent?;
        assert!(!format!("{:#}", result.unwrap_err()).contains("private"));
    }
    Ok(())
}
