//! Verify endpoint safety and the shape seen by a real HTTP peer. No input
//! device, session directory or model credentials are needed by these tests.
use anyhow::Result;
use cyberhand_config::{Config, Input, LanguageApi as Api, Route, Vision};
use cyberhand_model_api::{
    Client, DeepSeekTool, Event, Exchange, Observation, Prompt, Speech, Tool,
};
use serde_json::{Value, json};
use std::{collections::VecDeque, fs};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn config(api: &str, url: &str) -> Result<Config> {
    let dir = tempfile::tempdir()?;
    let data = json!({"providers":{"test":{"api":api,"base_url":url,
        "session_header":"x-test-session","models":[{"id":"flash","input":["text","image"],
        "efforts":["high"],"default_effort":"high","max_tokens":12345}]}}});
    fs::write(dir.path().join("models.json"), data.to_string())?;
    Config::read(dir.path())
}

#[test]
fn hard_capability_and_local_policy() -> Result<()> {
    let mut cfg = config("openai-completions", "https://adapter.test/v1/")?;
    let m = cfg.models.get_mut("test/flash").unwrap();
    assert_eq!(m.route(Input::Coordinate, None)?, Route::Jpeg);
    m.supports_skydive = true;
    assert!(m.route(Input::Coordinate, None).is_err());
    m.input.push(cyberhand_config::Modality::Video);
    assert_eq!(m.route(Input::Coordinate, None)?, Route::Skydive);
    assert!(Client::for_route(m, Route::Skydive, None, None).is_err());
    m.skydive_url = "https://adapter.test/rtc".into();
    assert!(Client::for_route(m, Route::Skydive, Some("high"), None).is_err());
    assert_eq!(
        Client::for_route(m, Route::Skydive, None, None)?
            .endpoint()
            .path(),
        "/rtc"
    );
    m.jpeg_stream_url = "wss://adapter.test/realtime".into();
    assert!(Client::for_route(m, Route::LiveJpeg, Some("high"), None).is_err());
    assert_eq!(
        m.route(Input::Coordinate, Some(Vision::Single))?,
        Route::Single
    );
    for bad in [
        "http://example.org",
        "https://x:y@example.org",
        "file:///etc/passwd",
        "https://localhost/?key=x",
        "ws://localhost",
    ] {
        m.base_url = bad.into();
        assert!(Client::new(m, None, None).is_err());
    }
    Ok(())
}

#[test]
fn messages_keeps_the_gateway_prefix_and_one_version_segment() -> Result<()> {
    // A single gateway can expose both Messages and OpenAI-compatible
    // deployments. Only Messages supplies its own version segment.
    for (api, base, expected) in [
        ("anthropic-messages", "", "/v1/messages"),
        ("anthropic-messages", "/relay/", "/relay/v1/messages"),
        ("anthropic-messages", "/relay/v1/", "/relay/v1/messages"),
        ("anthropic-messages", "/team-v1", "/team-v1/v1/messages"),
        ("openai-completions", "/relay", "/relay/chat/completions"),
        ("openai-responses", "/relay", "/relay/responses"),
    ] {
        let cfg = config(api, &format!("https://gateway.test{base}"))?;
        let (model, effort) = cfg.select(Some("test/flash"), None)?;
        let client = Client::new(model, effort, None)?;
        assert_eq!(client.endpoint().path(), expected, "{api} with {base:?}");
    }
    Ok(())
}

#[test]
fn deepseek_direct_tools_share_one_root_and_gateways_keep_their_layout() -> Result<()> {
    for (tool, name) in [
        (DeepSeekTool::Search, "search"),
        (DeepSeekTool::Fetch, "fetch"),
        (DeepSeekTool::Asr, "asr"),
        (DeepSeekTool::Tts, "tts"),
    ] {
        for path in ["", "/", "/v1", "/v1/", "/v1/tools", "/v1/tools/"] {
            let mut url = reqwest::Url::parse(&format!("https://api.deepseek.com{path}"))?;
            tool.set_path(&mut url);
            assert_eq!(
                url.as_str(),
                format!("https://api.deepseek.com/v1/tools/{name}")
            );
        }
    }
    // The tool protocol can be hosted at an unrelated gateway. Even a
    // versioned prefix there may designate a different route for search.
    for base in [
        "https://api.deepseek.com.example.org/v1",
        "https://api.deepseek.com/team/v1",
        "https://relay.example.org:8443/custom",
        "http://127.0.0.1:1234",
    ] {
        let mut search = reqwest::Url::parse(&format!("{base}/"))?;
        let mut speech = search.clone();
        DeepSeekTool::Search.set_path(&mut search);
        DeepSeekTool::Tts.set_path(&mut speech);
        assert_eq!(search.as_str(), format!("{base}/search"));
        assert_eq!(speech.as_str(), format!("{base}/tools/tts"));
    }
    Ok(())
}

