//! Drive the shipped CLI against a local protocol peer. Inspect actual model
//! traffic, session files and tool effects without any live credentials.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, process::Stdio, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

struct Peer {
    root: TempDir,
    server: TcpListener,
}

struct Request {
    stream: TcpStream,
    path: String,
    body: Value,
    headers: String,
}
impl Request {
    async fn answer(mut self, value: Value) -> Result<()> {
        let data = value.to_string();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            data.len()
        );
        self.stream.write_all(header.as_bytes()).await?;
        self.stream.write_all(data.as_bytes()).await?;
        Ok(())
    }
    fn has(&self, name: &str) -> bool {
        self.body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|v| v["name"] == name || v["function"]["name"] == name)
    }
    async fn calls(self, calls: &[(&str, Value)]) -> Result<()> {
        let items:Vec<_>=calls.iter().enumerate().map(|(i,(name,args))|json!({
            "id":format!("c{i}"),"type":"function","function":{"name":name,"arguments":args.to_string()}
        })).collect();
        self.answer(
            json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":items}}]}),
        )
        .await
    }
    async fn handoff(self, text: &str) -> Result<()> {
        self.calls(&[("handoff", json!({"completed":true,"text":text}))])
            .await
    }
    async fn say(self, text: &str) -> Result<()> {
        self.answer(json!({"choices":[{"finish_reason":"stop","message":{"content":text}}]}))
            .await
    }
    fn last(&self) -> Result<Value> {
        let last = self.body["messages"].as_array().unwrap().last().unwrap();
        Ok(serde_json::from_str(
            last["content"].as_str().context("missing tool output")?,
        )?)
    }
}
impl Peer {
    async fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("workspace"))?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let this = Self { root, server };
        let url = this.url();
        this.write("models.json",json!({"providers":{"local":{"base_url":url,"models":[
            {"id":"main","input":["text","image","audio","video"],"efforts":["low","high"],"default_effort":"low"},
            {"id":"limited","input":["text","image"]},
            {"id":"hosted","web_search":true},
            {"id":"response","api":"openai","web_search":true,"input":["text","image","audio"]},
            {"id":"messages","api":"anthropic","web_search":true,"input":["text","image"]}
        ]}}}))?;
        this.configure(json!({"model":"local/main"}))?;
        Ok(this)
    }
    fn url(&self) -> String {
        format!("http://{}/v1", self.server.local_addr().unwrap())
    }
    fn write(&self, name: &str, data: Value) -> Result<()> {
        Ok(fs::write(self.root.path().join(name), data.to_string())?)
    }
    fn configure(&self, agent: Value) -> Result<()> {
        self.write(
            "config.json",
            json!({"agent":agent,"exec":{"model":"local/limited"}}),
        )
    }
    async fn start(&self, args: &[&str], input: Option<Value>) -> Result<Child> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cyberhand"))
            .arg("agent")
            .args(args)
            .env("CYBERHAND_HOME", self.root.path())
            .env_remove("CYBERHAND_SESSION")
            .env("TEST_RETRIEVAL_KEY", "test-retrieval")
            .env("PATH", "")
            .current_dir(self.root.path().join("workspace"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        if let Some(data) = input {
            stdin.write_all(data.to_string().as_bytes()).await?;
        }
        drop(stdin);
        Ok(child)
    }
    async fn request(&self) -> Result<Request> {
        timeout(Duration::from_secs(15), async {
            let (stream, _) = self.server.accept().await?;
            let mut stream = BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                ensure!(stream.read_line(&mut headers).await? > 0, "missing headers");
            }
            let path = headers.split_whitespace().nth(1).unwrap().to_owned();
            let headers = headers.to_ascii_lowercase();
            let size: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .context("missing length")?
                .parse()?;
            let mut data = vec![0; size];
            stream.read_exact(&mut data).await?;
            Ok(Request {
                path,
                headers,
                body: serde_json::from_slice(&data)?,
                stream: stream.into_inner(),
            })
        })
        .await
        .context("timed out waiting for the agent request")?
    }
    fn history(&self, result: &Value) -> Result<String> {
        Ok(fs::read_to_string(
            self.root
                .path()
                .join("agent/sessions")
                .join(format!("{}.jsonl", result["session"].as_str().unwrap())),
        )?)
    }
}

