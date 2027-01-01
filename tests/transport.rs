//! Opt-in desktop integration. The CLI sends a real screen only to a local
//! mock peer. Keyboard integration runs only on a verified, private Xvfb.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::desktop::{self, Display};
use futures_util::{SinkExt, StreamExt};
use openh264::{decoder::Decoder, formats::YUVSource};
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
    rtp::{codecs::h264::H264Packet, packetizer::Depacketizer},
};

const COMPLETIONS: &str = "openai-completions";

async fn launch(home: &Path, model: Value, args: &[&str]) -> Result<Value> {
    let profile = json!({"default":"test","models":{"test":model}});
    fs::write(home.join("config.json"), profile.to_string())?;
    let data = execute(home, args).await?;
    // A user taking over the desktop ends the CLI successfully, possibly
    // before it contacts the loopback peer. Stop waiting for frames then.
    ensure!(data["status"] == "done", "loopback ended early: {data}");
    Ok(data)
}

async fn execute(home: &Path, args: &[&str]) -> Result<Value> {
    execute_task(home, args, "inspect test desktop").await
}

async fn execute_task(home: &Path, args: &[&str], task: &str) -> Result<Value> {
    desktop_cli(home, "exec", args, task).await
}

async fn desktop_cli(home: &Path, command: &str, args: &[&str], input: &str) -> Result<Value> {
    let exe = env::var_os("CYBERHAND_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
    let mut cmd = Command::new(exe);
    cmd.env_remove("CYBERHAND_SESSION")
        .env("PATH", "")
        .env("CYBERHAND_HOME", home)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .args([command, "--no-cursor"])
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.args(args);
    let out = cmd.arg(input).output().await?;
    let data: Value = serde_json::from_slice(&out.stdout).context("expected CLI JSON")?;
    ensure!(
        out.status.success() == (data["status"] != "error"),
        "CLI returned {data}"
    );
    Ok(data)
}

// Accept one loopback HTTP/1 request per connection. Production signaling
// emits a JSON body with a known length. No screen data enters diagnostics.
async fn request(server: &TcpListener) -> Result<(TcpStream, Value)> {
    // A title can race a worker's next observation. Service metadata on
    // its own connection without advancing the desktop action script.
    loop {
        let (mut socket, body) = next_request(server).await?;
        let messages = body.get("input").unwrap_or(&body["messages"]);
        let naming = messages
            .as_array()
            .and_then(|items| items.last())
            .and_then(|m| m["content"].as_str())
            .is_some_and(|s| s.starts_with("Name this conversation for the user's session list."));
        if !naming {
            return Ok((socket, body));
        }
        ensure!(
            !body.to_string().contains("<runtime>"),
            "title included a live observation"
        );
        let reply = if body.get("input").is_some() {
            json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"Inspect desktop"}]}]})
        } else if body.get("system").is_some() {
            json!({"stop_reason":"end_turn","content":[{"type":"text","text":"Inspect desktop"}]})
        } else {
            json!({"choices":[{"finish_reason":"stop","message":{"content":"Inspect desktop"}}]})
        };
        let _ = respond(&mut socket, reply).await;
    }
}

async fn next_request(server: &TcpListener) -> Result<(TcpStream, Value)> {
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

// These tests each launch the real CLI and share the physical input lease.
static DESKTOP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// The newest observation is intentionally outside the replayable prefix.
// Split it off before checking tool pairs so an old clock in history, or
// a missing observation on a turn without pixels, fails on every protocol.
fn worker_turn(body: &Value, turn: usize) -> Result<(&[Value], &str)> {
    let (observation, history) = body
        .get("input")
        .unwrap_or(&body["messages"])
        .as_array()
        .and_then(|items| items.split_last())
        .context("missing worker observation")?;
    let status = observation["content"]
        .as_array()
        .and_then(|parts| parts.last())
        .and_then(|part| part["text"].as_str())
        .context("missing worker status")?;
    ensure!(
        observation["role"] == "user"
            && status.starts_with("<runtime>\n")
            && status.ends_with("</runtime>")
            && status.contains(&format!("\nTurn: {turn}\n"))
            && status.contains("Local time: ")
            && status.contains("Elapsed time: ")
            && status.contains("Context: ")
            && !status.contains("Active task:")
            && body.to_string().matches("<runtime>").count() == 1,
        "incorrect or stale worker status on turn {turn}"
    );
    Ok((history, status))
}

#[test]
fn catalog_ignores_app_preferences_and_private_connection_data() -> Result<()> {
    let home = tempfile::tempdir()?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/paint"}}"#,
    )?;
    fs::write(
        home.path().join("models.jsonc"),
        r#"{"providers":{"lab":{
        "base_url":"https://private.invalid/v1","api_key_env":"PRIVATE_VARIABLE",
        "models":[{"id":"paint","type":"image","output":["image"]},],
    }}}"#,
    )?;
    fs::write(home.path().join("auth.json"), b"malformed credentials")?;
    let app = home.path().join("app.json");
    for contents in [
        None,
        Some("invalid desktop preferences"),
        Some(r#"{"exec":{"model":"other"}}"#),
    ] {
        if let Some(bytes) = contents {
            fs::write(&app, bytes)?;
        }
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_cyberhand"))
            .env("PATH", "")
            .env("CYBERHAND_HOME", home.path())
            .arg("models")
            .output()?;
        let data: Value = serde_json::from_slice(&out.stdout)?;
        assert!(out.status.success(), "{data}");
        assert_eq!(data["default"], "lab/paint");
        assert_eq!(data["models"].as_object().unwrap().len(), 1);
        assert_eq!(data["models"]["lab/paint"]["output"], json!(["image"]));
        assert!(!data.to_string().to_lowercase().contains("private"));
        assert_eq!(fs::read_to_string(&app).ok().as_deref(), contents);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires an idle desktop, sends no images or physical input"]
async fn native_computer_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let profiles = json!({"providers":{"lab":{"base_url":format!("http://{}/v1",server.local_addr()?),
        "models":[{"id":"test","input":["text","image"],"efforts":["low","high"],"default_effort":"low","speeds":["standard","fast"]}]}}});
    fs::write(home.path().join("models.json"), profiles.to_string())?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
    )?;
    fs::write(home.path().join("app.json"), b"ignored by exec")?;
    for scenario in ["complete", "text", "invalid", "chord"] {
        let peer = async {
            for i in 0..=9 {
                let (mut socket, body) = request(&server).await?;
                ensure!(body["reasoning_effort"] == "high", "wrong effort");
                ensure!(body["service_tier"] == "priority", "wrong speed");
                ensure!(
                    body["tools"][0]["function"]["name"] == "computer",
                    "missing computer tool"
                );
                ensure!(
                    !body.to_string().contains("data:image"),
                    "unexpected screenshot"
                );
                let (messages, status) = worker_turn(&body, i + 1)?;
                ensure!(status.contains("tokens (estimated)") && !status.contains("Total cost:"));
                if i > 0 && scenario == "text" {
                    ensure!(
                        messages.last().unwrap()["content"]
                            .as_str()
                            .unwrap()
                            .contains("No function was called")
                    );
                } else if i > 0 {
                    let result: Value = serde_json::from_str(
                        messages.last().unwrap()["content"].as_str().unwrap(),
                    )?;
                    if scenario == "complete" {
                        ensure!(result["executed"] == 2, "incorrect action count");
                    } else {
                        ensure!(
                            result["executed"] == 0 && result["error"].is_string(),
                            "preflight failure must be recoverable"
                        );
                        let error = result["error"].as_str().unwrap();
                        ensure!(error.contains("actions[1]"), "missing action index");
                        ensure!(error.contains(if scenario == "chord" { "key" } else { "image" }));
                    }
                }
                if i == 9 {
                    ensure!(
                        messages.len() == 20,
                        "short history discarded before token pressure"
                    );
                    for (j, pair) in messages[2..].as_chunks::<2>().0.iter().enumerate() {
                        ensure!(pair[0]["content"].as_str().unwrap().contains("wait"));
                        ensure!(
                            pair[0]["tool_calls"][0]["id"] == format!("c{j}")
                                && pair[1]["tool_call_id"] == format!("c{j}")
                        );
                    }
                }
                // A valid JSON action in narration must never count as input.
                let mut message = json!({"content":"{\"type\":\"wait\",\"ms\":1}\n"});
                if scenario != "text" {
                    let (name, args) = if i == 9 || (i > 0 && scenario != "complete") {
                        ("handoff", json!({"completed":true,"text":"verified"}))
                    } else if scenario == "chord" {
                        (
                            "computer",
                            json!({"actions":[{"type":"wait","ms":1},{"type":"press","key":"ctrl+"}]}),
                        )
                    } else if scenario == "invalid" {
                        (
                            "computer",
                            json!({"actions":[{"type":"wait","ms":1},{"type":"move","at":[-1,-1]}]}),
                        )
                    } else {
                        (
                            "computer",
                            json!({"actions":[{"type":"wait","ms":1},{"type":"wait","ms":2}]}),
                        )
                    };
                    message["tool_calls"] = json!([{"id":format!("c{i}"),"type":"function",
                        "function":{"name":name,"arguments":args.to_string()}}]);
                }
                let stop = if scenario == "text" {
                    "stop"
                } else {
                    "tool_calls"
                };
                respond(
                    &mut socket,
                    json!({"service_tier":"default","choices":[{"message":message,"finish_reason":stop}]}),
                )
                .await?;
                if (scenario == "text" && i == 2)
                    || (matches!(scenario, "chord" | "invalid") && i > 0)
                {
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(
                execute(home.path(), &["--effort", "high", "--speed", "fast"]),
                peer
            )
        })
        .await??;
        assert_eq!(result["frames"], 0);
        if scenario == "complete" {
            assert_eq!(result["status"], "done", "{result}");
            assert_eq!(result["actions"], 18);
            assert_eq!(result["speed"], "fast");
            assert_eq!(result["reported_tier"], "default");
        } else if scenario == "text" {
            assert_eq!(result["status"], "error", "{result}");
            assert_eq!(result["actions"], 0);
        } else {
            assert_eq!(result["status"], "done", "{result}");
            assert_eq!(result["actions"], 0, "partial batch delivered");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "runs the CLI without images or physical input on an idle desktop"]
async fn rejected_batches_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let models = json!({"providers":{"lab":{"api":COMPLETIONS,"base_url":format!("http://{}/v1",server.local_addr()?),
        "models":[{"id":"test","input":["text","image"]}]}}});
    fs::write(home.path().join("models.json"), models.to_string())?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
    )?;
    // Two failures, a valid wait and three more failures. The wait resets
    // the streak. No prefix of any rejected batch may reach the desktop.
    let peer = async {
        for i in 0..6 {
            let (mut socket, body) = request(&server).await?;
            if i > 0 {
                let (messages, _) = worker_turn(&body, i + 1)?;
                let output = messages.last().unwrap()["content"].as_str().unwrap();
                let result: Value = serde_json::from_str(output)?;
                if i == 3 {
                    ensure!(result["executed"] == 1);
                } else {
                    ensure!(result["executed"] == 0 && !output.contains("private-value"));
                    ensure!(output.contains("actions[1]"));
                    if i == 1 {
                        ensure!(output.contains("handoff separately"));
                    }
                }
            }
            let mut actions = vec![json!({"type":"wait","ms":1})];
            if i != 2 {
                let kind = if i == 0 { "handoff" } else { "private-value" };
                actions.push(json!({"type":kind,"text":"private-value"}));
            }
            let call = (format!("call-{i}"), json!({"actions":actions}));
            respond(
                &mut socket,
                model_turn(COMPLETIONS, "", Some((&call.0, "computer", call.1)), 10),
            )
            .await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(execute(home.path(), &[]), peer)
    })
    .await??;
    ensure!(
        result["status"] == "handoff" && result["actions"] == 1,
        "{result}"
    );
    ensure!(result["reason"].is_null() && result["usage"]["input_tokens"] == 60);
    let id = result["session"].as_str().unwrap();
    let log = fs::read_to_string(home.path().join(format!("sessions/{id}.jsonl")))?;
    ensure!(!log.contains("private-value") && log.matches("computer rejected").count() == 5);
    let last: Value = serde_json::from_str(log.lines().last().unwrap())?;
    ensure!(last["role"] == "handoff" && last["text"] == result["message"]);
    Ok(())
}

// Send equivalent provider-native results. The checkpoint itself has only
// a text response, even when the preceding turn used a native function.
fn model_turn(api: &str, text: &str, call: Option<(&str, &str, Value)>, input: u64) -> Value {
    model_batch(api, text, call.as_slice(), input)
}

fn model_batch(api: &str, text: &str, calls: &[(&str, &str, Value)], input: u64) -> Value {
    let mut chat = json!({"content":text,"reasoning_content":"private-thinking"});
    let mut output = vec![json!({"type":"message","content":[{"type":"output_text","text":text}]})];
    let mut content = vec![json!({"type":"text","text":text})];
    let tool = !calls.is_empty();
    let mut functions = Vec::new();
    for (id, name, args) in calls {
        functions.push(json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}));
        output.push(
            json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()}),
        );
        content.push(json!({"type":"tool_use","id":id,"name":name,"input":args}));
    }
    if tool {
        chat["tool_calls"] = Value::Array(functions);
    }
    let usage = json!({"input_tokens":input,"output_tokens":10});
    match api {
        "openai-responses" => json!({"status":"completed","output":output,"usage":usage}),
        "anthropic-messages" => json!({"type":"message","content":content,"usage":usage,
            "stop_reason":if tool {"tool_use"} else {"end_turn"}}),
        _ => {
            json!({"choices":[{"message":chat,"finish_reason":if tool {"tool_calls"} else {"stop"}}],
            "usage":{"prompt_tokens":input,"completion_tokens":10}})
        }
    }
}

/// Exercise the script host with a real desktop lease and a loopback
/// worker. A wait confirms delivery without sending pixels or input.
#[tokio::test]
#[ignore = "requires an idle desktop, sends no images or physical input"]
async fn run_delegates_in_the_same_session_and_preserves_delivery() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let models = json!({"providers":{"lab":{"base_url":format!("http://{}/v1",server.local_addr()?),
        "models":[{"id":"worker","input":["text","image"],"efforts":["low","none"],"default_effort":"low","speeds":["ultrafast"]}]}}});
    fs::write(home.path().join("models.json"), models.to_string())?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/worker","effort":"none","speed":"ultrafast","vision":"on-demand"}}"#,
    )?;
    let script = r#"
        const wait = () => tools.computer_use({actions:[{type:"wait",ms:1}]})
        const before = await wait()
        const worker = await tools.computer_exec({task:args.task})
        const after = await wait()
        return {before:before.session, worker, after:after.session}
    "#;
    let mut session = String::new();
    for scenario in ["done", "handoff", "error"] {
        let task = format!("verify {scenario} in the script");
        let args = json!({"task":task}).to_string();
        let mut flags = vec!["--args", &args];
        if !session.is_empty() {
            flags.extend(["--session", &session]);
        }
        let peer = async {
            let (mut socket, first) = request(&server).await?;
            ensure!(first["model"] == "worker" && first["reasoning_effort"] == "none");
            ensure!(first["service_tier"] == "ultrafast");
            ensure!(first["tools"][0]["function"]["name"] == "computer");
            let history = first["messages"].to_string();
            ensure!(history.contains(&task) && !history.contains("data:image"));
            if scenario != "done" {
                ensure!(
                    history.contains("verify done in the script"),
                    "lost worker history"
                );
            }
            let wait = ("w", "computer", json!({"actions":[{"type":"wait","ms":1}]}));
            respond(&mut socket, model_turn(COMPLETIONS, "", Some(wait), 10)).await?;
            let (mut socket, second) = request(&server).await?;
            let (messages, _) = worker_turn(&second, 2)?;
            let receipt: Value =
                serde_json::from_str(messages.last().unwrap()["content"].as_str().unwrap())?;
            ensure!(receipt["executed"] == 1);
            if scenario == "error" {
                socket.write_all(b"HTTP/1.1 403 private-phrase\r\nContent-Length: 13\r\nConnection: close\r\n\r\nprivate-value").await?;
                return Ok(());
            }
            let done = (
                "f",
                "handoff",
                json!({"completed":scenario == "done","text":"verified"}),
            );
            respond(&mut socket, model_turn(COMPLETIONS, "", Some(done), 20)).await
        };
        let (out, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(desktop_cli(home.path(), "run", &flags, script), peer)
        })
        .await??;
        if session.is_empty() {
            session = out["session"]
                .as_str()
                .context("missing session")?
                .to_owned();
        }
        assert_eq!(out["session"], session, "{out}");
        if scenario == "error" {
            assert_eq!(out["status"], "error", "{out}");
            assert_eq!(out["error_code"], "model_request_failed");
            assert_eq!(out["calls"], 2);
            assert_eq!(out["executed"], 2);
            assert_eq!(out["partial"], true);
            assert!(!out.to_string().contains("private-"));
            continue;
        }
        assert_eq!(out["status"], "ok", "{out}");
        assert_eq!(out["calls"], 3);
        assert_eq!(out["executed"], 3);
        assert!(out.get("partial").is_none());
        let result = &out["result"];
        assert_eq!(result["before"], session);
        assert_eq!(result["after"], session);
        let worker = &result["worker"];
        assert_eq!(worker["session"], session);
        assert_eq!(worker["status"], scenario);
        assert_eq!(worker["message"], "verified");
        assert_eq!(worker["input"], "coordinate");
        assert_eq!(worker["transport"], "on-demand");
        assert_eq!(worker["frames"], 0);
        assert_eq!(worker["effort"], "none");
        assert_eq!(worker["speed"], "ultrafast");
        assert_eq!(worker["actions"], 1);
    }
    Ok(())
}

