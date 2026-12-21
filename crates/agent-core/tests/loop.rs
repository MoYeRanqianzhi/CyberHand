//! A text-only host exercises the same loop without any desktop dependency.
//! The peer checks real provider requests, including retries and checkpoints.
use anyhow::{Result, ensure};
use cyberhand_agent_core::{
    Checkpoint, Compact, Context, History, Record, Runtime, Stats, Step, View, run,
};
use cyberhand_config::Config;
use cyberhand_model_api::{Client, ContextOverflow, Part, Tool, ToolCall, Usage};
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

#[derive(Default)]
struct Host {
    manual: Option<Compact>,
    views: usize,
    calls: usize,
    saved: Vec<(String, Option<u64>)>,
    delays: std::cell::RefCell<Vec<(usize, Duration)>>,
    streamed: bool,
    required_view: u64,
    reserve: u64,
}

impl Runtime for Host {
    type Output = String;

    fn retrying(&self, attempt: usize, delay: Duration) {
        self.delays.borrow_mut().push((attempt, delay));
    }

    fn observation_reserve(&self) -> u64 {
        self.reserve
    }

    async fn observe(&mut self, info: cyberhand_agent_core::TurnInfo) -> Result<View> {
        self.views += 1;
        if info.available < self.required_view {
            return Err(ContextOverflow.into());
        }
        Ok(View::Text(format!("observation {}", self.views)))
    }

    async fn consume_delta(&mut self, _: &str) -> Result<bool> {
        Ok(self.streamed)
    }

    async fn respond(&mut self, text: &str, calls: &[ToolCall], _: Usage) -> Result<Step<String>> {
        if calls.is_empty() {
            return Ok(Step::Finish(text.into()));
        };
        if let Some(request) = self.manual.take() {
            return Ok(Step::Compact(request));
        }
        ensure!(calls.iter().all(|c| c.name == "lookup"));
        self.calls += calls.len();
        Ok(Step::Continue {
            outputs: vec!["private answer".into(); calls.len()],
            record: Record::new(
                self.calls as u64,
                format!("{text} lookup {} verified", self.calls),
            ),
            one_shot: false,
        })
    }

    fn checkpoint(&mut self, point: Checkpoint<'_>) -> Result<()> {
        self.saved.push((point.summary.into(), point.first_kept_id));
        Ok(())
    }
}

async fn setup() -> Result<(TcpListener, Client, Context)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let models = json!({"providers":{"test":{"base_url":format!("http://{}/v1",listener.local_addr()?),
        "models":[{"id":"task","context_window":8192,"max_tokens":8192}]}}});
    fs::write(dir.path().join("models.json"), models.to_string())?;
    let config = Config::read(dir.path())?;
    let client = Client::new(&config.models["test/task"], None, None)?;
    let context = Context {
        instructions: "Test assistant".into(),
        request: Record::new(0, "active request"),
        local_context: "private note index".into(),
        tools: vec![Tool {
            name: "lookup".into(),
            description: "Test".into(),
            parameters: json!({"type":"object"}),
        }],
        history: History::default(),
    };
    Ok((listener, client, context))
}

async fn request(server: &TcpListener) -> Result<(TcpStream, Value)> {
    let (stream, _) = server.accept().await?;
    let mut reader = BufReader::new(stream);
    let mut len = 0;
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line).await? > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(size) = line.to_lowercase().strip_prefix("content-length: ") {
            len = size.trim().parse()?;
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await?;
    let value: Value = serde_json::from_slice(&body)?;
    ensure!(value["max_completion_tokens"].as_u64().unwrap() < 8192);
    Ok((reader.into_inner(), value))
}

async fn reply(mut socket: TcpStream, status: u16, body: Value) -> Result<()> {
    let data = body.to_string();
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                data.len()
            )
            .as_bytes(),
        )
        .await?;
    Ok(())
}

fn tool(id: u32, used: u32) -> Value {
    json!({"choices":[{"finish_reason":"tool_calls","message":{
        "content":format!("fact-{id}"), "reasoning_content":"private thinking",
        "tool_calls":[{"type":"function","id":format!("call-{id}"),"function":{
            "name":"lookup","arguments":"{}"}}]}}],
        "usage":{"prompt_tokens":used,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":2000}}})
}

fn text(content: &str) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"content":content}}],
           "usage":{"prompt_tokens":30,"completion_tokens":5}})
}