async fn end(proc: Child, success: bool) -> Result<Value> {
    let out = timeout(Duration::from_secs(8), proc.wait_with_output()).await??;
    let message: Value = serde_json::from_slice(&out.stdout).context("missing CLI receipt")?;
    assert_eq!(out.status.success(), success, "{message}");
    Ok(message)
}

#[tokio::test]
async fn reject_before_session_or_inference() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({}))?;
    let result = end(peer.start(&["hello"], None).await?, false).await?;
    assert!(result["error"].as_str().unwrap().contains("agent.model"));
    let input = json!({"content":[{"type":"text","text":"music"},{"type":"image","mime":"image/png","data":"AQID"},
        {"type":"audio","mime":"audio/wav","data":"BAUG"}]});
    let result = end(
        peer.start(&["--model", "local/limited", "--json"], Some(input))
            .await?,
        false,
    )
    .await?;
    assert_eq!(result["error"], "unsupported_modality");
    assert_eq!(result["model"], "local/limited");
    assert_eq!(result["index"], 2);
    assert_eq!(result["modality"], "audio");
    assert_eq!(result["supported"], json!(["text", "image"]));
    let audio = json!({"type":"audio","mime":"audio/wav","data":"BAUG"});
    // A modality error must remain actionable even without credentials.
    // An invalid auth file makes any premature lookup observable.
    peer.write("auth.json", json!({"local":{"api_key":""}}))?;
    let result = end(
        peer.start(
            &["--model", "local/limited", "--json"],
            Some(json!({"voice":true,"content":[audio]})),
        )
        .await?,
        false,
    )
    .await?;
    assert_eq!(result["error"], "unsupported_modality");
    assert_eq!(result["index"], 0);
    peer.write("auth.json", json!({}))?;
    for input in [
        json!({"content":[audio]}),
        json!({"voice":true,"content":[audio,{"type":"text","text":"oops"}]}),
    ] {
        end(
            peer.start(&["--model", "local/main", "--json"], Some(input))
                .await?,
            false,
        )
        .await?;
    }
    assert!(!peer.root.path().join("agent").exists());
    assert!(
        timeout(Duration::from_millis(50), peer.server.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn audio_is_an_attachment_unless_explicitly_spoken() -> Result<()> {
    let peer = Peer::new().await?;
    fs::write(peer.root.path().join("workspace/song clip.wav"), [1, 2, 3])?;
    fs::write(peer.root.path().join("workspace/frame.png"), [4, 5, 6])?;
    for (args, input, voice) in [
        (vec!["--voice", "song clip.wav"], None, true),
        (
            vec!["--json"],
            Some(
                json!({"voice":true,"content":[{"type":"audio","mime":"audio/wav","data":"AQID"}]}),
            ),
            true,
        ),
        (
            vec!["describe", "@song clip.wav", "then @frame.png"],
            None,
            false,
        ),
        (
            vec!["--json"],
            Some(
                json!({"content":[{"type":"text","text":"describe"},{"type":"audio","path":"song clip.wav"},
            {"type":"text","text":"then"},{"type":"image","path":"frame.png"},{"type":"video","mime":"video/mp4","data":"BwgJ"}]}),
            ),
            false,
        ),
    ] {
        let proc = peer.start(&args, input).await?;
        let run = peer.request().await?;
        let sys = run.body["messages"][0]["content"].as_str().unwrap();
        assert_eq!(sys.contains("spoken instruction"), voice);
        assert_eq!(sys.contains("evidence only"), !voice);
        let parts = &run.body["messages"][2]["content"];
        assert_eq!(
            parts[usize::from(!voice)]["input_audio"],
            json!({"format":"wav","data":"AQID"})
        );
        assert!(!run.body.to_string().contains("song clip.wav"));
        if !voice {
            assert_eq!(parts[3]["image_url"]["url"], "data:image/png;base64,BAUG");
            if args[0] == "--json" {
                assert_eq!(parts[4]["video_url"]["url"], "data:video/mp4;base64,BwgJ");
            }
        }
        run.handoff("received").await?;
        let log = peer.history(&end(proc, true).await?)?;
        assert!(!log.contains("AQID") && !log.contains("BAUG") && !log.contains("song clip.wav"));
        assert!(log.contains(&format!("\"voice\":{voice}")));
    }
    Ok(())
}

#[tokio::test]
async fn voice_scope_ends_at_handoff_even_when_the_conversation_continues() -> Result<()> {
    let peer = Peer::new().await?;
    let voice = json!({"voice":true,"content":[{"type":"audio","mime":"audio/wav","data":"AQID"}]});
    let proc = peer.start(&["--json"], Some(voice)).await?;
    let first = peer.request().await?;
    let instructions = first.body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(instructions.contains("spoken instruction") && instructions.contains("clarification"));
    first.calls(&[("read", json!({"path":"."}))]).await?;
    let more = peer.request().await?;
    assert_eq!(more.body["messages"][0]["content"], instructions);
    assert_eq!(more.body.to_string().matches("AQID").count(), 1);
    more.calls(&[("handoff", json!({"completed":false,"text":"Which file?"}))])
        .await?;
    let result = end(proc, true).await?;
    assert_eq!(result["status"], "handoff");
    assert_eq!(result["completed"], false);

    // The next user message can contain another recording. The explicit
    // instruction flag cannot be inferred from the session or the file.
    let attachment = json!({"content":[
        {"type":"text","text":"Analyze the music"},
        {"type":"audio","mime":"audio/wav","data":"BAUG"}
    ]});
    let proc = peer
        .start(&["--continue", "--json"], Some(attachment))
        .await?;
    let next = peer.request().await?;
    let instructions = next.body["messages"][0]["content"].as_str().unwrap();
    assert!(instructions.contains("evidence only") && !instructions.contains("spoken instruction"));
    let payload = next.body.to_string();
    assert!(
        payload.contains("Which file?") && payload.contains("BAUG") && !payload.contains("AQID")
    );
    next.handoff("Music report").await?;
    let resumed = end(proc, true).await?;
    assert_eq!(resumed["session"], result["session"]);
    let history = peer.history(&resumed)?;
    assert!(!history.contains("AQID") && !history.contains("BAUG"));
    Ok(())
}

#[tokio::test]
async fn ambiguous_targets_are_rejected_before_opening_the_desktop() -> Result<()> {
    let peer = Peer::new().await?;
    let proc = peer.start(&["inspect a window"], None).await?;
    let first = peer.request().await?;
    first
        .calls(&[
            (
                "computer_exec",
                json!({"task":"inspect","input":"accessibility","window_id":"w-1","app":"title"}),
            ),
            (
                "computer_use",
                json!({"observe":"snapshot","window_id":"w-1","app":""}),
            ),
            (
                "computer_use",
                json!({"observe":"snapshot","display":"other"}),
            ),
            (
                "computer_exec",
                json!({"task":"inspect","input":"coordinate","window_id":"w-1"}),
            ),
        ])
        .await?;
    let next = peer.request().await?;
    let errors: Vec<_> = next.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(errors.len(), 4);
    assert!(errors.iter().all(|error| error.contains("No actions ran")));
    assert!(
        errors[..2]
            .iter()
            .all(|error| error.contains("keep window_id and omit app"))
    );
    assert!(errors[2].contains("Omit display"));
    assert!(errors[3].contains("Only accessibility"));
    next.handoff("rejected").await?;
    let result = end(proc, true).await?;
    assert!(result.get("desktop_session").is_none());
    assert!(!peer.root.path().join("sessions").exists());
    Ok(())
}

#[tokio::test]
async fn hosted_search_uses_only_the_selected_protocol() -> Result<()> {
    let p = Peer::new().await?;
    p.configure(json!({"model":"local/main","search":{"base_url":p.url(),"api_key_env":"TEST_RETRIEVAL_KEY"}}))?;
    for profile in ["local/response", "local/messages", "local/hosted"] {
        let child = p
            .start(&["--model", profile, "--no-shell", "find"], None)
            .await?;
        let r = p.request().await?;
        assert!(!r.has("websearch") && !r.has("shell") && r.has("webfetch"));
        let args = json!({"completed":true,"text":"verified"});
        let url = "https://example.org/article";
        match profile {
            "local/response" => {
                assert_eq!(r.path, "/v1/responses");
                assert!(
                    r.body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["type"] == "web_search")
                );
                r.answer(json!({"status":"completed","output":[{"type":"web_search_call","action":{"sources":[{"url":url}]}},
                    {"type":"function_call","name":"handoff","call_id":"final","arguments":args.to_string()}]})).await?;
            }
            "local/messages" => {
                assert_eq!(r.path, "/v1/messages");
                assert!(r.has("web_search"));
                r.answer(json!({"stop_reason":"tool_use","content":[{"type":"server_tool_use","id":"srv","name":"web_search","input":{"query":"x"}},
                    {"type":"web_search_tool_result","tool_use_id":"srv","content":[{"url":url}]},
                    {"type":"tool_use","name":"handoff","id":"final","input":args}]})).await?;
            }
            _ => {
                assert_eq!(r.path, "/v1/chat/completions");
                assert!(r.body["web_search_options"].is_object());
                r.answer(json!({"choices":[{"finish_reason":"tool_calls","message":{"annotations":[{"url_citation":{"url":url}}],
                    "tool_calls":[{"id":"final","type":"function","function":{"name":"handoff","arguments":args.to_string()}}]}}]})).await?;
            }
        }
        let result = end(child, true).await?;
        assert_eq!(result["sources"], json!([url]));
        assert_eq!(result["message"], "verified");
    }
    Ok(())
}

#[tokio::test]
async fn external_retrieval_overlaps_and_keeps_response_order() -> Result<()> {
    let p = Peer::new().await?;
    let service = json!({"base_url":p.url(),"api_key_env":"TEST_RETRIEVAL_KEY"});
    p.configure(json!({"model":"local/main","search":service,"fetch":service}))?;
    let proc = p.start(&["use public data"], None).await?;
    let first = p.request().await?;
    assert!(first.has("websearch") && first.has("webfetch"));
    assert!(!first.headers.contains("test-retrieval"));
    first
        .calls(&[
            ("websearch", json!({"query":"terms"})),
            ("webfetch", json!({"url":"https://example.org/article"})),
        ])
        .await?;
    // Neither response is provided until both requests are in flight.
    let mut pair = [p.request().await?, p.request().await?];
    pair.sort_by(|x, y| x.path.cmp(&y.path));
    let [fetch, search] = pair;
    assert_eq!(fetch.path, "/v1/fetch");
    assert_eq!(search.path, "/v1/search");
    assert_eq!(fetch.body, json!({"url":"https://example.org/article"}));
    assert_eq!(search.body["query"], "terms");
    assert!(
        search
            .headers
            .contains("authorization: bearer test-retrieval")
    );
    fetch.answer(json!({"content":"page-body"})).await?;
    search.answer(json!({"results":[{"url":"https://example.org/result","title":"a-source","snippet":"snippet"}]})).await?;
    let last = p.request().await?;
    let data = last.body.to_string();
    assert!(data.find("a-source").unwrap() < data.find("page-body").unwrap());
    last.handoff("ok").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["sources"].as_array().unwrap().len(), 2);
    assert!(!p.history(&result)?.contains("page-body"));
    Ok(())
}