async fn receive(server: &TcpListener) -> Result<(tokio::net::TcpStream, String, Value)> {
    let (socket, _) = server.accept().await?;
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).await? > 0);
    }
    let headers = headers.to_ascii_lowercase();
    let size = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse::<usize>()?;
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    let request: Value = serde_json::from_slice(&bytes)?;
    Ok((reader.into_inner(), headers, request))
}

async fn peer(server: &TcpListener, api: Api, second: bool) -> Result<Value> {
    let (mut socket, headers, request) = receive(server).await?;
    assert!(headers.contains("x-test-session: task-id"));
    assert_eq!(
        headers.contains("authorization: bearer test-value"),
        api != Api::AnthropicMessages
    );
    assert_eq!(
        headers.contains("x-api-key: test-value"),
        api == Api::AnthropicMessages
    );
    assert_eq!(request["model"], "flash");
    assert_ne!(request["parallel_tool_calls"], false);
    assert_ne!(request["tool_choice"]["disable_parallel_tool_use"], true);
    let m = &request["messages"];
    let i = &request["input"];
    let tool = &request["tools"][0];
    let args = r#"{"path":"receipt"}"#;
    let response = match api {
        Api::QwenRealtime => unreachable!("WebSocket peer uses a separate fixture"),
        Api::OpenaiCompletions => {
            assert!(headers.starts_with("post /v1/chat/completions "));
            assert_eq!(request["reasoning_effort"], "high");
            assert_eq!(request["max_completion_tokens"], 12345);
            assert_eq!(tool["function"]["name"], "read");
            if second {
                assert_eq!(m[2]["reasoning_content"], "internal");
                assert_eq!(m[3]["tool_call_id"], "call-1");
                assert_eq!(m[3]["content"], "42");
                assert_eq!(m[2]["tool_calls"].as_array().unwrap().len(), 2);
                assert_eq!(m[4]["tool_call_id"], "call-2");
                assert_eq!(m[4]["content"], "43");
            } else {
                assert_eq!(
                    m[2]["content"][0]["image_url"]["url"],
                    "data:image/jpeg;base64,AQID"
                );
            }
            json!({"choices":[{"finish_reason":"tool_calls","message":{"reasoning_content":"internal",
                "tool_calls":[{"id":"call-1","type":"function","function":{"name":"read","arguments":args}},
                {"id":"call-2","type":"function","function":{"name":"read","arguments":"{}"}}]}}],
                "usage":{"prompt_tokens":11,"completion_tokens":2}})
        }
        Api::OpenaiResponses => {
            assert!(headers.starts_with("post /v1/responses "));
            assert_eq!(request["reasoning"]["effort"], "high");
            assert_eq!(request["max_output_tokens"], 12345);
            assert_eq!(request["store"], false);
            assert_eq!(tool["name"], "read");
            if second {
                assert_eq!(i[1]["encrypted_content"], "opaque");
                assert_eq!(i[2]["call_id"], "call-1");
                assert_eq!(i[3]["call_id"], "call-2");
                assert_eq!(i[4]["type"], "function_call_output");
                assert_eq!(i[4]["call_id"], "call-1");
                assert_eq!(i[4]["output"], "42");
                assert_eq!(i[5]["call_id"], "call-2");
                assert_eq!(i[5]["output"], "43");
            } else {
                assert_eq!(
                    i[1]["content"][0]["image_url"],
                    "data:image/jpeg;base64,AQID"
                );
            }
            json!({"status":"completed","output":[{"type":"reasoning","encrypted_content":"opaque"},
                {"type":"function_call","id":"item-id","call_id":"call-1","name":"read","arguments":args},
                {"type":"function_call","call_id":"call-2","name":"read","arguments":"{}"}],
                "usage":{"input_tokens":11,"output_tokens":2}})
        }
        Api::AnthropicMessages => {
            assert!(headers.starts_with("post /v1/messages "));
            assert!(headers.contains("anthropic-version: 2023-06-01"));
            assert_eq!(request["output_config"]["effort"], "high");
            assert_eq!(request["max_tokens"], 12345);
            assert_eq!(tool["input_schema"]["type"], "object");
            if second {
                assert_eq!(m[1]["content"][0]["signature"], "signed");
                assert_eq!(m[1]["content"][1]["input"]["path"], "receipt");
                assert_eq!(m[2]["content"][0]["tool_use_id"], "call-1");
                assert_eq!(m[2]["content"][0]["content"], "42");
                assert_eq!(m[1]["content"][2]["id"], "call-2");
                assert_eq!(m[2]["content"][1]["tool_use_id"], "call-2");
                assert_eq!(m[2]["content"][1]["content"], "43");
            } else {
                assert_eq!(m[1]["content"][0]["source"]["data"], "AQID");
            }
            json!({"stop_reason":"tool_use","content":[{"type":"thinking","thinking":"internal","signature":"signed"},
                {"type":"tool_use","id":"call-1","name":"read","input":{"path":"receipt"}},
                {"type":"tool_use","id":"call-2","name":"read","input":{}}],
                "usage":{"input_tokens":8,"cache_read_input_tokens":3,"output_tokens":2}})
        }
    };
    let body = response.to_string();
    socket
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await?;
    Ok(request)
}

