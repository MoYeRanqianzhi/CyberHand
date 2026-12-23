//! Opt-in desktop integration. The CLI sends a real screen only to a local
//! mock peer. Keyboard integration runs only on a verified, private Xvfb.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::desktop::{self, Display};
use futures_util::{SinkExt, StreamExt};
use openh264::{decoder::Decoder, formats::YUVSource};
use peer_webrtc::{
    api::{APIBuilder, media_engine::MediaEngine},
    data_channel::data_channel_init::RTCDataChannelInit,
    peer_connection::sdp::session_description::RTCSessionDescription,
    rtp::{codecs::h264::H264Packet, packetizer::Depacketizer},
};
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
    let exe = env::var_os("CYBERHAND_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
    let mut cmd = Command::new(exe);
    cmd.env_remove("CYBERHAND_SESSION")
        .env("PATH", "")
        .env("CYBERHAND_HOME", home)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .args(["exec", "--no-cursor"])
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.args(args);
    let out = cmd.arg(task).output().await?;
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
    let (socket, _, bytes) = post(server).await?;
    Ok((socket, serde_json::from_slice(&bytes)?))
}

// The test issuer accepts form bodies while signaling uses JSON. Keep
// headers separate from the payload to check the selected grant on each
// call without putting it in the peer's conversation state.
async fn post(server: &TcpListener) -> Result<(TcpStream, String, Vec<u8>)> {
    let (socket, _) = server.accept().await?;
    let mut reader = BufReader::new(socket);
    let mut n = 0;
    let mut headers = String::new();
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
        headers.push_str(&line);
    }
    ensure!((1..64 << 20).contains(&n), "unexpected body length");
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes).await?;
    Ok((reader.into_inner(), headers, bytes))
}

async fn respond(socket: &mut TcpStream, value: Value) -> Result<()> {
    let text = value.to_string();
    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{text}",text.len()).as_bytes()).await?;
    Ok(())
}

// These tests each launch the real CLI and share the physical input lease.
static DESKTOP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
        "models":[{"id":"test","input":["text","image"],"efforts":["low","high"],"default_effort":"low"}]}}});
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
                ensure!(
                    body["tools"][0]["function"]["name"] == "computer",
                    "missing computer tool"
                );
                ensure!(
                    !body.to_string().contains("data:image"),
                    "unexpected screenshot"
                );
                let messages = body["messages"].as_array().context("missing prompt")?;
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
                    json!({"choices":[{"message":message,"finish_reason":stop}]}),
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
            tokio::try_join!(execute(home.path(), &["--effort", "high"]), peer)
        })
        .await??;
        assert_eq!(result["frames"], 0);
        if scenario == "complete" {
            assert_eq!(result["status"], "done", "{result}");
            assert_eq!(result["actions"], 18);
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
                let messages = body["messages"].as_array().unwrap();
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
            "models":[{"id":"test","input":["text","image"]}]}}});
        fs::write(home.path().join("models.json"), models.to_string())?;
        fs::write(
            home.path().join("config.json"),
            r#"{"exec":{"model":"lab/test","vision":"on-demand"}}"#,
        )?;
        let peer = async {
            for i in 0..4 {
                let (mut socket, body) = request(&server).await?;
                let data = body.to_string();
                ensure!(!data.contains("data:image"));
                if i != 0 {
                    ensure!(
                        data.matches("only-delivery").count() == 2,
                        "missing or duplicate receipt"
                    );
                    ensure!(data.matches("No function was called").count() == i - 1);
                }
                let answer = match i {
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
                if i == 3 || i == 5 {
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
        let messages = body["messages"].as_array().unwrap();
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
        let messages = body["messages"].as_array().unwrap();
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
            let messages = body["messages"].as_array().unwrap();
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
    let model = json!({"model":"test","base_url":format!("http://{}/v1",server.local_addr()?)});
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
                100,
            ),
        )
        .await?;
        let (mut socket, body) = request(&server).await?;
        ensure!(!body.to_string().contains("data:image"));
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
        let messages = body["messages"].as_array().context("missing messages")?;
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
            ensure!(data["tool"] == prev, "wrong response");
            let value = &data["result"];
            let valid = match prev {
                "write" => value["written"] == true,
                "edit" => value["edited"] == true,
                "move" if steps[i - 1].1.get("at").is_some() => data["error"].is_string(),
                "move" => value["moved"] == 1,
                "glob" => value["items"] == json!(["archive/a.md"]),
                "grep" if !resume => data["error"].is_string(),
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

type Frame = (String, u32, Option<(Vec<u8>, usize)>);
type VoiceTrack =
    peer_webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

struct Peer {
    session: Value,
    pc: peer_webrtc::peer_connection::RTCPeerConnection,
    dc: Arc<peer_webrtc::data_channel::RTCDataChannel>,
    rx: mpsc::Receiver<Value>,
    binary: mpsc::Receiver<Vec<u8>>,
    video: mpsc::Receiver<Frame>,
    audio: mpsc::Receiver<peer_webrtc::rtp::packet::Packet>,
    system: mpsc::Receiver<peer_webrtc::rtp::packet::Packet>,
    speaker: Option<Arc<VoiceTrack>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Offer {
    Desktop,
    Call,
    SignedIn {
        model: &'static str,
        token: &'static str,
    },
    Assigned,
    Dual,
    Mixed,
    Pictures,
    ReceiveOnly,
    WrongSession,
    WrongHistory,
    WrongRevision,
}

async fn answer(server: &TcpListener, offer_kind: Offer) -> Result<Peer> {
    let call = offer_kind != Offer::Desktop;
    let return_audio = call && offer_kind != Offer::ReceiveOnly;
    let mut media = MediaEngine::default();
    media.register_default_codecs()?;
    let mut settings = peer_webrtc::api::setting_engine::SettingEngine::default();
    settings.set_include_loopback_candidate(true);
    settings.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    let pc = APIBuilder::new()
        .with_setting_engine(settings)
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
                let id = if offer_kind == Offer::WrongSession {
                    "other"
                } else {
                    "loop"
                };
                let mut event = json!({"type":"session.created","session":{"id":id}});
                if offer_kind == Offer::WrongHistory {
                    event["session"]["history"] = json!({"id":"not-the-offered-archive"});
                } else if offer_kind == Offer::WrongRevision {
                    event["session"]["state_revision"] = json!(7);
                }
                // A rejected offer can close before this callback runs.
                let _ = dc.send_text(event.to_string()).await;
            }
        })
    }));
    let (events, rx) = mpsc::channel(16);
    let (frames, binary) = mpsc::channel(16);
    dc.on_message(Box::new(move |msg| {
        if msg.is_string {
            let _ = events.try_send(serde_json::from_slice::<Value>(&msg.data).unwrap());
        } else {
            let _ = frames.try_send(msg.data.to_vec());
        }
        Box::pin(async {})
    }));
    let (frames, video) = mpsc::channel(8);
    let (packets, audio) = mpsc::channel(64);
    let (system_packets, system) = mpsc::channel(64);
    pc.on_track(Box::new(move |track, _, _| {
        let frames = frames.clone();
        let packets = if track.id() == "system-audio" {
            system_packets.clone()
        } else {
            packets.clone()
        };
        // The callback holds a single lock across all tracks. Returning
        // immediately lets the other receiver start while this one reads.
        tokio::spawn(async move {
            let codec = track.codec().capability.mime_type;
            if codec.eq_ignore_ascii_case("audio/opus") {
                while let Ok((p, _)) = track.read_rtp().await {
                    let _ = packets.try_send(p);
                }
                return;
            }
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
                    if offer_kind == Offer::Pictures {
                        first = Some((H264Packet::default(), Vec::new()));
                        expected = None;
                        gaps = 0;
                    }
                }
            }
        });
        Box::pin(async {})
    }));
    let (mut socket, headers, bytes) = post(server).await?;
    let offer: Value = serde_json::from_slice(&bytes)?;
    if let Offer::SignedIn { token, .. } = offer_kind {
        ensure!(
            headers
                .lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("authorization: Bearer {token}")))
        );
        ensure!(!offer.to_string().contains(token));
    }
    ensure!(
        offer["session"]["type"] == "skydive"
            && (match offer_kind {
                Offer::Assigned => offer["session"].get("model").is_none(),
                Offer::SignedIn { model, .. } => offer["session"]["model"] == model,
                _ => offer["session"]["model"] == "gpt-6.1-terra",
            })
            && offer["session"]["context"]
                .as_str()
                .is_some_and(|s| s.contains("@memory"))
            && offer["transport"]["dcid"] == 0,
        "wrong bootstrap"
    );
    let sdp = offer["transport"]["sdp"].as_str().unwrap();
    let secondary = matches!(offer_kind, Offer::Dual | Offer::Mixed);
    ensure!(
        sdp.matches("m=audio").count() == usize::from(call) + usize::from(secondary)
            && sdp.contains("system-audio") == secondary,
        "unexpected system audio offer"
    );
    ensure!(
        sdp.contains("a=sendonly")
            && sdp.contains("H264/90000")
            && sdp.contains("m=audio") == call
            && (!call || sdp.contains("opus/48000/2") && sdp.contains("a=sendrecv")),
        "wrong media"
    );
    ensure!(
        !offer.to_string().contains("prior-private-request"),
        "prior history leaked"
    );
    // Bind the return track before applying the offer. A receiver-only
    // transceiver created for the offer has no matching initial track ID.
    let speaker = if return_audio {
        let track = Arc::new(VoiceTrack::new(
            peer_webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability {
                mime_type: "audio/opus".into(),
                channels: 2,
                clock_rate: 48000,
                ..Default::default()
            },
            "reply".into(),
            "test".into(),
        ));
        let sender = pc.add_track(track.clone()).await?;
        tokio::spawn(async move { while sender.read_rtcp().await.is_ok() {} });
        Some(track)
    } else {
        None
    };
    pc.set_remote_description(RTCSessionDescription::offer(sdp.into())?)
        .await?;
    if offer_kind == Offer::Mixed {
        let mid = sdp
            .split("\r\nm=")
            .filter(|m| m.starts_with("audio "))
            .nth(1)
            .and_then(|m| m.lines().find_map(|l| l.strip_prefix("a=mid:")))
            .context("missing second audio mid")?;
        let tr = pc
            .get_transceivers()
            .await
            .into_iter()
            .find(|t| t.mid().as_deref() == Some(mid))
            .context("missing second audio transceiver")?;
        tr.set_direction(peer_webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection::Inactive).await;
    }
    let mut gathered = pc.gathering_complete_promise().await;
    pc.set_local_description(pc.create_answer(None).await?)
        .await?;
    gathered.recv().await;
    let local = pc.local_description().await.unwrap();
    // The data channel also has a direction. It says nothing about the
    // microphone or speaker. Check the audio media section in isolation.
    let audio_sdp = local.sdp.split("\r\nm=").find(|m| m.starts_with("audio "));
    let expected = if return_audio {
        "a=sendrecv"
    } else {
        "a=recvonly"
    };
    ensure!(
        audio_sdp.is_some() == call && audio_sdp.is_none_or(|m| m.lines().any(|l| l == expected)),
        "peer did not negotiate the expected audio direction"
    );
    respond(
        &mut socket,
        json!({"session":{"id":"loop"},"transport":{"type":"answer","sdp":local.sdp}}),
    )
    .await?;
    Ok(Peer {
        session: offer["session"].clone(),
        pc,
        dc,
        rx,
        binary,
        video,
        audio,
        system,
        speaker,
    })
}