/// A completed text turn may contain plausible JSON, but only the native
/// computer call has an effect. A separate handoff ends the delegation.
#[tokio::test]
#[ignore = "requires an idle desktop, sends no images or physical input"]
async fn execution_narration_after_delivery_is_corrected_without_replay() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    for api in [COMPLETIONS, "openai-responses", "anthropic-messages"] {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let models = json!({"providers":{"lab":{"api":api,"base_url":format!("http://{}/v1",server.local_addr()?),
            "models":[{"id":"test","input":["text","image"],"context_window":65536,
                "cost":{"input":2,"cache_read":1,"cache_write":5,"output":4}}]}}});
        fs::write(home.path().join("models.json"), models.to_string())?;
        fs::write(
            home.path().join("config.json"),
            r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
        )?;
        let peer = async {
            let mut prefix = Vec::new();
            for i in 0..4 {
                let (mut socket, body) = request(&server).await?;
                let data = body.to_string();
                ensure!(!data.contains("data:image"));
                let (history, status) = worker_turn(&body, i + 1)?;
                ensure!(history.starts_with(&prefix), "a previous turn changed");
                prefix = history.to_vec();
                ensure!(status.contains(" / 65536 tokens ("));
                if i == 1 {
                    ensure!(
                        status.contains("Total input: 10 tokens")
                            && status.contains("Cached input: 3 tokens")
                            && status.contains("Total output: 10 tokens")
                    );
                    if api == "anthropic-messages" {
                        ensure!(
                            status.contains("Cache writes: 2 tokens")
                                && status.contains("Total cost: $0.000063 (estimated)")
                        );
                    } else {
                        ensure!(
                            !status.contains("Cache writes:")
                                && status.contains("Total cost: $0.000057 (estimated)")
                        );
                    }
                }
                if i != 0 {
                    ensure!(
                        data.matches("only-delivery").count() == 2,
                        "missing or duplicate receipt"
                    );
                    ensure!(data.matches("No function was called").count() == i - 1);
                }
                let mut answer = match i {
                    0 => model_turn(
                        api,
                        "",
                        Some((
                            "only-delivery",
                            "computer",
                            json!({"actions":[{"type":"wait","ms":1}]}),
                        )),
                        10,
                    ),
                    1 | 2 => model_turn(
                        api,
                        "private-narration\n{\"type\":\"wait\",\"ms\":1}",
                        None,
                        10,
                    ),
                    _ => model_turn(
                        api,
                        "",
                        Some((
                            "final",
                            "handoff",
                            json!({"completed":true,"text":"verified"}),
                        )),
                        10,
                    ),
                };
                if i == 0 {
                    // Messages reports cache reads and writes outside its
                    // input count. Both OpenAI protocols include cache hits.
                    match api {
                        "anthropic-messages" => {
                            answer["usage"] = json!({
                            "input_tokens":5,"cache_read_input_tokens":3,
                            "cache_creation_input_tokens":2,"output_tokens":10})
                        }
                        "openai-responses" => {
                            answer["usage"]["input_tokens_details"] = json!({"cached_tokens":3})
                        }
                        _ => answer["usage"]["prompt_tokens_details"] = json!({"cached_tokens":3}),
                    }
                }
                respond(&mut socket, answer).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, ()) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(execute(home.path(), &[]), peer)
        })
        .await??;
        ensure!(
            result["status"] == "done"
                && result["actions"] == 1
                && result["usage"]["input_tokens"] == 40,
            "{result}"
        );
        let id = result["session"].as_str().unwrap();
        let log = fs::read_to_string(home.path().join(format!("sessions/{id}.jsonl")))?;
        ensure!(
            !log.contains("private-narration")
                && !log.contains("<runtime>")
                && log.matches("No function was called").count() == 2
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "runs the CLI without images or physical input on an idle desktop"]
async fn compact_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    for api in [COMPLETIONS, "openai-responses", "anthropic-messages"] {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let models = json!({"providers":{"lab":{"api":api,"base_url":format!("http://{}/v1",server.local_addr()?),
            "models":[{"id":"test","input":["text","image"],"context_window":8192}]}}});
        fs::write(home.path().join("models.json"), models.to_string())?;
        fs::write(
            home.path().join("config.json"),
            r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
        )?;
        let peer = async {
            for i in 0..6 {
                let (mut socket, body) = request(&server).await?;
                let data = body.to_string();
                ensure!(!data.contains("data:image"));
                let summary = i == 2 || i == 4;
                ensure!(
                    body["tools"].is_array() != summary,
                    "unexpected checkpoint at step {i}"
                );
                if summary {
                    ensure!(!data.contains("<runtime>"), "status leaked to a checkpoint");
                    ensure!(!data.contains("private-"), "unredacted summary input");
                    ensure!(data.contains("目标-1"));
                    ensure!(data.contains("checkpoint-A") == (i == 4));
                    ensure!(data.contains(if i == 2 {
                        "write delivered"
                    } else {
                        "computer delivered"
                    }));
                    let label = if i == 2 {
                        "checkpoint-A"
                    } else {
                        "checkpoint-B"
                    };
                    respond(&mut socket, model_turn(api, label, None, 30)).await?;
                    continue;
                }
                let (number, input, output) = match i {
                    0 => (1, 0, 0),
                    1 => (2, 100, 10),
                    3 => (3, 6430, 30),
                    5 => (4, 12760, 50),
                    _ => unreachable!(),
                };
                let (_, status) = worker_turn(&body, number)?;
                ensure!(
                    status.contains(" / 8192 tokens (")
                        && status.contains("%, estimated)")
                        && status.contains(&format!("Total input: {input} tokens"))
                        && status.contains(&format!("Total output: {output} tokens"))
                );
                if i == 3 || i == 5 {
                    // A checkpoint releases context without rolling back
                    // billing. Neither the old count nor the cumulative
                    // input is the current size of the compacted request.
                    let size: u64 = status
                        .split_once("Context: ")
                        .unwrap()
                        .1
                        .split_once(" / ")
                        .unwrap()
                        .0
                        .parse()?;
                    ensure!(size < 6144);
                    let latest = if i == 3 {
                        "private-call2"
                    } else {
                        "private-call3"
                    };
                    ensure!(
                        data.matches(latest).count() == 2,
                        "lost or duplicated call/result"
                    );
                    ensure!(!data.contains(if i == 3 {
                        "private-call1"
                    } else {
                        "private-call2"
                    }));
                    ensure!(data.contains("checkpoint-A") == (i == 3));
                    ensure!(data.contains("checkpoint-B") == (i == 5));
                    if i == 5 {
                        ensure!(
                            data.matches("private-read").count() == 2
                                && data.contains("private-note")
                        );
                    }
                }
                let call = match i {
                    0 => (
                        "private-call1",
                        "write",
                        json!({"path":"private-path.md","content":"private-note"}),
                    ),
                    1 => (
                        "private-call2",
                        "computer",
                        json!({"actions":[{"type":"wait","ms":7}]}),
                    ),
                    3 => (
                        "private-call3",
                        "computer",
                        json!({"actions":[{"type":"wait","ms":8}]}),
                    ),
                    _ => (
                        "private-call4",
                        "handoff",
                        json!({"completed":true,"text":"verified-1"}),
                    ),
                };
                let tokens = if i == 1 || i == 3 { 6300 } else { 100 };
                respond(
                    &mut socket,
                    if i == 3 {
                        model_batch(
                            api,
                            "private-narration",
                            &[
                                call,
                                ("private-read", "read", json!({"path":"private-path.md"})),
                            ],
                            tokens,
                        )
                    } else {
                        model_turn(api, "private-narration", Some(call), tokens)
                    },
                )
                .await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (receipt, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(execute_task(home.path(), &[], "目标-1"), peer)
        })
        .await
        .context("compaction loop stalled")??;
        ensure!(
            receipt["status"] == "done" && receipt["actions"] == 2 && receipt["compactions"] == 2,
            "{receipt}"
        );
        ensure!(
            receipt["usage"]["input_tokens"] == 12860 && receipt["usage"]["output_tokens"] == 60
        );
        let id = receipt["session"].as_str().unwrap();
        for (args, task) in [
            (vec!["--continue"], "next-2"),
            (vec!["--session", id], "next-3"),
        ] {
            let peer = async {
                let (mut socket, body) = request(&server).await?;
                let (_, status) = worker_turn(&body, 1)?;
                ensure!(
                    status.contains("Total input: 0 tokens")
                        && status.contains("Total output: 0 tokens")
                );
                let data = body.to_string();
                for expected in [
                    "目标-1",
                    "verified-1",
                    "checkpoint-B",
                    "computer delivered",
                    "read delivered",
                    "next-2",
                ] {
                    ensure!(
                        data.matches(expected).count() == 1,
                        "missing or duplicate {expected} after resume"
                    );
                }
                for absent in [
                    "checkpoint-A",
                    "private-note",
                    "private-narration",
                    "write delivered",
                    "Missing tool receipt",
                    "no final receipt",
                ] {
                    ensure!(!data.contains(absent), "stale or private history on resume");
                }
                respond(
                    &mut socket,
                    model_turn(
                        api,
                        "",
                        Some(("finish", "handoff", json!({"completed":true,"text":"ok"}))),
                        100,
                    ),
                )
                .await
            };
            let (receipt, ()) = timeout(Duration::from_secs(10), async {
                tokio::try_join!(execute_task(home.path(), &args, task), peer)
            })
            .await??;
            ensure!(
                receipt["session"] == id && receipt["actions"] == 0 && receipt["status"] == "done",
                "{receipt}"
            );
        }
        let log = fs::read_to_string(home.path().join(format!("sessions/{id}.jsonl")))?;
        ensure!(
            !log.contains("private-")
                && !log.contains("<runtime>")
                && log.contains("checkpoint-A")
                && log.contains("checkpoint-B")
        );
        let mut offset = 0;
        let mut receipts = 0;
        let mut pending = std::collections::HashSet::new();
        for line in log.split_inclusive('\n') {
            let entry: Value = serde_json::from_str(line)?;
            if offset == 0 {
                ensure!(entry["version"] == 2);
            } else {
                ensure!(entry["id"] == offset && entry["timestamp_ms"].is_u64());
                match entry["role"].as_str().unwrap() {
                    "assistant" => {
                        ensure!(entry["details"]["call_id"] == offset && pending.insert(offset));
                    }
                    "tool" => {
                        ensure!(pending.remove(&entry["details"]["call_id"].as_u64().unwrap()));
                    }
                    "action" => receipts += 1,
                    "compaction" => {
                        ensure!(pending.is_empty());
                        let first = entry["details"]["first_kept_id"].as_u64().unwrap() as usize;
                        let retained: Value =
                            serde_json::from_str(log[first..].lines().next().unwrap())?;
                        ensure!(retained["role"] == "assistant" && retained["text"] == "computer");
                    }
                    _ => (),
                }
            }
            offset += line.len() as u64;
        }
        ensure!(
            receipts == 2 && pending.is_empty(),
            "actions replayed or receipts missing"
        );
    }
    Ok(())
}

// A real desktop wait and real SQLite mutations make concurrency visible
// in the journal without relying on a wall-clock speedup threshold.
#[tokio::test]
#[ignore = "runs the CLI without images or physical input on an idle desktop"]
async fn parallel_tools_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let models = json!({"providers":{"lab":{"api":COMPLETIONS,"base_url":format!("http://{}/v1",server.local_addr()?),
        "models":[{"id":"test","input":["text","image"]}]}}});
    fs::write(home.path().join("models.json"), models.to_string())?;
    fs::write(
        home.path().join("config.json"),
        r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
    )?;
    let calls = [
        (
            "slow",
            "computer",
            json!({"actions":[{"type":"wait","ms":400}]}),
        ),
        (
            "insert",
            "write",
            json!({"path":"a/b","content":"private-start"}),
        ),
        (
            "other",
            "write",
            json!({"path":"c","content":"private-other"}),
        ),
        (
            "update",
            "edit",
            json!({"path":"a/b","old_text":"start","new_text":"end"}),
        ),
        ("rename", "move", json!({"from":"a/","to":"saved"})),
        ("verify", "read", json!({"path":"saved/b"})),
        ("find", "grep", json!({"pattern":"private"})),
        (
            "last",
            "computer",
            json!({"actions":[{"type":"wait","ms":3}]}),
        ),
    ];
    let peer = async {
        let (mut socket, body) = request(&server).await?;
        ensure!(!body.to_string().contains("data:image") && body["parallel_tool_calls"] != false);
        respond(
            &mut socket,
            model_batch(COMPLETIONS, "private-text", &calls, 31),
        )
        .await?;
        let (mut socket, body) = request(&server).await?;
        let (messages, _) = worker_turn(&body, 2)?;
        ensure!(messages.len() == calls.len() + 3);
        ensure!(messages[2]["tool_calls"].as_array().unwrap().len() == calls.len());
        let mut outputs = vec![];
        for ((id, _, _), result) in calls.iter().zip(&messages[3..]) {
            ensure!(result["role"] == "tool" && result["tool_call_id"] == *id);
            let data: Value = serde_json::from_str(result["content"].as_str().unwrap())?;
            ensure!(data.get("error").is_none(), "tool rejected: {data}");
            outputs.push(data);
        }
        ensure!(outputs[0]["executed"] == 1 && outputs[7]["executed"] == 1);
        ensure!(outputs[5]["result"]["content"] == "private-end");
        ensure!(outputs[6]["result"]["items"].as_array().unwrap().len() == 2);
        // A bad sibling must block the whole desktop sequence, while
        // independent notes still return results. Handoff must not turn a
        // rejection into success or allow a tail mutation.
        let invalid = [
            ("a", "computer", json!({"actions":[{"type":"wait","ms":1}]})),
            (
                "b",
                "computer",
                json!({"actions":[{"type":"move","at":[-1,-1]}]}),
            ),
            ("c", "read", json!({"path":"c"})),
            ("d", "handoff", json!({"completed":true,"text":"too early"})),
            ("e", "delete", json!({"path":"c"})),
        ];
        respond(&mut socket, model_batch(COMPLETIONS, "", &invalid, 32)).await?;
        let (mut socket, body) = request(&server).await?;
        let (messages, _) = worker_turn(&body, 3)?;
        for ((id, _, _), result) in invalid
            .iter()
            .zip(&messages[messages.len() - invalid.len()..])
        {
            ensure!(result["tool_call_id"] == *id);
            let data: Value = serde_json::from_str(result["content"].as_str().unwrap())?;
            if *id == "c" {
                ensure!(data["result"]["content"] == "private-other");
            } else {
                ensure!(data["error"].is_string() && data["executed"] == 0);
            }
        }
        respond(
            &mut socket,
            model_turn(
                COMPLETIONS,
                "",
                Some(("finish", "handoff", json!({"completed":true,"text":"ok"}))),
                33,
            ),
        )
        .await
    };
    let (receipt, ()) = timeout(Duration::from_secs(12), async {
        tokio::try_join!(execute(home.path(), &[]), peer)
    })
    .await??;
    ensure!(receipt["status"] == "done" && receipt["actions"] == 2 && receipt["frames"] == 0);
    ensure!(receipt["usage"]["input_tokens"] == 96);
    let id = receipt["session"].as_str().unwrap();
    let path = home.path().join(format!("sessions/{id}.jsonl"));
    let log = fs::read_to_string(&path)?;
    ensure!(!log.contains("private-"));
    let events: Vec<Value> = log
        .lines()
        .skip(1)
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let first = events[1]["id"].as_u64().unwrap();
    ensure!(
        events[1..=calls.len()]
            .iter()
            .all(|e| e["details"]["batch_id"] == first)
    );
    ensure!(
        events
            .iter()
            .filter(|e| e["details"]["usage"].is_object())
            .count()
            == 3
    );
    let at = |text| events.iter().position(|e| e["text"] == text).unwrap();
    ensure!(
        at("write delivered") < at("computer delivered"),
        "independent work waited for the desktop"
    );
    let actions: Vec<_> = events.iter().filter(|e| e["role"] == "action").collect();
    ensure!(actions[0]["details"]["call_id"] == first);
    ensure!(actions[1]["details"]["call_id"] == events[calls.len()]["id"]);
    let db = rusqlite::Connection::open(path.with_extension("sqlite"))?;
    let remaining: String = db.query_row("SELECT body FROM notes WHERE path='c'", [], |row| {
        row.get(0)
    })?;
    ensure!(remaining == "private-other");
    Ok(())
}