#[tokio::test]
async fn redirects_and_incomplete_streams_never_deliver_a_call() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let cfg = config(
        "openai-completions",
        &format!("http://{}/v1", server.local_addr()?),
    )?;
    let (model, effort) = cfg.select(Some("test/flash"), None)?;
    let client = Client::new(model, effort, Some("test-value"))?;
    let prompt = Prompt {
        instructions: "Test",
        user: "Inspect",
        history: &[],
        tools: &[],
        exchanges: &VecDeque::new(),
        observation: None,
    };
    // Even syntactically complete arguments are not a terminal event.
    let partial = json!({"choices":[{"delta":{"tool_calls":[{
        "id":"call-1","type":"function","function":{"name":"computer","arguments":"{}"}
    }]}}]});
    for (response, expected) in [
        ("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/other\r\nContent-Length: 0\r\n\r\n".to_string(), "HTTP 307"),
        (format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {partial}\n\n"), "without [DONE]"),
    ] {
        let reply = async {
            let (mut socket, _, _) = receive(&server).await?;
            socket.write_all(response.as_bytes()).await?;
            Ok::<_, anyhow::Error>(())
        };
        let request = async {
            let mut stream = client.stream("task-id", &prompt).await?;
            stream.next().await
        };
        let (result, sent) = tokio::join!(request, reply);
        sent?;
        let error = result.err().expect("an incomplete stream cannot deliver a call");
        assert!(error.to_string().contains(expected), "{error:#}");
    }
    Ok(())
}