async fn rtc(
    server: &TcpListener,
    display: &Display,
    stop: Option<fn() -> Result<()>>,
) -> Result<()> {
    let Peer {
        pc,
        dc,
        mut rx,
        mut video,
        ..
    } = answer(server, Offer::Desktop).await?;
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
    let decoded = Decoder::new()?
        .decode(&picture)
        .with_context(|| {
            format!(
                "decoding first {width}×{height} picture ({} bytes)",
                picture.len()
            )
        })?
        .context("invalid first H.264 picture")?
        .dimensions();
    ensure!(decoded == (width, height), "wrong video size: {decoded:?}");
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
        json!({"type":"computer.commands","updates":[
            {"id":"inspect","op":"ready","command":{"type":"computer.inspect"}}
        ]})
        .to_string(),
    )
    .await?;
    let inspected = rx.recv().await.context("missing inspection")?;
    let output = &inspected["results"][0]["output"];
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
        let updates = json!([{"op":"begin","id":"same"},{"op":"delta","id":"same","append":"preview"},ready,{"op":"cancelled","id":"cancelled"},rejected]);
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

// A real WebRTC connection, but synthetic microphone and speaker. No
// audio hardware, external service, user input or physical actions.
mod skydive_call {
    use super::*;
    use cyberhand::{
        agent::{
            Options,
            duplex::{self, Device},
            interaction::{Control, Event, Interaction},
        },
        config::Config,
        session::Session,
    };
    use peer_webrtc::media::Sample;
    use std::task::{Context as TaskContext, Poll};
    use tokio::time::Interval;

    struct Headset {
        clock: Option<Interval>,
        events: mpsc::UnboundedSender<&'static str>,
    }

    impl Device for Headset {
        fn start(&mut self) -> Result<()> {
            assert!(self.clock.is_none());
            let mut clock = tokio::time::interval(Duration::from_millis(40));
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            self.clock = Some(clock);
            self.events.send("opened")?;
            Ok(())
        }

        fn stop(&mut self) {
            if self.clock.take().is_some() {
                let _ = self.events.send("closed");
            }
        }

        fn poll(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<Option<[u8; 1280]>>> {
            std::task::ready!(self.clock.as_mut().unwrap().poll_tick(cx));
            Poll::Ready(Ok(Some(std::array::from_fn(|i| {
                let angle = (i / 2) as f32 * std::f32::consts::TAU / 40.;
                ((angle.sin() * 12000.) as i16).to_le_bytes()[i % 2]
            }))))
        }
        fn play(&mut self, pcm: Vec<u8>) -> Result<()> {
            assert_eq!(pcm.len(), 960);
            assert!(
                pcm.as_chunks::<2>()
                    .0
                    .iter()
                    .any(|&x| i16::from_le_bytes(x).unsigned_abs() > 1000)
            );
            self.events.send("playing")?;
            Ok(())
        }
        fn finish(&mut self) {
            self.events.send("drained").unwrap();
        }
        fn interrupt(&mut self) -> Option<Vec<u8>> {
            self.events.send("cut").unwrap();
            None
        }
        // WebRTC never fabricates item boundaries or replays local audio.
        fn buffer(&mut self) {
            unreachable!()
        }
        fn resume(&mut self) -> Vec<u8> {
            unreachable!()
        }
        fn speaking(&mut self, _: u64) -> Result<()> {
            unreachable!()
        }
        fn commit(&mut self, _: u64) -> Result<Vec<u8>> {
            unreachable!()
        }
    }

    fn setup(home: &Path, server: &TcpListener) -> Result<(Config, Options)> {
        configured(
            home,
            json!({
                "id":"gpt-6.1-terra","supports_skydive":true,
                "skydive_url":format!("http://{}/rtc",server.local_addr()?),
                "input":["text","live_video","live_audio"],"output":["text","live_audio"]
            }),
        )
    }

    fn configured(home: &Path, model: Value) -> Result<(Config, Options)> {
        let profile = format!("test/{}", model["id"].as_str().unwrap());
        let catalog = json!({"providers":{"test":{"models":[model]}}});
        fs::write(home.join("models.json"), catalog.to_string())?;
        let mut config = Config::read(home)?;
        config.cursor.enabled = Some(false);
        config.agent.model = profile;
        let mut log = Session::open(
            &home.join("agent"),
            None,
            false,
            String::new(),
            String::new(),
        )?;
        log.record("user", "prior-private-request")?;
        log.record("done", "prior-private-request")?;
        Ok((
            config,
            Options {
                session: Some(log.id.clone()),
                ..Default::default()
            },
        ))
    }

    #[tokio::test]
    async fn skydive_requires_a_separate_screen_grant_before_admission() -> Result<()> {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (_, ui) = Interaction::new(false, |_| panic!("unexpected admission"));
        let (events, mut rx) = mpsc::unbounded_channel();
        let result = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui,
            Box::new(Headset {
                clock: None,
                events,
            }),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("live screen"));
        assert!(rx.try_recv().is_err());
        assert!(
            timeout(Duration::from_millis(30), server.accept())
                .await
                .is_err()
        );
        Ok(())
    }

    fn discovery(home: &Path, server: &TcpListener) -> Result<(Config, Options)> {
        let (mut config, options) = setup(home, server)?;
        let model = config.models.get_mut(&config.agent.model).unwrap();
        model.kind = "skydive".into();
        model.skydive_url.clear();
        model.skydive_backend_url = format!("http://{}/backend", server.local_addr()?);
        Ok((config, options))
    }