#[tokio::test]
#[ignore = "captures one local JPEG on an idle desktop"]
async fn mixed_screenshot_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let model = json!({"model":"test","image_url":format!("http://{}/chat",server.local_addr()?)});
    let peer = async {
        for (index, lines) in [
            "{\"type\":\"wait\",\"ms\":7}\n{\"type\":\"screenshot\"}",
            "{\"type\":\"wait\",\"ms\":9}",
            "{\"type\":\"handoff\",\"completed\":true,\"text\":\"ok\"}",
        ]
        .iter()
        .enumerate()
        {
            let (mut socket, body) = request(&server).await?;
            ensure!(body.to_string().contains("data:image") == (index == 1));
            let (messages, _) = worker_turn(&body, index + 1)?;
            if index == 2 {
                ensure!(messages.len() == 4);
                for (message, delay) in messages[2..].iter().zip([7, 9]) {
                    let text = message["content"].as_str().unwrap();
                    let events: Value = serde_json::from_str(text.split_once(": ").unwrap().1)?;
                    let action: Value = serde_json::from_str(events[0]["text"].as_str().unwrap())?;
                    ensure!(
                        action["ms"] == delay,
                        "lost a delivery with an expired screenshot"
                    );
                }
            }
            respond(&mut socket, model_turn(COMPLETIONS, lines, None, 100)).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (result, ()) = timeout(Duration::from_secs(15), async {
        tokio::try_join!(launch(home.path(), model, &["--vision", "on-demand"]), peer)
    })
    .await??;
    ensure!(result["actions"] == 2 && result["frames"] == 1);
    Ok(())
}

#[tokio::test]
#[ignore = "captures one local JPEG on an idle desktop"]
async fn native_observation_barrier_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    // This native endpoint takes the JPEG requested by the screenshot
    // tool. Its HTTP address alone does not advertise image input.
    let model = json!({
        "model":"test", "input":["text","image"],
        "base_url":format!("http://{}/v1",server.local_addr()?)
    });
    let peer = async {
        let (mut socket, _) = request(&server).await?;
        let batch = [
            (
                "before",
                "computer",
                json!({"actions":[{"type":"wait","ms":1}]}),
            ),
            ("shot", "screenshot", json!({})),
            (
                "after",
                "computer",
                json!({"actions":[{"type":"wait","ms":2}]}),
            ),
            ("note", "write", json!({"path":"test","content":"value"})),
        ];
        respond(&mut socket, model_batch(COMPLETIONS, "", &batch, 100)).await?;
        let (mut socket, body) = request(&server).await?;
        let (_, status) = worker_turn(&body, 2)?;
        ensure!(status.contains("Total input: 100 tokens"));
        let m = &body["messages"];
        ensure!(m[7]["content"][0]["type"] == "image_url");
        ensure!(m[4]["tool_call_id"] == "shot" && m[5]["tool_call_id"] == "after");
        ensure!(
            m[5]["content"]
                .as_str()
                .unwrap()
                .contains("Wait for the requested observation")
        );
        respond(
            &mut socket,
            model_turn(
                COMPLETIONS,
                "",
                Some(("read", "read", json!({"path":"test"}))),
                6000,
            ),
        )
        .await?;
        let (mut socket, body) = request(&server).await?;
        ensure!(!body.to_string().contains("data:image"));
        let (_, status) = worker_turn(&body, 3)?;
        // The previous 6,000-token request included a 1,200-token
        // screenshot. It expired but still belongs to lifetime usage.
        let estimate: u64 = status
            .split_once("Context: ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse()?;
        ensure!((4600..5000).contains(&estimate) && status.contains("Total input: 6100 tokens"));
        let m = &body["messages"];
        ensure!(
            m[2]["tool_calls"].as_array().unwrap().len() == 4 && m[6]["tool_call_id"] == "note"
        );
        ensure!(m[8]["content"].as_str().unwrap().contains("value"));
        respond(
            &mut socket,
            model_turn(
                COMPLETIONS,
                "",
                Some(("end", "handoff", json!({"completed":true,"text":"ok"}))),
                100,
            ),
        )
        .await
    };
    let (result, ()) = timeout(Duration::from_secs(15), async {
        tokio::try_join!(launch(home.path(), model, &["--vision", "on-demand"]), peer)
    })
    .await??;
    ensure!(result["actions"] == 1 && result["frames"] == 1);
    Ok(())
}

async fn memory_peer(server: &TcpListener, resume: bool) -> Result<()> {
    let mut steps = if resume {
        vec![
            ("glob", json!({"pattern":"archive/**/*.md"})),
            ("grep", json!({"pattern":"发票","glob":"archive/*.md"})),
            ("read", json!({"path":"archive/a.md"})),
            ("delete", json!({"path":"archive/a.md"})),
        ]
    } else {
        vec![
            (
                "write",
                json!({"path":"草稿/a.md","content":"header\n发票 memory-canary"}),
            ),
            (
                "edit",
                json!({"path":"草稿/a.md","old_text":"header","new_text":"summary"}),
            ),
            // A malformed function must return a recoverable memory error.
            // These coordinates are outside every desktop, even on failure.
            ("move", json!({"at":[-1,-1]})),
            ("move", json!({"from":"草稿","to":"archive"})),
            ("grep", json!({"pattern":"["})),
            ("screenshot", json!({"path":"private-value"})),
            ("handoff", json!({"completed":true,"text":" "})),
        ]
    };
    steps.push(("handoff", json!({"completed":true,"text":"verified"})));
    for (i, (name, args)) in steps.iter().enumerate() {
        let (mut socket, body) = request(server).await?;
        let tools = body["tools"].as_array().context("missing tools")?;
        let available = |name: &str| tools.iter().any(|t| t["function"]["name"] == name);
        ensure!(
            available(name)
                && !available("search")
                && available("screenshot")
                && body["parallel_tool_calls"] != false,
            "wrong tool set"
        );
        ensure!(
            !body.to_string().contains("data:image"),
            "unexpected screen upload"
        );
        let (messages, _) = worker_turn(&body, i + 1)?;
        if i == 0 {
            let prompt = messages[1]["content"].as_str().context("missing task")?;
            ensure!(
                prompt.contains("archive/") == resume && !prompt.contains("memory-canary"),
                "unexpected initial memory context"
            );
        } else {
            let prev = steps[i - 1].0;
            let assistant = &messages[messages.len() - 2]["tool_calls"][0];
            let result = messages.last().unwrap();
            ensure!(
                assistant["function"]["name"] == prev
                    && result["role"] == "tool"
                    && result["tool_call_id"] == assistant["id"],
                "unpaired result"
            );
            let data: Value =
                serde_json::from_str(result["content"].as_str().context("missing result")?)?;
            if !matches!(prev, "screenshot" | "handoff") {
                ensure!(data["tool"] == prev, "wrong response");
            }
            let hint = |expected: &str| {
                data["error"].as_str().is_some_and(|message| {
                    message.contains(expected)
                        && message.len() <= 240
                        && !message.contains("private-value")
                })
            };
            let value = &data["result"];
            let valid = match prev {
                "write" => value["written"] == true,
                "edit" => value["edited"] == true,
                "move" if steps[i - 1].1.get("at").is_some() => hint("from and to"),
                "move" => value["moved"] == 1,
                "glob" => value["items"] == json!(["archive/a.md"]),
                "grep" if !resume => hint("regular expression"),
                "screenshot" => hint("no arguments"),
                "handoff" => hint("nonempty text"),
                "grep" => {
                    value["items"][0]["line"] == 2
                        && value["items"][0]["text"] == "发票 memory-canary"
                }
                "read" => value["content"] == "summary\n发票 memory-canary",
                "delete" => value["deleted"] == 1,
                _ => false,
            };
            ensure!(valid, "unexpected result for {prev}");
        }
        let id = format!("call_{i}");
        if *name == "write" {
            // Only the completed function call can reach SQLite. The two
            // argument fragments separately are not valid JSON.
            let mut text = String::new();
            for delta in [
                json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":"wr","arguments":"{"}}]}),
                json!({"tool_calls":[{"index":0,"function":{"name":"ite","arguments":&args.to_string()[1..]}}]}),
            ] {
                let item = json!({"choices":[{"delta":delta}]});
                text.push_str(&format!("data: {item}\r\n\r\n"));
            }
            text.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\r\n\r\ndata: [DONE]\r\n\r\n");
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",text.len()).as_bytes()).await?;
        } else {
            respond(&mut socket,json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[
                {"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}
            ]}}]})).await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "uses desktop geometry only, never captures or sends physical input"]
async fn an_interrupted_line_retries_only_before_a_memory_or_desktop_effect() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    for committed in [false, true] {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let model =
            json!({"model":"test","image_url":format!("http://{}/chat",server.local_addr()?)});
        fs::write(
            home.path().join("config.json"),
            json!({"default":"test","models":{"test":model}}).to_string(),
        )?;
        let peer = async {
            let (mut socket, _) = request(&server).await?;
            let fragment = if committed {
                // This SQLite write is an effect. No repeated call may
                // race a new update, even if its value was identical.
                "{\"type\":\"write\",\"path\":\"n.md\",\"content\":\"written\"}\n"
            } else {
                "{\"type\":\"wri"
            };
            let chunk = json!({"choices":[{"delta":{"content":fragment}}]});
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\n").as_bytes()).await?;
            drop(socket);
            if !committed {
                let (mut socket, body) = request(&server).await?;
                ensure!(!body.to_string().contains("written"));
                let end = json!({"type":"handoff","text":"recovered","completed":true});
                respond(&mut socket, json!({"choices":[{"message":{"content":end.to_string()},"finish_reason":"stop"}]})).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let result = timeout(Duration::from_secs(15), async {
            // A missing desktop must fail with the CLI diagnosis instead of
            // waiting on accept. Keep servicing separate title requests
            // until process exit, rejecting any extra worker inference.
            let cli = execute(home.path(), &["--vision", "on-demand"]);
            tokio::pin!(cli);
            tokio::select! {
                early = &mut cli => anyhow::bail!("CLI exited before the scripted disconnect: {}",early?),
                sent = peer => sent?,
            }
            tokio::select! {
                result = cli => result,
                extra = request(&server) => {
                    extra?;
                    anyhow::bail!("replayed a delivered action")
                }
            }
        })
        .await??;
        if committed {
            let store = home.path().join("sessions");
            let db = fs::read_dir(store)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|ext| ext == "sqlite"))
                .context("missing task memory")?;
            let note: String = rusqlite::Connection::open(db)?.query_row(
                "SELECT body FROM notes WHERE path='n.md'",
                [],
                |row| row.get(0),
            )?;
            ensure!(note == "written", "the original memory operation was lost");
            ensure!(
                result["status"] == "error",
                "failed line was silently accepted: {result}"
            );
        } else {
            ensure!(
                result["message"] == "recovered" && result["actions"] == 0,
                "bad retry: {result}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires an idle desktop, does not capture images or send input"]
async fn memory_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let model = json!({"model":"test","image_url":format!("http://{}/chat",server.local_addr()?)});
    let mut id = String::new();
    for resume in [false, true] {
        let mut args = vec!["--vision", "on-demand"];
        if resume {
            args.extend(["--session", &id]);
        }
        let (result, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(
                launch(home.path(), model.clone(), &args),
                memory_peer(&server, resume)
            )
        })
        .await
        .context("memory loop timed out")??;
        ensure!(
            result["frames"] == 0 && result["actions"] == 0 && result["message"] == "verified",
            "memory incorrectly counted as physical input"
        );
        if !resume {
            id = result["session"].as_str().unwrap().to_owned();
        }
        ensure!(result["session"] == id, "wrong resumed task");
        let store = home.path().join("sessions");
        let log = fs::read_to_string(store.join(format!("{id}.jsonl")))?;
        ensure!(
            store.join(format!("{id}.sqlite")).is_file()
                && !log.contains("memory-canary")
                && !log.contains("archive/")
                && !log.contains("草稿"),
            "unexpected note storage"
        );
    }
    Ok(())
}

