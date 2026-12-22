//! Real HTTP peers verify that models under the same arbitrary provider
//! independently select an endpoint, authentication and audio representation.
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::{Config, Model};
use cyberhand_model_api::speech::Transcriber;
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
        json!({"choices":[{"message":{"content":"heard"},"finish_reason":"stop"}]}),
        json!({"choices":[{"message":{"content":"private"},"finish_reason":"length"}]}),
        json!({"choices":[]}),
        json!(null),
    ] {
        let peer = async {
            let (mut socket, headers, body) = read_request(&server).await?;
            assert!(headers.starts_with("post /gateway/v1/chat/completions "));
            let req: Value = serde_json::from_slice(&body)?;
            assert!(req.get("tools").is_none() && req.get("audio").is_none());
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
        if response["choices"][0]["finish_reason"] == "stop" {
            assert_eq!(text?, "heard");
        } else {
            assert!(!text.unwrap_err().to_string().contains("private"));
        }
    }
    Ok(())
}