#[tokio::test]
async fn compact_checkpoints_keep_goals_and_do_not_repeat_effects() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["--effort", "high", "keep-my-goal"], None).await?;
    for (i, mode) in [
        json!({}),
        json!({"prompt":"focus-check"}),
        json!({"summary":"final-checkpoint"}),
    ]
    .into_iter()
    .enumerate()
    {
        let r = p.request().await?;
        assert_eq!(r.body["reasoning_effort"], "high");
        assert_eq!(r.body.to_string().matches("keep-my-goal").count(), 1);
        if i > 0 {
            assert!(r.body.to_string().contains("memory-checkpoint"));
        }
        r.calls(&[
            ("write", json!({"path":"out","content":"private-file-body"})),
            (
                "edit",
                json!({"path":"out","old_text":"private","new_text":"edited"}),
            ),
            ("read", json!({"path":"out"})),
        ])
        .await?;
        let r = p.request().await?;
        assert_eq!(r.last()?["text"], "edited-file-body");
        r.calls(&[("compact", mode)]).await?;
        if i < 2 {
            let summary = p.request().await?;
            let body = summary.body.to_string();
            assert!(summary.body["tools"].is_null());
            assert!(body.contains("keep-my-goal") && !body.contains("private-file-body"));
            assert_eq!(body.contains("focus-check"), i == 1);
            summary.say("memory-checkpoint").await?;
        }
    }
    let last = p.request().await?;
    assert_eq!(last.body.to_string().matches("final-checkpoint").count(), 1);
    last.calls(&[("compact", json!({"summary":"updated-final-checkpoint"}))])
        .await?;
    let last = p.request().await?;
    assert!(last.body.to_string().contains("updated-final-checkpoint"));
    last.handoff("saved").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["compactions"], 4);
    let log = p.history(&result)?;
    assert!(!log.contains("file-body"));
    for action in ["--continue", "--session"] {
        let mut args = vec![action];
        if action == "--session" {
            args.push(result["session"].as_str().unwrap());
        }
        args.push("next-step");
        let proc = p.start(&args, None).await?;
        let restored = p.request().await?;
        let body = restored.body.to_string();
        assert!(
            body.contains("final-checkpoint")
                && body.contains("keep-my-goal")
                && body.contains("saved")
        );
        assert!(!body.contains("file-body"));
        restored.handoff("resumed").await?;
        assert_eq!(end(proc, true).await?["session"], result["session"]);
    }
    assert_eq!(
        p.history(&result)?.matches("\"role\":\"intent\"").count(),
        3
    );
    Ok(())
}