async fn rtc(
    server: &TcpListener,
    display: &Display,
    stop: Option<fn() -> Result<()>>,
    marked: bool,
) -> Result<()> {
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
            // Decode the first complete picture at the peer. A marker bit
            // alone cannot detect a stream bound to a different monitor.
            let mut first = Some((H264Packet::default(), Vec::new()));
            let mut expected = None;
            let mut gaps = 0;
            while let Ok((packet, _)) = track.read_rtp().await {
                if let Some((parser, bytes)) = &mut first {
                    // A dropped fragment can look like an encoder failure
                    // to OpenH264. Track continuity without logging pixels.
                    let header = &packet.header;
                    if expected
                        .is_some_and(|next| next != (header.timestamp, header.sequence_number))
                    {
                        gaps += 1;
                    }
                    expected = Some((header.timestamp, header.sequence_number.wrapping_add(1)));
                    bytes.extend_from_slice(&parser.depacketize(&packet.payload).unwrap());
                }
                if packet.header.marker && !packet.payload.is_empty() {
                    let frame = first.take().map(|(_, bytes)| (bytes, gaps));
                    let _ = frames.try_send((codec.clone(), packet.header.timestamp, frame));
                }
            }
        })
    }));
    let (mut socket, offer) = request(server).await?;
    ensure!(
        offer["session"]["type"] == "skydive"
            && offer["session"]["model"] == "gpt-6.1-terra"
            && offer["session"]["context"]
                .as_str()
                .is_some_and(|s| s.contains("@memory") && !s.contains("<runtime>"))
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
    let (codec, t1, picture) = video.recv().await.context("no first frame")?;
    let (_, t2, _) = video.recv().await.context("no second frame")?;
    ensure!(
        codec.eq_ignore_ascii_case("video/H264") && t1 != t2,
        "invalid video timestamps or codec"
    );
    let [width, height] = display.size().map(|n| (n as usize).next_multiple_of(2));
    let (picture, gaps) = picture.context("no keyframe bytes")?;
    ensure!(
        gaps == 0,
        "first H.264 picture has {gaps} RTP discontinuities"
    );
    let mut decoder = Decoder::new()?;
    let decoded = decoder
        .decode(&picture)
        .with_context(|| {
            format!(
                "decoding first {width}×{height} picture ({} bytes)",
                picture.len()
            )
        })?
        .context("invalid first H.264 picture")?;
    let size = decoded.dimensions();
    ensure!(size == (width, height), "wrong video size: {size:?}");
    if marked {
        // Sample well inside both annotation boxes. Limited-range YUV
        // keeps white near 235 and black near 16, even after compression.
        let row = 64 * decoded.strides().0;
        ensure!(
            decoded.y()[row + 64] > 215 && decoded.y()[row + 128] < 35,
            "H.264 peer missed the annotation swatches"
        );
    }
    println!("Decoded {} at {width}x{height}", display.id);
    if let Some(stop) = stop {
        let (closed, mut done) = mpsc::channel(1);
        dc.on_close(Box::new(move || {
            let _ = closed.try_send(());
            Box::pin(async {})
        }));
        stop()?;
        let notice = rx.recv().await.context("no stop notice")?;
        let id = notice["submission_id"].as_str().context("no report ID")?;
        ensure!(
            notice["type"] == "input.text.append"
                && notice["text"].as_str().unwrap().contains("user stopped"),
            "missing RTC stop"
        );
        // The model may still deliver an old finish and extra commands.
        // Only the text bound to this exact stop request can survive.
        dc.send_text(json!({"type":"computer.commands","updates":[
            {"id":"old","op":"ready","command":{"type":"computer.hangup","text":"done"}},
            {"id":"late","op":"ready","command":{"type":"computer.sleep","ms":5000}},
            {"id":"report","op":"ready","command":{"type":"computer.hangup","text":format!("[{id}] Stopped.")}}
        ]}).to_string()).await?;
        // Leave the transport open until the client consumes the message.
        tokio::select! {
            result = timeout(Duration::from_secs(3), done.recv()) => { result?.context("missing RTC close")?; }
            _ = rx.recv() => anyhow::bail!("RTC executed a command after stop"),
        }
        pc.close().await?;
        return Ok(());
    }
    // The private label never touches the keyboard. Retrying the same
    // command ID after an edit must return the original receipt without
    // replacing the edited note. inspect presents the latest actual result.
    let write = json!({"type":"write","path":"plan.md","content":"alpha"});
    let edit = json!({"type":"edit","path":"plan.md","old_text":"alpha","new_text":"beta"});
    let read = json!({"type":"read","path":"plan.md"});
    let mut first_write = None;
    for (id, call, key) in [
        ("write", &write, "written"),
        ("edit", &edit, "edited"),
        ("write", &write, "written"),
        ("read", &read, "content"),
    ] {
        let label = json!({"type":"computer.label","at":[1,1],"text":format!("@memory {call}")});
        dc.send_text(
            json!({"type":"computer.commands","updates":[
                {"id":id,"op":"ready","command":label}
            ]})
            .to_string(),
        )
        .await?;
        let reply = rx.recv().await.context("missing memory receipt")?;
        let item = &reply["results"][0];
        let status = item["output"]["runtime"]
            .as_str()
            .context("missing RTC status")?;
        ensure!(
            status.contains("Local time: ")
                && status.contains("Elapsed time: ")
                && status.contains("Context: managed by the server")
                && !status.contains("Turn:")
                && !status.contains("Total input:")
        );
        if id == "write" {
            if let Some(saved) = &first_write {
                ensure!(saved == item, "retry changed a saved result");
            } else {
                first_write = Some(item.clone());
                dc.send_text(
                    json!({"type":"telemetry.frame","frame_token_totals":{
                    "input_tokens":70,"output_tokens":null}})
                    .to_string(),
                )
                .await?;
            }
        } else {
            ensure!(
                status.contains("Latest frame input: 70 tokens")
                    && !status.contains("Latest frame output:")
            );
        }
        let result = &reply["results"][0]["output"]["result"][key];
        ensure!(
            if key == "content" {
                result == "beta"
            } else {
                result == true
            },
            "wrong memory receipt for {id}"
        );
    }
    dc.send_text(
        json!({"type":"telemetry.frame","frame_token_totals":{
        "input_tokens":null,"output_tokens":5}})
        .to_string(),
    )
    .await?;
    dc.send_text(
        json!({"type":"computer.commands","updates":[
            {"id":"inspect","op":"ready","command":{"type":"computer.inspect"}}
        ]})
        .to_string(),
    )
    .await?;
    let inspected = rx.recv().await.context("missing inspection")?;
    let output = &inspected["results"][0]["output"];
    let status = output["runtime"]
        .as_str()
        .context("missing inspection status")?;
    ensure!(
        status.contains("Latest frame output: 5 tokens")
            && !status.contains("Latest frame input:")
            && output["memory"].get("runtime").is_none()
    );
    ensure!(
        output["width"] == display.width && output["height"] == display.height,
        "inspect must preserve the unpadded input bounds"
    );
    ensure!(
        inspected["results"][0]["output"]["memory"]["result"]["content"] == "beta",
        "missing memory inspection"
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
                && result["results"][0]["output"]["runtime"].is_string()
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

// Refuse to generate test keystrokes on a normal interactive display even
// when the ignored integration tests were explicitly selected.
#[cfg(target_os = "linux")]
fn require_xvfb() -> Result<()> {
    let name = env::var("DISPLAY")?;
    let display: u32 = name
        .strip_prefix(':')
        .context("need local Xvfb")?
        .split('.')
        .next()
        .unwrap()
        .parse()?;
    let pid: u32 = fs::read_to_string(format!("/tmp/.X{display}-lock"))?
        .trim()
        .parse()?;
    ensure!(
        fs::read_link(format!("/proc/{pid}/exe"))?.ends_with("Xvfb"),
        "requires isolated Xvfb"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn xvfb_stop() -> Result<()> {
    xvfb_escape(2)
}

fn desktop_agent(home: &Path, server: &TcpListener, cursor: bool) -> Result<Command> {
    // The Windows known-folder API only resolves an existing profile cache.
    // The isolated profile keeps real personal instructions out of the peer.
    #[cfg(windows)]
    fs::create_dir_all(home.join("AppData/Local"))?;
    fs::write(
        home.join("config.json"),
        json!({"agent":{"model":"lab/lead","shell":false},
        "cursor":{"enabled":cursor,"detail":"pointer"},"exec":{"model":"lab/fast","vision":"on-demand"}}).to_string(),
    )?;
    fs::write(
        home.join("models.json"),
        json!({"providers":{"lab":{
        "base_url":format!("http://{}/v1",server.local_addr()?),
        "models":[{"id":"lead","web_search":true},{"id":"fast","input":["text","image"]}]}}})
        .to_string(),
    )?;
    let exe = env::var_os("CYBERHAND_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
    let mut cmd = Command::new(exe);
    cmd.env_remove("CYBERHAND_SESSION")
        .env("CYBERHAND_HOME", home)
        .env("USERPROFILE", home)
        .env("HOME", home)
        .env("PATH", "")
        .current_dir(home)
        .args(["agent", "desktop test"])
        .kill_on_drop(true);
    Ok(cmd)
}

// A new observation can follow the receipts. Match the call ID rather
// than reading the last message, which could contain a private image.
fn desktop_receipt(body: &Value, id: &str) -> Result<Value> {
    let receipt = body["messages"]
        .as_array()
        .context("missing messages")?
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
        .context("missing desktop receipt")?;
    Ok(serde_json::from_str(
        receipt["content"].as_str().context("missing tool output")?,
    )?)
}

#[tokio::test]
#[ignore = "uses desktop geometry only, sends no images or physical input"]
async fn desktop_preflight_distinguishes_rejection_from_partial_delivery() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, false)?;
    let peer = async {
        let (mut parent, _) = request(&server).await?;
        let calls = [
            (
                "bad",
                "computer_use",
                json!({"actions":[{"type":"wait","ms":1},
                {"type":"click","at":[0,0],"button":"private-value"}]}),
            ),
            (
                "query",
                "computer_use",
                json!({"actions":[{"type":"wait","ms":1}],"observe":"pointer"}),
            ),
            (
                "bounds",
                "computer_use",
                json!({"actions":[{"type":"wait","ms":1},
                {"type":"move","at":[-1,-1]}]}),
            ),
        ];
        respond(&mut parent, model_batch(COMPLETIONS, "", &calls, 10)).await?;
        let (mut parent, next) = request(&server).await?;
        let bad = desktop_receipt(&next, "bad")?;
        ensure!(bad["status"] == "rejected" && bad["failed_index"] == 1 && bad["executed"] == 0);
        ensure!(!bad.to_string().contains("private-value"));
        let query = desktop_receipt(&next, "query")?;
        ensure!(query["error_code"] == "desktop_request_rejected" && query["executed"] == 0);
        let bounds = desktop_receipt(&next, "bounds")?;
        ensure!(
            bounds["error_code"] == "invalid_action"
                && bounds["executed"] == 0
                && bounds["failed_index"] == 1
                && bounds["display_size"].is_array(),
            "{bounds}"
        );
        let finish = (
            "finish",
            "handoff",
            json!({"completed":false,"text":"Invalid batch."}),
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(finish), 10)).await
    };
    let (out, ()) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
    })
    .await??;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(out.status.success() && result["status"] == "handoff");
    let id = result["session"].as_str().unwrap();
    let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
    ensure!(!log.contains("private-value") && log.matches("invalid_action").count() == 2);
    let desktop = result["desktop_session"]
        .as_str()
        .context("missing journal")?;
    let log = fs::read_to_string(home.path().join(format!("sessions/{desktop}.jsonl")))?;
    ensure!(!log.contains("direct"), "preflight delivered a prefix");
    Ok(())
}

/// Lose the next worker reply after a real batch was delivered. Recovery
/// may repeat that inference with its receipt, never the preceding actions.
/// A terminal response still has to report the delivered count to the lead.
#[tokio::test]
#[ignore = "runs the CLI without images or physical input on an idle desktop"]
async fn delegated_delivery_survives_disconnect_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, false)?;
    let peer = async {
        let (mut parent, lead) = request(&server).await?;
        ensure!(lead["model"] == "lead");
        let delegate = ("d", "computer_exec", json!({"task":"wait twice"}));
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(delegate), 10)).await?;
        let (mut worker, task) = request(&server).await?;
        ensure!(task["model"] == "fast");
        let (prefix, status) = worker_turn(&task, 1)?;
        ensure!(status.contains("Total input: 0 tokens"));
        let batch = json!({"actions":[{"type":"wait","ms":1},{"type":"wait","ms":1}]});
        let call = ("w", "computer", batch);
        respond(&mut worker, model_turn(COMPLETIONS, "", Some(call), 10)).await?;
        let (pending, confirmation) = request(&server).await?;
        ensure!(confirmation["model"] == "fast");
        drop(pending);
        let (mut retry, retried) = request(&server).await?;
        ensure!(retried["model"] == "fast", "lost inference was not retried");
        let (history, status) = worker_turn(&confirmation, 2)?;
        let (retry_history, retry_status) = worker_turn(&retried, 2)?;
        ensure!(history.starts_with(prefix) && retry_history == history);
        ensure!(
            status.contains("Total input: 10 tokens")
                && retry_status.contains("Total input: 10 tokens")
        );
        let receipts = |body: &Value| {
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "tool" && m["tool_call_id"] == "w")
                .cloned()
                .collect::<Vec<_>>()
        };
        let delivered = receipts(&confirmation);
        ensure!(delivered.len() == 1 && receipts(&retried) == delivered);
        // Neither the provider's reason phrase nor its body belongs in
        // a model prompt or journal. The numeric HTTP status is enough.
        retry.write_all(b"HTTP/1.1 503 private-phrase\r\nx-should-retry: false\r\nContent-Length: 13\r\nConnection: close\r\n\r\nprivate-value").await?;
        let (mut parent, next) = request(&server).await?;
        ensure!(next["model"] == "lead", "retried a terminal failure");
        let last = next["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|m| m["role"] == "tool")
            .context("missing desktop receipt")?;
        let receipt: Value = serde_json::from_str(last["content"].as_str().unwrap())?;
        ensure!(
            receipt["status"] == "error"
                && receipt["executed"] == 2
                && receipt["error_code"] == "model_request_failed"
                && receipt["error"]
                    .as_str()
                    .is_some_and(|s| s.contains("HTTP 503"))
                && !next.to_string().contains("private-phrase")
                && !next.to_string().contains("private-value"),
            "missing delivery information: {receipt}"
        );
        let finish = (
            "f",
            "handoff",
            json!({"completed":false,"text":"Verify before retrying."}),
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(finish), 10)).await
    };
    let (out, ()) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
    })
    .await??;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(out.status.success() && result["status"] == "handoff");
    let id = result["session"].as_str().unwrap();
    let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
    let receipt = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["role"] == "tools")
        .context("missing tool receipt")?;
    let saved: Value = serde_json::from_str(receipt["text"].as_str().unwrap())?;
    ensure!(
        saved[0]["executed"] == 2
            && saved[0]["ok"] == false
            && saved[0]["error_code"] == "model_request_failed"
            && !log.contains("private-")
    );
    let desktop = result["desktop_session"]
        .as_str()
        .context("missing worker journal")?;
    let actions = fs::read_to_string(home.path().join(format!("sessions/{desktop}.jsonl")))?;
    let entries = actions
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(entries.iter().filter(|e| e["role"] == "action").count() == 2);
    let last = entries.last().unwrap();
    ensure!(
        last["role"] == "failed"
            && last["details"]["error_code"] == "model_request_failed"
            && last["details"]["executed"] == 2
            && last["text"]
                .as_str()
                .is_some_and(|s| s.contains("HTTP 503"))
            && !actions.contains("private-")
    );
    Ok(())
}

/// A targeted cancellation must release the physical lease, leave unrelated
/// work running, and never turn into the global keyboard stop notification.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn background_desktop_ids_release_the_same_timeline_after_stop() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, true)?;
    let receipt = |reply: &Value| -> Result<Value> {
        let last = reply["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|m| m["role"] == "tool")
            .context("missing task receipt")?;
        Ok(serde_json::from_str(last["content"].as_str().unwrap())?)
    };
    let peer = async {
        let (mut parent, _) = request(&server).await?;
        let direct = (
            "direct",
            "computer_use",
            json!({"background":true,
            "actions":[{"type":"move","at":[93,142]},{"type":"wait","ms":20000}]}),
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(direct), 10)).await?;
        let (mut parent, started) = request(&server).await?;
        let task = receipt(&started)?;
        ensure!(task["status"] == "running", "{task}");
        let id = task["id"].as_str().context("missing direct ID")?;
        // Check actual delivery before cancelling. A test that cancelled an
        // unscheduled future would never exercise a native operator's Drop.
        while cyberhand_computer_use::desktop::pointer()?.0 != [93, 142] {
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        respond(
            &mut parent,
            model_turn(
                COMPLETIONS,
                "",
                Some(("cancel", "stop", json!({"id":id}))),
                10,
            ),
        )
        .await?;
        let (mut parent, reply) = request(&server).await?;
        let first = receipt(&reply)?;
        ensure!(
            first["id"] == id && first["status"] == "cancelled",
            "{first}"
        );
        let delegate = (
            "delegate",
            "computer_exec",
            json!({"background":true,"task":"inspect"}),
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(delegate), 10)).await?;
        let mut a = request(&server).await?;
        let mut b = request(&server).await?;
        if a.1["model"] == "fast" {
            std::mem::swap(&mut a, &mut b);
        }
        ensure!(a.1["model"] == "lead" && b.1["model"] == "fast");
        let other = receipt(&a.1)?;
        ensure!(other["status"] == "running" && other["id"] != id, "{other}");
        respond(
            &mut a.0,
            model_turn(
                COMPLETIONS,
                "",
                Some(("late", "stop", json!({"id":id}))),
                10,
            ),
        )
        .await?;
        let (mut parent, reply) = request(&server).await?;
        ensure!(receipt(&reply)?["error"].is_string());
        respond(
            &mut parent,
            model_turn(
                COMPLETIONS,
                "",
                Some(("target", "stop", json!({"id":other["id"]}))),
                10,
            ),
        )
        .await?;
        let (mut parent, reply) = request(&server).await?;
        let second = receipt(&reply)?;
        ensure!(
            second["id"] == other["id"] && second["status"] == "cancelled",
            "{second}"
        );
        // Use the physical device again before letting the execution model
        // answer. Closing that connection must not end the main run.
        let follow = (
            "resume",
            "computer_use",
            json!({"actions":[{"type":"wait","ms":1}]}),
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(follow), 10)).await?;
        let (mut parent, reply) = request(&server).await?;
        let done = receipt(&reply)?;
        ensure!(
            done["executed"] == 1 && done["id"] != id && done["id"] != other["id"],
            "{done}"
        );
        let finish = ("finish", "handoff", json!({"completed":true,"text":"done"}));
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(finish), 10)).await?;
        drop(b);
        Ok::<_, anyhow::Error>(())
    };
    let (out, ()) = timeout(Duration::from_secs(12), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
    })
    .await??;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        out.status.success() && result["status"] == "done",
        "{result}"
    );
    let history = fs::read_to_string(
        home.path()
            .join("agent/sessions")
            .join(format!("{}.jsonl", result["session"].as_str().unwrap())),
    )?;
    ensure!(history.matches("\"role\":\"desktop\"").count() == 1);
    ensure!(history.matches("\"role\":\"task_result\"").count() == 2);
    Ok(())
}