#[tokio::test]
async fn manual_checkpoint_below_threshold_skips_inference_for_supplied_text() -> Result<()> {
    for mode in [
        Compact::Default,
        Compact::Focus("retain decisions".into()),
        Compact::Summary("checkpoint".into()),
    ] {
        let (server, client, mut context) = setup().await?;
        context
            .history
            .records
            .push_back(Record::new(1, "old receipt"));
        let supplied = matches!(mode, Compact::Summary(_));
        let focused = matches!(mode, Compact::Focus(_));
        let mut host = Host {
            manual: Some(mode),
            ..Host::default()
        };
        let mut stats = Stats::default();
        let peer = async {
            let (socket, _) = request(&server).await?;
            reply(socket, 200, tool(1, 200)).await?;
            if !supplied {
                let (socket, summary) = request(&server).await?;
                ensure!(summary.get("tools").is_none());
                ensure!(summary.to_string().contains("retain decisions") == focused);
                reply(socket, 200, text("checkpoint")).await?;
            }
            let (socket, body) = request(&server).await?;
            ensure!(body["tools"].is_array() && body.to_string().contains("checkpoint"));
            ensure!(
                !body.to_string().contains("old receipt") && !body.to_string().contains("call-1")
            );
            reply(socket, 200, text("done")).await
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(run(&client, "task", context, &mut host, &mut stats), peer)
        })
        .await??;
        assert_eq!(stats.compactions, 1);
        assert_eq!(host.saved, [("checkpoint".into(), None)]);
    }
    Ok(())
}

#[tokio::test]
async fn threshold_keeps_the_latest_complete_pair_and_refreshes_observation() -> Result<()> {
    let (server, client, context) = setup().await?;
    let mut host = Host::default();
    let mut stats = Stats::default();
    let peer = async {
        for i in 1..=3 {
            let (socket, body) = request(&server).await?;
            ensure!(body["tools"].is_array());
            if i == 3 {
                ensure!(body["messages"][2]["content"] == "fact-1");
            }
            // Adding cumulative billing or cached input twice would fire early.
            reply(socket, 200, tool(i, if i == 3 { 6300 } else { 4000 })).await?;
        }
        let (socket, summary) = request(&server).await?;
        let history = summary["messages"][1]["content"].as_str().unwrap();
        ensure!(summary.get("tools").is_none() && history.contains("fact-1"));
        ensure!(
            !history.contains("private")
                && !history.contains("observation 3")
                && !history.contains("fact-3")
        );
        reply(socket, 200, text("summary one")).await?;
        let (socket, body) = request(&server).await?;
        let m = body["messages"].as_array().unwrap();
        ensure!(m[1]["content"].as_str().unwrap().contains("summary one"));
        ensure!(!body.to_string().contains("fact-1"));
        ensure!(m[m.len() - 3]["tool_calls"][0]["id"] == "call-3");
        ensure!(m[m.len() - 2]["tool_call_id"] == "call-3");
        ensure!(m.last().unwrap()["content"] == "observation 4");
        reply(socket, 200, text("verified")).await
    };
    let (answer, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            run(&client, "session", context, &mut host, &mut stats),
            peer
        )
    })
    .await??;
    assert_eq!(answer, "verified");
    assert_eq!(host.calls, 3);
    assert_eq!(host.saved, [("summary one".into(), Some(2))]);
    assert_eq!(stats.usage.input_tokens, 14360);
    assert_eq!(stats.compactions, 1);
    Ok(())
}