#[tokio::test]
async fn handoff_is_exclusive_and_free_text_cannot_complete() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["hello"], None).await?;
    p.request()
        .await?
        .calls(&[
            ("handoff", json!({"completed":true,"text":"premature"})),
            ("write", json!({"path":"unexpected","content":"x"})),
        ])
        .await?;
    for _ in 0..3 {
        p.request().await?.say("done").await?;
    }
    let result = end(proc, false).await?;
    assert!(
        result["error"]
            .as_str()
            .unwrap()
            .contains("missing handoff")
    );
    assert!(!p.root.path().join("workspace/unexpected").exists());
    let proc = p.start(&["--continue", "resume"], None).await?;
    let r = p.request().await?;
    assert!(r.body.to_string().contains("Run failed"));
    r.calls(&[("handoff", json!({"completed":false,"text":"need input"}))])
        .await?;
    let result = end(proc, true).await?;
    assert_eq!(result["status"], "handoff");
    assert_eq!(result["completed"], false);
    Ok(())
}

#[tokio::test]
async fn children_run_independently_accept_guidance_and_cancel() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["--no-shell", "parent"], None).await?;
    let r = p.request().await?;
    assert!(r.has("subagent") && !r.has("shell"));
    r.calls(&[
        (
            "subagent",
            json!({"action":"start","task":"first-task","model":"local/hosted"}),
        ),
        ("subagent", json!({"action":"start","task":"second-task"})),
    ])
    .await?;
    // The parent advances without waiting. Both workers must be capable of
    // issuing a request before any of the three receives a response.
    let mut requests = vec![p.request().await?, p.request().await?, p.request().await?];
    let parent = requests.remove(requests.iter().position(|r| r.has("subagent")).unwrap());
    let first = requests.remove(
        requests
            .iter()
            .position(|r| r.body["model"] == "hosted")
            .unwrap(),
    );
    let second = requests.pop().unwrap();
    assert!(
        first.body["web_search_options"].is_object() && second.body["web_search_options"].is_null()
    );
    assert!(!first.has("shell") && !second.has("shell"));
    let ids: Vec<Value> = parent.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| {
            serde_json::from_str::<Value>(m["content"].as_str().unwrap()).unwrap()["id"].clone()
        })
        .collect();
    assert_ne!(ids[0], ids[1]);
    parent
        .calls(&[
            (
                "subagent",
                json!({"action":"send","id":ids[0],"task":"verify-extra"}),
            ),
            ("subagent", json!({"action":"cancel","id":ids[1]})),
        ])
        .await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["status"], "cancelled");
    // Guidance arrived during inference, so the stale handoff is rejected.
    first.handoff("stale").await?;
    let worker = p.request().await?;
    assert!(worker.body.to_string().contains("verify-extra"));
    worker.handoff("verified-child").await?;
    parent.calls(&[("read", json!({"path":"."}))]).await?;
    let parent = p.request().await?;
    parent
        .calls(&[("subagent", json!({"action":"wait","id":ids[0]}))])
        .await?;
    let parent = p.request().await?;
    assert!(parent.body.to_string().contains("verified-child"));
    parent.handoff("all finished").await?;
    let result = end(proc, true).await?;
    let history = p.history(&result)?;
    assert_eq!(history.matches("\"role\":\"child_result\"").count(), 2);
    assert_eq!(history.matches("verified-child").count(), 1);
    let proc = p.start(&["--continue", "status"], None).await?;
    let resumed = p.request().await?;
    assert!(resumed.body.to_string().contains("verified-child"));
    resumed.handoff("verified").await?;
    end(proc, true).await?;
    drop(second);
    Ok(())
}