    async fn lookup(server: &TcpListener) -> Result<(TcpStream, String)> {
        let (socket, _) = server.accept().await?;
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            ensure!(reader.read_line(&mut request).await? > 0 && request.len() < 8192);
        }
        let path = request.split_whitespace().nth(1).context("missing path")?;
        ensure!(
            request.starts_with("GET ")
                && !request.contains("private-request")
                && !request.to_ascii_lowercase().contains("authorization:")
        );
        Ok((reader.into_inner(), path.into()))
    }

    #[tokio::test]
    async fn skydive_probe_uses_only_discovery_and_usage() -> Result<()> {
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, _) = discovery(home.path(), &server)?;
        let probe = cyberhand::agent::skydive::account::probe(
            home.path(),
            &config.models[&config.agent.model],
        );
        let backend = async {
            for _ in 0..2 {
                let (mut socket, path) = lookup(&server).await?;
                let response = match path.as_str() {
                    "/backend/tbo/primary" => {
                        json!({"url":format!("http+skydive-v1://{}/rtc",server.local_addr()?),"model":"assigned"})
                    }
                    "/backend/wham/usage?source=skydive" => {
                        json!({"account":"private","skydive_rate_limit":{"allowed":true,"primary_window":{"used_percent":15}}})
                    }
                    _ => anyhow::bail!("unexpected route"),
                };
                respond(&mut socket, response).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (usage, ()) = timeout(Duration::from_secs(3), async {
            tokio::try_join!(probe, backend)
        })
        .await??;
        ensure!(!serde_json::to_string(&usage)?.contains("private"));
        ensure!(usage.limited == Some(false) && usage.primary.unwrap().used_percent == 15.);
        Ok(())
    }

    #[tokio::test]
    async fn skydive_discovery_cancels_or_denies_before_admission() -> Result<()> {
        for stop in [true, false] {
            let home = tempfile::tempdir()?;
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let (config, options) = discovery(home.path(), &server)?;
            let (control, ui) = Interaction::new(false, |_| panic!("unexpected admission"));
            let (events, mut rx) = mpsc::unbounded_channel();
            let client = duplex::skydive(
                home.path().into(),
                config,
                options,
                ui.with_live_screen(),
                Box::new(Headset {
                    clock: None,
                    events,
                }),
            );
            let backend = async {
                let (mut socket, path) = lookup(&server).await?;
                ensure!(path == "/backend/tbo/primary");
                if stop {
                    control.stop();
                    let mut buf = [0; 1];
                    ensure!(socket.read(&mut buf).await? == 0);
                } else {
                    socket
                        .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 7\r\n\r\nprivate")
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            let (result, checked) = timeout(Duration::from_secs(3), async {
                tokio::join!(client, backend)
            })
            .await?;
            checked?;
            if stop {
                ensure!(result?["reason"] == "user_stop");
            } else {
                assert_eq!(result.unwrap_err().to_string(), "Skydive access denied");
            }
            ensure!(rx.try_recv().is_err());
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires an isolated desktop and a local RTC peer"]
    async fn skydive_discovery_without_a_model_keeps_both_media_live() -> Result<()> {
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = discovery(home.path(), &server)?;
        let (control, ui) = admit();
        let (events, mut rx) = mpsc::unbounded_channel();
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui,
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let backend = async {
            let (mut socket, path) = lookup(&server).await?;
            ensure!(path == "/backend/tbo/primary" && rx.try_recv().is_err());
            respond(
                &mut socket,
                json!({"engine":{"url":format!("http+skydive-v1://{}/rtc",server.local_addr()?)}}),
            )
            .await?;
            let mut peer = answer(&server, Offer::Assigned).await?;
            ensure!(rx.recv().await == Some("opened"));
            ensure!(peer.video.recv().await.is_some() && peer.audio.recv().await.is_some());
            control.stop();
            ensure!(rx.recv().await == Some("closed"));
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (report, ()) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(client, backend)
        })
        .await??;
        ensure!(report["completed"] == true || report["reason"] == "user_stop");
        Ok(())
    }

    fn admit() -> (Control, Interaction) {
        let (control, ui) = Interaction::new(false, |event| {
            if let Event::Ready { accept, .. } = event {
                accept.send(Ok(())).unwrap();
            }
            Ok(())
        });
        (control, ui.with_live_screen())
    }

    struct SystemTone {
        clock: Option<Interval>,
        events: mpsc::UnboundedSender<&'static str>,
    }

    impl cyberhand::agent::skydive::SystemAudio for SystemTone {
        fn start(&mut self) -> Result<()> {
            ensure!(self.clock.is_none());
            self.clock = Some(tokio::time::interval(Duration::from_millis(40)));
            self.events.send("system opened")?;
            Ok(())
        }

        fn poll(&mut self, cx: &mut TaskContext<'_>) -> Poll<Result<[u8; 1280]>> {
            std::task::ready!(self.clock.as_mut().unwrap().poll_tick(cx));
            Poll::Ready(Ok(std::array::from_fn(|i| {
                let angle = (i / 2) as f32 * std::f32::consts::TAU / 20.;
                ((angle.sin() * 12000.) as i16).to_le_bytes()[i % 2]
            })))
        }

        fn stop(&mut self) {
            if self.clock.take().is_some() {
                let _ = self.events.send("system closed");
            }
        }
    }

    // Decode at the peer and measure the two source frequencies. Track
    // IDs alone cannot prove the mic stayed muted or mixing succeeded.
    async fn tones(
        packets: &mut mpsc::Receiver<peer_webrtc::rtp::packet::Packet>,
        mic: bool,
        system: bool,
    ) -> Result<()> {
        use opusic_c::{Channels, Decoder, SampleRate};
        while packets.try_recv().is_ok() {}
        let mut decoder = Decoder::new(Channels::Mono, SampleRate::Hz16000).unwrap();
        let mut levels = [0f32; 2];
        for index in 0..14 {
            let packet = packets.recv().await.context("missing audio track")?;
            let mut pcm = [0u16; 320];
            ensure!(
                decoder
                    .decode_to_slice(&packet.payload, &mut pcm, false)
                    .unwrap()
                    == 320
            );
            if index < 4 {
                continue;
            }
            for (i, cycle) in [40., 20.].into_iter().enumerate() {
                let mut x = 0.;
                let mut y = 0.;
                for (n, s) in pcm.iter().enumerate() {
                    let phase = n as f32 * std::f32::consts::TAU / cycle;
                    x += (*s as i16) as f32 * phase.sin();
                    y += (*s as i16) as f32 * phase.cos();
                }
                levels[i] += x.hypot(y) / 1600.;
            }
        }
        ensure!(
            (levels[0] > 1600.) == mic && (levels[1] > 1600.) == system,
            "wanted mic={mic}, system={system}, got {levels:?}"
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "uses only test tones and an isolated shared display"]
    async fn skydive_system_audio_is_separately_granted_and_can_mix_on_one_track() -> Result<()> {
        use cyberhand::agent::skydive::{Command, Event as CallEvent, Interface};
        let _lease = DESKTOP.lock().await;
        for kind in [Offer::Dual, Offer::Mixed] {
            let mixed = kind == Offer::Mixed;
            let home = tempfile::tempdir()?;
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let (config, options) = setup(home.path(), &listener)?;
            let (_control, ui) = admit();
            let (events, mut rx) = mpsc::unbounded_channel();
            let (tx, mut updates) = mpsc::unbounded_channel();
            let (controls, interface) =
                Interface::new(false, move |ev| tx.send(ev).ok().context("closed"));
            let interface = interface.with_system_audio(Box::new(SystemTone {
                clock: None,
                events: events.clone(),
            }));
            let client = duplex::skydive(
                home.path().into(),
                config,
                options,
                ui.with_skydive(interface),
                Box::new(Headset {
                    clock: None,
                    events,
                }),
            );
            let server = async {
                let mut peer = answer(&listener, kind).await?;
                ensure!(rx.recv().await == Some("system opened"));
                loop {
                    if let CallEvent::SystemAudio {
                        active,
                        mixed: shared,
                    } = updates.recv().await.context("missing system audio state")?
                    {
                        ensure!(active && shared == mixed);
                        break;
                    }
                }
                if mixed {
                    tones(&mut peer.audio, false, true).await?;
                    ensure!(peer.system.try_recv().is_err());
                } else {
                    tones(&mut peer.system, false, true).await?;
                    ensure!(peer.audio.try_recv().is_err());
                }
                controls.send(Command::Microphone(true))?;
                ensure!(rx.recv().await == Some("opened"));
                tones(&mut peer.audio, true, mixed).await?;
                if !mixed {
                    tones(&mut peer.system, false, true).await?;
                }
                controls.send(Command::SystemAudio(false))?;
                ensure!(rx.recv().await == Some("system closed"));
                while peer.system.try_recv().is_ok() {}
                tones(&mut peer.audio, true, false).await?;
                ensure!(peer.system.try_recv().is_err());
                controls.send(Command::Microphone(false))?;
                ensure!(rx.recv().await == Some("closed"));
                while peer.audio.try_recv().is_ok() {}
                controls.send(Command::SystemAudio(true))?;
                ensure!(rx.recv().await == Some("system opened"));
                if mixed {
                    tones(&mut peer.audio, false, true).await?;
                } else {
                    tones(&mut peer.system, false, true).await?;
                    ensure!(peer.audio.try_recv().is_err());
                }
                peer.dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"done","op":"ready","command":{"type":"computer.hangup"}}]}"#).await?;
                ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
                ensure!(rx.recv().await == Some("system closed"));
                peer.pc.close().await?;
                Ok::<_, anyhow::Error>(())
            };
            let (report, ()) = timeout(Duration::from_secs(15), async {
                tokio::try_join!(client, server)
            })
            .await
            .with_context(|| format!("audio timeout mixed={mixed}"))??;
            ensure!(report["completed"] == true);
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires an isolated desktop and a local RTC peer"]
    async fn skydive_opt_in_timing_and_pacing_leave_media_and_instructions_private() -> Result<()> {
        use cyberhand::agent::skydive::{Interface, Settings};
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let (mut config, options) = setup(home.path(), &listener)?;
        let model = config.models.get_mut(&config.agent.model).unwrap();
        model.efforts = vec!["low".into(), "medium".into()];
        model.default_effort = Some("medium".into());
        let sid = options.session.clone().unwrap();
        let (_control, ui) = admit();
        let (_actions, interface) = Interface::new(false, |_| Ok(()));
        let settings = Settings {
            instructions: "private preference".into(),
            action_interval_ms: 150,
            telemetry: true,
        };
        let (events, _rx) = mpsc::unbounded_channel();
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui.with_skydive(interface.with_settings(settings)?),
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let server = async {
            let mut peer = answer(&listener, Offer::Call).await?;
            ensure!(
                peer.session["computer"]["reasoning_effort"] == "medium"
                    && peer.session["context"]
                        .as_str()
                        .unwrap()
                        .contains("private preference")
                    && peer.session["frame_telemetry"] == true
            );
            let startup = peer.rx.recv().await.context("missing startup")?;
            ensure!(
                startup["type"] == "telemetry.report" && startup["records"][0]["type"] == "startup"
            );
            let dc = &peer.dc;
            peer.video.recv().await.context("no frame")?;
            dc.send_text(r#"{"type":"telemetry.frame","frame_id":"do not log","frame_token_totals":{"input_tokens":42,"output_tokens":null},"metrics":{"extra":"do not log"}}"#).await?;
            dc.send_text(r#"{"type":"computer.safety.started","check_id":"guardian"}"#)
                .await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            dc.send_text(
                r#"{"type":"computer.safety.finished","check_id":"guardian","outcome":"allowed"}"#,
            )
            .await?;
            let guard = peer.rx.recv().await.context("missing guardian timing")?;
            ensure!(
                guard["records"][0]["type"] == "guardian_wait"
                    && guard["records"][0]["data"]["check_id"] == "guardian"
            );
            let start = std::time::Instant::now();
            dc.send_text(json!({"type":"computer.commands","updates":[
                {"id":"one","op":"ready","command":{"type":"computer.move","x":22,"y":23}},
                {"id":"two","op":"ready","command":{"type":"computer.move","x":25,"y":26},"input_video_capture_ntp_ms":1}
            ]}).to_string()).await?;
            let results = peer.rx.recv().await.context("no command results")?;
            ensure!(
                results["results"][1]["status"] == "succeeded"
                    && start.elapsed() >= Duration::from_millis(150),
                "{results}"
            );
            let report = peer.rx.recv().await.context("missing telemetry")?;
            ensure!(
                report["type"] == "telemetry.report"
                    && report["records"].as_array().unwrap().len() == 2
            );
            ensure!(
                report["records"][1]["data"]["command_id"] == "two"
                    && report["records"][1]["data"]["execution_ms"]
                        .as_u64()
                        .is_some_and(|v| v >= 140)
            );
            let wire = report.to_string();
            ensure!(
                !wire.contains("preference")
                    && !wire.contains("do not log")
                    && !wire.contains("computer.move")
            );
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"done","op":"ready","command":{"type":"computer.hangup"}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["records"][0]["data"]["command_id"] == "done");
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (report, ()) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(client, server)
        })
        .await??;
        ensure!(
            report["skydive_frame"] == json!({"reports":1,"input_tokens":42}),
            "{report}"
        );
        let log = fs::read_to_string(home.path().join(format!("agent/sessions/{sid}.jsonl")))?;
        ensure!(!log.contains("do not log") && !log.contains("preference"));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires an idle desktop, no media may reach the loopback peer"]
    async fn skydive_refuses_incomplete_or_mismatched_calls_before_capture() -> Result<()> {
        let _lease = DESKTOP.lock().await;
        for (scenario, reason) in [
            (Offer::ReceiveOnly, "refused bidirectional audio"),
            (Offer::WrongSession, "unexpected Skydive session ID"),
            (Offer::WrongHistory, "Skydive history identity changed"),
            (Offer::WrongRevision, "Skydive state revision differs"),
        ] {
            let home = tempfile::tempdir()?;
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let (config, options) = setup(home.path(), &server)?;
            let (events, mut rx) = mpsc::unbounded_channel();
            let (_control, ui) = admit();
            let client = duplex::skydive(
                home.path().into(),
                config,
                options,
                ui,
                Box::new(Headset {
                    clock: None,
                    events,
                }),
            );
            let (result, peer) = timeout(Duration::from_secs(15), async {
                tokio::join!(client, answer(&server, scenario))
            })
            .await
            .context("rejected call did not close")?;
            let mut peer = peer?;
            peer.pc.close().await?;
            let error = result.unwrap_err();
            ensure!(format!("{error:#}").contains(reason), "{error:#}");
            ensure!(rx.try_recv().is_err(), "opened a microphone before consent");
            ensure!(peer.video.try_recv().is_err() && peer.audio.try_recv().is_err());
            ensure!(
                peer.rx.try_recv().is_err(),
                "sent data to the wrong session"
            );
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "captures the primary screen on an idle desktop to a local peer only"]
    async fn skydive_hangup_closes_both_media_and_control_during_a_wait() -> Result<()> {
        let _lease = DESKTOP.lock().await;
        for case in [
            "stop",
            "force-stop",
            "session.closed",
            "error",
            "disconnect",
            "blocked",
        ] {
            let home = tempfile::tempdir()?;
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let (config, options) = setup(home.path(), &server)?;
            let id = options.session.clone().unwrap();
            let (events, mut rx) = mpsc::unbounded_channel();
            let (control, ui) = admit();
            let client = duplex::skydive(
                home.path().into(),
                config,
                options,
                ui,
                Box::new(Headset {
                    clock: None,
                    events,
                }),
            );
            let peer = async {
                let mut peer = answer(&server, Offer::Call).await?;
                let (closed, mut done) = mpsc::channel(1);
                peer.dc.on_close(Box::new(move || {
                    let _ = closed.try_send(());
                    Box::pin(async {})
                }));
                ensure!(rx.recv().await == Some("opened"));
                ensure!(peer.video.recv().await.is_some());
                peer.dc.send_text(json!({"type":"computer.commands","updates":[
                    {"id":"wait","op":"ready","command":{"type":"computer.sleep","ms":10000}},
                    {"id":"tail","op":"ready","command":{"type":"computer.sleep","ms":1}}
                ]}).to_string()).await?;
                // Establish that the microphone remains live during the
                // wait and leave time for the client to consume the batch.
                while peer.audio.try_recv().is_ok() {}
                for _ in 0..4 {
                    ensure!(peer.audio.recv().await.is_some());
                }
                match case {
                    "stop" => control.stop(),
                    "force-stop" => control.force_stop(),
                    "disconnect" => peer.pc.close().await?,
                    "blocked" => {
                        peer.dc
                            .send_text(
                                json!({"type":"computer.safety.started","check_id":"a"})
                                    .to_string(),
                            )
                            .await?;
                        peer.dc.send_text(json!({"type":"computer.safety.finished","check_id":"a","outcome":"blocked"}).to_string()).await?;
                    }
                    _ => {
                        peer.dc.send_text(json!({"type":case}).to_string()).await?;
                    }
                }
                timeout(Duration::from_secs(2), async {
                    while let Some(event) = rx.recv().await {
                        if event == "closed" {
                            return Ok::<_, anyhow::Error>(());
                        }
                        ensure!(event == "cut" && case == "blocked");
                    }
                    anyhow::bail!("device dropped without stop")
                })
                .await
                .context("microphone outlived the call")??;
                if case != "disconnect" {
                    timeout(Duration::from_secs(2), done.recv())
                        .await
                        .context("peer never received close")?
                        .context("missing RTC close")?;
                    // Drain only datagrams already on the wire. A closed
                    // microphone must not be followed by new frames.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    while peer.audio.try_recv().is_ok() {}
                    while peer.video.try_recv().is_ok() {}
                    tokio::time::sleep(Duration::from_millis(160)).await;
                    ensure!(peer.audio.try_recv().is_err() && peer.video.try_recv().is_err());
                    peer.pc.close().await?;
                }
                while let Ok(event) = peer.rx.try_recv() {
                    ensure!(
                        case == "blocked"
                            && event["results"]
                                .as_array()
                                .is_some_and(|r| r.iter().all(|v| v["code"] == "cancelled")),
                        "late action or reconnect after hangup"
                    );
                }
                Ok::<_, anyhow::Error>(())
            };
            let (result, peer) = timeout(Duration::from_secs(15), async {
                tokio::join!(client, peer)
            })
            .await
            .with_context(|| format!("timed out on {case}"))?;
            peer.with_context(|| format!("teardown failed on {case}"))?;
            let local = matches!(case, "stop" | "force-stop");
            ensure!(
                result.is_ok() == local,
                "unexpected outcome on {case}: {result:?}"
            );
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            let records = log
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            let desktop = records
                .iter()
                .find(|e| e["role"] == "skydive")
                .context("missing call marker")?["details"]["desktop"]
                .as_str()
                .context("missing desktop journal ID")?;
            let journal =
                fs::read_to_string(home.path().join(format!("sessions/{desktop}.jsonl")))?;
            let end: Value = serde_json::from_str(journal.lines().last().unwrap())?;
            ensure!(end["role"] == if local { "interrupted" } else { "failed" });
            ensure!(
                !journal.contains("\"role\":\"action\""),
                "executed a stale command"
            );
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires isolated Xvfb and a system font"]
    async fn skydive_ink_only_replies_survive_task_boundaries_and_clear_on_hangup() -> Result<()> {
        use cyberhand::agent::skydive::{AnnotationKind, Command, Interface};
        let _lease = DESKTOP.lock().await;
        require_xvfb()?;
        let desktop = cyberhand_computer_use::desktop::Desktop::open()?;
        let sample = || -> Result<Vec<u8>> {
            let pixels = desktop.pixels()?;
            let offset = (60 * desktop.size()[0] as usize + 120) * 4;
            Ok(pixels[offset..offset + 3].to_vec())
        };
        let before = sample()?;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let (controls, interface) = Interface::new(true, |_| Ok(()));
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui.with_skydive(interface),
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let remote = async {
            let mut peer = answer(&server, Offer::Call).await?;
            ensure!(rx.recv().await == Some("opened"));
            peer.video.recv().await.context("no frame")?;
            // A partial pen is visible before ready but remains reversible.
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":1,"updates":[
                {"command_id":"p","op":"begin","command":{"type":"computer.ink","tool":"pen","color":"#ff8833","size":8}},
                {"command_id":"p","op":"delta","field":"points","append":["80,60",[200,60]]},
                {"command_id":"a","op":"ready","command":{"type":"computer.inspect"}}
            ]}).to_string()).await?;
            ensure!(
                peer.rx.recv().await.context("no inspection")?["results"][0]["status"]
                    == "succeeded"
            );
            ensure!(sample()? == [51, 136, 255] && controls.annotations().is_empty());
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":2,"updates":[
                {"command_id":"p","op":"cancelled"},
                {"command_id":"b","op":"ready","command":{"type":"computer.task.activate","task_id":42}},
                {"command_id":"c","op":"ready","command":{"type":"computer.ink","tool":"text1","points":["150,140"],"text":"Answer"}},
                {"command_id":"d","op":"ready","command":{"type":"computer.task.finish","task_id":42,"text":"Done"}},
                {"command_id":"e","op":"ready","command":{"type":"computer.canvas.list"}}
            ]}).to_string()).await?;
            let r = peer.rx.recv().await.context("missing task results")?;
            ensure!(
                r["results"].as_array().unwrap().len() == 4
                    && r["results"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|v| v["status"] == "succeeded"),
                "{r}"
            );
            ensure!(sample()? == before && r["results"][3]["output"]["active"] == "default");
            let ink = controls.annotations();
            // The task completion card sits above its free-form reply.
            // Dismissing the reply must keep the task label available.
            ensure!(
                ink.len() == 2 && ink.iter().all(|a| a.kind == AnnotationKind::Text),
                "{ink:?}"
            );
            ensure!(ink[1].region.at == [150, 140]);
            controls.send(Command::Remove(ink[1].id))?;
            timeout(Duration::from_secs(2), async {
                while controls.annotations() != ink[..1] {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .context("text removal also removed task label")?;
            // No RTP reply is necessary. A new request on this same peer
            // can erase earlier work and leave one visible stroke at exit.
            peer.dc
                .send_text(
                    json!({"type":"computer.label.updated","label_id":"task","title":"Next"})
                        .to_string(),
                )
                .await?;
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":3,"updates":[
                {"command_id":"f","op":"ready","command":{"type":"computer.annotations.clear"}},
                {"command_id":"g","op":"ready","command":{"type":"computer.line","from":[80,60],"to":[200,60],"color":"#fd7722"}}
            ]}).to_string()).await?;
            ensure!(
                peer.rx.recv().await.context("missing stroke receipt")?["results"][1]["status"]
                    == "succeeded"
            );
            ensure!(sample()? == [34, 119, 253]);
            let base = controls.annotations();
            ensure!(base.len() == 1 && base[0].kind == AnnotationKind::Shape);
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":4,"updates":[
                {"id":"top","op":"ready","command":{"type":"computer.ink","tool":"pen","points":[[90,60],[170,60]],"color":"#123456","size":8}},
                {"id":"pin","op":"ready","command":{"type":"computer.line","drawing_id":9,"from":[80,60],"to":[200,60],"color":"#fedcba"}}
            ]}).to_string()).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][1]["status"] == "succeeded");
            ensure!(sample()? == [186, 220, 254] && controls.annotations().len() == 3);
            peer.dc
                .send_text(r#"{"type":"annotations.clear","drawing_id":9}"#)
                .await?;
            peer.dc.send_text(r#"{"type":"computer.commands","batch_seq":5,"updates":[{"id":"read","op":"ready","command":{"type":"computer.canvas.list"}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["command_id"] == "read");
            let visible = controls.annotations();
            ensure!(visible.len() == 2 && visible[1] == base[0]);
            ensure!(sample()? == [86, 52, 18]);
            // A local dismissal must restore the pixels beneath the pen,
            // without signalling a global clear or interrupting speech.
            controls.send(Command::Remove(ink[0].id))?;
            controls.send(Command::Remove(visible[0].id))?;
            timeout(Duration::from_secs(2), async {
                while controls.annotations() != base || sample()? != [34, 119, 253] {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
            .context("single ink removal never became visible")??;
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":6,"updates":[
                        {"command_id":"h","op":"ready","command":{"type":"computer.hangup"}}
                    ]})
                    .to_string(),
                )
                .await?;
            ensure!(rx.recv().await == Some("closed"));
            ensure!(peer.rx.recv().await.context("no hangup")?["results"][0]["command_id"] == "h");
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (report, ()) = timeout(Duration::from_secs(35), async {
            tokio::try_join!(client, remote)
        })
        .await??;
        ensure!(
            report["completed"] == true
                && report["actions"] == 0
                && sample()? == before
                && controls.annotations().is_empty(),
            "{report}"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "requires isolated Xvfb, holds F8, Ctrl and the left button"]
    async fn skydive_interrupted_drag_and_untrusted_batch_never_replay() -> Result<()> {
        use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask};
        let _lease = DESKTOP.lock().await;
        let held = xvfb_f8()?;
        let (conn, root, _) = xvfb_key(0xffc5)?;
        let pointer = || Ok::<_, anyhow::Error>(conn.query_pointer(root)?.reply()?);
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui,
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let remote = async {
            let mut peer = answer(&server, Offer::Call).await?;
            ensure!(rx.recv().await == Some("opened"));
            let key =
                json!({"id":"f8","op":"ready","command":{"type":"computer.hold","character":"f8"}});
            // Even a valid first instruction must be rejected if a later
            // delta is malformed. No partial key transition may escape.
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":1,"updates":[key,
                        {"id":"bad","op":"delta","field":"points","append":"1,2"}
                    ]})
                    .to_string(),
                )
                .await?;
            ensure!(
                peer.rx.recv().await.context("missing nack")?["type"] == "computer.input.nack"
                    && !held()?
            );
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":2,"updates":[key,
                {"id":"mod","op":"ready","command":{"type":"computer.hold","key":"control"}},
                {"id":"drag","op":"ready","command":{"type":"computer.drag","from":[120,168]}}
            ]}).to_string()).await?;
            let first = peer.rx.recv().await.context("missing holds")?;
            ensure!(
                first["held_modifiers"] == json!(["ctrl"]) && held()?,
                "{first}"
            );
            ensure!(first["results"][2]["timestamp"].is_u64());
            ensure!(
                pointer()?
                    .mask
                    .contains(KeyButMask::BUTTON1 | KeyButMask::CONTROL)
            );
            peer.dc.send_text(json!({"type":"computer.commands","batch_seq":3,"updates":[
                {"id":"move","op":"ready","command":{"type":"computer.move","x":{"relative":12},"y":{"relative":-9}}}
            ]}).to_string()).await?;
            ensure!(
                peer.rx.recv().await.context("missing move")?["results"][0]["status"]
                    == "succeeded"
            );
            let position = pointer()?;
            ensure!((position.root_x, position.root_y) == (132, 159));
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":4,"updates":[
                        {"id":"wait","op":"ready","command":{"type":"computer.wait","seconds":20}}
                    ]})
                    .to_string(),
                )
                .await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            peer.dc.send_text(r#"{"type":"audio_clear"}"#).await?;
            ensure!(rx.recv().await == Some("cut"));
            let cut = peer.rx.recv().await.context("missing cancellation")?;
            ensure!(
                cut["results"][0]["code"] == "cancelled" && cut["held_modifiers"] == json!([]),
                "{cut}"
            );
            ensure!(
                !held()?
                    && !pointer()?
                        .mask
                        .intersects(KeyButMask::BUTTON1 | KeyButMask::CONTROL)
            );
            // Redelivery of an old command can return only its original
            // receipt. A stale batch introducing another ID must be nacked.
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":2,"updates":[key]}).to_string(),
                )
                .await?;
            ensure!(
                peer.rx.recv().await.context("missing duplicate")?["results"][0]["status"]
                    == "succeeded"
                    && !held()?
            );
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":3,"updates":[
                        {"id":"stale","op":"ready","command":{"type":"computer.hold","key":"f8"}}
                    ]})
                    .to_string(),
                )
                .await?;
            ensure!(
                peer.rx.recv().await.context("missing stale nack")?["type"]
                    == "computer.input.nack"
                    && !held()?
            );
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":5,"updates":[
                        {"id":"again","op":"ready","command":{"type":"computer.hold","key":"f8"}}
                    ]})
                    .to_string(),
                )
                .await?;
            ensure!(peer.rx.recv().await.is_some() && held()?);
            peer.dc
                .send_text(
                    json!({"type":"computer.commands","batch_seq":6,"updates":[
                        {"id":"end","op":"ready","command":{"type":"computer.hangup"}}
                    ]})
                    .to_string(),
                )
                .await?;
            ensure!(peer.rx.recv().await.is_some() && !held()?);
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (report, ()) = timeout(Duration::from_secs(35), async {
            tokio::try_join!(client, remote)
        })
        .await??;
        ensure!(
            report["completed"] == true && report["actions"] == 5,
            "{report}"
        );
        Ok(())
    }

    // Decode at the independent peer. Check the raw SCTP message type,
    // byte order and fragment boundaries before inspecting page contents.
    async fn compressed_history(
        rx: &mut mpsc::Receiver<Vec<u8>>,
        revision: u64,
        page: u64,
    ) -> Result<Vec<Value>> {
        let mut bytes = vec![];
        let mut count = None;
        for index in 0_u32.. {
            let frame = rx.recv().await.context("missing binary history")?;
            ensure!((25..=32792).contains(&frame.len()));
            ensure!(frame[..8] == revision.to_be_bytes() && frame[8..16] == page.to_be_bytes());
            ensure!(frame[16..20] == index.to_be_bytes());
            let total = u32::from_be_bytes(frame[20..24].try_into()?);
            ensure!((1..=16).contains(&total) && count.is_none_or(|n| n == total));
            count = Some(total);
            bytes.extend_from_slice(&frame[24..]);
            if index + 1 == total {
                break;
            }
        }
        let items: Vec<Value> =
            serde_json::from_reader(flate2::read::GzDecoder::new(bytes.as_slice()))?;
        // The empty fixture fits one frame. Each populated fixture has
        // enough independent random data to require multiple fragments.
        ensure!(
            (count == Some(1)) == items.is_empty(),
            "unexpected gzip page fragmentation"
        );
        Ok(items)
    }

    async fn json_history(
        rx: &mut mpsc::Receiver<Value>,
        revision: u64,
        page: u64,
    ) -> Result<Vec<Value>> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut bytes = vec![];
        let mut count = None;
        for index in 0_u64.. {
            let event = rx.recv().await.context("missing history chunk")?;
            ensure!(event["type"] == "memory.history.page" && event["event_id"].is_string());
            ensure!(event["origin_revision"] == revision && event["page_index"] == page);
            let total = event["chunk_count"]
                .as_u64()
                .context("missing chunk count")?;
            ensure!((1..=16).contains(&total) && count.is_none_or(|n| n == total));
            count = Some(total);
            ensure!(event["chunk_index"] == index);
            let chunk = STANDARD.decode(event["data"].as_str().context("missing chunk")?)?;
            ensure!((1..=32768).contains(&chunk.len()));
            bytes.extend_from_slice(&chunk);
            if index + 1 == total {
                break;
            }
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    // A real sign-in and sign-out must leave the local journal intact.
    // The two issuers have no shared server state or history service.
    async fn sign_in(
        home: &Path,
        config: &Config,
        server: &TcpListener,
        token: &str,
    ) -> Result<()> {
        let model = &config.models[&config.agent.model];
        let login = cyberhand::agent::skydive::account::login(home, model, true, |_| Ok(true));
        let issuer = async {
            let base = format!("http://{}", server.local_addr()?);
            let (mut socket, path) = lookup(server).await?;
            ensure!(path == "/.well-known/oauth-authorization-server");
            respond(
                &mut socket,
                json!({"issuer":base,"token_endpoint":format!("{base}/token"),
                "device_authorization_endpoint":format!("{base}/device")}),
            )
            .await?;
            for (path, reply) in [
                (
                    "/device",
                    json!({"device_code":"local","user_code":"ABC","verification_uri":format!("{base}/confirm"),"interval":1,"expires_in":30}),
                ),
                (
                    "/token",
                    json!({"access_token":token,"token_type":"Bearer","sub":token}),
                ),
            ] {
                let (mut socket, headers, form) = post(server).await?;
                ensure!(headers.starts_with(&format!("POST {path} ")));
                ensure!(!headers.to_ascii_lowercase().contains("authorization:"));
                let form = std::str::from_utf8(&form)?;
                ensure!(
                    form.contains("client_id=registered")
                        && !form.contains("sealed")
                        && !form.contains("private-note")
                );
                respond(&mut socket, reply).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(8), async {
            tokio::try_join!(login, issuer)
        })
        .await??;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "uses an isolated idle desktop and two loopback RTC endpoints"]
    async fn skydive_resumes_local_conversation_across_accounts_and_endpoints() -> Result<()> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use cyberhand::agent::skydive::account;
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let first = TcpListener::bind("127.0.0.1:0").await?;
        let second = TcpListener::bind("127.0.0.1:0").await?;
        let mut pinned = None;
        let mut history = None;
        for (i, (server, model, token)) in [
            (&first, "primary", "first-grant"),
            (&second, "other", "second-grant"),
            (&second, "other", "second-grant"),
            (&first, "primary", "third-grant"),
        ]
        .into_iter()
        .enumerate()
        {
            let base = format!("http://{}", server.local_addr()?);
            let (config, mut options) = configured(
                home.path(),
                json!({
                    "id":model, "type":"skydive", "skydive_url":format!("{base}/rtc"),
                    "skydive_oauth":{"issuer":base,"client_id":"registered"},
                    "input":["text","live_video","live_audio"],"output":["text","live_audio"]
                }),
            )?;
            // On the very same account /new must start empty. The last
            // reconnect returns to the original journal with a new grant.
            if i != 2 {
                sign_in(home.path(), &config, server, token).await?;
                options.session = Some(pinned.get_or_insert(options.session.unwrap()).clone());
            }
            let selected = config.models[&config.agent.model].clone();
            let (events, _rx) = mpsc::unbounded_channel();
            let (_control, ui) = admit();
            let client = duplex::skydive(
                home.path().into(),
                config,
                options,
                ui,
                Box::new(Headset {
                    clock: None,
                    events,
                }),
            );
            let peer = async {
                let mut peer = answer(server, Offer::SignedIn { model, token }).await?;
                let dc = &peer.dc;
                peer.video.recv().await.context("no video")?;
                let session = &peer.session;
                let send = |v: Value| dc.send_text(v.to_string());
                let attachment = vec![0x53; 50000];
                match i {
                    0 => {
                        history = Some(session["history"]["id"].clone());
                        ensure!(
                            session["state_snapshot"]["revision"] == 0
                                && session["history"]["resume"] == false
                        );
                        // Opaque test records force multiple chunks even when compressed.
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)?
                            .as_secs();
                        let items=(0..210).map(|n| {
                            let bytes: Vec<_>=(0..8).flat_map(|_|rand::random::<[u8;32]>()).collect();
                            json!({"id":n,"created":now+n,"kind":"assistant_text","ciphertext":format!("sealed-{n}-{}",STANDARD.encode(bytes))})
                        }).collect::<Vec<_>>();
                        let mut update = json!({"update_id":"part","base_revision":0,"next_task_id":2,"last_item_sequence":210,
                            "upsert_tasks":[{"id":1,"state":"active"}],"upsert_files":[{"id":"one","ciphertext":"sealed file"}],
                            "upsert_items":items});
                        update["upsert_items"][41]["attachments"] =
                            json!([{"id":"test-opaque","media_type":"wav","byte_count":50000}]);
                        send(json!({"type":"memory.history.request","origin_revision":0,
                            "page_index":0,"stream":"gzip-binary-v1"}))
                        .await?;
                        // The two wire envelopes must identify the same
                        // mutation, even when a retry changes framing.
                        let transmit = async |kind: &str, body: &Value| -> Result<()> {
                            let bytes = serde_json::to_vec(body)?;
                            let chunks = bytes.chunks(24576);
                            let count = chunks.len();
                            ensure!(count > 1);
                            for (index, part) in chunks.enumerate() {
                                send(
                                    json!({"type":kind,"chunk":{"update_id":"part","index":index,
                                    "count":count,"data":STANDARD.encode(part)}}),
                                )
                                .await?;
                            }
                            Ok(())
                        };
                        transmit("memory.update", &update).await?;
                        let committed = peer.rx.recv().await.context("missing update receipt")?;
                        ensure!(
                            committed["type"] == "memory.updated"
                                && committed["revision"] == 1
                                && committed["outcome"] == "committed"
                                && committed["update_id"] == "part"
                        );
                        let fetch = peer.rx.recv().await.context("no attachment request")?;
                        ensure!(
                            fetch["type"] == "memory.attachment.request"
                                && fetch["attachment_id"] == "test-opaque"
                        );
                        for (index, part) in attachment.chunks(25000).enumerate() {
                            send(json!({"type":"memory.attachment.chunk","transfer_id":fetch["transfer_id"],
                                "attachment_id":"test-opaque","index":index,"count":2,"data":STANDARD.encode(part)})).await?;
                        }
                        let page = compressed_history(&mut peer.binary, 0, 0).await?;
                        ensure!(page.len() == 200 && page[0]["id"] == 209 && page[199]["id"] == 10);
                        transmit("memory.update.chunk", &json!({"update":update})).await?;
                        let replay = peer.rx.recv().await.context("missing retry receipt")?;
                        ensure!(
                            replay["type"] == "memory.updated"
                                && replay["revision"] == 1
                                && replay["update_id"] == "part"
                                && replay["event_id"] != committed["event_id"]
                        );
                        send(json!({"type":"memory.history.request","origin_revision":1,"page_index":0,"stream":"json"})).await?;
                        ensure!(page == json_history(&mut peer.rx, 1, 0).await?);
                        // The remaining transfer is interrupted by hangup.
                        // Its identity is persistent, partial bytes are not.
                        send(json!({"type":"memory.update","update":{
                            "update_id":"unfinished","base_revision":1,
                            "delete_item_ids":[3],"upsert_items":[
                                {"id":40,"created":now+40,"attachments":[{"id":"resume","byte_count":2}]},
                                {"id":300,"created":now+300},{"id":4,"created":now+4,"text":"edited"}]}})).await?;
                        let next = peer.rx.recv().await.context("missing next receipt")?;
                        ensure!(next["type"] == "memory.updated" && next["revision"] == 2);
                        let request = peer.rx.recv().await.context("no first request")?;
                        ensure!(request["attachment_id"] == "resume");
                        send(json!({"type":"memory.attachment.chunk","transfer_id":request["transfer_id"],
                            "attachment_id":"resume","index":0,"count":2,"data":"YQ=="})).await?;
                        send(json!({"type":"memory.history.request","origin_revision":1,"page_index":1})).await?;
                        let older = json_history(&mut peer.rx, 1, 1).await?;
                        ensure!(older.len() == 10);
                        for (n, item) in older.iter().enumerate() {
                            ensure!(
                                *item == update["upsert_items"][9 - n],
                                "page shifted after a concurrent update"
                            );
                        }
                    }
                    1 => {
                        ensure!(
                            Some(&session["history"]["id"]) == history.as_ref()
                                && session["history"]["resume"] == true
                        );
                        let state = &session["state_snapshot"];
                        ensure!(
                            state["items"] == json!([])
                                && state["files"][0]["ciphertext"] == "sealed file"
                                && state["tasks"][0]["id"] == 1
                                && state["next_task_id"] == 2
                                && session["history"]["remaining_items"] == 9790
                                && session["history"]["last_item_sequence"] == 210
                        );
                        ensure!(
                            session["state_checkpoint"]
                                == json!({"revision":2,"last_update_id":"unfinished"})
                        );
                        let retry = peer.rx.recv().await.context("no retry")?;
                        ensure!(
                            retry["type"] == "memory.attachment.request"
                                && retry["attachment_id"] == "resume"
                        );
                        send(json!({"type":"memory.attachment.chunk","transfer_id":retry["transfer_id"],
                            "attachment_id":"resume","index":0,"count":1,"data":"YWI="})).await?;
                        send(json!({"type":"memory.attachment.request","transfer_id":"fetch","attachment_id":"test-opaque"})).await?;
                        let mut received = vec![];
                        for n in 0..2 {
                            let part = peer.rx.recv().await.unwrap();
                            ensure!(
                                part["index"] == n
                                    && part["count"] == 2
                                    && part["transfer_id"] == "fetch"
                            );
                            received.extend(STANDARD.decode(part["data"].as_str().unwrap())?);
                        }
                        ensure!(received == attachment);
                        send(json!({"type":"memory.update","update":{"update_id":"remove","base_revision":2,
                            "delete_task_ids":[1],"delete_file_ids":["one"],"delete_item_ids":[41]}})).await?;
                        let removed = peer.rx.recv().await.context("missing removal receipt")?;
                        ensure!(removed["type"] == "memory.updated" && removed["revision"] == 3);
                        // The origin remains available even after subsequent
                        // updates. The next revision must omit the deletion.
                        for (revision, contains) in [(2, true), (3, false)] {
                            send(
                                json!({"type":"memory.history.request","origin_revision":revision,
                                "page_index":0,"stream":"gzip-binary-v1"}),
                            )
                            .await?;
                            let items = compressed_history(&mut peer.binary, revision, 0).await?;
                            ensure!(items.iter().any(|item| item["id"] == 41) == contains);
                        }
                    }
                    2 => {
                        ensure!(Some(&session["history"]["id"]) != history.as_ref());
                        ensure!(
                            session["state_snapshot"]["revision"] == 0
                                && !session.to_string().contains("sealed-")
                        );
                        // No initial update arrives. Media and unrelated requests
                        // must still make progress during the first-page grace period.
                        let start = tokio::time::Instant::now();
                        send(json!({"type":"memory.history.request","origin_revision":0,"page_index":0})).await?;
                        send(json!({"type":"memory.attachment.request","transfer_id":"early","attachment_id":"test-opaque"})).await?;
                        let reply = peer.rx.recv().await.context("no response while waiting")?;
                        ensure!(reply["type"] == "memory.attachment.unavailable");
                        ensure!(json_history(&mut peer.rx, 0, 0).await?.is_empty());
                        ensure!(start.elapsed() >= Duration::from_secs(3));
                        ensure!(peer.video.try_recv().is_ok() && peer.audio.try_recv().is_ok());
                        send(json!({"type":"memory.history.request","origin_revision":0,
                            "page_index":0,"stream":"gzip-binary-v1"}))
                        .await?;
                        ensure!(compressed_history(&mut peer.binary, 0, 0).await?.is_empty());
                    }
                    _ => {
                        let state = &session["state_snapshot"];
                        ensure!(
                            state["revision"] == 3
                                && state["files"] == json!([])
                                && state["tasks"] == json!([])
                        );
                        ensure!(
                            state["items"] == json!([]) && session["history"]["resume"] == false
                        );
                        ensure!(session["history"].get("last_item_sequence").is_none());
                        ensure!(Some(&session["history"]["id"]) != history.as_ref());
                        send(json!({"type":"memory.history.request","origin_revision":2,"page_index":0})).await?;
                        let missing = peer.rx.recv().await.context("no revision response")?;
                        ensure!(
                            missing["type"] == "memory.history.unavailable"
                                && missing["origin_revision"] == 2
                        );
                        send(json!({"type":"memory.history.request","origin_revision":3,"page_index":0})).await?;
                        let recent = json_history(&mut peer.rx, 3, 0).await?;
                        ensure!(
                            recent.len() == 200
                                && recent[0]["id"] == 300
                                && recent.iter().any(|item| item["id"] == 40)
                        );
                        send(json!({"type":"memory.attachment.request","transfer_id":"check","attachment_id":"resume"})).await?;
                        ensure!(
                            peer.rx
                                .recv()
                                .await
                                .context("missing restored attachment")?["data"]
                                == "YWI="
                        );
                    }
                }
                // Notes are a second local store. Neither the ephemeral
                // desktop task nor the provider selects it.
                let (name, args) = if i == 0 {
                    ("write", json!({"path":"note","content":"private-note"}))
                } else {
                    ("read", json!({"path":"note"}))
                };
                send(json!({"type":"tool.call","call_id":"note","name":name,"arguments":args}))
                    .await?;
                let result = peer.rx.recv().await.context("no note reply")?;
                ensure!(result["type"] == "tool.result.submit" && result["call_id"] == "note");
                ensure!(result["status"] == if i == 2 { "failed" } else { "succeeded" });
                if i == 1 || i == 3 {
                    ensure!(result["output"]["result"]["content"] == "private-note");
                }
                for name in ["test-opaque", "../../models.json"] {
                    send(json!({"type":"memory.attachment.request","transfer_id":"missing","attachment_id":name})).await?;
                    ensure!(
                        peer.rx.recv().await.unwrap()["type"]
                            == if i == 0 && name == "test-opaque" {
                                "memory.attachment.chunk"
                            } else {
                                "memory.attachment.unavailable"
                            }
                    );
                    if i == 0 && name == "test-opaque" {
                        ensure!(peer.rx.recv().await.unwrap()["index"] == 1);
                    }
                }
                send(json!({"type":"computer.commands","updates":[{"id":"end","op":"ready","command":{"type":"computer.hangup"}}]})).await?;
                ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
                peer.pc.close().await?;
                Ok::<_, anyhow::Error>(())
            };
            let (report, ()) = timeout(Duration::from_secs(20), async {
                tokio::try_join!(client, peer)
            })
            .await??;
            ensure!(report["completed"] == true);
            if i == 2 {
                let fresh = report["session"].as_str().context("missing new session")?;
                ensure!(Some(fresh) != pinned.as_deref());
                ensure!(
                    !home
                        .path()
                        .join(format!("agent/sessions/{fresh}.skydive.sqlite"))
                        .try_exists()?
                );
            }
            if i != 1 {
                account::logout(home.path(), &selected).await?;
                ensure!(account::status(home.path(), &selected)? == account::Status::SignedOut);
            }
        }
        let store = home.path().join("agent/sessions");
        let id = pinned.unwrap();
        ensure!(store.join(format!("{id}.skydive.sqlite")).is_file());
        ensure!(store.join(format!("{id}.sqlite")).is_file());
        for entry in fs::read_dir(store)? {
            let path = entry?.path();
            ensure!(
                !path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".skydive-")
            );
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                let log = fs::read_to_string(path)?;
                for private in [
                    "sealed-",
                    "sealed file",
                    "test-opaque",
                    "private-note",
                    "-grant",
                ] {
                    ensure!(!log.contains(private));
                }
            }
        }
        Ok(())
    }

    // Exercise actual deadlines over the ordered channel. An unanswered
    // confirmation must expire while video continues, even if a local
    // window keeps its one-shot sender alive beyond the deadline.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "captures an idle test desktop for the real 15s and two 90s deadlines"]
    async fn skydive_missing_receipts_and_late_approval_never_resume_control() -> Result<()> {
        use cyberhand::agent::{
            interaction::Answer,
            skydive::{Command, Event as CallEvent, Interface},
        };
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (events, _rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let (tx, mut notices) = mpsc::unbounded_channel();
        let (controls, interface) =
            Interface::new(false, move |ev| tx.send(ev).ok().context("closed"));
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui.with_skydive(interface),
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let drive = async {
            let mut peer = answer(&server, Offer::Call).await?;
            let dc = &peer.dc;
            ensure!(matches!(notices.recv().await, Some(CallEvent::Connected)));
            ensure!(matches!(notices.recv().await, Some(CallEvent::Sharing(_))));
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::Microphone(false))
            ));
            peer.video.recv().await.context("missing first picture")?;
            controls.send(Command::Text("first".into()))?;
            let old = peer.rx.recv().await.context("missing text")?;
            ensure!(old["text"] == "first");
            let clock = std::time::Instant::now();
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::Paused(true))
            ));
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::TextUnconfirmed)
            ));
            ensure!(clock.elapsed() >= Duration::from_secs(14));
            ensure!(peer.rx.try_recv().is_err(), "resent unacknowledged input");
            controls.send(Command::Text("next".into()))?;
            let new = peer.rx.recv().await.context("missing second message")?;
            ensure!(new["text"] == "next");
            let acknowledge = |msg: &Value| {
                json!({"type":"input.accepted","client_event_id":msg["event_id"]}).to_string()
            };
            dc.send_text(acknowledge(&old)).await?;
            let probe = |id: &str| {
                json!({"type":"computer.commands","updates":[
                    {"id":id,"op":"ready","command":{"type":"computer.wait","ms":1}}
                ]})
                .to_string()
            };
            dc.send_text(probe("early")).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            ensure!(
                notices.try_recv().is_err(),
                "late receipt cleared a new draft"
            );
            dc.send_text(acknowledge(&new)).await?;
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::TextAccepted)
            ));
            controls.send(Command::Resume)?;
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::Paused(false))
            ));
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"local","op":"ready","command":{"type":"computer.confirm","title":"Proceed?"}},{"id":"tail","op":"ready","command":{"type":"computer.wait","ms":1}}]}"#).await?;
            let Some(CallEvent::Confirm { reply, .. }) = notices.recv().await else {
                anyhow::bail!("no local confirmation")
            };
            let clock = std::time::Instant::now();
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::DismissConfirmation)
            ));
            ensure!(clock.elapsed() >= Duration::from_secs(89));
            ensure!(reply.send(Ok(Answer::Choice(1))).is_err());
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::Paused(true))
            ));
            let denied = peer.rx.recv().await.context("no failure receipt")?;
            ensure!(
                denied["results"][0]["status"] == "failed"
                    && denied["results"][1]["code"] == "cancelled"
            );
            while peer.video.try_recv().is_ok() {}
            peer.video
                .recv()
                .await
                .context("video stalled during question")?;
            dc.send_text(r#"{"type":"computer.safety.started","check_id":"absent"}"#)
                .await?;
            ensure!(matches!(
                notices.recv().await,
                Some(CallEvent::Review(true))
            ));
            let clock = std::time::Instant::now();
            controls.send(Command::Resume)?;
            dc.send_text(probe("during-review")).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            ensure!(
                notices.recv().await.is_none(),
                "resume escaped an open safety review"
            );
            ensure!(clock.elapsed() >= Duration::from_secs(89));
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (outcome, served) = timeout(Duration::from_secs(220), async {
            tokio::join!(client, drive)
        })
        .await
        .context("an unanswered request stalled the call")?;
        served?;
        ensure!(
            outcome
                .unwrap_err()
                .to_string()
                .contains("safety review timed out")
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "uses an idle test desktop and a loopback WebRTC peer"]
    async fn skydive_text_mic_approval_and_review_share_one_connection() -> Result<()> {
        use cyberhand::agent::{
            interaction::Answer,
            skydive::{Command, Event as CallEvent, Interface},
        };
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (mut config, mut options) = setup(home.path(), &server)?;
        let model = config.models.get_mut(&config.agent.model).unwrap();
        model.efforts = vec!["low".into(), "medium".into()];
        model.default_effort = Some("low".into());
        options.effort = Some("medium".into());
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let (tx, mut notifications) = mpsc::unbounded_channel();
        let (controls, interface) =
            Interface::new(false, move |ev| tx.send(ev).ok().context("closed"));
        let outputs = desktop::displays()?;
        let primary = outputs
            .iter()
            .find(|d| d.primary)
            .context("no primary display")?;
        let chosen = outputs.iter().find(|d| !d.primary).unwrap_or(primary);
        let interface = interface.with_display(chosen.clone());
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui.with_skydive(interface),
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let server = async {
            let mut peer = answer(&server, Offer::Pictures).await?;
            ensure!(peer.session["computer"]["reasoning_effort"] == "medium");
            let dc = &peer.dc;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Connected)
            ));
            let Some(CallEvent::Sharing(initial)) = notifications.recv().await else {
                anyhow::bail!("missing display binding")
            };
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Microphone(false))
            ));
            ensure!(&initial == chosen);
            let (_, _, picture) = peer.video.recv().await.context("no selected display")?;
            let (first, gaps) = picture.context("missing keyframe")?;
            let dimensions = |d: &Display| d.size().map(|u| (u as usize).next_multiple_of(2));
            let [w, h] = dimensions(&initial);
            ensure!(gaps == 0 && Decoder::new()?.decode(&first)?.unwrap().dimensions() == (w, h));
            ensure!(rx.try_recv().is_err());
            controls.send(Command::Text("保持静音".into()))?;
            let sent = peer.rx.recv().await.context("missing message")?;
            ensure!(
                sent["type"] == "input.text.append"
                    && sent["text"] == "保持静音"
                    && sent["submission_id"].is_string()
            );
            ensure!(rx.recv().await == Some("cut"));
            dc.send_text(r#"{"type":"input.accepted","client_event_id":"other"}"#)
                .await?;
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"pending","op":"begin"},{"id":"early","op":"ready","command":{"type":"computer.sleep","ms":1}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            ensure!(notifications.try_recv().is_err() && peer.audio.try_recv().is_err());
            dc.send_text(json!({"type":"input.accepted","client_event_id":"wrong","submission_id":sent["submission_id"]}).to_string()).await?;
            dc.send_text(r#"{"type":"tool.call","call_id":"before","name":"write","arguments":{"path":"note","content":"old"}}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["output"]["error"] == "cancelled");
            ensure!(notifications.try_recv().is_err());
            dc.send_text(
                json!({"type":"input.accepted","submission_id":sent["submission_id"]}).to_string(),
            )
            .await?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::TextAccepted)
            ));
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"pending","op":"ready","command":{"type":"computer.sleep","ms":1}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            controls.send(Command::Clear)?;
            ensure!(peer.rx.recv().await.unwrap() == json!({"type":"annotations.clear"}));
            for (id, name, args, expected) in [
                (
                    "ok",
                    "write",
                    json!({"path":"note","content":"first"}),
                    true,
                ),
                (
                    "edit",
                    "edit",
                    json!({"path":"note","old_text":"first","new_text":"second"}),
                    true,
                ),
                (
                    "ok",
                    "write",
                    json!({"path":"note","content":"first"}),
                    true,
                ),
                (
                    "conflict",
                    "read",
                    json!({"type":"delete","path":"note"}),
                    false,
                ),
                ("unsafe", "shell", json!({}), false),
                ("outside", "read", json!({"path":"../models.json"}), false),
                ("note", "read", json!(r#"{"path":"note"}"#), true),
                ("size", "computer.inspect", json!({}), true),
            ] {
                dc.send_text(
                    json!({"type":"tool.call","call_id":id,"name":name,"arguments":args})
                        .to_string(),
                )
                .await?;
                let reply = peer.rx.recv().await.context("missing tool reply")?;
                ensure!(
                    reply["type"] == "tool.result.submit"
                        && reply["call_id"] == id
                        && reply["event_id"].is_string()
                );
                ensure!(
                    reply["status"] == if expected { "succeeded" } else { "failed" },
                    "{reply}"
                );
                if id == "note" {
                    ensure!(reply["output"]["result"]["content"] == "second");
                }
                if id == "size" {
                    ensure!(reply["output"]["width"] == initial.width);
                }
            }
            controls.send(Command::Microphone(true))?;
            ensure!(rx.recv().await == Some("opened"));
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Microphone(true))
            ));
            let first = peer.audio.recv().await.context("no mic")?;
            let question = |id: &str| {
                json!({"type":"computer.commands","updates":[
                {"id":id,"op":"ready","command":{"type":"computer.confirm","title":"Proceed?"}},
                {"id":format!("{id}-tail"),"op":"ready","command":{"type":"computer.sleep","ms":1}}
            ]}).to_string()
            };
            dc.send_text(question("ok")).await?;
            let Some(CallEvent::Confirm { text, reply }) = notifications.recv().await else {
                anyhow::bail!("missing question")
            };
            ensure!(text == "Proceed?");
            while peer.video.try_recv().is_ok() {}
            while peer.audio.try_recv().is_ok() {}
            ensure!(peer.audio.recv().await.is_some() && peer.video.recv().await.is_some());
            controls.send(Command::Microphone(false))?;
            ensure!(rx.recv().await == Some("closed"));
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Microphone(false))
            ));
            // Muting must not close the receiver, await a decision or leak
            // buffered microphone data into the next active interval.
            peer.speaker
                .as_ref()
                .unwrap()
                .write_sample(&Sample {
                    data: first.payload,
                    duration: Duration::from_millis(20),
                    ..Default::default()
                })
                .await?;
            ensure!(rx.recv().await == Some("playing"));
            while peer.audio.try_recv().is_ok() {}
            ensure!(rx.recv().await == Some("drained"));
            ensure!(peer.audio.try_recv().is_err() && peer.rx.try_recv().is_err());
            ensure!(reply.send(Ok(Answer::Choice(1))).is_ok());
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::DismissConfirmation)
            ));
            let allowed = peer.rx.recv().await.unwrap();
            ensure!(
                allowed["results"][0]["status"] == "succeeded"
                    && allowed["results"][1]["status"] == "succeeded",
                "{allowed}"
            );
            for case in ["deny", "cancel", "inline", "interrupted"] {
                if case == "inline" {
                    let mut group: Value = serde_json::from_str(&question(case))?;
                    group["updates"].as_array_mut().unwrap().push(json!({"id":"c2","op":"ready","command":{"type":"computer.confirm.cancel","target_command_id":case}}));
                    dc.send_text(group.to_string()).await?;
                } else {
                    dc.send_text(question(case)).await?;
                    let Some(CallEvent::Confirm { reply, .. }) = notifications.recv().await else {
                        anyhow::bail!("no {case} confirmation")
                    };
                    if case == "deny" {
                        ensure!(reply.send(Ok(Answer::Choice(0))).is_ok());
                    } else if case == "interrupted" {
                        dc.send_text(r#"{"type":"audio_clear"}"#).await?;
                        let mut reply = reply;
                        reply.closed().await;
                        ensure!(reply.send(Ok(Answer::Choice(1))).is_err());
                    } else {
                        dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"c1","op":"ready","command":{"type":"computer.confirm.cancel","target_command_id":"cancel"}}]}"#).await?;
                        let mut reply = reply;
                        reply.closed().await;
                    }
                    ensure!(matches!(
                        notifications.recv().await,
                        Some(CallEvent::DismissConfirmation)
                    ));
                }
                ensure!(matches!(
                    notifications.recv().await,
                    Some(CallEvent::Paused(true))
                ));
                let denied = peer.rx.recv().await.unwrap();
                ensure!(
                    denied["results"][0]["code"]
                        == if case == "interrupted" {
                            "cancelled"
                        } else {
                            "execution_failed"
                        }
                        && denied["results"][1]["code"] == "cancelled",
                    "{denied}"
                );
                if case == "cancel" {
                    ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
                }
                controls.send(Command::Resume)?;
                ensure!(matches!(
                    notifications.recv().await,
                    Some(CallEvent::Paused(false))
                ));
            }
            dc.send_text(r#"{"type":"computer.safety.started","check_id":"allow"}"#)
                .await?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Review(true))
            ));
            dc.send_text(
                r#"{"type":"computer.commands","updates":[{"id":"during","op":"begin"}]}"#,
            )
            .await?;
            dc.send_text(
                r#"{"type":"computer.safety.finished","check_id":"allow","outcome":"allowed"}"#,
            )
            .await?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Review(false))
            ));
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"during","op":"ready","command":{"type":"computer.sleep","ms":1}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            dc.send_text(r#"{"type":"computer.safety.started","check_id":"review"}"#)
                .await?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Review(true))
            ));
            dc.send_text(
                r#"{"type":"computer.safety.finished","check_id":"review","outcome":"blocked"}"#,
            )
            .await?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Review(false))
            ));
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Paused(true))
            ));
            controls.send(Command::Resume)?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Paused(false))
            ));
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"wait","op":"ready","command":{"type":"computer.sleep","ms":10000}}]}"#).await?;
            while peer.video.try_recv().is_ok() {}
            for _ in 0..3 {
                peer.video.recv().await.context("no video")?;
            }
            controls.send(Command::Interrupt)?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["code"] == "cancelled");
            ensure!(peer.rx.recv().await.unwrap()["type"] == "audio_clear");
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Paused(true))
            ));
            // Keep a choice open across display retirement, then reuse the
            // wire ID and geometry. The stale choice cannot address the new
            // layer even when a single-monitor host reopens the same output.
            let line = |id: &str| {
                json!({"type":"computer.commands","updates":[
                {"id":id,"op":"ready","command":{"type":"computer.line","drawing_id":"shared","from":[8,8],"to":[32,8]}}
            ]}).to_string()
            };
            dc.send_text(line("first-line")).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
            let old = controls.annotations();
            ensure!(old.len() == 1);
            while peer.video.try_recv().is_ok() {}
            controls.send(Command::Display(primary.clone()))?;
            ensure!(
                matches!(notifications.recv().await,Some(CallEvent::Sharing(d)) if &d==primary)
            );
            ensure!(controls.annotations().is_empty());
            dc.send_text(line("second-line")).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
            let current = controls.annotations();
            ensure!(current.len() == 1 && current != old);
            controls.send(Command::Remove(old[0].id))?;
            controls.send(Command::Resume)?;
            ensure!(matches!(
                notifications.recv().await,
                Some(CallEvent::Paused(false))
            ));
            ensure!(controls.annotations() == current);
            let [w, h] = dimensions(primary);
            // Reopening the encoder must produce a new independently
            // decodable picture on the existing RTP stream.
            let mut decoder = Decoder::new()?;
            loop {
                let (_, _, picture) = peer
                    .video
                    .recv()
                    .await
                    .context("video stalled after switch")?;
                let (data, gaps) = picture.context("missing switched picture")?;
                if gaps == 0
                    && let Ok(Some(image)) = decoder.decode(&data)
                    && image.dimensions() == (w, h)
                {
                    break;
                }
            }
            println!(
                "Shared {} {}x{} then {} {w}x{h}",
                initial.id, initial.width, initial.height, primary.id
            );
            dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"end","op":"ready","command":{"type":"computer.hangup"}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (result, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(client, server)
        })
        .await??;
        ensure!(
            result["completed"] == true && result["actions"] == 1,
            "{result}"
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "captures the primary screen on an idle desktop to a local peer only"]
    async fn skydive_repairs_lost_video_while_the_microphone_keeps_streaming() -> Result<()> {
        use peer_webrtc::{
            rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
            rtp_transceiver::rtp_codec::RTPCodecType,
        };
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui,
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let server = async {
            let mut peer = answer(&server, Offer::Pictures).await?;
            ensure!(rx.recv().await == Some("opened"));
            // Discard both the startup keyframe and its successor. An
            // empty decoder cannot use any of the following deltas.
            for _ in 0..2 {
                peer.video.recv().await.context("no initial picture")?;
            }
            let receiver = peer
                .pc
                .get_receivers()
                .await
                .into_iter()
                .find(|r| r.kind() == RTPCodecType::Video)
                .context("missing video receiver")?;
            let tracks = receiver.tracks().await;
            let screen = tracks.first().context("screen missing")?;
            ensure!(
                screen
                    .codec()
                    .capability
                    .rtcp_feedback
                    .iter()
                    .any(|f| f.typ == "nack" && f.parameter == "pli"),
                "PLI was not negotiated"
            );
            let start = peer.audio.recv().await.context("no microphone")?;
            peer.pc
                .write_rtcp(&[Box::new(PictureLossIndication {
                    sender_ssrc: 1,
                    media_ssrc: screen.ssrc(),
                })])
                .await?;
            // Stop before the original periodic IDR. Waiting for the
            // fallback would hide an ignored or misrouted loss report.
            let mut decoder = Decoder::new()?;
            for n in 1..=10 {
                let (_, _, picture) = peer.video.recv().await.context("no recovery")?;
                let (bytes, gaps) = picture.context("missing picture bytes")?;
                ensure!(gaps == 0);
                if let Ok(Some(_)) = decoder.decode(&bytes) {
                    println!("Fresh decoder recovered after {n} pictures");
                    break;
                }
                ensure!(n < 10, "peer ignored picture loss indication");
            }
            while peer.audio.try_recv().is_ok() {}
            let next = peer.audio.recv().await.context("mic stalled after PLI")?;
            ensure!(next.header.timestamp != start.header.timestamp);
            peer.dc.send_text(r#"{"type":"computer.commands","updates":[{"id":"end","op":"ready","command":{"type":"computer.hangup"}}]}"#).await?;
            ensure!(peer.rx.recv().await.unwrap()["results"][0]["status"] == "succeeded");
            peer.pc.close().await?;
            Ok::<_, anyhow::Error>(())
        };
        let (result, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(client, server)
        })
        .await??;
        ensure!(result["completed"] == true);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[ignore = "captures the primary screen on an idle desktop to a local peer only"]
    async fn skydive_barge_in_during_desktop_wait() -> Result<()> {
        let _lease = DESKTOP.lock().await;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let (config, options) = setup(home.path(), &server)?;
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_control, ui) = admit();
        let client = duplex::skydive(
            home.path().into(),
            config,
            options,
            ui,
            Box::new(Headset {
                clock: None,
                events,
            }),
        );
        let server =
            async {
                let mut peer = answer(&server, Offer::Call).await?;
                ensure!(rx.recv().await == Some("opened"));
                let (codec, _, picture) = peer.video.recv().await.context("video missing")?;
                let (picture, gaps) = picture.context("missing H264 keyframe")?;
                ensure!(codec.eq_ignore_ascii_case("video/H264") && gaps == 0);
                ensure!(Decoder::new()?.decode(&picture)?.is_some());
                ensure!(peer.rx.try_recv().is_err(), "unexpected initial text");
                // Keep a partially streamed operation and a ready operation
                // behind a long wait. A clear must invalidate all three.
                peer.dc.send_text(json!({"type":"computer.commands","updates":[
                {"id":"preview","op":"begin"},
                {"id":"wait","op":"ready","command":{"type":"computer.sleep","ms":10000}},
                {"id":"tail","op":"ready","command":{"type":"computer.sleep","ms":1}}
            ]}).to_string()).await?;
                while peer.audio.try_recv().is_ok() {}
                let first = peer.audio.recv().await.context("mic missing")?;
                let second = peer
                    .audio
                    .recv()
                    .await
                    .context("second mic packet missing")?;
                ensure!(second.header.timestamp.wrapping_sub(first.header.timestamp) == 960);
                // Echo the first microphone payload. This checks both codecs
                // and both RTP clocks through the actual negotiated tracks.
                let speaker = peer.speaker.as_ref().unwrap();
                speaker
                    .write_sample(&Sample {
                        data: first.payload,
                        duration: Duration::from_millis(20),
                        ..Default::default()
                    })
                    .await?;
                ensure!(rx.recv().await == Some("playing"));
                while peer.audio.try_recv().is_ok() {}
                ensure!(
                    peer.audio.recv().await.is_some(),
                    "mic stalled during playback"
                );
                let start = std::time::Instant::now();
                peer.dc.send_text(r#"{"type":"audio_clear"}"#).await?;
                ensure!(rx.recv().await == Some("cut"));
                let a = peer.rx.recv().await.context("cancelled batch missing")?;
                ensure!(
                    a["results"][0]["code"] == "cancelled"
                        && a["results"][1]["code"] == "cancelled",
                    "{a}"
                );
                ensure!(
                    start.elapsed() < Duration::from_secs(2),
                    "clear waited for desktop"
                );
                peer.dc.send_text(json!({"type":"computer.commands","updates":[
                {"id":"wait","op":"ready","command":{"type":"computer.sleep","ms":1}},
                {"id":"preview","op":"ready","command":{"type":"computer.sleep","ms":1}},
                {"id":"new","op":"ready","command":{"type":"computer.sleep","ms":1}}
            ]}).to_string()).await?;
                let b = peer.rx.recv().await.context("missing command results")?;
                ensure!(
                    b["results"][0]["code"] == "cancelled"
                        && b["results"][1]["code"] == "cancelled"
                        && b["results"][2]["status"] == "succeeded",
                    "{b}"
                );
                speaker
                    .write_sample(&Sample {
                        data: second.payload,
                        duration: Duration::from_millis(20),
                        ..Default::default()
                    })
                    .await?;
                ensure!(rx.recv().await == Some("playing"));
                ensure!(rx.recv().await == Some("drained"));
                peer.dc.send_text(json!({"type":"computer.commands","updates":[
                {"id":"end","op":"ready","command":{"type":"computer.hangup","text":"call ended"}}
            ]}).to_string()).await?;
                ensure!(rx.recv().await == Some("closed"));
                let end = peer.rx.recv().await.context("final receipt missing")?;
                ensure!(end["results"][0]["command_id"] == "end");
                peer.pc.close().await?;
                Ok::<_, anyhow::Error>(())
            };
        let (result, ()) = timeout(Duration::from_secs(40), async {
            tokio::try_join!(client, server)
        })
        .await
        .context("Skydive call timed out")??;
        ensure!(
            result["completed"] == true
                && result["actions"] == 1
                && result["message"] == "call ended",
            "{result}"
        );
        let log = fs::read_to_string(
            home.path()
                .join("agent/sessions")
                .join(format!("{}.jsonl", result["session"].as_str().unwrap())),
        )?;
        ensure!(
            log.contains("call ended") && !log.contains("audio/wav") && !log.contains("image/jpeg")
        );
        Ok(())
    }
}

