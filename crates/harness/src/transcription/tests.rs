//! Exercise actual HTTP uploads against a loopback peer. No live microphone,
//! provider credential, model session or audio file is needed.
use super::*;
use anyhow::bail;
use cyberhand_config::Modality;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

fn recognition_config(base: &str) -> Result<Config> {
    let home = tempfile::tempdir()?;
    Config::with_catalog(
        home.path(),
        serde_json::json!({"providers":{"relay":{
            "base_url":base, "api_key_env":"TEST_RECOGNITION_KEY",
            "models":[{"id":"dictate","api":"deepseek-asr","type":"asr","input":["audio"]}]
        }}}),
    )
}

#[test]
fn catalog_routes_only_audio_to_text_and_preserves_endpoint_rules() -> Result<()> {
    let mut config = recognition_config("https://api.deepseek.com/v1")?;
    let (model, target) = profile(&config, "relay/dictate")?;
    assert_eq!(model.api_key_env.as_deref(), Some("TEST_RECOGNITION_KEY"));
    assert_eq!(target.max_seconds(), 120);
    assert!(!model.tools);
    for url in [
        "http://api.deepseek.com/v1",
        "https://user@example.test/v1",
        "https://example.test/v1?token=private",
        "https://example.test/v1#fragment",
    ] {
        let mut invalid = model.clone();
        invalid.base_url = url.into();
        assert!(Transcriber::new(&invalid).is_err());
    }
    config.models.get_mut("relay/dictate").unwrap().input = vec![Modality::Text];
    assert!(profile(&config, "relay/dictate").is_err());
    Ok(())
}

#[test]
fn cuts_near_a_pause_without_losing_the_last_sample() {
    let cut_take = |pcm: &[u8]| segments::part_len(pcm, 120);
    const SECOND: usize = audio::RATE * 2;
    let mut pcm = vec![1; 600 * SECOND];
    assert_eq!(cut_take(&pcm[..120 * SECOND]), 120 * SECOND);
    let one_over = 120 * SECOND + 2;
    let cut = cut_take(&pcm[..one_over]);
    assert!(one_over - cut >= SECOND);
    pcm[114 * SECOND..114 * SECOND + SECOND / 10].fill(0);
    assert_eq!(cut_take(&pcm), 114 * SECOND + SECOND / 20);
    let mut offset = 0;
    while offset < pcm.len() {
        let n = cut_take(&pcm[offset..]);
        assert!(n.is_multiple_of(2) && (2..=120 * SECOND).contains(&n));
        offset += n;
    }
    assert_eq!(offset, pcm.len());
}

fn tool_service(base: &str) -> Result<Transcriber> {
    Transcriber::new(&recognition_config(base)?.models["relay/dictate"])
}

// Verify the exact multipart body, including both WAV lengths. Comparing
// the bytes across requests also detects padding, overlap and dropped audio.
async fn receive(server: &TcpListener) -> Result<(TcpStream, Vec<u8>)> {
    let (mut stream, _) = server.accept().await?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(stream.read_u8().await?);
    }
    let header = String::from_utf8(header)?.to_ascii_lowercase();
    assert!(header.starts_with("post /v1/tools/asr "));
    assert!(header.contains("authorization: bearer local-only\r\n"));
    let field = |name| header.lines().find_map(|s| s.strip_prefix(name)).unwrap();
    let boundary = field("content-type: multipart/form-data; boundary=");
    let mut body = vec![0; field("content-length: ").parse()?];
    stream.read_exact(&mut body).await?;
    let start = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"voice.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    );
    let end = format!("\r\n--{boundary}--\r\n");
    let wav = body
        .strip_prefix(start.as_bytes())
        .unwrap()
        .strip_suffix(end.as_bytes())
        .unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[4..8], &((wav.len() - 8) as u32).to_le_bytes());
    assert_eq!(&wav[24..28], &16000u32.to_le_bytes());
    let samples = &wav[44..];
    assert_eq!(&wav[40..44], &(samples.len() as u32).to_le_bytes());
    Ok((stream, samples.to_vec()))
}

async fn part(server: &TcpListener, response: &str) -> Result<Vec<u8>> {
    let (mut stream, samples) = receive(server).await?;
    stream
        .write_all(format!("HTTP/1.1 {response}").as_bytes())
        .await?;
    Ok(samples)
}

#[tokio::test]
async fn ordered_segments_form_one_edit_and_a_failed_tail_returns_no_partial_text() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1/", listener.local_addr()?);
    let wav = audio::wav(&(0..121 * audio::RATE).map(|n| n as i16).collect::<Vec<_>>());
    for succeeds in [true, false] {
        let peer = async {
            let mut received = Vec::new();
            for text in ["第一段。", "第二段。"] {
                let body =
                    serde_json::json!({"text": text, "duration_ms":1000, "request_id":"local"})
                        .to_string();
                let reply = if !succeeds && !received.is_empty() {
                    "503 Unavailable\r\nContent-Length: 6\r\n\r\nsecret".to_owned()
                } else {
                    format!(
                        "200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                };
                let pcm = part(&listener, &reply).await?;
                assert!(pcm.len() <= 120 * audio::RATE * 2);
                received.extend(pcm);
            }
            assert!(received == wav[44..]);
            anyhow::Ok(())
        };
        let request = recognize(tool_service(&base)?, Some("local-only"), &wav);
        let (sent, result) = timeout(Duration::from_secs(10), async {
            tokio::join!(peer, request)
        })
        .await?;
        sent?;
        if succeeds {
            assert_eq!(result?, "第一段。第二段。");
        } else {
            assert_eq!(
                result.unwrap_err().to_string(),
                "transcription HTTP 503 Service Unavailable"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn redirects_empty_and_oversized_replies_cannot_reach_the_draft() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let wav = audio::wav(&[7; 160]);
    let cases = [
        (
            "307 Temporary Redirect\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "transcription HTTP 307 Temporary Redirect",
        ),
        (
            "200 OK\r\nContent-Length: 13\r\n\r\n{\"text\":\"  \"}".to_owned(),
            "no speech recognized",
        ),
        (
            "200 OK\r\nContent-Length: 9\r\n\r\n\"private\"".to_owned(),
            "invalid transcription response",
        ),
        (
            format!("200 OK\r\nContent-Length: {}\r\n\r\n", MAX_RESPONSE + 1),
            "transcription response too large",
        ),
        (
            format!(
                "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n1\r\nx\r\n0\r\n\r\n",
                MAX_RESPONSE,
                " ".repeat(MAX_RESPONSE)
            ),
            "transcription response too large",
        ),
    ];
    for (response, expected) in cases {
        let request = recognize(tool_service(&base)?, Some("local-only"), &wav);
        let (sent, result) = timeout(Duration::from_secs(5), async {
            tokio::join!(part(&listener, &response), request)
        })
        .await?;
        assert_eq!(sent?, wav[44..]);
        assert_eq!(result.unwrap_err().to_string(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_closes_the_pending_upload_before_the_next_segment() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let wav = audio::wav(&vec![7; 121 * audio::RATE]);
    let request = recognize(tool_service(&base)?, Some("local-only"), &wav);
    // The worker cancels by dropping the future while the server is
    // processing the first part. No response is needed to release the socket.
    timeout(Duration::from_secs(5), async {
        let (mut stream, samples) = tokio::select! {
            part = receive(&listener) => part?,
            _ = request => bail!("unexpected completion without a reply"),
        };
        assert!(samples.len() < wav.len() - audio::WAV_HEADER);
        assert_eq!(stream.read(&mut [0]).await?, 0);
        anyhow::Ok(())
    })
    .await?
}