/// An unanswered inference must be cancelled even while a completed desktop
/// tool is retaining the pointer. A worker may also be operating the desktop
/// while its parent is waiting on a completely different inference.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn agent_stop_reaches_only_the_main_model() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    for mode in ["delegate", "child", "between"] {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut cmd = desktop_agent(home.path(), &server, true)?;
        cmd.env("XDG_CACHE_HOME", home.path());
        let peer = async {
            let (mut parent, lead) = request(&server).await?;
            ensure!(lead["model"] == "lead");
            let (tool, args) = match mode {
                "child" => (
                    "subagent",
                    json!({"action":"start","model":"lab/fast","task":"test"}),
                ),
                "delegate" => ("computer_exec", json!({"task":"inspect"})),
                _ => ("computer_use", json!({"actions":[{"type":"wait","ms":5}]})),
            };
            respond(
                &mut parent,
                model_turn(COMPLETIONS, "", Some(("start", tool, args)), 10),
            )
            .await?;
            let mut pending = vec![];
            if mode == "child" {
                for _ in 0..2 {
                    let (mut socket, value) = request(&server).await?;
                    if value["model"] == "fast" {
                        respond(
                            &mut socket,
                            model_turn(
                                COMPLETIONS,
                                "",
                                Some(("desk", "computer_exec", json!({"task":"inspect"}))),
                                10,
                            ),
                        )
                        .await?;
                    } else {
                        pending.push(socket);
                    }
                }
                ensure!(pending.len() == 1);
            }
            let (socket, inference) = request(&server).await?;
            ensure!(inference["model"] == if mode == "between" { "lead" } else { "fast" });
            if mode == "between" {
                ensure!(inference.to_string().contains("executed"));
            }
            pending.push(socket);
            xvfb_stop()?;
            let (mut closing, report) = request(&server).await?;
            // Cleanup must precede the network round trip. Checking only
            // after process exit would miss a blocked user during reporting.
            let _released = cyberhand_computer_use::session::lock(
                &home.path().join("cyberhand/desktop.lock"),
                "stop retained input",
            )?;
            ensure!(
                report["model"] == "lead"
                    && report["tools"].is_null()
                    && report["web_search_options"].is_null()
            );
            ensure!(report.to_string().contains("User stopped desktop control"));
            respond(
                &mut closing,
                model_turn(COMPLETIONS, "Stopped safely.", None, 10),
            )
            .await?;
            drop(pending);
            Ok::<_, anyhow::Error>(())
        };
        let (out, ()) = timeout(Duration::from_secs(8), async {
            tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
        })
        .await
        .with_context(|| format!("missing stop in {mode}"))??;
        let receipt: Value = serde_json::from_slice(&out.stdout)?;
        ensure!(
            out.status.success()
                && receipt["reason"] == "user_stop"
                && receipt["completed"] == false
                && receipt["message"] == "Stopped safely.",
            "{mode}: {receipt}"
        );
    }
    Ok(())
}

/// Watch native unmap events as well as window identity. Parking and
/// immediately reusing the same renderer still flashes the system pointer.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn agent_cursor_stays_mapped_across_direct_and_delegated_work() -> Result<()> {
    use cyberhand_computer_use::session::lock;
    use x11rb::{
        connection::Connection,
        protocol::{Event, xproto::*},
    };
    let _lease = DESKTOP.lock().await;
    let (conn, root, _) = xvfb_key(0xff1b)?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, true)?;
    cmd.env("XDG_CACHE_HOME", home.path());
    let path = home.path().join("cyberhand/desktop.lock");
    let original = conn.query_tree(root)?.reply()?.children;
    let visible = || -> Result<Vec<u32>> {
        let mut ids = Vec::new();
        for id in conn.query_tree(root)?.reply()?.children {
            if !original.contains(&id)
                && let Ok(a) = conn.get_window_attributes(id)?.reply()
                && a.override_redirect
                && a.map_state == MapState::VIEWABLE
            {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    let step = |id, name, args| model_turn(COMPLETIONS, "", Some((id, name, args)), 10);
    let peer = async {
        let (mut parent, _) = request(&server).await?;
        ensure!(
            visible()?.is_empty(),
            "agent opened a pointer before using the desktop"
        );
        respond(
            &mut parent,
            step(
                "move",
                "computer_use",
                json!({"actions":[{"type":"move","at":[125,140]}]}),
            ),
        )
        .await?;
        let (mut parent, _) = request(&server).await?;
        let ids = visible()?;
        ensure!(
            ids.len() == 1,
            "expected a visible pointer between tools, found {ids:?}"
        );
        let id = ids[0];
        let before = conn.get_geometry(id)?.reply()?;
        conn.change_window_attributes(
            id,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
        ensure!(
            lock(&path, "busy").is_err(),
            "lost physical input between operations"
        );
        respond(
            &mut parent,
            step("query", "computer_use", json!({"observe":"pointer"})),
        )
        .await?;
        let (mut parent, _) = request(&server).await?;
        ensure!(visible()? == ids, "query replaced the cursor");
        respond(
            &mut parent,
            step("delegate", "computer_exec", json!({"task":"inspect"})),
        )
        .await?;
        let (mut worker, body) = request(&server).await?;
        ensure!(body["model"] == "fast" && visible()? == ids);
        // Cross the automatic settle deadline while the inherited renderer
        // waits for a model. Both the next command and final teardown must
        // wake the original native wait handle.
        tokio::time::sleep(Duration::from_millis(1450)).await;
        respond(
            &mut worker,
            step(
                "worker",
                "computer",
                json!({"actions":[{"type":"move","at":[225,175]}]}),
            ),
        )
        .await?;
        let (mut worker, body) = request(&server).await?;
        ensure!(body["model"] == "fast" && visible()? == ids);
        ensure!(desktop::pointer()?.0 == [225, 175]);
        let finish = json!({"completed":true,"text":"done"});
        respond(&mut worker, step("return", "handoff", finish.clone())).await?;
        let (mut parent, body) = request(&server).await?;
        ensure!(body["model"] == "lead" && visible()? == ids);

        // The child uses its own desktop journal. It must still be able to
        // move the same pointer while the parent waits for its report.
        respond(
            &mut parent,
            step(
                "child",
                "subagent",
                json!({"action":"start","model":"lab/fast","task":"move the pointer"}),
            ),
        )
        .await?;
        let mut lead = request(&server).await?;
        let mut child = request(&server).await?;
        if lead.1["model"] == "fast" {
            std::mem::swap(&mut lead, &mut child);
        }
        ensure!(lead.1["model"] == "lead" && child.1["model"] == "fast");
        respond(&mut lead.0, step("await", "wait", json!({}))).await?;
        respond(
            &mut child.0,
            step(
                "child_move",
                "computer_use",
                json!({"actions":[{"type":"move","at":[275,195]}]}),
            ),
        )
        .await?;
        let (mut child, body) = request(&server).await?;
        ensure!(body["model"] == "fast" && visible()? == ids);
        ensure!(desktop::pointer()?.0 == [275, 195]);
        respond(&mut child, step("report", "handoff", finish.clone())).await?;
        let (mut parent, body) = request(&server).await?;
        ensure!(body["model"] == "lead" && visible()? == ids);
        ensure!(
            fs::read_dir(home.path().join("sessions"))?
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "jsonl"))
                .count()
                == 2,
            "parent and child should have separate desktop journals"
        );
        respond(
            &mut parent,
            step(
                "last",
                "computer_use",
                json!({"actions":[{"type":"move","at":[325,210]}]}),
            ),
        )
        .await?;
        let (mut parent, _) = request(&server).await?;
        let after = conn.get_geometry(id)?.reply()?;
        ensure!((after.x - before.x, after.y - before.y) == (200, 70));
        ensure!(visible()? == ids && lock(&path, "busy").is_err());
        while let Some(event) = conn.poll_for_event()? {
            ensure!(
                !matches!(event, Event::UnmapNotify(_) | Event::DestroyNotify(_)),
                "cursor disappeared between tools"
            );
        }
        respond(&mut parent, step("done", "handoff", finish)).await
    };
    let (out, ()) = timeout(Duration::from_secs(12), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
    })
    .await
    .context("agent pointer did not wake")??;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        out.status.success() && result["status"] == "done",
        "{result}"
    );
    ensure!(visible()?.is_empty(), "cursor leaked after handoff");
    let _released = lock(&path, "handoff retained input")?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn xvfb_key(symbol: u32) -> Result<(x11rb::rust_connection::RustConnection, u32, u8)> {
    use x11rb::{connection::Connection, protocol::xproto::ConnectionExt as _};
    require_xvfb()?;
    let (conn, index) = x11rb::connect(None)?;
    let setup = conn.setup();
    let start = setup.min_keycode;
    let map = conn
        .get_keyboard_mapping(start, setup.max_keycode - start + 1)?
        .reply()?;
    let code = map
        .keysyms
        .chunks(usize::from(map.keysyms_per_keycode))
        .position(|row| row[0] == symbol)
        .context("missing Xvfb test key")? as u8
        + start;
    let root = setup.roots[index].root;
    Ok((conn, root, code))
}

#[cfg(target_os = "linux")]
fn xvfb_escape(count: usize) -> Result<()> {
    use x11rb::protocol::{xproto::*, xtest::ConnectionExt as _};
    let (conn, root, esc) = xvfb_key(0xff1b)?;
    for kind in [KEY_PRESS_EVENT, KEY_RELEASE_EVENT].repeat(count) {
        conn.xtest_fake_input(kind, esc, 0, root, 0, 0, 0)?
            .check()?;
    }
    Ok(())
}

// Observe the actual hold before injecting anything. A timer started when
// spawning the CLI cannot establish whether its listener was armed yet.
#[cfg(target_os = "linux")]
fn xvfb_f8() -> Result<impl Fn() -> Result<bool>> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let (conn, _, key) = xvfb_key(0xffc5)?;
    Ok(move || {
        let keys = conn.query_keymap()?.reply()?.keys;
        Ok(keys[usize::from(key / 8)] & (1 << (key % 8)) != 0)
    })
}