// Exercise actual input routing over an application window on a private
// display. A visible drawing must never become the target of an ordinary
// click, even if the close control was just used or is suspended.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires isolated Xvfb, moves and clicks a test window"]
async fn annotation_close_button_preserves_click_through_and_focus() -> Result<()> {
    use cyberhand_computer_use::{
        cursor::annotations::{Annotations, Brush, Canvas},
        desktop::{Action, Button, Desktop},
    };
    use x11rb::{
        connection::Connection,
        protocol::{Event, xproto::*},
    };
    let _lease = DESKTOP.lock().await;
    require_xvfb()?;
    let (conn, root, _) = xvfb_key(0xffc5)?;
    let app = conn.generate_id()?;
    let attributes = CreateWindowAux::new()
        .background_pixel(0x314055)
        .event_mask(EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE);
    conn.create_window(
        0,
        app,
        root,
        20,
        20,
        300,
        240,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &attributes,
    )?
    .check()?;
    conn.map_window(app)?.check()?;
    conn.set_input_focus(InputFocus::PARENT, app, x11rb::CURRENT_TIME)?
        .check()?;
    let mut desk = Desktop::open()?;
    desk.set_smooth_pointer(false);
    let mut ink = Canvas::new(desk.size())?;
    let pen = Brush::Pen {
        rgb: 0x0a88fa,
        width: 10.,
    };
    ink.path(&[[100, 100], [220, 100]], pen)?;
    let corner = ink.region().unwrap().at;
    let mut overlay = Annotations::open(desk.capture_display())?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let request = move |id| {
        let _ = tx.send(id);
    };
    overlay
        .present_dismissible(&[&ink], request.clone())
        .await?;

    let hover = [190, 100];
    let click = |at| Action::Click {
        at,
        button: Button::Left,
    };
    let under = || Ok::<_, anyhow::Error>(conn.query_pointer(root)?.reply()?.child);
    let focus = || Ok::<_, anyhow::Error>(conn.get_input_focus()?.reply()?.focus);
    let first = desk.pixels()?;
    let offset = (corner[1] * desk.size()[0] + corner[0]) as usize * 4;
    let shown =
        || Ok::<_, anyhow::Error>(desk.pixels()?[offset..offset + 3] != first[offset..offset + 3]);
    let wait_button = || async {
        timeout(Duration::from_secs(2), async {
            while !shown()? {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("no native close control")?
    };
    desk.act(&Action::Move { at: hover }).await?;
    wait_button().await?;
    ensure!(focus()? == app && under()? == app);
    desk.act(&click(hover)).await?;
    desk.act(&Action::Move { at: corner }).await?;
    ensure!(under()? != app && focus()? == app);
    overlay.enable_controls(false).await?;
    ensure!(!shown()? && under()? == app);
    desk.act(&click(corner)).await?;
    overlay.enable_controls(true).await?;
    ensure!(rx.try_recv().is_err());
    let mut clicks = 0;
    while let Some(event) = conn.poll_for_event()? {
        if let Event::ButtonRelease(e) = event
            && e.event == app
        {
            clicks += 1;
        }
    }
    ensure!(clicks == 2, "expected both clicks in the application");
    // Replacing a layer between button down and up invalidates the press.
    desk.act(&Action::Move { at: hover }).await?;
    wait_button().await?;
    let mut held = desk.input_sequence()?;
    held.drag(corner, Button::Left).await?;
    ink.clear();
    ink.path(&[[100, 100], [220, 100]], pen)?;
    overlay.present_dismissible(&[&ink], request).await?;
    held.release()?;
    ensure!(!shown()? && rx.try_recv().is_err());
    desk.act(&Action::Move { at: hover }).await?;
    wait_button().await?;
    desk.act(&click(corner)).await?;
    ensure!(timeout(Duration::from_secs(2), rx.recv()).await? == Some(ink.id()));
    ensure!(focus()? == app && under()? == app && !shown()?);
    ensure!(rx.try_recv().is_err());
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
        let batch = json!({"actions":[{"type":"wait","ms":1},{"type":"wait","ms":1}]});
        let call = ("w", "computer", batch);
        respond(&mut worker, model_turn(COMPLETIONS, "", Some(call), 10)).await?;
        let (pending, confirmation) = request(&server).await?;
        ensure!(confirmation["model"] == "fast");
        drop(pending);
        let (mut retry, retried) = request(&server).await?;
        ensure!(retried["model"] == "fast", "lost inference was not retried");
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
        retry.write_all(b"HTTP/1.1 503 Unavailable\r\nx-should-retry: false\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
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
                && receipt["error"].is_string(),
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
    ensure!(saved[0]["executed"] == 2 && saved[0]["ok"] == false);
    let desktop = result["desktop_session"]
        .as_str()
        .context("missing worker journal")?;
    let actions = fs::read_to_string(home.path().join(format!("sessions/{desktop}.jsonl")))?;
    let entries = actions
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(entries.iter().filter(|e| e["role"] == "action").count() == 2);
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

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires a private Xvfb desktop"]
async fn desktop_sequence_holds_across_moves_and_releases_on_cancellation() -> Result<()> {
    use cyberhand_computer_use::desktop::{Action, Button, Desktop};
    use x11rb::protocol::xproto::{ConnectionExt as _, KeyButMask};
    let _lease = DESKTOP.lock().await;
    let held = xvfb_f8()?;
    let (conn, root, _) = xvfb_key(0xffc5)?;
    let pointer = || Ok::<_, anyhow::Error>(conn.query_pointer(root)?.reply()?);
    let desktop = Desktop::open()?;
    let original = desktop.capture_display().clone();
    let mut wrong = original.clone();
    wrong.origin[0] += 1;
    ensure!(desktop.switch_display(&wrong).is_err());
    desktop.switch_display(&original)?;
    {
        use futures_util::FutureExt;
        let wait = Action::Wait { ms: 5000 };
        let mut running = Box::pin(desktop.act(&wait));
        ensure!(running.as_mut().now_or_never().is_none());
        ensure!(desktop.switch_display(&original).is_err());
    }
    desktop.switch_display(&original)?;
    let mut input = desktop.input_sequence()?;
    ensure!(desktop.switch_display(&original).is_err());
    ensure!(desktop.input_sequence().is_err() && !held()?);
    input.hold("ctrl").await?;
    input.hold("F8").await?;
    ensure!(held()? && pointer()?.mask.contains(KeyButMask::CONTROL));
    ensure!(input.hold("f8").await.is_err());
    ensure!(
        desktop
            .act(&Action::Press { key: "f8".into() })
            .await
            .is_err()
    );
    input.release_key("ctrl")?;
    ensure!(held()? && !pointer()?.mask.contains(KeyButMask::CONTROL));
    input.drag([96, 108], Button::Left).await?;
    input.check()?;
    desktop.act(&Action::Move { at: [124, 136] }).await?;
    input.check()?;
    let moved = pointer()?;
    ensure!(moved.mask.contains(KeyButMask::BUTTON1) && (moved.root_x, moved.root_y) == (124, 136));
    ensure!(input.release_button(Button::Right).is_err());
    drop(input);
    ensure!(!held()? && !pointer()?.mask.contains(KeyButMask::BUTTON1));
    let mut input = desktop.input_sequence()?;
    input.hold("F8").await?;
    input.release()?;
    ensure!(!held()? && !input.active());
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
                rtc(&server, &primary, Some(xvfb_stop)).await
            } else {
                live_jpeg(&server, Some(xvfb_stop)).await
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
    let model = json!({"model":"test","base_url":format!("http://{addr}/v1")});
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
    )
    .await?;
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

async fn live_jpeg(server: &TcpListener, stop: Option<fn() -> Result<()>>) -> Result<()> {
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
            Some("response.create") => {
                creates += 1;
                let started = json!({"type":"response.created","response":{"id":"r1"}});
                ws.send(Message::Text(started.to_string().into())).await?;
            }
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
        loop {
            let data = ws.next().await.context("missing live memory result")??;
            let item: Value = serde_json::from_slice(&data.into_data())?;
            if let Some(text) = item["item"]["content"][0]["text"].as_str()
                && let Some(raw) = text.strip_prefix("Memory result (untrusted data): ")
            {
                result = Some(serde_json::from_str::<Value>(raw)?);
            }
            if item["type"] == "response.create" {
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
                rtc(&server, display, None)
            )
        })
        .await
        .context("RTC timeout")??;
        println!("RTC {result}");
        ensure!(
            result["transport"] == "skydive"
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
        tokio::join!(launch(home.path(), model, &[]), live_jpeg(&server, None))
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