#[tokio::test]
async fn only_explicit_pressure_can_compact_and_never_twice_or_after_streamed_actions() -> Result<()>
{
    for case in ["overflow", "twice", "quota", "streamed", "bad_summary"] {
        let (server, client, context) = setup().await?;
        let mut host = Host {
            streamed: case == "streamed",
            ..Default::default()
        };
        let mut stats = Stats::default();
        let peer = async {
            let (socket, _) = request(&server).await?;
            reply(socket, 200, tool(1, 100)).await?;
            let (mut socket, _) = request(&server).await?;
            let failure =
                json!({"error":{"code":"context_length_exceeded","message":"private details"}});
            if case == "streamed" {
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"action\"}}]}\n\n").await?;
                socket.flush().await?;
                tokio::time::sleep(Duration::from_millis(40)).await;
                socket
                    .write_all(format!("data: {failure}\n\n").as_bytes())
                    .await?;
                return Ok(());
            }
            if case == "quota" {
                return reply(socket, 429, failure).await;
            }
            reply(socket, 400, failure.clone()).await?;
            let (socket, summary) = request(&server).await?;
            ensure!(summary.get("tools").is_none());
            if case == "bad_summary" {
                return reply(socket, 200, tool(2, 10)).await;
            }
            reply(socket, 200, text("lookup already delivered")).await?;
            let (socket, retry) = request(&server).await?;
            ensure!(retry.to_string().contains("lookup already delivered"));
            ensure!(retry.to_string().contains("observation 3"));
            if case == "twice" {
                return reply(socket, 413, failure).await;
            }
            reply(socket, 200, text("verified")).await
        };
        let (result, served) = timeout(Duration::from_secs(5), async {
            tokio::join!(
                run(&client, "session", context, &mut host, &mut stats),
                peer
            )
        })
        .await?;
        served?;
        assert_eq!(host.calls, 1);
        assert_eq!(
            stats.compactions,
            usize::from(matches!(case, "overflow" | "twice"))
        );
        if case == "overflow" {
            assert_eq!(result?, "verified");
        } else {
            let error = result.unwrap_err();
            assert!(!format!("{error:#}").contains("private details"));
            assert_eq!(
                error.is::<ContextOverflow>(),
                matches!(case, "twice" | "streamed")
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn transient_failures_preserve_the_tool_pair_and_refresh_the_observation() -> Result<()> {
    let (server, client, context) = setup().await?;
    let mut host = Host::default();
    let mut stats = Stats::default();
    let peer = async {
        let (socket, _) = request(&server).await?;
        reply(socket, 200, tool(1, 100)).await?;
        let (mut socket, _) = request(&server).await?;
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"discard this\"}}]}\n\n").await?;
        drop(socket);
        let (socket, _) = request(&server).await?;
        reply(socket, 429, json!({"error":{"code":"rate_limit_exceeded"}})).await?;
        let (socket, retry) = request(&server).await?;
        let body = retry.to_string();
        ensure!(body.contains("observation 4") && !body.contains("discard this"));
        ensure!(body.matches("private answer").count() == 1);
        reply(socket, 200, text("recovered")).await
    };
    let (answer, ()) = timeout(Duration::from_secs(8), async {
        tokio::try_join!(run(&client, "task", context, &mut host, &mut stats), peer)
    })
    .await??;
    assert_eq!(answer, "recovered");
    assert_eq!((host.calls, stats.compactions, stats.retries), (1, 0, 2));
    Ok(())
}

#[tokio::test]
async fn partial_action_permanent_error_and_long_server_delay_do_not_retry() -> Result<()> {
    for case in ["action", "quota", "delay", "invalid"] {
        let (server, client, context) = setup().await?;
        let mut host = Host {
            streamed: true,
            ..Host::default()
        };
        let mut stats = Stats::default();
        let peer = async {
            let (mut socket, _) = request(&server).await?;
            match case {
                "quota" => reply(socket, 429, json!({"error":{"code":"insufficient_quota"}})).await?,
                "delay" => socket.write_all(b"HTTP/1.1 503 Test\r\nRetry-After: 3600\r\nContent-Length: 0\r\n\r\n").await?,
                "action" => socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"gesture\"}}]}\n\n").await?,
                _ => reply(socket, 401, json!({"error":{"message":"private"}})).await?,
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, served) = timeout(Duration::from_secs(2), async {
            tokio::join!(run(&client, "task", context, &mut host, &mut stats), peer)
        })
        .await?;
        served?;
        assert!(result.is_err());
        assert_eq!((host.views, stats.retries, stats.compactions), (1, 0, 0));
    }
    Ok(())
}

#[tokio::test]
async fn a_summary_retries_only_the_current_chunk() -> Result<()> {
    let (server, client, mut context) = setup().await?;
    context
        .history
        .records
        .push_back(Record::new(1, "old receipt"));
    let mut host = Host {
        manual: Some(Compact::Default),
        ..Host::default()
    };
    let mut stats = Stats::default();
    let peer = async {
        let (socket, _) = request(&server).await?;
        reply(socket, 200, tool(1, 100)).await?;
        let (socket, before) = request(&server).await?;
        reply(socket, 503, json!({})).await?;
        let (socket, after) = request(&server).await?;
        ensure!(before == after && before.get("tools").is_none());
        reply(socket, 200, text("progress")).await?;
        let (socket, _) = request(&server).await?;
        reply(socket, 200, text("done")).await
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(run(&client, "task", context, &mut host, &mut stats), peer)
    })
    .await??;
    assert_eq!(host.saved, [("progress".into(), None)]);
    assert_eq!(stats.retries, 1);
    Ok(())
}

#[tokio::test]
async fn three_immediate_retries_then_backoff_on_persistent_overload() -> Result<()> {
    let (server, client, context) = setup().await?;
    let mut host = Host::default();
    let mut stats = Stats::default();
    let peer = async {
        for _ in 0..4 {
            let (socket, _) = request(&server).await?;
            reply(socket, 200, json!({"error":{"type":"overloaded_error"}})).await?;
        }
        let (socket, _) = request(&server).await?;
        reply(socket, 200, text("recovered")).await
    };
    let (result, served) = timeout(Duration::from_secs(13), async {
        tokio::join!(run(&client, "task", context, &mut host, &mut stats), peer)
    })
    .await?;
    served?;
    assert_eq!(result?, "recovered");
    assert_eq!(stats.retries, 4);
    for (i, (attempt, delay)) in host.delays.into_inner().into_iter().enumerate() {
        assert_eq!(attempt, i + 1);
        if attempt <= 3 {
            assert!(delay.is_zero());
        } else {
            assert!((900..=1100).contains(&delay.as_millis()));
        }
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_during_retry_after_never_dispatches_a_new_request() -> Result<()> {
    let (server, client, context) = setup().await?;
    let mut host = Host::default();
    let mut stats = Stats::default();
    let peer = async {
        let (mut socket, _) = request(&server).await?;
        socket
            .write_all(b"HTTP/1.1 503 Test\r\nRetry-After: 30\r\nContent-Length: 0\r\n\r\n")
            .await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        result = run(&client, "task", context, &mut host, &mut stats) => panic!("{result:?}"),
        served = peer => served?,
    }
    assert_eq!(host.delays.into_inner(), [(1, Duration::from_secs(30))]);
    assert_eq!(stats.retries, 0);
    assert!(host.saved.is_empty());
    Ok(())
}

#[tokio::test]
async fn cancelling_a_pending_summary_does_not_commit_or_observe() -> Result<()> {
    let (server, client, mut context) = setup().await?;
    context.history.summary = "last valid summary".into();
    for id in 0..20 {
        context
            .history
            .records
            .push_back(Record::new(id, "long event ".repeat(200)));
    }
    let mut host = Host::default();
    let mut stats = Stats::default();
    {
        let mut working = Box::pin(run(&client, "session", context, &mut host, &mut stats));
        tokio::select! {
            result = &mut working => panic!("unexpected completion {result:?}"),
            received = timeout(Duration::from_secs(5), request(&server)) => {
                let (_socket, body) = received??;
                assert!(body.get("tools").is_none());
                assert!(body.to_string().contains("last valid summary"));
            }
        }
    }
    assert_eq!(host.views, 0);
    assert!(host.saved.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_large_group_of_spoken_answers_folds_in_order_at_one_checkpoint() -> Result<()> {
    let (server, _, mut context) = setup().await?;
    let model = serde_json::from_value(json!({
        "id":"voice","type":"chat","base_url":format!("http://{}/v1",server.local_addr()?),
        "input":["text","audio"],"output":["text"],"tools":true,"context_window":8192,"max_tokens":8192
    }))?;
    let client = Client::for_agent(
        &model,
        None,
        None,
        vec![Part::Text {
            text: "active request".into(),
        }],
        false,
    )?;
    // Six individual answers fit the original model but their combined
    // size exceeds the smaller context window selected on resume.
    let mut batch = Record::new(11, "Earlier questions");
    for n in 0..6 {
        batch.input.push(Arc::new(Part::Text {
            text: format!("answer {n}"),
        }));
        batch.input.push(Arc::new(Part::Audio {
            mime: "audio/wav".into(),
            data: vec![0, 0, n],
        }));
    }
    context.history.records.push_back(batch);
    let mut host = Host::default();
    let mut stats = Stats::default();
    let peer = async {
        let mut seen = vec![];
        for round in 0..2 {
            let (socket, body) = request(&server).await?;
            ensure!(body.get("tools").is_none() && !body.to_string().contains("active request"));
            if round == 1 {
                ensure!(body.to_string().contains("first answers"));
            }
            let messages = body["messages"].as_array().unwrap();
            for item in &messages[2..] {
                let parts = item["content"].as_array().unwrap();
                assert_eq!(parts.len(), 2);
                assert_eq!(parts[0]["text"], format!("answer {}", seen.len()));
                seen.push(parts[1]["input_audio"]["data"].as_str().unwrap().to_owned());
            }
            reply(
                socket,
                200,
                text(if round == 0 {
                    "first answers"
                } else {
                    "all six answers"
                }),
            )
            .await?;
        }
        assert_eq!(seen, ["AAAA", "AAAB", "AAAC", "AAAD", "AAAE", "AAAF"]);
        let (socket, main) = request(&server).await?;
        assert!(main["tools"].is_array());
        let wire = main.to_string();
        assert!(wire.contains("all six answers") && wire.contains("active request"));
        assert!(!wire.contains("input_audio"));
        reply(socket, 200, text("ok")).await
    };
    let (answer, ()) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(
            run(&client, "session", context, &mut host, &mut stats),
            peer
        )
    })
    .await??;
    assert_eq!(answer, "ok");
    assert_eq!(host.saved, [("all six answers".into(), None)]);
    assert_eq!(stats.compactions, 1);
    Ok(())
}

#[tokio::test]
async fn make_room_for_observations_and_checkpoints_from_larger_models() -> Result<()> {
    for case in ["reserve", "observe", "narrow"] {
        let (server, client, mut context) = setup().await?;
        if case == "narrow" {
            // The previous checkpoint alone exceeds the new input window.
            // Splitting it mid-character would lose the final correction.
            context.history.summary = format!("{} final correction", "记录".repeat(4600));
        } else {
            context
                .history
                .records
                .push_back(Record::new(71, "x".repeat(21_000)));
        }
        let mut host = Host {
            reserve: if case == "reserve" { 1200 } else { 0 },
            required_view: 1200,
            ..Default::default()
        };
        let mut stats = Stats::default();
        let peer = async {
            let (socket, body) = request(&server).await?;
            ensure!(body.get("tools").is_none());
            reply(socket, 200, text("first part")).await?;
            if case == "narrow" {
                let (socket, body) = request(&server).await?;
                ensure!(body.get("tools").is_none());
                let history = body["messages"][1]["content"].as_str().unwrap();
                ensure!(history.contains("first part") && history.contains("final correction"));
                reply(socket, 200, text("updated checkpoint")).await?;
            }
            let (socket, body) = request(&server).await?;
            ensure!(body["tools"].is_array());
            ensure!(body.to_string().contains(if case == "narrow" {
                "updated checkpoint"
            } else {
                "first part"
            }));
            reply(socket, 200, text("ok")).await
        };
        let (answer, ()) = timeout(Duration::from_secs(5), async {
            tokio::try_join!(
                run(&client, "session", context, &mut host, &mut stats),
                peer
            )
        })
        .await??;
        assert_eq!(answer, "ok");
        assert_eq!(host.views, if case == "observe" { 2 } else { 1 });
        assert_eq!(host.saved.len(), 1);
        assert_eq!(host.saved[0].1, None);
    }
    Ok(())
}