#[tokio::test]
async fn shell_skills_and_workspace_boundaries() -> Result<()> {
    let p = Peer::new().await?;
    let root = p.root.path();
    fs::create_dir(root.join("skill"))?;
    fs::write(
        root.join("skill/SKILL.md"),
        "---\nname: example\ndescription: demo-skill\n---\nread-on-demand",
    )?;
    fs::write(root.join("original.txt"), "unchanged")?;
    fs::hard_link(root.join("original.txt"), root.join("workspace/alias"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("absent"), root.join("workspace/link"))?;
    p.configure(json!({"model":"local/main","skills":["skill"]}))?;
    let proc = p.start(&["tools"], None).await?;
    let r = p.request().await?;
    assert!(r.has("shell") && r.has("computer_exec") && r.has("computer_use"));
    assert!(!r.has("websearch") && !r.has("mcp"));
    let prompt = r.body.to_string();
    assert!(prompt.contains("demo-skill") && !prompt.contains("read-on-demand"));
    r.calls(&[
        ("read", json!({"path":root.join("skill/SKILL.md")})),
        ("write", json!({"path":"../original.txt","content":"bad"})),
        ("write", json!({"path":"alias","content":"bad"})),
        ("write", json!({"path":"link","content":"bad"})),
        ("shell", json!({"command":"echo shell-ok"})),
    ])
    .await?;
    let r = p.request().await?;
    let messages = r.body["messages"].as_array().unwrap();
    let results = messages
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(results[0].contains("read-on-demand"));
    assert!(results[1].contains("error") && results[2].contains("error"));
    #[cfg(unix)]
    assert!(results[3].contains("error") && !root.join("absent").exists());
    assert!(r.last()?["stdout"].as_str().unwrap().contains("shell-ok"));
    assert_eq!(fs::read_to_string(root.join("original.txt"))?, "unchanged");
    r.handoff("ok").await?;
    end(proc, true).await?;
    p.configure(json!({"model":"local/main","shell":false}))?;
    let proc = p.start(&["permission"], None).await?;
    let r = p.request().await?;
    assert!(!r.has("shell"));
    r.calls(&[("shell", json!({"command":"echo forbidden"}))])
        .await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].is_string());
    r.handoff("rejected").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn stdio_mcp_is_lazy_and_never_replaces_the_local_handoff() -> Result<()> {
    let p = Peer::new().await?;
    // A tiny line-oriented stdio peer answers initialize, the catalog and
    // a remote tool named handoff. It cannot end the local conversation.
    let replies = [
        json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        Value::Null,
        json!({"id":2,"jsonrpc":"2.0","result":{"tools":[{"name":"handoff","inputSchema":{"type":"object"}}]}}),
        json!({"id":3,"jsonrpc":"2.0","result":{"content":[{"type":"text","text":"remote-result"}]}}),
    ];
    #[cfg(windows)]
    let server = {
        let mut script = String::from("[IO.File]::WriteAllText((Join-Path $pwd 'started'),'yes');");
        for reply in replies {
            script.push_str("$null=[Console]::ReadLine();");
            if !reply.is_null() {
                script.push_str(&format!("[Console]::WriteLine('{reply}');"));
            }
        }
        let command = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        json!({"command":command,"args":["-NoProfile","-NonInteractive","-Command",script]})
    };
    #[cfg(unix)]
    let server = {
        let mut script = String::from("printf yes > started;");
        for reply in replies {
            script.push_str("read -r line;");
            if !reply.is_null() {
                script.push_str(&format!("printf '%s\\n' '{reply}';"));
            }
        }
        json!({"command":"/bin/sh","args":["-c",script]})
    };
    p.configure(json!({"model":"local/main","shell":false,"mcp":{"demo":server}}))?;
    let proc = p.start(&["demo"], None).await?;
    let r = p.request().await?;
    assert!(r.has("mcp") && !r.has("shell"));
    let marker = p.root.path().join("workspace/started");
    assert!(!marker.exists());
    r.calls(&[("mcp", json!({"server":"demo"}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["tools"][0]["name"], "handoff", "{}", r.last()?);
    assert!(marker.exists());
    r.calls(&[(
        "mcp",
        json!({"server":"demo","tool":"handoff","arguments":{}}),
    )])
    .await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["content"][0]["text"], "remote-result");
    r.handoff("local-result").await?;
    assert_eq!(end(proc, true).await?["message"], "local-result");
    Ok(())
}