#[tokio::test]
async fn send_one_image_then_replay_a_complete_batch_with_one_continuation() -> Result<()> {
    for (api, base) in [
        ("openai-completions", "/v1/"),
        ("openai-responses", "/v1/"),
        ("anthropic-messages", ""),
    ] {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let cfg = config(api, &format!("http://{}{base}", server.local_addr()?))?;
        let (model, effort) = cfg.select(Some("test/flash"), None)?;
        let client = Client::new(model, effort, Some("test-value"))?;
        let tools = [Tool {
            name: "read".into(),
            description: "Read note".into(),
            parameters: json!({"type":"object"}),
        }];
        let mut exchanges = VecDeque::new();
        let mut history = vec![];
        let mut original = None;
        for step in 0..3 {
            let prompt = Prompt {
                instructions: "Test",
                user: "Read",
                history: &history,
                tools: &tools,
                exchanges: &exchanges,
                observation: (step == 0).then_some(Observation::Jpeg(&[1, 2, 3])),
            };
            let (mut stream, request) = tokio::try_join!(
                client.stream("task-id", &prompt),
                peer(&server, model.language_api()?, step != 0)
            )?;
            let Event::Done { batch, usage } = stream.next().await? else {
                panic!("missing tool call")
            };
            assert_eq!(usage.input_tokens, 11);
            assert_eq!(usage.output_tokens, 2);
            assert_eq!(batch.calls.len(), 2);
            assert_eq!(batch.calls[0].name, "read");
            assert_eq!(batch.calls[0].id, "call-1");
            assert_eq!(batch.calls[1].id, "call-2");
            // Move the same batch from the running turn to the next
            // request's history. Compare the full wire representation,
            // including native reasoning and both tool result IDs.
            match step {
                0 => exchanges.push_back(Exchange::new(
                    batch,
                    String::new(),
                    vec!["42".into(), "43".into()],
                )?),
                1 => {
                    history.extend(exchanges.drain(..));
                    original = Some(request);
                }
                _ => assert_eq!(Some(request), original),
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn speech_only_sends_explicit_text_and_preserves_split_samples() -> Result<()> {
    use cyberhand_config::Modality;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cfg = config(
        "openai-completions",
        &format!("http://{}/v1/", server.local_addr()?),
    )?;
    let model = cfg.models.get_mut("test/flash").unwrap();
    assert!(Speech::validate(model, "test-voice").is_err());
    model.kind = "tts".into();
    model.api = cyberhand_config::Api::Tts(cyberhand_config::TtsApi::Openai);
    model.output = vec![Modality::Audio];
    let serve = async {
        for body in ["1\r\na\r\n3\r\nbcd\r\n", "1\r\na\r\n", ""] {
            let (mut socket, headers, req) = receive(&server).await?;
            assert!(headers.starts_with("post /v1/audio/speech "));
            assert!(headers.contains("authorization: bearer local"));
            assert_eq!(
                req,
                json!({"input":"Hello","voice":"test-voice","model":"flash","response_format":"pcm"})
            );
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n{body}0\r\n\r\n").as_bytes()).await?;
        }
        anyhow::Ok(())
    };
    let request = async {
        let mut stream = Speech::start(model, Some("local"), "test-voice", "Hello").await?;
        let mut pcm = vec![];
        while let Some(samples) = stream.next_pcm().await? {
            assert!(samples.len().is_multiple_of(2));
            pcm.extend(samples);
        }
        assert_eq!(pcm, b"abcd");
        for _ in 0..2 {
            let mut stream = Speech::start(model, Some("local"), "test-voice", "Hello").await?;
            assert!(stream.next_pcm().await.is_err());
        }
        anyhow::Ok(())
    };
    tokio::try_join!(serve, request)?;
    Ok(())
}

#[tokio::test]
async fn deepseek_sends_only_utterance_and_voice_and_streams_before_eof() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let home = tempfile::tempdir()?;
    let mut cfg = Config::read(home.path())?;
    let model = cfg.models.get_mut("deepseek/tts").unwrap();
    assert_eq!(model.base_url, "https://api.deepseek.com/v1");
    assert_eq!(model.api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
    assert!(!model.tools);
    assert!(Speech::validate(model, "\n").is_err());
    // An independent deployment of the same protocol owns its voice IDs.
    model.provider = "relay".into();
    model.id = "local-speech".into();
    model.base_url = format!("http://{}/v1/", server.local_addr()?);
    for voice in ["stella", "tide", "local-voice"] {
        let text = "你好，CyberHand。";
        let reply = async {
            let (mut socket, headers, body) = receive(&server).await?;
            assert!(headers.starts_with("post /v1/tools/tts "));
            assert!(headers.contains("authorization: bearer test-value\r\n"));
            assert_eq!(body, json!({"text":text, "voice_id":voice, "format":"pcm"}));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: Audio/PCM; rate=24000\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n").await?;
            anyhow::Ok(socket)
        };
        let (mut stream, mut socket) =
            tokio::try_join!(Speech::start(model, Some("test-value"), voice, text), reply)?;
        // Don't send the final byte until the first sample was delivered.
        assert_eq!(stream.next_pcm().await?.unwrap(), b"ab");
        socket.write_all(b"1\r\nd\r\n0\r\n\r\n").await?;
        assert_eq!(stream.next_pcm().await?.unwrap(), b"cd");
        assert!(stream.next_pcm().await?.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn speech_rejects_redirects_error_bodies_and_wrong_formats() -> Result<()> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let home = tempfile::tempdir()?;
    let mut cfg = Config::read(home.path())?;
    let model = cfg.models.get_mut("deepseek/tts").unwrap();
    model.base_url = format!("http://{}/v1", server.local_addr()?);
    for (response, expected) in [
        (
            "307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/other\r\nContent-Length: 0\r\n\r\n",
            "HTTP 307",
        ),
        (
            "503 Unavailable\r\nContent-Length: 6\r\n\r\nsecret",
            "HTTP 503",
        ),
        (
            "200 OK\r\nContent-Type: audio/wav\r\nContent-Length: 4\r\n\r\nRIFF",
            "expected raw speech PCM",
        ),
        (
            "200 OK\r\nContent-Type: audio/pcm\r\nContent-Length: 99999999\r\n\r\n",
            "speech too long",
        ),
    ] {
        let reply = async {
            let (mut socket, _, _) = receive(&server).await?;
            socket
                .write_all(format!("HTTP/1.1 {response}").as_bytes())
                .await?;
            anyhow::Ok(())
        };
        let request = async {
            let mut stream = Speech::start(model, Some("secret"), "stella", "Private").await?;
            while stream.next_pcm().await?.is_some() {}
            anyhow::Ok(())
        };
        let (sent, result) = tokio::join!(reply, request);
        sent?;
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("secret") && !error.contains("Private"));
    }
    // Even a whole number of samples is incomplete if the server closes
    // before the advertised length. Fail the stream after the first block.
    let reply = async {
        let (mut socket, _, _) = receive(&server).await?;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nContent-Length: 8\r\n\r\nabcd",
            )
            .await?;
        anyhow::Ok(socket)
    };
    let (mut stream, socket) =
        tokio::try_join!(Speech::start(model, None, "tide", "Hello"), reply)?;
    assert_eq!(stream.next_pcm().await?.unwrap(), b"abcd");
    drop(socket);
    assert!(stream.next_pcm().await.is_err());
    Ok(())
}