/// A separate client owns the interfering input. No test transition is
/// issued until xvfb_key has verified the private display. Keep the
/// external button down until the worker actually reports contention.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn desktop_contention_reaches_both_models_without_replaying_gestures() -> Result<()> {
    use x11rb::protocol::{xproto::*, xtest::ConnectionExt as _};
    let _lease = DESKTOP.lock().await;
    let (conn, root, key) = xvfb_key(0xffc5)?;
    let held = xvfb_f8()?;
    let inject = |kind, detail| -> Result<()> {
        conn.xtest_fake_input(kind, detail, 0, root, 0, 0, 0)?
            .check()?;
        Ok(())
    };
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, false)?;
    let start = desktop::pointer()?.0;
    let goal = [start[0] ^ 1, start[1]];
    let batch = json!({"actions":[{"type":"wait","ms":1},{"type":"move","at":goal}]});
    let later = json!({"actions":[{"type":"move","at":goal}]});
    let peer = async {
        let (mut parent, _) = request(&server).await?;
        inject(KEY_PRESS_EVENT, key)?;
        let direct = [
            ("first", "computer_use", batch.clone()),
            // A different journal still shares the same system pointer.
            (
                "later",
                "computer_use",
                json!({"pointer_id":"second","actions":later["actions"]}),
            ),
            (
                "pause",
                "computer_use",
                json!({"actions":[{"type":"wait","ms":1}]}),
            ),
            ("where", "computer_use", json!({"observe":"pointer"})),
        ];
        respond(&mut parent, model_batch(COMPLETIONS, "", &direct, 10)).await?;
        let (mut parent, next) = request(&server).await?;
        let first = desktop_receipt(&next, "first")?;
        ensure!(
            first["error_code"] == "keyboard_busy"
                && first["executed"] == 1
                && first["failed_index"] == 1,
            "{first}"
        );
        ensure!(desktop_receipt(&next, "later")?["error_code"] == "skipped_after_input_failure");
        ensure!(desktop_receipt(&next, "pause")?["executed"] == 1);
        ensure!(desktop_receipt(&next, "where")?["status"] == "ok");
        ensure!(
            held()? && desktop::pointer()?.0 == start,
            "input leaked across contention"
        );
        inject(KEY_RELEASE_EVENT, key)?;

        let delegate = ("delegate", "computer_exec", json!({"task":"move once"}));
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(delegate), 10)).await?;
        let (mut worker, task) = request(&server).await?;
        ensure!(task["model"] == "fast");
        inject(BUTTON_PRESS_EVENT, 1)?;
        let calls = [
            ("blocked", "computer", batch),
            ("dependent", "computer", later.clone()),
            ("look", "screenshot", json!({})),
        ];
        respond(&mut worker, model_batch(COMPLETIONS, "", &calls, 10)).await?;
        let (mut worker, retry) = request(&server).await?;
        ensure!(
            retry["model"] == "fast",
            "input contention terminated the worker"
        );
        let blocked = desktop_receipt(&retry, "blocked")?;
        ensure!(
            blocked["error_code"] == "mouse_button_busy"
                && blocked["executed"] == 1
                && blocked["failed_index"] == 1,
            "{blocked}"
        );
        ensure!(
            desktop_receipt(&retry, "dependent")?["error_code"] == "skipped_after_input_failure"
        );
        ensure!(
            desktop_receipt(&retry, "look")?["requested"] == true
                && retry.to_string().contains("data:image")
        );
        ensure!(
            desktop::pointer()?.0 == start
                && conn
                    .query_pointer(root)?
                    .reply()?
                    .mask
                    .contains(KeyButMask::BUTTON1)
        );
        inject(BUTTON_RELEASE_EVENT, 1)?;

        // Only a newly generated turn can act on the fresh observation.
        respond(
            &mut worker,
            model_turn(COMPLETIONS, "", Some(("recover", "computer", later)), 10),
        )
        .await?;
        let (mut worker, next) = request(&server).await?;
        ensure!(
            desktop_receipt(&next, "recover")?["executed"] == 1 && desktop::pointer()?.0 == goal
        );
        let done = ("finish", "handoff", json!({"completed":true,"text":"done"}));
        respond(
            &mut worker,
            model_turn(COMPLETIONS, "", Some(done.clone()), 10),
        )
        .await?;
        let (mut parent, next) = request(&server).await?;
        let result = desktop_receipt(&next, "delegate")?;
        ensure!(
            result["status"] == "done" && result["actions"] == 2,
            "{result}"
        );
        respond(&mut parent, model_turn(COMPLETIONS, "", Some(done), 10)).await
    };
    let outcome = timeout(Duration::from_secs(16), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)
    })
    .await;
    // Leave the server usable for the following tests on any failure.
    if held()? {
        inject(KEY_RELEASE_EVENT, key)?;
    }
    if conn
        .query_pointer(root)?
        .reply()?
        .mask
        .contains(KeyButMask::BUTTON1)
    {
        inject(BUTTON_RELEASE_EVENT, 1)?;
    }
    let (out, ()) = outcome??;
    let result: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(out.status.success() && result["status"] == "done");
    let id = result["session"].as_str().unwrap();
    let desktop = result["desktop_session"].as_str().unwrap();
    let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
    let worker = fs::read_to_string(home.path().join(format!("sessions/{desktop}.jsonl")))?;
    ensure!(log.contains("keyboard_busy") && log.contains("skipped_after_input_failure"));
    ensure!(worker.contains("mouse_button_busy") && worker.contains("skipped_after_input_failure"));
    ensure!(!worker.contains("data:image") && !worker.contains("private-thinking"));
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn synchronous_stop_prevents_input_and_follows_a_remapped_key() -> Result<()> {
    use cyberhand_computer_use::{Computer, Options, config::Stop};
    use x11rb::protocol::xproto::ConnectionExt as _;
    let _lease = DESKTOP.lock().await;
    let (conn, root, esc) = xvfb_key(0xff1b)?;
    let (_, _, f8) = xvfb_key(0xffc5)?;
    let home = tempfile::tempdir()?;
    let computer = Computer::new(home.path().into())?;
    let mut options = Options {
        no_cursor: true,
        ..Options::default()
    };
    let origin = options.resolve()?;
    let task = computer
        .begin(&options, origin, Default::default(), None, &mut json!({}))
        .await?;
    let op = &task.operator;
    let original = conn.query_pointer(root)?.reply()?;
    let destination = [i32::from(original.root_x) ^ 1, i32::from(original.root_y)];
    // Swap complete rows, preserving all other mappings. Never leave the
    // isolated server remapped if the action or the assertions fail.
    let first = esc.min(f8);
    let count = esc.abs_diff(f8) + 1;
    let map = conn.get_keyboard_mapping(first, count)?.reply()?;
    let width = usize::from(map.keysyms_per_keycode);
    let mut swapped = map.keysyms.clone();
    for i in 0..width {
        swapped.swap(i, (usize::from(count) - 1) * width + i);
    }
    let change = |rows: &[u32]| -> Result<()> {
        conn.change_keyboard_mapping(count, first, map.keysyms_per_keycode, rows)?
            .check()?;
        Ok(())
    };
    let result = op
        .run_until_stopped(&Stop::default(), async {
            change(&swapped)?;
            ensure!(xvfb_key(0xff1b)?.2 == f8, "test layout did not change");
            xvfb_stop()?;
            // No yield between the external presses and a synchronous move.
            // The native input boundary must drain events in this very poll.
            op.act(json!({"type":"move","at":destination})).await
        })
        .await;
    change(&map.keysyms)?;
    ensure!(
        result.is_err_and(|e| e.is::<desktop::Takeover>()),
        "missing user stop"
    );
    let current = conn.query_pointer(root)?.reply()?;
    ensure!(
        (current.root_x, current.root_y) == (original.root_x, original.root_y),
        "moved after stop"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn model_cursor_sleeps_follows_and_preserves_the_covered_app() -> Result<()> {
    use cyberhand_computer_use::{Computer, Options};
    use x11rb::{
        connection::Connection,
        protocol::{xproto::*, xtest::ConnectionExt as _},
    };

    let _lease = DESKTOP.lock().await;
    let (conn, root, _) = xvfb_key(0xff1b)?;
    let (window, gc) = (conn.generate_id()?, conn.generate_id()?);
    // Paint just once. The application cannot handle Expose while waiting
    // on a model capture. Revealing its background color instead of the
    // painted pixels would leave an arrow-shaped hole in the model image.
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        480,
        300,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().background_pixel(0),
    )?
    .check()?;
    conn.map_window(window)?.check()?;
    conn.create_gc(gc, window, &CreateGCAux::new().foreground(0x98a4ce))?
        .check()?;
    conn.poly_fill_rectangle(
        window,
        gc,
        &[Rectangle {
            x: 0,
            y: 0,
            width: 480,
            height: 300,
        }],
    )?
    .check()?;
    let move_to = |x, y| -> Result<()> {
        conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)?
            .check()?;
        Ok(())
    };
    move_to(88, 95)?;
    let mut screen = desktop::ScreenCapture::open()?;
    let size = screen.size();
    let baseline = desktop::jpeg(screen.frame()?, size)?;
    let home = tempfile::tempdir()?;
    let computer = Computer::new(home.path().into())?.with_pointer_painter(|frame| {
        frame.blend([0, 0], [255; 4]);
    });
    // Compare bytes from the same capture path. A full-resolution model
    // screenshot may have JPEG restart markers between parallel strips
    // even when it decodes to the same pixels as the one-shot encoder.
    let mut options = Options {
        no_cursor: true,
        ..Default::default()
    };
    let origin = options.resolve()?;
    let plain = computer
        .begin(&options, origin, Default::default(), None, &mut json!({}))
        .await?;
    let expected = plain.operator.capture().await?;
    plain.finish(Ok(()), &mut json!({})).await?;
    options.no_cursor = false;
    let origin = options.resolve()?;
    let mut info = json!({});
    let task = computer
        .begin(
            &options,
            origin,
            Default::default(),
            Some("inspect"),
            &mut info,
        )
        .await?;
    let cursor = conn
        .query_tree(root)?
        .reply()?
        .children
        .into_iter()
        .find(|&id| {
            conn.get_window_attributes(id)
                .ok()
                .and_then(|q| q.reply().ok())
                .is_some_and(|a| a.override_redirect && a.map_state == MapState::VIEWABLE)
        })
        .context("missing model cursor")?;
    let before = conn.get_geometry(cursor)?.reply()?;
    tokio::time::sleep(Duration::from_millis(1450)).await;
    move_to(228, 145)?;
    timeout(Duration::from_secs(1), async {
        loop {
            let after = conn.get_geometry(cursor)?.reply()?;
            if (after.x - before.x, after.y - before.y) == (140, 50) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("stationary pointer did not resume")??;
    ensure!(
        task.operator.capture().await? == expected,
        "cursor damaged the model observation"
    );
    tokio::time::sleep(Duration::from_millis(1450)).await;
    task.finish(Ok(()), &mut info).await?;
    ensure!(
        desktop::jpeg(screen.frame()?, size)? == baseline,
        "cursor left damaged pixels"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn annotations_survive_disconnect_but_yield_to_the_stop_shortcut() -> Result<()> {
    use cyberhand_computer_use::{
        Action, Options, Request,
        annotation::{Edit, Kind},
        ipc::{Client, Next, Server},
    };
    use tokio::time::sleep;
    use x11rb::protocol::xproto::ConnectionExt as _;

    let _lease = DESKTOP.lock().await;
    let (conn, root, _) = xvfb_key(0xff1b)?;
    let home = tempfile::tempdir()?;
    let server = Server::bind(home.path())?;
    let run = async {
        // Compare the actual X root with the service screenshot. Only
        // an explicit clean-frame guard may temporarily conceal the ink.
        // The same pixel must still target the underlying application.
        let pointer = conn.query_pointer(root)?.reply()?;
        let at = [i32::from(pointer.root_x), i32::from(pointer.root_y)];
        let mut screen = desktop::ScreenCapture::open()?;
        let width = screen.size()[0];
        let index = ((at[1] * width + at[0]) * 4) as usize;
        let sample = |screen: &mut desktop::ScreenCapture| -> Result<[u8; 3]> {
            Ok(screen.frame()?[index..index + 3].try_into()?)
        };
        let baseline = sample(&mut screen)?;
        let mut peer = Client::connect(home.path()).await?.unwrap();
        let shot = || {
            Request::new(
                Action::Screenshot,
                Options {
                    no_cursor: true,
                    ..Default::default()
                },
            )
        };
        let original = peer
            .execute(shot()?)
            .await?
            .into_result()?
            .jpeg
            .context("missing baseline")?;
        let request = |edits: Value, id: Option<&str>| {
            Request::new(
                Action::Annotate(serde_json::from_value(edits)?),
                Options {
                    session: id.map(str::to_owned),
                    ..Default::default()
                },
            )
        };
        let rect = json!({"type":"rect","points":[[at[0]-40,at[1]-40],[at[0]+40,at[1]+40]],
            "fill":true,"color":"#f39528","layer":"shared"});
        // Two independent readers straddle the first native paint. A
        // reader that saw an empty board still owns its capture interval.
        let reader = cyberhand_computer_use::annotation::Board::default();
        let first = reader.hide_for_capture(Some(home.path())).await?;
        let a = peer
            .execute(request(json!([rect]), None)?)
            .await?
            .into_result()?
            .info;
        let sid = a["session"].as_str().unwrap();
        let mark = &a["data"]["results"][0]["id"];
        drop(peer);
        ensure!(
            sample(&mut screen)? == baseline,
            "first paint leaked into capture"
        );
        let second = reader.hide_for_capture(Some(home.path())).await?;
        drop(first);
        sleep(Duration::from_millis(30)).await;
        ensure!(
            sample(&mut screen)? == baseline,
            "a nested capture revealed ink"
        );
        drop(second);
        timeout(Duration::from_secs(1), async {
            while sample(&mut screen)? == baseline {
                sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        ensure!(
            sample(&mut screen)? == [40, 149, 243],
            "the overlay did not survive disconnect"
        );
        let after = conn.query_pointer(root)?.reply()?;
        ensure!(
            (after.root_x, after.root_y, after.child)
                == (pointer.root_x, pointer.root_y, pointer.child),
            "annotation intercepted or moved the pointer"
        );
        let mut peer = Client::connect(home.path()).await?.unwrap();
        let annotated = peer
            .execute(shot()?)
            .await?
            .into_result()?
            .jpeg
            .context("missing drawing")?;
        ensure!(
            annotated != original && sample(&mut screen)? == [40, 149, 243],
            "service screenshot missed or hid the drawing"
        );
        let clean = reader.hide_for_capture(Some(home.path())).await?;
        ensure!(
            peer.execute(shot()?).await?.into_result()?.jpeg == Some(original),
            "explicit capture guard did not hide an existing drawing"
        );
        drop(clean);
        let mut owner = Client::connect(home.path()).await?.unwrap();
        owner.keep_cursor().await?;
        let b = owner
            .execute(request(json!([rect]), None)?)
            .await?
            .into_result()?
            .info;
        let second = b["session"].as_str().unwrap();
        ensure!(sid != second);
        let denied = peer
            .execute(request(json!([{"type":"delete","id":mark}]), Some(second))?)
            .await?;
        ensure!(
            denied.info["status"] == "error",
            "another isolation deleted the stroke"
        );
        for _ in 0..2 {
            let action =
                Action::Coordinate(serde_json::from_value(json!({"type":"press","key":"esc"}))?);
            peer.execute(Request::new(
                action,
                Options {
                    no_cursor: true,
                    ..Default::default()
                },
            )?)
            .await?
            .into_result()?;
        }
        sleep(Duration::from_millis(50)).await;
        ensure!(
            sample(&mut screen)? == [40, 149, 243],
            "the agent stopped its own annotations"
        );
        xvfb_stop()?;
        let Next::End(stopped) = owner.next(std::future::pending::<()>()).await? else {
            unreachable!()
        };
        ensure!(
            stopped.user_stopped()
                && stopped.info["session"] == second
                && stopped.info["cursor"] == false
        );
        for id in [sid, second] {
            let receipt = peer
                .execute(request(json!([{"type":"list"}]), Some(id))?)
                .await?
                .into_result()?
                .info;
            ensure!(
                receipt["data"]["saved"] == 1 && receipt["data"]["layers"] == json!([]),
                "{receipt}"
            );
        }
        ensure!(
            sample(&mut screen)? == baseline,
            "stop left pixels on screen"
        );
        peer.execute(request(json!([{"type":"restore"}]), Some(sid))?)
            .await?
            .into_result()?;
        ensure!(sample(&mut screen)? == [40, 149, 243]);
        let undo = Request::new(
            Action::Annotate(vec![Edit::new(Kind::Undo)]),
            Options {
                session: Some(sid.into()),
                ..Default::default()
            },
        )?;
        peer.execute(undo).await?.into_result()?;
        ensure!(
            sample(&mut screen)? == baseline,
            "undo after restore failed"
        );
        peer.stop().await
    };
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(server.serve(), run)
    })
    .await??;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn connected_cursor_survives_observation_and_stops_between_requests() -> Result<()> {
    use cyberhand_computer_use::{
        Action, Options, Request,
        ipc::{Client, Server},
    };
    use std::process::Stdio;
    use tokio::time::sleep;
    use x11rb::protocol::{xproto::*, xtest::ConnectionExt as _};

    let _lease = DESKTOP.lock().await;
    let (conn, root, _) = xvfb_key(0xff1b)?;
    let home = tempfile::tempdir()?;
    let server = Server::bind(home.path())?;
    // Inspect the live X window separately from the image returned to the
    // caller. A hidden window still has geometry and is not a visible cursor.
    let visible = || -> Result<Vec<u32>> {
        let mut ids = Vec::new();
        for id in conn.query_tree(root)?.reply()?.children {
            if let Ok(a) = conn.get_window_attributes(id)?.reply()
                && a.override_redirect
                && a.map_state == MapState::VIEWABLE
            {
                ids.push(id);
            }
        }
        Ok(ids)
    };
    let run = async {
        let exe = env::var_os("CYBERHAND_TEST_BINARY")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
        let mut cli = Command::new(exe)
            .env_remove("CYBERHAND_SESSION")
            .env("PATH", "")
            .env("CYBERHAND_HOME", home.path())
            .args(["use", "connect"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = cli.stdin.take().unwrap();
        let mut output = BufReader::new(cli.stdout.take().unwrap()).lines();
        let mut send = async |args: Value| -> Result<Value> {
            input.write_all(format!("{args}\n").as_bytes()).await?;
            let line = output.next_line().await?.context("early disconnect")?;
            Ok(serde_json::from_str(&line)?)
        };
        let baseline = send(json!(["--no-cursor", "screenshot", "--base64"])).await?;
        ensure!(baseline["status"] == "ok" && visible()?.is_empty());
        let first = send(json!(["wait", "0"])).await?;
        ensure!(first["status"] == "ok", "{first}");
        let ids = visible()?;
        ensure!(ids.len() == 1, "expected one cursor, found {ids:?}");
        let id = ids[0];
        let original = conn.get_geometry(id)?.reply()?;
        let point = conn.query_pointer(root)?.reply()?;
        // Wait past the ordinary two-second cache lifetime, then move from
        // another X client. No command is pending to refresh the agent cursor.
        sleep(Duration::from_millis(2100)).await;
        ensure!(visible()? == ids, "cursor expired while waiting for stdin");
        let (x, y) = (point.root_x ^ 32, point.root_y ^ 32);
        conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, root, x, y, 0)?
            .check()?;
        timeout(Duration::from_secs(1), async {
            loop {
                let current = conn.get_geometry(id)?.reply()?;
                if (current.x - original.x, current.y - original.y)
                    == (x - point.root_x, y - point.root_y)
                {
                    return Ok::<_, anyhow::Error>(());
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("idle cursor did not follow movement")??;
        for args in [
            json!(["pointer"]),
            json!(["list-displays"]),
            json!(["wait", "0"]),
        ] {
            let reply = send(args).await?;
            ensure!(reply["status"] == "ok" && visible()? == ids, "{reply}");
        }
        // The session bus may be unavailable on a bare Xvfb. A failed
        // observation must leave the same cursor up just like a success.
        send(json!([
            "--input",
            "accessibility",
            "--no-cursor",
            "list-windows"
        ]))
        .await?;
        ensure!(visible()? == ids, "observation cleared the cursor");
        for args in [
            json!(["--display", "missing", "wait", "0"]),
            json!(["screenshot", "--region", "0", "0", "0", "1"]),
        ] {
            let rejected = send(args).await?;
            ensure!(
                rejected["status"] == "error" && visible()? == ids,
                "{rejected}"
            );
        }
        let config = home.path().join("config.json");
        fs::write(&config, r#"{"cursor":{"required":true}}"#)?;
        let denied = send(json!(["--no-cursor", "wait", "0"])).await?;
        ensure!(denied["status"] == "error" && visible()? == ids, "{denied}");
        fs::write(config, "{}")?;
        let shot = send(json!(["screenshot", "--base64"])).await?;
        ensure!(
            shot["jpeg_base64"] == baseline["jpeg_base64"],
            "cursor leaked into capture"
        );
        ensure!(visible()? == ids, "capture replaced the cursor window");
        let mut peer = Client::connect(home.path()).await?.unwrap();
        let wait = || {
            Request::new(
                Action::Coordinate(desktop::Action::Wait { ms: 0 }),
                Options {
                    no_cursor: true,
                    ..Options::default()
                },
            )
        };
        ensure!(
            peer.execute(wait()?).await?.into_result().is_err(),
            "lost coordinate lease"
        );
        let hidden = send(json!(["--no-cursor", "wait", "0"])).await?;
        ensure!(
            hidden["status"] == "ok" && visible()?.is_empty(),
            "{hidden}"
        );
        peer.execute(wait()?).await?.into_result()?;
        for _ in 0..2 {
            let own = send(json!(["press", "esc"])).await?;
            ensure!(own["status"] == "ok", "agent stopped itself: {own}");
        }
        xvfb_escape(1)?;
        let last = send(json!(["wait", "0"])).await?;
        ensure!(last["status"] == "ok" && visible()?.len() == 1, "{last}");
        xvfb_escape(1)?;
        // Leave stdin open. The terminal receipt must arrive unsolicited,
        // without needing one more action or a client-side poll command.
        let receipt = timeout(Duration::from_secs(1), output.next_line())
            .await??
            .context("missing idle stop")?;
        let stop: Value = serde_json::from_str(&receipt)?;
        ensure!(
            stop["reason"] == "user_stop"
                && stop["status"] == "handoff"
                && stop["session"] == last["session"]
                && stop["execution"] == "daemon",
            "{stop}"
        );
        ensure!(cli.wait().await?.success() && output.next_line().await?.is_none());
        ensure!(visible()?.is_empty(), "stop left a mapped cursor");
        peer.execute(wait()?).await?.into_result()?;

        // Dropping an opted-in client while idle must also restore the
        // desktop, without requiring a final action or a service shutdown.
        let mut owner = Client::connect(home.path()).await?.unwrap();
        owner.keep_cursor().await?;
        let mut request = wait()?;
        request.options.no_cursor = false;
        owner.execute(request).await?.into_result()?;
        ensure!(visible()?.len() == 1);
        drop(owner);
        while !visible()?.is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        peer.execute(wait()?).await?.into_result()?;
        peer.stop().await
    };
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(server.serve(), run)
    })
    .await??;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn stopped_cli_discards_prefetched_lines_and_keeps_the_service_available() -> Result<()> {
    use cyberhand_computer_use::{
        Action, Computer, Options, Request,
        config::{Input, Stop},
        ipc::{Client, Server},
    };
    use std::process::Stdio;
    use tokio::time::sleep;

    let _lease = DESKTOP.lock().await;
    let held = xvfb_f8()?;
    ensure!(!held()?, "F8 already held");
    let home = tempfile::tempdir()?;
    let server = Server::bind(home.path())?;
    let run = async {
        let exe = env::var_os("CYBERHAND_TEST_BINARY")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
        let mut cli = Command::new(exe)
            .env_remove("CYBERHAND_SESSION")
            .env("PATH", "")
            .env("CYBERHAND_HOME", home.path())
            .args(["use", "connect"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = cli.stdin.take().unwrap();
        let forbidden = home.path().join("queued.jpg");
        let lines = format!(
            "{}\n{}\n",
            json!(["--no-cursor", "press", "f8", "--duration-ms", "10000"]),
            json!(["--no-cursor", "screenshot", "--output", forbidden])
        );
        input.write_all(lines.as_bytes()).await?;
        while !held()? {
            sleep(Duration::from_millis(5)).await;
        }
        // Start a passive listener *after* the real hold is visible.
        // Its initial key snapshot must not treat F8 as a user chord.
        let observer = Computer::new(home.path().into())?;
        let mut options = Options {
            no_cursor: true,
            input: Input::Accessibility,
            ..Options::default()
        };
        let origin = options.resolve()?;
        let task = observer
            .begin(&options, origin, Default::default(), None, &mut json!({}))
            .await?;
        let stop = Stop::default();
        let passive = task.operator.monitor(&stop);
        tokio::pin!(passive);
        tokio::select! {
            biased;
            result = &mut passive => anyhow::bail!("passive listener stopped too soon: {result:?}"),
            result = async {
                // Slow taps leave the hold active. The next quick press
                // pairs with the second one, even with stdin still open.
                xvfb_escape(1)?;
                sleep(Duration::from_millis(550)).await;
                xvfb_escape(1)?;
                sleep(Duration::from_millis(75)).await;
                ensure!(held()?, "slow Escape presses cancelled the hold");
                Ok::<_, anyhow::Error>(())
            } => result?,
        }
        xvfb_escape(1)?;
        let stopped = timeout(Duration::from_secs(1), passive)
            .await
            .context("a CyberHand hold blocked the passive stop shortcut")?;
        ensure!(stopped.is_err_and(|e| e.is::<desktop::Takeover>()));
        let output = cli.wait_with_output().await?;
        drop(input);
        ensure!(
            output.status.success() && !held()?,
            "bridge did not release F8"
        );
        // Parsing one document rejects any second receipt as trailing data.
        let result: Value = serde_json::from_slice(&output.stdout)?;
        ensure!(
            result["status"] == "handoff"
                && result["reason"] == "user_stop"
                && result["execution"] == "daemon"
                && !forbidden.exists(),
            "bad final receipt: {result}"
        );

        // The same key held by a different XTEST client is a user chord.
        // A stale ownership marker would incorrectly let the taps through.
        use x11rb::protocol::{
            xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
            xtest::ConnectionExt as _,
        };
        let (conn, root, f8) = xvfb_key(0xffc5)?;
        conn.xtest_fake_input(KEY_PRESS_EVENT, f8, 0, root, 0, 0, 0)?
            .check()?;
        let chord = tokio::select! {
            biased;
            result = task.operator.monitor(&stop) => Err(anyhow::anyhow!("external chord triggered stop: {result:?}")),
            result = async {
                xvfb_stop()?;
                sleep(Duration::from_millis(80)).await;
                Ok(())
            } => result,
        };
        conn.xtest_fake_input(KEY_RELEASE_EVENT, f8, 0, root, 0, 0, 0)?
            .check()?;
        chord?;

        let mut next = Client::connect(home.path())
            .await?
            .context("service stopped")?;
        let request = Request::new(Action::Pointer, Options::default())?;
        ensure!(next.execute(request).await?.into_result()?.info["status"] == "ok");
        next.stop().await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server.serve(), run)
    })
    .await??;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn concurrent_shortcuts_distinguish_cyberhand_from_another_xtest_client() -> Result<()> {
    use cyberhand_computer_use::{
        Computer, Options,
        config::{Input, Stop},
    };

    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let home = tempfile::tempdir()?;
    let computer = Computer::new(home.path().into())?;
    let mut options = Options {
        no_cursor: true,
        ..Options::default()
    };
    let origin = options.resolve()?;
    let writer = computer
        .begin(&options, origin, Default::default(), None, &mut json!({}))
        .await?;
    options.input = Input::Accessibility;
    let origin = options.resolve()?;
    let reader = computer
        .begin(&options, origin, Default::default(), None, &mut json!({}))
        .await?;
    let stop = Stop::default();
    let physical = writer.operator.monitor(&stop);
    let passive = reader.operator.monitor(&stop);
    tokio::pin!(physical, passive);

    // Arm both listeners before the first press. A leaked CyberHand press
    // must not prime a double tap with a single unmarked press either.
    let tap = json!({"type":"press","key":"esc"});
    tokio::select! {
        biased;
        result = &mut physical => anyhow::bail!("writer stopped itself: {result:?}"),
        result = &mut passive => anyhow::bail!("writer stopped a peer: {result:?}"),
        result = async {
            for _ in 0..2 {
                writer.operator.act(tap.clone()).await?;
                tokio::task::yield_now().await;
            }
            xvfb_escape(1)?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            Ok::<_, anyhow::Error>(())
        } => result?,
    }
    xvfb_escape(1)?;
    let (writer, reader) = timeout(Duration::from_secs(2), async {
        tokio::join!(physical, passive)
    })
    .await?;
    for result in [writer, reader] {
        ensure!(
            result.is_err_and(|e| e.is::<desktop::Takeover>()),
            "an independent XTEST client must retain the stop shortcut"
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires a private Xvfb desktop"]
async fn stopped_transports_and_parent_routing() -> Result<()> {
    use cyberhand::{
        config::{Config, Vision},
        exec::{Request, StopRecipient},
    };
    use cyberhand_computer_use::{Computer, Options};
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let addr = server.local_addr()?;
    let primary = desktop::displays()?
        .into_iter()
        .find(|d| d.primary)
        .context("no primary display")?;
    for video in [true, false] {
        let model = if video {
            json!({"model":"gpt-6.1-terra","supports_skydive":true,"skydive_url":format!("http://{addr}/rtc")})
        } else {
            json!({"model":"test","jpeg_stream_url":format!("ws://{addr}/realtime")})
        };
        fs::write(
            home.path().join("config.json"),
            json!({"default":"test","models":{"test":model}}).to_string(),
        )?;
        let peer = async {
            if video {
                rtc(&server, &primary, Some(xvfb_stop), false).await
            } else {
                live_jpeg(&server, Some(xvfb_stop), None).await
            }
        };
        let (out, ()) = timeout(Duration::from_secs(35), async {
            tokio::try_join!(execute(home.path(), &[]), peer)
        })
        .await??;
        ensure!(
            out["reason"] == "user_stop"
                && out["status"] == "handoff"
                && out["report"] == "Stopped."
                && out["actions"] == 0,
            "unexpected stop receipt {out}"
        );
        if !video {
            ensure!(out["usage"]["input_tokens"] == 19 && out["usage"]["output_tokens"] == 2);
        }
    }
    // On-demand coordinate work still requires a visual deployment even
    // when the stop shortcut arrives before the first screenshot.
    let model = json!({
        "model":"test", "input":["text","image"], "base_url":format!("http://{addr}/v1")
    });
    fs::write(
        home.path().join("config.json"),
        json!({"default":"test","models":{"test":model}}).to_string(),
    )?;
    // A standalone worker can report progress only after dropping its
    // desktop lease, including any held input and the rest of the batch.
    let held = xvfb_f8()?;
    for illegal_tool in [false, true] {
        ensure!(!held()?, "F8 already held");
        let peer = async {
            let (mut socket, body) = request(&server).await?;
            ensure!(body["tools"][0]["function"]["name"] == "computer");
            let arguments = json!({"actions":[
                {"type":"press","key":"esc"}, {"type":"press","key":"esc"},
                {"type":"hold","key":"f8","duration_ms":10000},
                {"type":"wait","ms":10000}
            ]});
            // The notebook can finish while F8 is down. The next desktop
            // call must not outlive the shortcut.
            let call = model_batch(
                COMPLETIONS,
                "",
                &[
                    ("hold", "computer", arguments),
                    (
                        "note",
                        "write",
                        json!({"path":"progress","content":"private-progress"}),
                    ),
                    (
                        "queued",
                        "computer",
                        json!({"actions":[{"type":"wait","ms":2}]}),
                    ),
                ],
                100,
            );
            respond(&mut socket, call.clone()).await?;
            while !held()? {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            xvfb_stop()?;
            let (mut socket, report) = request(&server).await?;
            ensure!(!held()?, "report began with F8 down");
            let _released = cyberhand_computer_use::session::coordinate_lock()?;
            ensure!(
                report.get("tools").is_none()
                    && !report.to_string().contains("data:image")
                    && !report.to_string().contains("<runtime>")
                    && report["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("user stopped"),
                "stop report retained desktop capabilities"
            );
            let reply = if illegal_tool {
                call
            } else {
                json!({"choices":[{"message":{"content":"Stopped."}}]})
            };
            respond(&mut socket, reply).await
        };
        let (receipt, ()) = timeout(Duration::from_secs(6), async {
            tokio::try_join!(execute(home.path(), &["--vision", "on-demand"]), peer)
        })
        .await??;
        ensure!(
            receipt["reason"] == "user_stop"
                && receipt["status"] == "handoff"
                && receipt["actions"] == 2
                && !held()?,
            "bad HTTP stop: {receipt}"
        );
        let id = receipt["session"].as_str().unwrap();
        let log = fs::read_to_string(home.path().join(format!("sessions/{id}.jsonl")))?;
        ensure!(!log.contains("private-progress") && !log.contains("computer delivered"));
        ensure!(log.matches("batch_id").count() == 3);
        // A partially completed group must survive resume as a unit. The
        // host must ask for verification without replaying queued input.
        let resumed_peer = async {
            let (mut socket, request) = request(&server).await?;
            let prompt = request["messages"][1]["content"].as_str().unwrap();
            ensure!(prompt.matches("Missing tool receipt").count() == 1);
            ensure!(!prompt.contains("private-progress"));
            respond(
                &mut socket,
                model_turn(
                    COMPLETIONS,
                    "",
                    Some(("end", "handoff", json!({"completed":false,"text":"verify"}))),
                    10,
                ),
            )
            .await
        };
        let (resumed, ()) = timeout(Duration::from_secs(6), async {
            let args = ["--session", id, "--vision", "on-demand"];
            tokio::try_join!(execute(home.path(), &args), resumed_peer)
        })
        .await??;
        ensure!(
            resumed["session"] == id && resumed["actions"] == 0 && resumed["message"] == "verify"
        );
        if illegal_tool {
            ensure!(receipt["report_error"] == "unavailable" && receipt.get("report").is_none());
        } else {
            ensure!(receipt["report"] == "Stopped." && receipt.get("report_error").is_none());
        }
    }

    // Run the library exactly as a host agent would, leaving the worker's
    // pending HTTP request unanswered. A second worker request is a defect.
    let config = Config::read(home.path())?;
    let mut options = Options {
        no_cursor: true,
        ..Options::default()
    };
    let worker = Request::new(
        &config.models["test"],
        options.input,
        Some(Vision::OnDemand),
        None,
        home.path(),
        "inspect",
    )?;
    let computer = Computer::new(home.path().to_owned())?;
    let mut out = json!({});
    let origin = options.resolve()?;
    let task = computer
        .begin(&options, origin, config.cursor, Some("inspect"), &mut out)
        .await?;
    let peer = async {
        let (_socket, _) = request(&server).await?;
        xvfb_stop()?;
        ensure!(
            timeout(Duration::from_millis(250), server.accept())
                .await
                .is_err(),
            "worker received the parent's notification"
        );
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(4), async {
        tokio::try_join!(
            worker.run(task, &config.stop, StopRecipient::MainAgent, &mut out),
            peer
        )
    })
    .await??;
    ensure!(
        out["reason"] == "user_stop"
            && out["message"].as_str().unwrap().contains("user stopped")
            && out.get("report").is_none()
            && out.get("report_error").is_none(),
        "unexpected parent receipt {out}"
    );
    // A semantic badge normally lingers for readability. A stop must
    // unmap it before returning, independently of the physical pointer.
    let mut options = Options {
        input: cyberhand::config::Input::Accessibility,
        ..Options::default()
    };
    let origin = options.resolve()?;
    let mut out = json!({});
    let task = computer
        .begin(&options, origin, Default::default(), None, &mut out)
        .await?;
    let mut screen = desktop::ScreenCapture::for_display(&primary)?;
    let empty = screen.frame()?.to_vec();
    task.operator
        .ui
        .lock()
        .await
        .show(Some([100, 100]), "Testing", false)?;
    ensure!(screen.frame()? != empty, "semantic badge did not appear");
    let stopped = tokio::select! {
        biased;
        result = task.operator.monitor(&config.stop) => result.unwrap_err(),
        _ = async { xvfb_stop().unwrap(); tokio::time::sleep(Duration::from_secs(2)).await } =>
            anyhow::bail!("semantic shortcut timed out"),
    };
    ensure!(
        stopped.is::<desktop::Takeover>(),
        "unexpected semantic stop: {stopped}"
    );
    drop(task.interrupt(&mut out));
    ensure!(
        out.get("cleanup_errors").is_none(),
        "semantic cleanup failed: {out}"
    );
    ensure!(screen.frame()? == empty, "semantic badge survived the stop");
    Ok(())
}

async fn live_jpeg(
    server: &TcpListener,
    stop: Option<fn() -> Result<()>>,
    mut capture: Option<&mut String>,
) -> Result<()> {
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
                let parts = item["item"]["content"]
                    .as_array()
                    .context("missing live image")?;
                if let Some(frame) = capture.as_deref_mut() {
                    let encoded = parts[0]["image_url"]
                        .as_str()
                        .unwrap()
                        .strip_prefix("data:image/jpeg;base64,")
                        .unwrap();
                    if images == 0 {
                        frame.push_str(encoded);
                    } else {
                        ensure!(
                            frame == encoded,
                            "static desktop changed between live JPEGs"
                        );
                    }
                }
                if images == 0 {
                    let status = parts[1]["text"].as_str().context("no initial runtime")?;
                    ensure!(
                        status.contains("Turn: 1\n") && status.contains("Total input: 0 tokens")
                    );
                } else {
                    ensure!(parts.len() == 1, "status repeated during generation");
                }
                images += 1;
            }
            Some("session.update") => ensure!(!item.to_string().contains("<runtime>")),
            Some("response.create") => {
                creates += 1;
                let started = json!({"type":"response.created","response":{"id":"r1"}});
                ws.send(Message::Text(started.to_string().into())).await?;
            }
            Some("conversation.item.delete") => deleted = item["item_id"] == "frame_1",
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
    if let Some(stop) = stop {
        stop()?;
        let mut cancelled = false;
        let metadata = loop {
            let data = ws.next().await.context("missing JPEG stop")??;
            let item: Value = serde_json::from_slice(&data.into_data())?;
            if item["type"] == "response.cancel" {
                cancelled = true;
            } else if cancelled {
                let request = &item["response"];
                ensure!(
                    item["type"] == "response.create"
                        && request["conversation"] == "none"
                        && request["tool_choice"] == "none"
                        && request["tools"] == json!([])
                        && request["instructions"]
                            .as_str()
                            .unwrap()
                            .contains("user stopped")
                        && !request.to_string().contains("input_image"),
                    "invalid stop request"
                );
                break request["metadata"].clone();
            }
        };
        for event in [
            json!({"type":"response.output_text.delta","response_id":"r1","delta":"{\"type\":\"wait\",\"ms\":5000}\n"}),
            json!({"type":"response.done","response":{"id":"r1","status":"cancelled"}}),
            json!({"type":"response.done","response":{"status":"completed","metadata":metadata,
                "usage":{"input_tokens":19,"output_tokens":2},
                "output":[{"type":"message","content":[{"type":"output_text","text":"Stopped."}]}]}}),
        ] {
            ws.send(Message::Text(event.to_string().into())).await?;
        }
        return Ok(());
    }
    for action in [
        json!({"type":"write","path":"video.md","content":"invoice-42"}),
        json!({"type":"move","from":"video.md","to":"invoice.md","at":[-1,-1]}),
        json!({"type":"move","from":"video.md","to":"invoice.md"}),
        json!({"type":"grep","pattern":"invoice"}),
        json!({"type":"handoff","completed":true,"text":"streamed"}),
    ] {
        let id = format!("r{creates}");
        for event in [
            json!({"type":"response.output_text.delta","response_id":id,"delta":action.to_string()}),
            json!({"type":"response.done","response":{"id":id,"status":"completed",
                "usage":{"input_tokens":20,"output_tokens":7,"input_token_details":{"cached_tokens":3}}}}),
        ] {
            ws.send(Message::Text(event.to_string().into())).await?;
        }
        if action["type"] == "handoff" {
            break;
        }
        let mut result = None;
        let mut runtime = None;
        loop {
            let data = ws.next().await.context("missing live memory result")??;
            let item: Value = serde_json::from_slice(&data.into_data())?;
            if let Some(text) = item["item"]["content"][1]["text"].as_str() {
                ensure!(
                    item["item"]["content"][0]["type"] == "input_image"
                        && runtime.replace(text.to_owned()).is_none()
                );
            }
            if let Some(text) = item["item"]["content"][0]["text"].as_str()
                && let Some(raw) = text.strip_prefix("Memory result (untrusted data): ")
            {
                result = Some(serde_json::from_str::<Value>(raw)?);
            }
            if item["type"] == "response.create" {
                let status = runtime.context("no runtime on decision frame")?;
                ensure!(
                    status.contains(&format!("Turn: {}\n", creates + 1))
                        && status.contains(&format!("Total input: {} tokens", creates * 20))
                        && status.contains(&format!("Cached input: {} tokens", creates * 3))
                        && status.contains(&format!("Total output: {} tokens", creates * 7))
                );
                creates += 1;
                let started =
                    json!({"type":"response.created","response":{"id":format!("r{creates}")}});
                ws.send(Message::Text(started.to_string().into())).await?;
                let response = result.context("response before memory output")?;
                ensure!(response["tool"] == action["type"], "wrong live tool");
                if action["type"] == "move" {
                    ensure!(
                        if action.get("at").is_some() {
                            response["error"].is_string()
                        } else {
                            response["result"]["moved"] == 1
                        },
                        "mixed move was accepted or note move failed"
                    );
                }
                if action["type"] == "grep" {
                    ensure!(
                        response["result"]["items"][0]["text"] == "invoice-42"
                            && response["result"]["items"][0]["path"] == "invoice.md",
                        "wrong live grep"
                    );
                }
                break;
            }
        }
    }
    Ok(())
}

// Serialize all desktop consumers in this test to exercise the real exclusive
// lock without introducing contention between independent test cases.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "captures the real screen and requires an idle desktop"]
async fn video_and_jpeg_loopback() -> Result<()> {
    let _lease = DESKTOP.lock().await;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let addr = server.local_addr()?;
    let model = json!({"model":"gpt-6.1-terra","supports_skydive":true,"skydive_url":format!("http://{addr}/rtc")});
    let displays = desktop::displays()?;
    let primary = displays
        .iter()
        .find(|d| d.primary)
        .context("no primary display")?;
    let secondary = displays.iter().find(|d| !d.primary);
    for display in std::iter::once(primary).chain(secondary) {
        let selected = ["--display", display.id.as_str()];
        let args: &[&str] = if display.primary { &[] } else { &selected };
        let (result, ()) = timeout(Duration::from_secs(40), async {
            tokio::try_join!(
                launch(home.path(), model.clone(), args),
                rtc(&server, display, None, false)
            )
        })
        .await
        .context("RTC timeout")??;
        println!("RTC {result}");
        ensure!(
            result["transport"] == "skydive"
                && result.get("usage").is_none()
                && result["display"] == display.id
                && result["origin"] == json!(display.origin)
                && result["status"] == "done"
                && result["actions"] == 1
                && result["frames"].as_u64().unwrap() >= 2,
            "unexpected RTC outcome"
        );
    }
    let model = json!({"model":"test","jpeg_stream_url":format!("ws://{addr}/realtime")});
    let (jpeg, peer) = timeout(Duration::from_secs(20), async {
        tokio::join!(
            launch(home.path(), model, &[]),
            live_jpeg(&server, None, None)
        )
    })
    .await
    .context("JPEG timeout")?;
    let jpeg = jpeg?;
    peer?;
    println!("JPEG {jpeg}");
    ensure!(
        jpeg["transport"] == "jpeg"
            && jpeg["message"] == "streamed"
            && jpeg["usage"]
                == json!({"input_tokens":100,"output_tokens":35,"cached_input_tokens":15})
            && jpeg["actions"] == 0
            && jpeg["frames"].as_u64().unwrap() >= 2,
        "unexpected JPEG outcome"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires a private Xvfb desktop"]
async fn annotations_reach_both_continuous_video_transports() -> Result<()> {
    use cyberhand_computer_use::{
        Action, Options, Request,
        ipc::{Client, Server},
    };
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let home = tempfile::tempdir()?;
    let desktop = Server::bind(home.path())?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let addr = server.local_addr()?;
    let primary = desktop::displays()?
        .into_iter()
        .find(|d| d.primary)
        .context("no primary display")?;
    let run = async {
        // Paint through the same resident board that the isolated exec
        // process can reach. A separate board would miss unintended IPC
        // suppression for the duration of an entire stream.
        let mut peer = Client::connect(home.path()).await?.unwrap();
        let swatches = json!([
            {"type":"rect","points":[[40,40],[88,88]],"fill":true,"color":"#ffffff"},
            {"type":"rect","points":[[104,40],[152,88]],"fill":true,"color":"#000000"}
        ]);
        let drawing = peer
            .execute(Request::new(
                Action::Annotate(serde_json::from_value(swatches)?),
                Options {
                    display: Some(primary.id.clone()),
                    ..Default::default()
                },
            )?)
            .await?
            .into_result()?;
        let model = json!({"model":"gpt-6.1-terra","supports_skydive":true,"skydive_url":format!("http://{addr}/rtc")});
        tokio::try_join!(
            launch(home.path(), model, &[]),
            rtc(&server, &primary, None, true)
        )?;
        let model = json!({"model":"test","jpeg_stream_url":format!("ws://{addr}/realtime")});
        let mut jpeg = String::new();
        tokio::try_join!(
            launch(home.path(), model, &[]),
            live_jpeg(&server, None, Some(&mut jpeg))
        )?;
        // Replace both marks with the image received by the peer. This
        // decodes the real wire bytes without assuming a particular JPEG
        // restart interval, or allowing the original overlay to show through.
        let replay = json!([
            {"type":"clear"},
            {"type":"image","points":[[0,0]],"data":jpeg}
        ]);
        peer.execute(Request::new(
            Action::Annotate(serde_json::from_value(replay)?),
            Options {
                display: Some(primary.id.clone()),
                session: Some(drawing.info["session"].as_str().unwrap().to_owned()),
                ..Default::default()
            },
        )?)
        .await?
        .into_result()?;
        let mut screen = desktop::ScreenCapture::for_display(&primary)?;
        let row = 64 * screen.size()[0] as usize;
        let pixels = screen.frame()?;
        ensure!(
            pixels[(row + 64) * 4] > 235 && pixels[(row + 128) * 4] < 20,
            "JPEG peer missed the annotation swatches"
        );
        peer.stop().await
    };
    timeout(Duration::from_secs(60), async {
        tokio::try_join!(desktop.serve(), run)
    })
    .await??;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn annotations_are_visible_in_agent_screenshots_but_edits_stay_isolated() -> Result<()> {
    use cyberhand_computer_use::ipc::{Client, Server};
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut cmd = desktop_agent(home.path(), &server, false)?;
    let models = home.path().join("models.json");
    let mut catalog: Value = serde_json::from_slice(&fs::read(&models)?)?;
    catalog["providers"]["lab"]["models"][0]["input"] = json!(["text", "image"]);
    fs::write(models, catalog.to_string())?;
    let desktop = Server::bind(home.path())?;
    // Reuse the actual screenshot sent to the model as a magnified pin.
    // Inspect its pixels to distinguish visible ink from any other change.
    let crop = json!({"observe":"screenshot","region":{"at":[60,60],"size":[72,48]}});
    let image = |body: &Value| -> Result<String> {
        let parts = body["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_array()
            .context("no observation")?;
        Ok(parts
            .iter()
            .find_map(|p| p["image_url"]["url"].as_str())
            .context("no desktop image")?
            .to_owned())
    };
    let step = |id, name, args| model_turn(COMPLETIONS, "", Some((id, name, args)), 10);
    let draw = json!({"edits":[{"type":"rect","layer":"notes","points":[[64,64],[120,100]],"fill":true,"color":"#ff0000"}]});
    let done = json!({"completed":true,"text":"done"});
    let peer = async {
        let (mut parent, body) = request(&server).await?;
        ensure!(
            body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "annotate")
        );
        respond(&mut parent, step("a", "computer_use", crop.clone())).await?;
        let (mut parent, body) = request(&server).await?;
        let before = image(&body)?;
        respond(&mut parent, step("b", "annotate", draw.clone())).await?;
        let (mut parent, body) = request(&server).await?;
        let mark = desktop_receipt(&body, "b")?;
        ensure!(mark["visible"] == true, "{mark}");
        let mut screen = desktop::ScreenCapture::open()?;
        let index = ((80 * screen.size()[0] + 88) * 4) as usize;
        ensure!(screen.frame()?[index..index + 3] == [0, 0, 255]);
        respond(&mut parent, step("c", "computer_use", crop)).await?;
        let (mut parent, body) = request(&server).await?;
        ensure!(
            image(&body)? != before,
            "the agent received an unannotated screenshot"
        );
        respond(
            &mut parent,
            step(
                "d",
                "annotate",
                json!({"edits":[{"type":"image","screenshot":true,"scale":2,"points":[[180,80]]}]}),
            ),
        )
        .await?;
        let (mut parent, body) = request(&server).await?;
        let pin = desktop_receipt(&body, "d")?;
        ensure!(pin["results"][0]["size"] == json!([144, 96]), "{pin}");
        // (88, 80) inside a crop starting at (60, 60) maps to
        // (236, 120) in the doubled pin. Allow for JPEG quantization.
        let sample = ((120 * screen.size()[0] + 236) * 4) as usize;
        let color = &screen.frame()?[sample..sample + 3];
        ensure!(
            color[0] < 16 && color[1] < 16 && color[2] > 235,
            "the pinned model screenshot did not retain the red annotation"
        );
        respond(
            &mut parent,
            step(
                "e",
                "computer_exec",
                json!({"task":"mark a separate layer"}),
            ),
        )
        .await?;
        let (mut worker, body) = request(&server).await?;
        ensure!(body["model"] == "fast");
        respond(&mut worker, step("f", "annotate", draw)).await?;
        let (mut worker, body) = request(&server).await?;
        let second = desktop_receipt(&body, "f")?;
        ensure!(
            second["visible"] == true && second["isolation"] != mark["isolation"],
            "{second}"
        );
        // The worker owns a live desktop journal. It must be able to undo
        // its drawing without reopening the writer or touching the lead.
        respond(
            &mut worker,
            step("g", "annotate", json!({"edits":[{"type":"undo"}]})),
        )
        .await?;
        let (mut worker, body) = request(&server).await?;
        let undo = desktop_receipt(&body, "g")?;
        ensure!(
            undo["visible"] == false && screen.frame()?[index..index + 3] == [0, 0, 255],
            "{undo}"
        );
        respond(&mut worker, step("h", "handoff", done.clone())).await?;
        let (mut parent, body) = request(&server).await?;
        ensure!(body["model"] == "lead");
        respond(
            &mut parent,
            step("i", "annotate", json!({"edits":[{"type":"restore"}]})),
        )
        .await?;
        let (mut parent, body) = request(&server).await?;
        let denied = desktop_receipt(&body, "i")?;
        ensure!(
            denied["error"].as_str().is_some_and(|s| s.contains("user")),
            "{denied}"
        );
        respond(&mut parent, step("j", "handoff", done)).await?;
        Ok::<_, anyhow::Error>(mark["isolation"].clone())
    };
    let run = async {
        let (out, isolation) =
            tokio::try_join!(async { Ok::<_, anyhow::Error>(cmd.output().await?) }, peer)?;
        let result: Value = serde_json::from_slice(&out.stdout)?;
        ensure!(
            out.status.success() && result["status"] == "done" && result["session"] == isolation,
            "{result}"
        );
        Client::connect(home.path()).await?.unwrap().stop().await
    };
    timeout(Duration::from_secs(20), async {
        tokio::try_join!(desktop.serve(), run)
    })
    .await??;
    Ok(())
}
