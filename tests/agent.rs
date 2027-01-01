//! Drive the shipped CLI against a local protocol peer. Inspect actual model
//! traffic, session files and tool effects without any live credentials.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Stdio, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

struct Peer {
    root: TempDir,
    address: std::net::SocketAddr,
    requests: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Result<Request>>>,
}

struct Request {
    stream: TcpStream,
    path: String,
    body: Value,
    headers: String,
}
impl Request {
    async fn read(server: &TcpListener) -> Result<Option<Request>> {
        let (stream, _) = server.accept().await?;
        timeout(Duration::from_secs(15), async {
            let mut stream = BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                // An interrupted host can close its separate title socket
                // between TCP connect and the first HTTP byte. It has no
                // request to replay. A partial header or body is still a
                // real transport failure and must fail the test.
                if stream.read_line(&mut headers).await? == 0 {
                    ensure!(headers.is_empty(), "truncated request headers");
                    return Ok(None);
                }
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
            Ok(Some(Request {
                path,
                headers,
                body: serde_json::from_slice(&data)?,
                stream: stream.into_inner(),
            }))
        })
        .await
        .context("timed out waiting for the agent request")?
    }

    fn naming(&self) -> bool {
        self.body["tool_choice"] == "none" || self.body["tool_choice"]["type"] == "none"
    }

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
    async fn overflow(mut self) -> Result<()> {
        self.stream
            .write_all(b"HTTP/1.1 413 Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        Ok(())
    }
    // Report measured pressure on a complete call. The small test inputs
    // can still be retained, so each automatic cut spans whole exchanges.
    async fn pressure(self, name: &str, args: Value) -> Result<()> {
        self.answer(json!({
            "choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[{
                "id":"pressure","type":"function","function":{"name":name,"arguments":args.to_string()}
            }]}}],
            "usage":{"prompt_tokens":51000,"completion_tokens":40}
        })).await
    }
    fn has(&self, name: &str) -> bool {
        self.body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|v| v["name"] == name || v["function"]["name"] == name)
    }
    async fn calls(self, calls: &[(&str, Value)]) -> Result<()> {
        if self.path == "/v1/responses" {
            let output: Vec<_> = calls.iter().enumerate().map(|(i,(name,args))|json!({
                "type":"function_call","call_id":format!("c{i}"),"name":name,"arguments":args.to_string()
            })).collect();
            return self
                .answer(json!({"status":"completed","output":output}))
                .await;
        }
        if self.path == "/v1/messages" {
            let content: Vec<_> = calls
                .iter()
                .enumerate()
                .map(|(i, (name, args))| {
                    json!({
                        "type":"tool_use","id":format!("c{i}"),"name":name,"input":args
                    })
                })
                .collect();
            return self
                .answer(json!({"stop_reason":"tool_use","content":content}))
                .await;
        }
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
        if self.path == "/v1/messages" {
            return self
                .answer(json!({"stop_reason":"end_turn","content":[{"type":"text","text":text}]}))
                .await;
        }
        if self.path == "/v1/responses" {
            return self
                .answer(json!({"status":"completed","output":[
                    {"type":"message","content":[{"type":"output_text","text":text}]}
                ]}))
                .await;
        }
        self.answer(json!({"choices":[{"finish_reason":"stop","message":{"content":text}}]}))
            .await
    }
    fn items(&self) -> &[Value] {
        self.body["messages"]
            .as_array()
            .or_else(|| self.body["input"].as_array())
            .unwrap()
    }
    // Compare complete wire items, including their roles, message boundaries,
    // opaque provider data and the exact order of all native audio blocks.
    fn audio(&self) -> Vec<&str> {
        self.items()
            .iter()
            .flat_map(|item| item["content"].as_array().into_iter().flatten())
            .filter(|part| part["type"] == "input_audio")
            .map(|part| {
                part["input_audio"]["data"]
                    .as_str()
                    .or_else(|| {
                        part["audio_url"]
                            .as_str()?
                            .split_once(',')
                            .map(|(_, data)| data)
                    })
                    .expect("audio payload")
            })
            .collect()
    }
    // Only the runtime observation expires. The system message, tool schemas
    // and every preceding item must remain a prefix of the next request.
    fn prefix(&self) -> Value {
        let mut stable = self.body.clone();
        let key = if self.path == "/v1/responses" {
            "input"
        } else {
            "messages"
        };
        let last = stable[key].as_array_mut().unwrap().pop().unwrap();
        assert!(last.to_string().contains("<runtime>"));
        stable
    }
    fn extends(&self, prefix: &Value) {
        let mut next = self.prefix();
        let key = if self.path == "/v1/responses" {
            "input"
        } else {
            "messages"
        };
        next[key]
            .as_array_mut()
            .unwrap()
            .truncate(prefix[key].as_array().unwrap().len());
        assert_eq!(&next, prefix);
    }
    fn last(&self) -> Result<Value> {
        let last = self.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|v| v["role"] == "tool")
            .context("missing tool message")?;
        Ok(serde_json::from_str(
            last["content"].as_str().context("missing tool output")?,
        )?)
    }
    fn system(&self) -> &str {
        self.body["instructions"]
            .as_str()
            .or_else(|| self.body["system"].as_str())
            .or_else(|| self.body["messages"][0]["content"].as_str())
            .unwrap()
    }
    fn location(&self, label: &str) -> PathBuf {
        self.system()
            .lines()
            .find_map(|s| s.strip_prefix(label))
            .unwrap()
            .into()
    }
    fn workspace(&self) -> PathBuf {
        self.location("Working directory: ")
    }
    fn journal(&self) -> PathBuf {
        self.location("Session log (JSONL): ")
    }
    // The session naming the workspace is its owner. Tool availability
    // depends on configuration and cannot identify a parent or a worker.
    fn is_main(&self) -> bool {
        self.journal().file_stem() == self.workspace().file_name()
    }
    // Exercise the interpreter selected for this host. A fast syntax error
    // would let a cancellation test pass without ever blocking a command.
    fn delay(&self) -> &'static str {
        let path = self.location("Shell: ");
        let name = path.file_stem().unwrap();
        if name.eq_ignore_ascii_case("powershell") || name.eq_ignore_ascii_case("pwsh") {
            "Start-Sleep -Seconds 30"
        } else {
            "/bin/sleep 30"
        }
    }
    fn tail(&self) -> &[Value] {
        let messages = self.body["messages"]
            .as_array()
            .or_else(|| self.body["input"].as_array())
            .unwrap();
        messages.last().unwrap()["content"].as_array().unwrap()
    }
}
impl Peer {
    async fn new() -> Result<Self> {
        Self::listen(true).await
    }

    async fn listen(auto_name: bool) -> Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("workspace"))?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let address = server.local_addr()?;
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        // Metadata may arrive before, during or after a scripted tool
        // exchange, including a single-turn handoff. Do not let that race
        // consume the next action response or hide a real extra turn.
        tokio::spawn(async move {
            loop {
                let incoming = tokio::select! {
                    _ = tx.closed() => break,
                    result = Request::read(&server) => result,
                };
                match incoming.transpose() {
                    None => continue,
                    Some(Ok(req)) if auto_name && req.naming() => {
                        let _ = req.say("Loopback task").await;
                    }
                    Some(item) => {
                        if tx.send(item).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let this = Self {
            root,
            address,
            requests: tokio::sync::Mutex::new(rx),
        };
        let url = this.url();
        this.write("models.json",json!({"providers":{"local":{"base_url":url,"models":[
            {"id":"main","name":"Test Main","input":["text","image","audio","video"],"efforts":["low","high"],"default_effort":"low",
             "context_window":65536,"max_tokens":8192,"cost":{"input":2,"output":4,"cache_read":1}},
            {"id":"limited","input":["text","image"]},
            {"id":"hosted","web_search":true},
            {"id":"response","api":"openai-responses","web_search":true,"input":["text","image","audio","video"],"efforts":["none","medium","high"]},
            {"id":"messages","api":"anthropic-messages","web_search":true,"input":["text","image","audio","video"]}
        ]}}}))?;
        this.configure(json!({"model":"local/main"}))?;
        Ok(this)
    }
    fn url(&self) -> String {
        format!("http://{}/v1", self.address)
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
    // Exercise the Harness-only tool set with a real interactive main
    // request. The local peer supplies every model response, including
    // each independent child inference.
    fn harness(
        &self,
    ) -> Result<(
        cyberhand::agent::interaction::Control,
        impl Future<Output = Result<Value>> + use<>,
    )> {
        use cyberhand::agent::interaction::{Answer, Event, Interaction};
        let (control, ui) = Interaction::new(false, |event| {
            match event {
                Event::Ready { accept, .. } => accept.send(Ok(())).unwrap(),
                Event::Present(item) => {
                    assert_eq!(item.card.as_ref().unwrap().text, "filtered 2");
                    let _ = item.reply.send(Ok(Answer::Choice(0)));
                }
                Event::PresentationCancelled | Event::Stopped => {}
            }
            Ok(())
        });
        Ok((control, self.harness_request(ui)?))
    }
    fn harness_request(
        &self,
        ui: cyberhand::agent::interaction::Interaction,
    ) -> Result<impl Future<Output = Result<Value>> + use<>> {
        use cyberhand::agent::{self, Message, Part};
        let home = self.root.path();
        Ok(agent::run_interactive(
            home.to_owned(),
            cyberhand::config::Config::read(home)?,
            Default::default(),
            Message {
                voice: false,
                content: vec![Part::Text {
                    text: "test".into(),
                }],
            },
            ui.with_harness_skill(),
        ))
    }
    async fn start(&self, args: &[&str], input: Option<Value>) -> Result<Child> {
        self.start_in("workspace", args, input).await
    }
    async fn start_in(&self, cwd: &str, args: &[&str], input: Option<Value>) -> Result<Child> {
        let mut child = Command::new(
            std::env::var_os("CYBERHAND_TEST_BINARY")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into()),
        )
        .arg("agent")
        .args(args)
        .env("CYBERHAND_HOME", self.root.path())
        .env("USERPROFILE", self.root.path())
        .env("HOME", self.root.path())
        .env_remove("CYBERHAND_SESSION")
        .env("TEST_RETRIEVAL_KEY", "test-retrieval")
        .env("PATH", "")
        .current_dir(self.root.path().join(cwd))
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
        timeout(Duration::from_secs(15), self.requests.lock().await.recv())
            .await
            .context("timed out waiting for the agent request")?
            .context("loopback listener stopped")?
    }
    fn history(&self, result: &Value) -> Result<String> {
        Ok(fs::read_to_string(
            self.root
                .path()
                .join("agent/sessions")
                .join(format!("{}.jsonl", result["session"].as_str().unwrap())),
        )?)
    }
    // Count only user speech, including recordings behind a checkpoint.
    // A presentation belongs to the local viewer and cannot be an input.
    fn recordings(&self) -> Result<Vec<String>> {
        let mut clips = vec![];
        for entry in fs::read_dir(self.root.path().join("agent/sessions"))? {
            let path = entry?.path();
            assert!(!path.extension().is_some_and(|ext| ext == "voice"));
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                for line in fs::read_to_string(path)?.lines() {
                    let event: Value = serde_json::from_str(line)?;
                    if event["details"]["speech"].is_object() {
                        clips.push(
                            event["base64"]
                                .as_str()
                                .context("missing audio")?
                                .to_owned(),
                        );
                    } else if event["role"] == "presentation" {
                        assert!(matches!(
                            event["details"]["kind"].as_str(),
                            Some("show" | "speak")
                        ));
                    } else {
                        assert!(event.get("base64").is_none());
                    }
                }
            }
        }
        Ok(clips)
    }
}

async fn end(proc: Child, success: bool) -> Result<Value> {
    let out = timeout(Duration::from_secs(8), proc.wait_with_output()).await??;
    let message: Value = serde_json::from_slice(&out.stdout).context("missing CLI receipt")?;
    assert_eq!(out.status.success(), success, "{message}");
    Ok(message)
}

#[tokio::test]
async fn naming_reuses_the_first_turn_and_manual_names_survive_resume() -> Result<()> {
    for profile in ["local/main", "local/response", "local/messages"] {
        let peer = Peer::listen(false).await?;
        let proc = peer
            .start(&["--model", profile, "请帮我整理季度开支"], None)
            .await?;
        let primary = peer.request().await?;
        let path = primary.path.clone();
        let stable = primary.items()[..primary.items().len() - 1].to_vec();
        assert!(!primary.naming());
        primary.handoff("done").await?;
        let title = peer.request().await?;
        assert!(title.naming());
        assert_eq!(title.path, path);
        assert_eq!(&title.items()[..stable.len()], stable);
        assert_eq!(title.items().len(), stable.len() + 1);
        assert!(!title.body.to_string().contains("<runtime>"));
        title.say("季度开支整理").await?;
        let receipt = end(proc, true).await?;
        assert_eq!(receipt["title"], "季度开支整理");
        assert_eq!(receipt["turns"], 1);
        assert!(!peer.history(&receipt)?.contains("季度开支整理"));
        let id = receipt["session"].as_str().unwrap();
        cyberhand::session::title::rename(&peer.root.path().join("agent"), id, "2027 Budget")?;
        let proc = peer
            .start(&["--model", profile, "--session", id, "continue"], None)
            .await?;
        let next = peer.request().await?;
        assert!(!next.naming() && !next.body.to_string().contains("2027 Budget"));
        next.handoff("done").await?;
        let receipt = end(proc, true).await?;
        assert_eq!(receipt["title"], "2027 Budget");
        assert!(
            timeout(Duration::from_millis(50), peer.request())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn delayed_naming_follows_the_session_without_delaying_another_turn() -> Result<()> {
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{Event, Interaction},
    };
    let peer = Peer::listen(false).await?;
    let admit = |event| {
        if let Event::Ready { accept, .. } = event {
            accept.send(Ok(())).unwrap();
        }
        Ok(())
    };
    let (_, ui) = Interaction::new(false, admit);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let first = peer.harness_request(
        ui.with_title_runtime(tokio::runtime::Handle::current())
            .with_title_listener(move |id, name| {
                tx.send((id, name)).unwrap();
            }),
    )?;
    let (receipt, title) = tokio::try_join!(first, async {
        peer.request().await?.handoff("done").await?;
        peer.request().await
    })?;
    assert!(title.naming());
    let session = receipt["session"].as_str().unwrap().to_string();
    let (control, ui) = Interaction::new(false, admit);
    let home = peer.root.path();
    let second = agent::run_interactive(
        home.to_owned(),
        cyberhand::config::Config::read(home)?,
        agent::Options {
            session: Some(session.clone()),
            ..Default::default()
        },
        Message {
            voice: false,
            content: vec![Part::Text {
                text: "follow up".into(),
            }],
        },
        ui,
    );
    let (receipt, ()) = tokio::try_join!(second, async {
        let request = peer.request().await?;
        let pending = control.activity().title;
        control.title_suggested("other", "Wrong pin".into());
        assert_eq!(control.activity().title, pending);
        title.say("Late title").await?;
        let (id, name) = timeout(Duration::from_secs(3), rx.recv())
            .await?
            .context("missing title")?;
        assert_eq!(id, session);
        control.title_suggested(&id, name.clone());
        assert_eq!(control.activity().title.as_deref(), Some("Late title"));
        cyberhand::session::title::rename(&home.join("agent"), &id, "Manual edit")?;
        control.title_changed(&id, "Manual edit".into());
        control.title_suggested(&id, name);
        assert_eq!(control.activity().title.as_deref(), Some("Manual edit"));
        request.handoff("done").await
    })?;
    assert_eq!(receipt["title"], "Manual edit");
    Ok(())
}

#[tokio::test]
async fn naming_has_no_execution_authority_or_retry_budget() -> Result<()> {
    for reject in [true, false] {
        let peer = Peer::listen(false).await?;
        let proc = peer.start(&["Please sort the books"], None).await?;
        let main = peer.request().await?;
        let target = main.workspace().join("bad");
        main.handoff("done").await?;
        let title = peer.request().await?;
        assert!(title.naming());
        if reject {
            title.overflow().await?;
        } else {
            title
                .calls(&[("write", json!({"path":"bad","content":"data"}))])
                .await?;
        }
        let receipt = end(proc, true).await?;
        assert_eq!(receipt["title"], "sort the books");
        assert_eq!(receipt["turns"], 1);
        assert!(!target.exists());
        assert!(
            timeout(Duration::from_millis(50), peer.request())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_executes_the_bundled_run_and_workflow_examples() -> Result<()> {
    // Exercise the source a model actually receives through read, including
    // the tool namespace and the boundary between two text pages.
    fn script(page: &Value) -> Result<String> {
        let text = page["text"].as_str().context("missing skill content")?;
        Ok(text
            .lines()
            .skip_while(|s| *s != "```js")
            .skip(1)
            .take_while(|s| *s != "```")
            .collect::<Vec<_>>()
            .join("\n"))
    }
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":1,"file_access":"workspace"}))?;
    let (_control, run) = peer.harness()?;
    let model = async {
        let first = peer.request().await?;
        fs::create_dir_all(first.workspace())?;
        fs::write(
            first.workspace().join("notes.txt"),
            format!("{}\n \nnext", "x".repeat(26000)),
        )?;
        first
            .calls(&[("read", json!({"path":"builtin://cyberhand-run/SKILL.md"}))])
            .await?;
        let page = peer.request().await?;
        let code = script(&page.last()?)?;
        page.calls(&[("run", json!({"code":code,"args":{"path":"notes.txt"}}))])
            .await?;
        let result = peer.request().await?;
        assert_eq!(result.last()?["result"], json!({"count":2,"complete":true}));
        result
            .calls(&[(
                "read",
                json!({"path":"builtin://cyberhand-workflows/SKILL.md"}),
            )])
            .await?;
        let page = peer.request().await?;
        let code = script(&page.last()?)?;
        page.calls(&[(
            "run",
            json!({"code":code,"args":{"files":["a.txt","b.txt"]}}),
        )])
        .await?;
        // The sole slot must be reusable for the conditional review.
        for answer in ["OK", "REVIEW", "Missing tax"] {
            let child = peer.request().await?;
            assert!(!child.is_main());
            child.handoff(answer).await?;
        }
        let parent = peer.request().await?;
        let data = parent.last()?;
        let rows = &data["result"]["exceptions"];
        assert_eq!(data["result"]["checked"], 2, "{data}");
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["file"], "b.txt");
        assert_eq!(rows[0]["note"], "Missing tax");
        parent.handoff("done").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_returns_selected_values_and_preserves_authority() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":0,"file_access":"workspace"}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let request = peer.request().await?;
        assert!(request.has("run"));
        assert!(
            request
                .system()
                .contains("builtin://cyberhand-run/SKILL.md")
        );
        assert!(!request.system().contains("builtin://cyberhand-workflows/"));
        let file = request.workspace().join("input.txt");
        fs::create_dir_all(request.workspace())?;
        fs::write(&file, "private intermediate\nyes\nyes")?;
        fs::write(request.workspace().join("frame.png"), [4, 5, 6])?;
        let source = r#"
            const rows = (await tools.read({path:args.path})).text.split("\n")
            const count = rows.filter(s => s === "yes").length
            // The read depends on a write issued without a separate await.
            // A parallel scheduler must preserve that dependency.
            const [, one, two] = await Promise.all([
                tools.write({path:"output.txt",content:String(count)}),
                tools.read({path:"output.txt"}),
                tools.read({path:args.path})
            ])
            let denied = false
            try { await tools.write({path:"../outside.txt",content:"oops"}) }
            catch(e) { denied = !!e.error }
            // The interpreter only sees the metadata. Even when it
            // discards that receipt, the model must receive the image.
            const [, blocked] = await Promise.all([
                tools.read({path:"frame.png"}),
                tools.computer_use({observe:"pointer"}).then(
                    () => false, e => e.error.includes("pending media"))
            ])
            const reply = await tools.show({text:"filtered "+count,wait_for_reply:true,options:["accept"]})
            return [one.text, two.text.length, denied, blocked, reply.answer, typeof tools.run,
              typeof tools.shell, typeof tools.speak, typeof tools.subagent, typeof workflow]
        "#;
        request
            .calls(&[("run", json!({"code":source,"args":{"path":"input.txt"}}))])
            .await?;
        let next = peer.request().await?;
        let receipt = next.last()?;
        assert_eq!(receipt["status"], "ok", "{receipt}");
        assert_eq!(
            receipt["result"],
            json!([
                "2",
                28,
                true,
                true,
                "accept",
                "undefined",
                "undefined",
                "undefined",
                "undefined",
                "undefined"
            ])
        );
        assert_eq!(receipt["calls"], 8);
        assert!(
            next.tail()
                .iter()
                .any(|part| part["image_url"]["url"] == "data:image/png;base64,BAUG")
        );
        assert!(!receipt.to_string().contains("base64"));
        assert!(!next.body.to_string().contains("private intermediate"));
        assert_eq!(fs::read_to_string(file.with_file_name("output.txt"))?, "2");
        assert!(
            !next
                .workspace()
                .parent()
                .unwrap()
                .join("outside.txt")
                .exists()
        );
        assert!(control.tasks().is_empty());
        next.handoff("verified").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    let history = peer.history(&result)?;
    for secret in [
        "private intermediate",
        "output.txt",
        "rows.filter",
        "args.path",
    ] {
        assert!(!history.contains(secret), "{history}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_can_be_stopped_while_js_is_computing() -> Result<()> {
    let peer = Peer::new().await?;
    let (control, run) = peer.harness()?;
    let model = async {
        let request = peer.request().await?;
        let workspace = request.workspace();
        request
            .calls(&[(
                "run",
                json!({"code":r#"
            await tools.write({path:"started",content:"yes"})
            while (true) {}
            await tools.write({path:"late",content:"no"})
        "#}),
            )])
            .await?;
        let task = timeout(Duration::from_secs(5), async {
            loop {
                if workspace.join("started").exists()
                    && let Some(task) = control.tasks().pop()
                {
                    break task;
                }
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(task.tool, "run");
        control.stop_task(&task.id)?;
        let next = peer.request().await?;
        let receipt = next.last()?;
        assert_eq!(receipt["status"], "cancelled", "{receipt}");
        assert_eq!(receipt["id"], task.id);
        assert!(!workspace.join("late").exists());
        assert!(control.tasks().is_empty());
        next.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

// A registered job may still be waiting for a lease. Synchronize on the
// journal so a stop really interrupts an action after a known prefix.
async fn wait_for_direct_actions(peer: &Peer, count: usize) -> Result<()> {
    let sessions = peer.root.path().join("sessions");
    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(entries) = fs::read_dir(&sessions)
                && entries.flatten().any(|e| {
                    let path = e.path();
                    path.extension().is_some_and(|s| s == "jsonl")
                        && fs::read_to_string(path)
                            .is_ok_and(|s| s.matches(r#""role":"direct""#).count() == count)
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an idle desktop for the stop listener and the input lease"]
async fn harness_run_retains_the_completed_prefix_of_an_interrupted_batch() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "config.json",
        json!({"agent":{"model":"local/main"},"cursor":{"enabled":false}}),
    )?;
    let (control, run) = peer.harness()?;
    let model = async {
        let request = peer.request().await?;
        let workspace = request.workspace();
        request
            .calls(&[(
                "run",
                json!({"code":r#"
            await tools.computer_use({actions:[{type:"wait",ms:0}]})
            await tools.computer_use({actions:[{type:"wait",ms:0},{type:"wait",ms:10000}]})
            await tools.write({path:"late",content:"no"})
        "#}),
            )])
            .await?;
        wait_for_direct_actions(&peer, 2).await?;
        let task = control
            .tasks()
            .into_iter()
            .find(|t| t.tool == "run")
            .unwrap();
        control.stop_task(&task.id)?;
        let request = peer.request().await?;
        let out = request.last()?;
        assert_eq!(out["status"], "cancelled", "{out}");
        assert_eq!(out["calls"], 2);
        assert_eq!(out["executed"], 2);
        assert_eq!(out["partial"], true);
        assert!(!workspace.join("late").exists());
        assert!(control.tasks().is_empty());

        // The cancelled job has relinquished its lease. A new invocation
        // starts with its own delivery counters and the same pointer.
        request
            .calls(&[(
                "run",
                json!({"code":r#"
            const r = await tools.computer_use({actions:[{type:"wait",ms:0}]})
            return r.status
        "#}),
            )])
            .await?;
        let next = peer.request().await?;
        let out = next.last()?;
        assert_eq!(out["result"], "ok", "{out}");
        assert_eq!(out["executed"], 1);
        assert!(out.get("partial").is_none());
        next.handoff("ok").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    let log = peer.history(&result)?;
    assert!(log.contains(r#"\"partial\":true"#), "{log}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires an idle desktop for the stop listener and the input lease"]
async fn stopping_run_while_the_worker_is_waiting_keeps_confirmed_actions() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "config.json",
        json!({"agent":{"model":"local/main"},"cursor":{"enabled":false},
            "exec":{"model":"local/limited","vision":"on-demand"}}),
    )?;
    let (control, run) = peer.harness()?;
    let model = async {
        let first = peer.request().await?;
        let workspace = first.workspace();
        first
            .calls(&[(
                "run",
                json!({"code":r#"
            await tools.computer_exec({task:"wait once"})
            await tools.write({path:"late",content:"no"})
        "#}),
            )])
            .await?;
        let worker = peer.request().await?;
        assert_eq!(worker.body["model"], "limited");
        worker
            .calls(&[("computer", json!({"actions":[{"type":"wait","ms":1}]}))])
            .await?;
        // Keep the second inference open so the parent drops the worker
        // before it could publish an ordinary completion or stop report.
        let pending = peer.request().await?;
        assert_eq!(pending.body["model"], "limited");
        let task = control
            .tasks()
            .into_iter()
            .find(|t| t.tool == "run")
            .unwrap();
        control.stop_task(&task.id)?;
        let next = peer.request().await?;
        assert_eq!(next.body["model"], "main");
        let receipt = next.last()?;
        assert_eq!(receipt["status"], "cancelled", "{receipt}");
        assert_eq!(receipt["executed"], 1);
        assert_eq!(receipt["partial"], true);
        assert!(!workspace.join("late").exists());
        drop(pending);
        next.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an idle desktop for the stop listener and the input lease"]
async fn workflow_can_stop_a_sibling_mid_batch_then_reuse_the_pointer() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "config.json",
        json!({"agent":{"model":"local/main","max_subagents":1},"cursor":{"enabled":false}}),
    )?;
    let (control, run) = peer.harness()?;
    let model = async {
        let code = r#"
            const decision = workflow(async w => {
                const first = await w.agent({task:"inspect"})
                return await w.agent({task:first.message})
            })
            const desktop = workflow(async w => {
                await w.tools.computer_use({actions:[{type:"wait",ms:0},{type:"wait",ms:10000}]})
                await w.tools.write({path:"late",content:"no"})
                return {status:"finished"}
            })
            if ((await decision.wait()).message === "stop") await desktop.stop()
            const again = await tools.computer_use({actions:[{type:"wait",ms:0}]})
            return [(await desktop.wait()).status, again.status]
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":code}))])
            .await?;
        let first = peer.request().await?;
        wait_for_direct_actions(&peer, 1).await?;
        // The second stage needs both the slot and access to the parent
        // journal while a separate workflow still holds the input lease.
        first.handoff("decide now").await?;
        let review = timeout(Duration::from_secs(5), peer.request()).await??;
        assert!(review.body.to_string().contains("decide now"));
        review.handoff("stop").await?;
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(out["result"], json!(["cancelled", "ok"]), "{out}");
        assert_eq!(out["calls"], 4);
        assert_eq!(out["executed"], 2);
        assert_eq!(out["partial"], true);
        assert!(!parent.workspace().join("late").exists());
        assert!(control.tasks().is_empty());
        parent.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_workflow_pipelines_dynamic_reviews_and_keeps_reports_private() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":2}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let request = peer.request().await?;
        assert!(
            request
                .system()
                .contains("builtin://cyberhand-workflows/SKILL.md")
        );
        let source = r#"
            const prefix = "seed-"
            const h = workflow(async w => {
                const rows = await w.pipeline(args.items,
                    key => w.agent({task:prefix+key}),
                    async report => {
                        if (report.message.startsWith("review:")) {
                            return (await w.agent({task:report.message})).message
                        }
                        return report.message.slice(0,1)
                    })
                await w.tools.write({path:"order.txt", content:rows.join("")})
                return rows
            })
            return await h.wait()
        "#;
        request
            .calls(&[("run", json!({"code":source,"args":{"items":["A","B","C"]}}))])
            .await?;
        let (mut slow, mut fast) = (peer.request().await?, peer.request().await?);
        if fast.body.to_string().contains("seed-A") {
            std::mem::swap(&mut slow, &mut fast);
        }
        assert!(slow.body.to_string().contains("seed-A"));
        assert!(fast.body.to_string().contains("seed-B"));
        assert!(!fast.has("run") && !slow.has("run"));
        assert!(
            fast.system()
                .contains("builtin://cyberhand-browser/SKILL.md")
        );
        assert!(!fast.system().contains("builtin://cyberhand-run/"));
        assert!(!fast.system().contains("builtin://cyberhand-workflows/"));
        let tasks = control.tasks();
        let script = tasks.iter().find(|t| t.tool == "run").unwrap();
        assert_eq!(
            tasks
                .iter()
                .filter(|t| t.parent.as_ref() == Some(&script.id))
                .count(),
            2
        );
        // B's result supplies a new task. Neither its review nor C
        // should have to wait for the first lane to finish A.
        fast.handoff("review:private-finding").await?;
        let review = peer.request().await?;
        assert!(review.body.to_string().contains("review:private-finding"));
        review.handoff("B").await?;
        let third = peer.request().await?;
        assert!(third.body.to_string().contains("seed-C"));
        third.handoff("C-private-note").await?;
        slow.handoff("A-private-note").await?;
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(out["result"], json!(["A", "B", "C"]), "{out}");
        assert_eq!(out["calls"], 5);
        assert_eq!(
            fs::read_to_string(parent.workspace().join("order.txt"))?,
            "ABC"
        );
        assert!(control.tasks().is_empty());
        let wire = parent.body.to_string();
        assert!(!wire.contains("private-finding") && !wire.contains("private-note"));
        parent.handoff("ok").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    let log = peer.history(&result)?;
    assert!(
        !log.contains("private-finding")
            && !log.contains("private-note")
            && !log.contains("seed-A")
    );
    assert_eq!(log.matches(r#""role":"child_result""#).count(), 4);
    assert_eq!(log.matches(r#""role":"child_start""#).count(), 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_individual_children_support_guidance_wait_and_resume() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":1}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let source = r#"
            const child = await tools.subagent({action:"start",task:"individual",model:"local/limited"})
            const sent = await tools.subagent({action:"send",id:child.id,task:"guidance-1"})
            const first = await tools.wait({id:child.id})
            const next = await tools.subagent({action:"start",resume:first.session,task:"recheck"})
            const second = await tools.wait({id:next.id})
            return [sent.status, first.status, first.session===second.session,
                first.id!==second.id, second.message]
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":source}))])
            .await?;
        let mut child = peer.request().await?;
        assert!(!child.is_main(), "{}", child.body);
        let journal = child.journal();
        if !child.body.to_string().contains("guidance-1") {
            child.calls(&[("read", json!({"path":"."}))]).await?;
            child = peer.request().await?;
        }
        assert!(child.body.to_string().contains("guidance-1"));
        child.handoff("first-private-report").await?;
        let next = peer.request().await?;
        assert_eq!(next.journal(), journal);
        assert_eq!(next.body["model"], "limited");
        assert!(next.body.to_string().contains("first-private-report"));
        next.handoff("final").await?;
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(
            out["result"],
            json!(["queued", "done", true, true, "final"]),
            "{out}"
        );
        assert!(!parent.body.to_string().contains("first-private-report"));
        assert!(control.tasks().is_empty());
        parent.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_workflow_stop_is_scoped_and_releases_slots() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":2}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let source = r#"
            const first = workflow(async w => w.agent({task:"hold-one"}))
            const second = workflow(async w => w.agent({task:"keep-two"}))
            const queued = workflow(async w => w.agent({task:"queued-three"}))
            const done = await second.wait()
            const stopped = await first.stop()
            const next = await queued.wait()
            return [done.message, stopped.status, (await first.wait()).status, next.message]
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":source}))])
            .await?;
        let (mut first, mut second) = (peer.request().await?, peer.request().await?);
        if first.body.to_string().contains("keep-two") {
            std::mem::swap(&mut first, &mut second);
        }
        assert!(first.body.to_string().contains("hold-one"));
        assert!(second.body.to_string().contains("keep-two"));
        assert_eq!(control.tasks().len(), 3);
        second.handoff("two").await?;
        let third = peer.request().await?;
        assert!(third.body.to_string().contains("queued-three"));
        third.handoff("three").await?;
        let next = peer.request().await?;
        let out = next.last()?;
        assert_eq!(
            out["result"],
            json!(["two", "cancelled", "cancelled", "three"]),
            "{out}"
        );
        assert!(control.tasks().is_empty());
        drop(first);
        next.handoff("ok").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    assert!(peer.history(&result)?.contains(r#""status":"cancelled""#));
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_workflow_exception_drains_siblings_but_not_other_groups() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":3}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let code = r#"
            const other = workflow(async w => w.agent({task:"keep"}))
            const group = workflow(async w => w.parallel([
                () => w.agent({task:"pending"}),
                async () => {
                    const gate = await w.agent({task:"gate"})
                    throw new Error(gate.message)
                }
            ]))
            let failure
            try { await group.wait() } catch (error) { failure = error.message }
            const ready = workflow(async w => w.parallel([
                () => w.agent({task:"replacement-one"}),
                () => w.agent({task:"replacement-two"})
            ]))
            return [failure, (await other.wait()).message, (await ready.wait()).length]
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":code}))])
            .await?;
        let mut requests = vec![
            peer.request().await?,
            peer.request().await?,
            peer.request().await?,
        ];
        let mut take = |task: &str| {
            let i = requests
                .iter()
                .position(|r| {
                    r.items().iter().any(|m| {
                        m["role"] == "user"
                            && m["content"].to_string().contains(&format!(r#""{task}""#))
                    })
                })
                .expect("missing assignment");
            requests.swap_remove(i)
        };
        let keep = take("keep");
        let pending = take("pending");
        take("gate").handoff("review failed").await?;
        // Both empty slots must be usable before the other workflow
        // finishes. A failed group cannot strand its sibling's lease.
        let (one, two) = (peer.request().await?, peer.request().await?);
        for req in [one, two] {
            assert!(req.body.to_string().contains("replacement-"));
            req.handoff("ready").await?;
        }
        drop(pending);
        keep.handoff("still running").await?;
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(
            out["result"],
            json!(["review failed", "still running", 2]),
            "{out}"
        );
        assert!(control.tasks().is_empty());
        parent.handoff("ok").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    let log = peer.history(&result)?;
    assert_eq!(log.matches(r#""role":"child_result""#).count(), 5);
    assert!(log.contains(r#""status":"cancelled""#));
    Ok(())
}

#[tokio::test]
#[ignore = "requires the active desktop for a read-only coordinate lease"]
async fn questions_do_not_wait_on_a_delegated_network_request() -> Result<()> {
    use cyberhand::agent::interaction::{Answer, Event, Interaction};
    let peer = Peer::new().await?;
    peer.write(
        "config.json",
        json!({
            "agent":{"model":"local/main"}, "cursor":{"enabled":false},
            "exec":{"model":"local/limited","vision":"on-demand"}
        }),
    )?;
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_, ui) = Interaction::new(false, move |event| {
        match event {
            Event::Ready { accept, .. } => accept.send(Ok(())).unwrap(),
            other => tx.send(other).unwrap(),
        }
        Ok(())
    });
    let run = peer.harness_request(ui)?;
    let model = async {
        peer.request()
            .await?
            .calls(&[(
                "computer_exec",
                json!({"task":"wait once","input":"coordinate","background":true}),
            )])
            .await?;
        let (one, two) = (peer.request().await?, peer.request().await?);
        let (parent, worker) = if one.body["model"] == "main" {
            (one, two)
        } else {
            (two, one)
        };
        assert_eq!(worker.body["model"], "limited");
        worker
            .calls(&[("computer", json!({"actions":[{"type":"wait","ms":1}]}))])
            .await?;
        // Do not answer this inference. The completed wait must survive
        // the yield and a second desktop action must never be attempted.
        let pending = peer.request().await?;
        assert_eq!(pending.body["model"], "limited");
        parent
            .calls(&[("show", json!({"text":"Choose", "wait_for_reply":true}))])
            .await?;
        let Some(Event::Present(card)) = timeout(Duration::from_secs(3), events.recv()).await?
        else {
            anyhow::bail!("question was not presented")
        };
        assert!(card.reply.send(Ok(Answer::Text("yes".into()))).is_ok());
        let next = peer.request().await?;
        let body = next.body.to_string();
        assert!(body.contains("user_question"), "{body}");
        assert!(body.contains(r#"\"actions\":1"#), "{body}");
        next.handoff("done").await
    };
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(run, model)
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the active desktop for a read-only coordinate lease"]
async fn a_workflow_question_holds_child_desktop_calls_and_restores_script_activity() -> Result<()>
{
    use cyberhand::agent::interaction::{Answer, Event, Interaction};
    let peer = Peer::new().await?;
    peer.write(
        "config.json",
        json!({"agent":{"model":"local/main"},"cursor":{"enabled":false}}),
    )?;
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(false, move |event| {
        match event {
            Event::Ready { accept, .. } => accept.send(Ok(())).unwrap(),
            other => tx.send(other).unwrap(),
        }
        Ok(())
    });
    let run = peer.harness_request(ui)?;
    let model = async {
        let source = r#"
            const worker = workflow(async w => await w.agent({task:"hold-desktop"}))
            const decision = await tools.show({text:"choose", wait_for_reply:true})
            await worker.wait()
            return decision.answer
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":source}))])
            .await?;
        let worker = peer.request().await?;
        let Some(Event::Present(display)) = events.recv().await else {
            panic!("expected a question")
        };
        assert_eq!(control.activity().summary, "Awaiting reply");
        // An empty wait uses the real coordinate lease but never moves the
        // system pointer. A caller must not acquire it behind the question.
        worker
            .calls(&[
                ("computer_use", json!({"actions":[{"type":"wait","ms":0}]})),
                // The impossible point also prevents any delivery should
                // the handover check regress. Normal batch validation
                // would report invalid_action, never desktop_changed.
                (
                    "computer_use",
                    json!({"actions":[
                        {"type":"move","at":[2147483647,2147483647]},
                        {"type":"text","text":"stale input"}
                    ]}),
                ),
            ])
            .await?;
        while !control.tasks().iter().any(|t| t.tool == "computer_use") {
            tokio::task::yield_now().await;
        }
        assert!(
            timeout(Duration::from_millis(100), peer.request())
                .await
                .is_err()
        );
        assert!(display.reply.send(Ok(Answer::Text("yes".into()))).is_ok());
        let child = peer.request().await?;
        let tools = child
            .items()
            .iter()
            .filter(|item| item["role"] == "tool")
            .map(|item| serde_json::from_str::<Value>(item["content"].as_str().unwrap()))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(tools[0]["status"], "ok", "{tools:?}");
        assert_eq!(tools[1]["error_code"], "desktop_changed", "{tools:?}");
        assert_eq!(tools[1]["executed"], 0);
        assert_eq!(control.activity().summary, "Running script");
        child.handoff("done").await?;
        let parent = peer.request().await?;
        assert_eq!(parent.last()?["result"], "yes");
        parent.handoff("ok").await
    };
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(run, model)
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_workflow_stop_revokes_a_pending_question_and_keeps_the_request() -> Result<()> {
    use cyberhand::agent::interaction::{Answer, Event, Interaction};
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":1}))?;
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_, ui) = Interaction::new(false, move |event| {
        match event {
            Event::Ready { accept, .. } => accept.send(Ok(())).unwrap(),
            other => tx.send(other).unwrap(),
        }
        Ok(())
    });
    let run = peer.harness_request(ui)?;
    let model = async {
        let source = r#"
            const signal = workflow(async w => {
                const first = await w.agent({task:"decide"})
                return await w.agent({task:first.message})
            })
            const question = workflow(async w => {
                await w.tools.show({text:"pending", wait_for_reply:true})
                await w.tools.write({path:"not-reached",content:"late"})
            })
            const answer = await signal.wait()
            if (answer.message === "stop") await question.stop()
            return (await tools.show({text:"still here", wait_for_reply:true})).answer
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":source}))])
            .await?;
        let worker = peer.request().await?;
        let Some(Event::Present(old)) = events.recv().await else {
            panic!("expected question")
        };
        assert_eq!(old.card.unwrap().text, "pending");
        // A question in a sibling group must not prevent a new stage
        // from using the released slot or cause the card to be posted twice.
        worker.handoff("review-decision").await?;
        let reviewer = peer.request().await?;
        assert!(reviewer.body.to_string().contains("review-decision"));
        reviewer.handoff("stop").await?;
        assert!(matches!(
            events.recv().await,
            Some(Event::PresentationCancelled)
        ));
        assert!(old.reply.is_closed());
        let Some(Event::Present(new)) = events.recv().await else {
            panic!("expected another question")
        };
        assert_eq!(new.card.unwrap().text, "still here");
        assert!(new.reply.send(Ok(Answer::Text("yes".to_owned()))).is_ok());
        let next = peer.request().await?;
        let out = next.last()?;
        assert_eq!(out["result"], "yes", "{out}");
        assert!(!next.workspace().join("not-reached").exists());
        next.handoff("ok").await
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(run, model)
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_queues_behind_unrelated_work_without_claiming_it() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":1}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let (parent, outside, task) = start_worker(
            &peer,
            peer.request().await?,
            json!({"action":"start","task":"independent-child"}),
        )
        .await?;
        let source = r#"
            let refused = 0
            for (const method of ["wait","stop","subagent"]) {
                const query = method === "subagent"
                    ? {action:"send",id:args.id,task:"wrong"} : {id:args.id}
                try { await tools[method](query) } catch (e) { if (e.error) refused++ }
            }
            await tools.write({path:"queued",content:"yes"})
            const h = workflow(async w => w.agent({task:"after-release"}))
            return [refused, (await h.wait()).message]
        "#;
        let marker = parent.workspace().join("queued");
        parent
            .calls(&[("run", json!({"code":source,"args":{"id":task["id"]}}))])
            .await?;
        timeout(Duration::from_secs(5), async {
            while !marker.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(control.tasks().len(), 2);
        outside.handoff("outside-report").await?;
        let worker = peer.request().await?;
        assert!(
            worker.body.to_string().contains("after-release"),
            "{}",
            worker.body
        );
        worker.handoff("inside-report").await?;
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(out["result"], json!([3, "inside-report"]), "{out}");
        assert!(parent.body.to_string().contains("outside-report"));
        parent.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_cancellation_drains_descendants_and_drops_queued_work() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":2}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        let source = r#"
            return await workflow(async w => w.agent({task:"branch"})).wait()
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":source}))])
            .await?;
        let child = peer.request().await?;
        let (child, leaf, _) =
            start_worker(&peer, child, json!({"action":"start","task":"leaf"})).await?;
        let tasks = control.tasks();
        let script = tasks.iter().find(|t| t.tool == "run").unwrap();
        assert_eq!(tasks.len(), 3);
        control.stop_task(&script.id)?;
        let parent = peer.request().await?;
        assert_eq!(parent.last()?["status"], "cancelled");
        assert!(control.tasks().is_empty());
        // Both slots must now be reusable. Abort a new group during a
        // pending batch and verify its last item never reached the peer.
        let source = r#"
            const h = workflow(async w => w.pipeline(["first","second","queued"],
                task => w.agent({task})))
            return await h.wait()
        "#;
        parent.calls(&[("run", json!({"code":source}))]).await?;
        let (one, two) = (peer.request().await?, peer.request().await?);
        assert!(!one.is_main() && !two.is_main());
        let id = control
            .tasks()
            .into_iter()
            .find(|t| t.tool == "run")
            .unwrap()
            .id;
        control.stop_task(&id)?;
        let parent = peer.request().await?;
        assert!(parent.is_main());
        assert_eq!(parent.last()?["status"], "cancelled");
        assert!(control.tasks().is_empty());
        drop((child, leaf, one, two));
        parent.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_workflow_expands_a_runtime_list_past_the_promise_limit() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":3}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        // The list is generated by a child. It does not appear in the
        // initial script or pass through the main agent between stages.
        let code = r#"
            const h = workflow(async w => {
                const found = await w.agent({task:"list items"})
                const tasks = JSON.parse(found.message)
                const scores = await w.pipeline(tasks,
                    task => w.agent({task}), report => Number(report.message))
                return [scores.length, scores.reduce((a,b) => a+b, 0)]
            })
            return await h.wait()
        "#;
        peer.request()
            .await?
            .calls(&[("run", json!({"code":code}))])
            .await?;
        let seed = peer.request().await?;
        let tasks: Vec<_> = (0..120).map(|n| format!("private-item-{n}")).collect();
        seed.handoff(&serde_json::to_string(&tasks)?).await?;
        for n in 1..=120 {
            let request = peer.request().await?;
            assert!(
                !request.is_main(),
                "early completion on {n}: {:?}",
                request.last()
            );
            assert!(
                control
                    .tasks()
                    .iter()
                    .filter(|t| t.tool == "subagent")
                    .count()
                    <= 3
            );
            request.handoff(&n.to_string()).await?;
        }
        let parent = peer.request().await?;
        let out = parent.last()?;
        assert_eq!(out["result"], json!([120, 7260]), "{out}");
        assert_eq!(out["calls"], 121);
        assert!(!parent.body.to_string().contains("private-item-"));
        parent.handoff("ok").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    let log = peer.history(&result)?;
    assert!(!log.contains("private-item-"));
    assert_eq!(log.matches(r#""role":"child_result""#).count(), 121);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn harness_run_joins_manual_stops_and_abandoned_children_on_error() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":2}))?;
    let (control, run) = peer.harness()?;
    let model = async {
        for (ending, expected) in [
            ("return (await tools.stop({id:held.id})).status", "ok"),
            ("throw new Error('failed task')", "error"),
            ("return 'forgot a child'", "error"),
        ] {
            let code = format!(
                r#"
                const held = await tools.subagent({{action:"start",task:"held"}})
                const other = await tools.subagent({{action:"start",task:"gate"}})
                await tools.wait({{id:other.id}})
                {ending}
            "#
            );
            let parent = peer.request().await?;
            parent.calls(&[("run", json!({"code":code}))]).await?;
            let (mut held, mut gate) = (peer.request().await?, peer.request().await?);
            if held.body.to_string().contains(r#""text":"gate""#) {
                std::mem::swap(&mut held, &mut gate);
            }
            assert!(gate.body.to_string().contains(r#""text":"gate""#));
            gate.handoff("continue").await?;
            let next = peer.request().await?;
            let out = next.last()?;
            assert_eq!(out["status"], expected, "{out}");
            if expected == "ok" {
                assert_eq!(out["result"], "cancelled");
            } else {
                assert!(out["error"].is_string());
            }
            assert!(control.tasks().is_empty());
            drop(held);
            next.calls(&[("read", json!({"path":"."}))]).await?;
        }
        peer.request().await?.handoff("ok").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}

#[tokio::test]
async fn ordinary_agent_cannot_invoke_a_hidden_harness_script() -> Result<()> {
    let peer = Peer::new().await?;
    let child = peer.start(&["test"], None).await?;
    let request = peer.request().await?;
    assert!(!request.has("run"));
    request
        .calls(&[(
            "run",
            json!({"code":r#"await tools.write({path:"unexpected",content:"x"})"#}),
        )])
        .await?;
    let next = peer.request().await?;
    assert!(next.last()?["error"].is_string());
    assert!(!next.workspace().join("unexpected").exists());
    next.handoff("verified").await?;
    end(child, true).await?;
    Ok(())
}

#[tokio::test]
async fn persistent_reuses_one_deadline_preserves_items_and_restores_effort() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "models.json",
        json!({"providers":{"local":{"base_url":peer.url(),
        "api":"openai-responses","models":[
            {"id":"lead","supports_persistent":true,"efforts":["low","max"],"web_search":true},
            {"id":"limited","efforts":["low"],"default_effort":"low"}
        ]}}}),
    )?;
    peer.configure(
        json!({"model":"local/lead","persistent":true,"ultrahand":true,"effort":"max"}),
    )?;
    let clock = |body: &Value| {
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["type"] == "clock")
            .count()
    };
    let proc = peer.start(&["verify"], None).await?;
    let first = peer.request().await?;
    let reasoning = json!({"experimental":{"persistent":{"deadline":"24h"}}});
    assert_eq!(first.body["reasoning"], reasoning);
    assert_eq!(clock(&first.body), 1);
    assert!(first.body.get("reasoning_deadline").is_none());
    assert_eq!(first.body["store"], false);
    assert_eq!(first.body["include"][0], "reasoning.encrypted_content");
    assert!(
        first.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"].as_str().unwrap().starts_with("web_search"))
    );
    let instructions = first.body["instructions"].clone();
    assert!(instructions.to_string().contains("Persistent mode is on"));
    assert!(instructions.to_string().contains("Ultrahand mode is on"));
    let deadline = (time::OffsetDateTime::now_utc() + time::Duration::hours(24))
        .format(&time::format_description::well_known::Rfc3339)?;
    let items = json!([
        {"type":"reasoning_deadline","id":"rd_test","deadline":deadline},
        {"type":"reasoning","id":"rs_test","summary":[],"encrypted_content":"opaque-proof"},
        {"type":"clock_call","id":"clock_test","status":"completed"},
        {"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking."}]},
        {"type":"function_call","name":"read","call_id":"test","arguments":"{\"path\":\".\"}"}
    ]);
    first
        .answer(json!({"status":"completed","output":items}))
        .await?;
    let next = peer.request().await?;
    assert_eq!(next.body["reasoning"], reasoning);
    assert_eq!(next.body["instructions"], instructions);
    assert_eq!(clock(&next.body), 1);
    assert_eq!(
        next.items()
            .iter()
            .filter(|v| v["type"] == "reasoning_deadline")
            .count(),
        1
    );
    let start = next
        .items()
        .iter()
        .position(|v| v["id"] == "rd_test")
        .unwrap();
    assert_eq!(&next.items()[start..start + 5], items.as_array().unwrap());
    assert_eq!(next.items()[start + 5]["type"], "function_call_output");
    assert_eq!(next.items()[start + 5]["call_id"], "test");
    assert_eq!(
        next.items()
            .iter()
            .filter(|v| v["type"] == "function_call_output")
            .count(),
        1
    );
    next.answer(json!({"status":"completed","output":[
        {"type":"function_call","name":"handoff","call_id":"done","arguments":json!({"completed":true,"text":"ok"}).to_string()}
    ]})).await?;
    let result = end(proc, true).await?;
    assert_eq!(result["persistent"], true);
    assert_eq!(result["effort"], "max");
    assert!(!peer.history(&result)?.contains("opaque-proof"));
    for (args, level) in [
        (
            vec![
                "--persistent=false",
                "--session",
                result["session"].as_str().unwrap(),
                "resume",
            ],
            "max",
        ),
        (vec!["--model", "local/limited", "other"], "low"),
    ] {
        let proc = peer.start(&args, None).await?;
        let request = peer.request().await?;
        assert_eq!(clock(&request.body), 0);
        assert!(request.body.get("reasoning_deadline").is_none());
        assert_eq!(request.body["reasoning"]["effort"], level);
        assert!(!request.body.to_string().contains("Persistent mode is on"));
        request.handoff("done").await?;
        end(proc, true).await?;
    }
    let proc = peer
        .start(
            &["--model", "local/limited", "--persistent", "reject"],
            None,
        )
        .await?;
    let failure = end(proc, false).await?;
    assert!(
        failure
            .to_string()
            .contains("persistent mode is unavailable"),
        "{failure}"
    );
    Ok(())
}

#[tokio::test]
async fn ultrahand_only_guides_the_lead_when_delegation_is_available() -> Result<()> {
    let peer = Peer::new().await?;
    for (enabled, slots, flag, expected) in [
        (false, 2, None, false),
        (true, 2, None, true),
        (true, 2, Some("--ultrahand=false"), false),
        (false, 2, Some("--ultrahand"), true),
        (true, 0, None, false),
    ] {
        peer.configure(json!({"model":"local/response","effort":"high","ultrahand":enabled,"max_subagents":slots}))?;
        let args = flag
            .into_iter()
            .chain(["parallel work"])
            .collect::<Vec<_>>();
        let proc = peer.start(&args, None).await?;
        let request = peer.request().await?;
        let body = request.body.to_string();
        assert_eq!(body.contains("Ultrahand mode is on"), expected);
        assert!(!body.contains("Consider workflows"));
        assert_eq!(request.body["reasoning"]["effort"], "high");
        request.handoff("done").await?;
        end(proc, true).await?;
    }
    Ok(())
}

#[tokio::test]
async fn cli_speed_selection_reaches_each_protocol_and_its_title_request() -> Result<()> {
    let peer = Peer::listen(false).await?;
    peer.write("models.json", json!({"providers":{"local":{
        "base_url":peer.url(),
        "models":[
            {"id":"chat","api":"openai-completions","speeds":["standard","fast","flex"],"default_speed":"standard"},
            {"id":"response","api":"openai-responses","speeds":["fast","ultrafast","burst_v2"],"default_speed":"ultrafast"},
            {"id":"messages","api":"anthropic-messages","speeds":["standard","fast"]},
            {"id":"plain","api":"openai-responses"}
        ]
    }}}))?;
    peer.configure(json!({"model":"local/chat","speed":"fast"}))?;
    for (args, path, speed, wire) in [
        (
            vec!["configured"],
            "/v1/chat/completions",
            "fast",
            "priority",
        ),
        (
            vec!["--speed", "flex", "explicit"],
            "/v1/chat/completions",
            "flex",
            "flex",
        ),
        (
            vec!["--model", "local/response", "own default"],
            "/v1/responses",
            "ultrafast",
            "ultrafast",
        ),
        (
            vec!["--model", "local/response", "--speed", "burst_v2", "custom"],
            "/v1/responses",
            "burst_v2",
            "burst_v2",
        ),
        (
            vec!["--model", "local/messages", "--speed", "fast", "fast"],
            "/v1/messages",
            "fast",
            "fast",
        ),
        (
            vec![
                "--model",
                "local/messages",
                "--speed",
                "standard",
                "regular",
            ],
            "/v1/messages",
            "standard",
            "standard",
        ),
    ] {
        let proc = peer.start(&args, None).await?;
        let check = |request: &Request| {
            assert_eq!(request.path, path);
            let messages = path == "/v1/messages";
            let (field, other) = if messages {
                ("speed", "service_tier")
            } else {
                ("service_tier", "speed")
            };
            assert_eq!(request.body[field], wire);
            assert!(request.body.get(other).is_none());
            assert_eq!(
                request
                    .headers
                    .contains("anthropic-beta: fast-mode-2026-02-01"),
                messages && speed == "fast"
            );
        };
        let primary = peer.request().await?;
        check(&primary);
        primary.handoff("done").await?;
        let title = peer.request().await?;
        assert!(title.naming());
        check(&title);
        title.say("Example").await?;
        let result = end(proc, true).await?;
        assert_eq!(result["speed"], speed);
        assert!(result.get("reported_tier").is_none());
    }
    // A paid override belongs to exactly one deployment. An unsupported
    // explicit request must fail locally before opening a model connection.
    let proc = peer
        .start(
            &["--model", "local/plain", "--speed", "fast", "invalid"],
            None,
        )
        .await?;
    let failure = end(proc, false).await?;
    assert!(failure.to_string().contains("speed"), "{failure}");
    let proc = peer
        .start(&["--model", "local/plain", "plain"], None)
        .await?;
    for title in [false, true] {
        let request = peer.request().await?;
        assert_eq!(request.naming(), title);
        assert!(request.body.get("service_tier").is_none() && request.body.get("speed").is_none());
        if title {
            request.say("Plain").await?;
        } else {
            request.handoff("done").await?;
        }
    }
    assert!(end(proc, true).await?["speed"].is_null());
    Ok(())
}

#[tokio::test]
async fn responses_effort_on_every_round_and_no_cross_profile_override() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/response","effort":"high"}))?;
    for (args, level) in [
        (vec!["configured"], "high"),
        (vec!["--effort", "medium", "explicit"], "medium"),
        (vec!["--effort", "none", "disable reasoning"], "none"),
    ] {
        let proc = peer.start(&args, None).await?;
        let initial = peer.request().await?;
        assert_eq!(initial.path, "/v1/responses");
        assert_eq!(initial.body["reasoning"]["effort"], level);
        assert!(initial.body.get("reasoning_effort").is_none());
        initial.calls(&[("read", json!({"path":"."}))]).await?;
        let next = peer.request().await?;
        assert_eq!(next.body["reasoning"]["effort"], level);
        next.handoff("done").await?;
        let result = end(proc, true).await?;
        assert_eq!(result["effort"], level);
        assert!(
            peer.history(&result)?
                .contains(&format!(r#""effort":"{level}""#))
        );
    }
    let proc = peer
        .start(&["--model", "local/limited", "different"], None)
        .await?;
    let request = peer.request().await?;
    assert!(request.body.get("reasoning_effort").is_none());
    request.handoff("done").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn slow_show_keeps_one_read_through_workflows_and_discards_late_pixels() -> Result<()> {
    use cyberhand::agent::interaction::{Answer, Event, ImagePreview, Interaction};
    use std::io::Read;
    let peer = Peer::new().await?;
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(false, move |event| {
        match event {
            Event::Ready { accept, .. } => accept.send(Ok(())).unwrap(),
            other => tx.send(other).unwrap(),
        }
        Ok(())
    });
    // A host decoder is a synchronous boundary. Park it only after a
    // real file was opened, without relying on disk latency or a sleep.
    let (reads, mut progress) = tokio::sync::mpsc::unbounded_channel();
    let (release, hold) = std::sync::mpsc::channel();
    let hold = std::sync::Mutex::new(hold);
    let ui = ui.with_image_decoder(move |_, mut file| {
        let mut rgba = vec![0; 4];
        file.read_exact(&mut rgba)?;
        reads.send("reading")?;
        hold.lock().unwrap().recv_timeout(Duration::from_secs(12))?;
        reads.send("decoded")?;
        Ok(ImagePreview {
            width: 1,
            height: 1,
            rgba,
        })
    });
    let run = peer.harness_request(ui)?;
    let model = async {
        let first = peer.request().await?;
        fs::create_dir_all(first.workspace())?;
        fs::write(first.workspace().join("pixel"), [10, 20, 30, 255])?;
        let code = r#"
            const worker = workflow(async w => {
                const one = await w.agent({task:"first"})
                return await w.agent({task:one.message})
            })
            const result = await tools.show({image:"pixel"})
            await worker.wait()
            return result.status
        "#;
        first.calls(&[("run", json!({"code":code}))]).await?;
        let child = peer.request().await?;
        assert_eq!(progress.recv().await, Some("reading"));
        child.handoff("second").await?;
        // Starting a sibling interrupts the script's foreground poll.
        // It must not reopen the image or prevent the child launch.
        let sibling = peer.request().await?;
        assert!(!sibling.is_main());
        sibling.handoff("ok").await?;
        release.send(())?;
        assert_eq!(progress.recv().await, Some("decoded"));
        let Some(Event::Present(shown)) = events.recv().await else {
            anyhow::bail!("missing image")
        };
        assert_eq!(shown.preview.unwrap().rgba, [10, 20, 30, 255]);
        assert!(shown.reply.send(Ok(Answer::Delivered)).is_ok());
        let more = peer.request().await?;
        assert_eq!(more.last()?["result"], "delivered");
        more.calls(&[("show", json!({"image":"pixel","wait_for_reply":true}))])
            .await?;
        assert_eq!(progress.recv().await, Some("reading"));
        control.force_stop();
        Ok::<_, anyhow::Error>(())
    };
    let (receipt, ()) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(run, model)
    })
    .await??;
    // The second reader can finish only after the host has returned.
    assert_eq!(receipt["forced"], true);
    release.send(())?;
    assert_eq!(progress.recv().await, Some("decoded"));
    while let Some(event) = events.recv().await {
        assert!(matches!(event, Event::Stopped));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn force_stop_cancels_inference_including_an_in_flight_stop_report() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{CompactionState, Event, Interaction},
        },
        config::Config,
    };
    for during_report in [false, true] {
        let peer = Peer::new().await?;
        let home = peer.root.path();
        let (control, ui) = Interaction::new(false, |event| {
            if let Event::Ready { accept, .. } = event {
                accept.send(Ok(())).unwrap();
            }
            Ok(())
        });
        let run = agent::run_interactive(
            home.to_owned(),
            Config::read(home)?,
            Default::default(),
            Message {
                voice: false,
                content: vec![Part::Text {
                    text: "pending".into(),
                }],
            },
            ui,
        );
        let stop = async {
            let _pending = peer.request().await?;
            control.compact(Some("do not restart after stop".into()))?;
            let _closing = if during_report {
                control.stop();
                Some(peer.request().await?)
            } else {
                None
            };
            control.force_stop();
            Ok::<_, anyhow::Error>(())
        };
        let (receipt, ()) = timeout(Duration::from_secs(4), async {
            tokio::try_join!(run, stop)
        })
        .await??;
        assert_eq!(receipt["forced"], true);
        assert_eq!(receipt["reason"], "user_stop");
        assert_eq!(control.compaction_state(), Some(CompactionState::Cancelled));
        assert!(control.pending_compaction().is_none());
        assert!(
            timeout(Duration::from_millis(100), peer.request())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn the_editor_can_cancel_a_foreground_tool_without_stopping_its_parent() -> Result<()> {
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{Event, Interaction},
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let (control, ui) = Interaction::new(false, |event| {
        if let Event::Ready { accept, .. } = event {
            accept.send(Ok(())).unwrap();
        }
        Ok(())
    });
    let run = agent::run_interactive(
        home.to_owned(),
        cyberhand::config::Config::read(home)?,
        Default::default(),
        Message {
            voice: false,
            content: vec![Part::Text {
                text: "test".into(),
            }],
        },
        ui,
    );
    let model = async {
        let first = peer.request().await?;
        let command = first.delay();
        first
            .calls(&[("shell", json!({"command":command}))])
            .await?;
        let task = timeout(Duration::from_secs(5), async {
            loop {
                if let Some(task) = control.tasks().pop() {
                    break task;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert_eq!(task.tool, "shell");
        assert!(!task.background);
        assert!(!serde_json::to_string(&task)?.contains(command));
        assert!(control.stop_task("unrelated").is_err());
        control.stop_task(&task.id)?;
        let next = peer.request().await?;
        assert_eq!(next.last()?["status"], "cancelled");
        assert_eq!(next.last()?["id"], task.id);
        assert!(control.stop_task(&task.id).is_err());
        assert!(control.tasks().is_empty());
        next.handoff("the parent is alive").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    assert_eq!(result["message"], "the parent is alive");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn a_queued_editor_checkpoint_waits_for_the_current_tool_boundary() -> Result<()> {
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{CompactionState, Event, Interaction},
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let (control, ui) = Interaction::new(false, |event| {
        if let Event::Ready { accept, .. } = event {
            accept.send(Ok(())).unwrap();
        }
        Ok(())
    });
    let config = cyberhand::config::Config::read(home)?;
    let deployment = std::sync::Arc::new(config.models["local/main"].clone());
    let run = agent::run_interactive(
        home.to_owned(),
        config,
        Default::default(),
        Message {
            voice: false,
            content: vec![Part::Text {
                text: "inspect".into(),
            }],
        },
        ui,
    );
    let model = async {
        let first = peer.request().await?;
        control.compact(Some("keep file names".into()))?;
        assert_eq!(control.compaction_state(), Some(CompactionState::Queued));
        assert!(control.pending_compaction().is_none());
        assert!(control.compact(None).is_err());
        first.calls(&[("glob", json!({"pattern":"*"}))]).await?;
        let summary = peer.request().await?;
        assert_eq!(control.compaction_state(), Some(CompactionState::Running));
        assert!(control.compact(None).is_err());
        assert!(summary.body["tools"].is_null());
        assert!(summary.body.to_string().contains("keep file names"));
        assert_eq!(control.metrics().unwrap().turns, 1);
        control.select_profile(
            agent::interaction::ActiveProfile {
                model: "local/main".into(),
                effort: Some("high".into()),
                speed: None,
            },
            deployment,
        );
        summary.say("checked workspace").await?;
        let next = peer.request().await?;
        assert_eq!(control.compaction_state(), Some(CompactionState::Completed));
        assert!(next.body.to_string().contains("checked workspace"));
        assert_eq!(next.body["reasoning_effort"], "high");
        next.handoff("done").await
    };
    let (result, _) = tokio::try_join!(run, model)?;
    assert_eq!(result["compactions"], 1);
    assert!(control.pending_compaction().is_none());
    assert!(control.compact(None).is_err());
    assert_eq!(control.metrics().unwrap().turns, 2);
    Ok(())
}

/// Exercise a real passive keyboard listener and a local model peer. Nothing
/// is typed on the desktop. The two runs deliberately share one journal.
#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn interactive_selection_changes_at_request_boundaries_and_keeps_tool_results() -> Result<()>
{
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{ActiveProfile, Event, Interaction},
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let mut config = cyberhand::config::Config::read(home)?;
    let main = config.models.get_mut("local/main").unwrap();
    main.speeds = vec!["fast".into(), "standard".into(), "ultrafast".into()];
    config.agent.speed = Some("standard".into());
    let mut sibling = config.models["local/main"].clone();
    sibling.id = "sibling".into();
    sibling.context_window = Some(49152);
    sibling.input.reverse();
    sibling.cost.as_mut().unwrap().input = Some(9.);
    let mut tiny = sibling.clone();
    tiny.id = "tiny".into();
    tiny.context_window = Some(1024);
    tiny.max_tokens = Some(128);
    config.models.insert("local/tiny".into(), tiny);
    config.models.insert("local/sibling".into(), sibling);
    let profiles = config.models.clone();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(false, move |event| {
        tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
    });
    let message = |text: &str| Message {
        content: vec![Part::Text { text: text.into() }],
        voice: false,
    };
    let run = agent::run_interactive(
        home.into(),
        config,
        Default::default(),
        message("original intent"),
        ui,
    );
    let model = async {
        let Some(Event::Ready { accept, .. }) = events.recv().await else {
            anyhow::bail!("missing admission")
        };
        accept.send(Ok(())).unwrap();
        let choose = |id: &str, effort: &str| {
            control.select_profile(
                ActiveProfile {
                    model: id.into(),
                    effort: Some(effort.into()),
                    speed: Some(
                        if id == "local/main" {
                            "fast"
                        } else {
                            "ultrafast"
                        }
                        .into(),
                    ),
                },
                std::sync::Arc::new(profiles[id].clone()),
            );
        };
        let first = peer.request().await?;
        assert_eq!(first.body["reasoning_effort"], "low");
        assert_eq!(first.body["service_tier"], "default");
        choose("local/main", "high");
        assert_eq!(
            control.active_profile().unwrap().effort.as_deref(),
            Some("low")
        );
        first.answer(json!({
            "choices":[{"finish_reason":"tool_calls","message":{
                "reasoning_content":"opaque-original-only",
                "tool_calls":[{"id":"kept-call","type":"function","function":{"name":"read","arguments":"{\"path\":\".\"}"}}]
            }}],
            "usage":{"prompt_tokens":1000,"completion_tokens":50}
        })).await?;
        let second = peer.request().await?;
        assert_eq!(second.body["reasoning_effort"], "high");
        assert_eq!(second.body["service_tier"], "priority");
        assert!(second.body.to_string().contains("Reasoning effort: high"));
        assert!(second.body.to_string().contains("opaque-original-only"));
        // Change just the tier. The previous native continuation and
        // system prefix must survive even when the service downgraded
        // the requested priority inference to default processing.
        let prefix = second.body["messages"][0].clone();
        control.select_profile(
            ActiveProfile {
                model: "local/main".into(),
                effort: Some("high".into()),
                speed: Some("ultrafast".into()),
            },
            std::sync::Arc::new(profiles["local/main"].clone()),
        );
        second.answer(json!({
            "service_tier":"default",
            "choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[
                {"id":"speed-only","type":"function","function":{"name":"read","arguments":"{\"path\":\".\"}"}}
            ]}}]
        })).await?;
        let second = peer.request().await?;
        assert_eq!(second.body["service_tier"], "ultrafast");
        assert_eq!(second.body["reasoning_effort"], "high");
        assert_eq!(second.body["messages"][0], prefix);
        assert!(second.body.to_string().contains("opaque-original-only"));
        let metrics = control.metrics().unwrap();
        assert_eq!(metrics.speed.as_deref(), Some("fast"));
        assert_eq!(metrics.reported_tier.as_deref(), Some("default"));
        let file = control.prepare_guidance()?;
        choose("local/main", "low");
        second.handoff("superseded").await?;
        // The agent is suspended in updates(), waiting for the upload.
        // Selecting another deployment must still affect the next request.
        tokio::time::sleep(Duration::from_millis(60)).await;
        choose("local/sibling", "high");
        file.submit(message("additional instruction"))?;
        let third = peer.request().await?;
        assert_eq!(third.body["model"], "sibling");
        assert_eq!(third.body["service_tier"], "ultrafast");
        assert_eq!(third.body["reasoning_effort"], "high");
        assert!(third.body.to_string().contains("Context window: 49152"));
        assert!(third.body.to_string().contains("original intent"));
        assert!(third.body.to_string().contains("additional instruction"));
        assert!(
            third
                .items()
                .iter()
                .any(|v| v["role"] == "tool" && v["tool_call_id"] == "kept-call")
        );
        assert!(!third.body.to_string().contains("opaque-original-only"));
        assert!(third.body.to_string().contains("Total cost: $0.002200"));
        // A smaller window must not force an immediate failure. The
        // current model and effort remain live for this task.
        choose("local/tiny", "low");
        third.calls(&[("read", json!({"path":"."}))]).await?;
        let continued = peer.request().await?;
        assert_eq!(continued.body["model"], "sibling");
        assert_eq!(continued.body["reasoning_effort"], "high");
        assert_eq!(control.active_profile().unwrap().model, "local/sibling");
        // Another protocol cannot accept this native continuation. Keep
        // using the current client until the host starts its next request.
        choose("local/response", "high");
        continued.calls(&[("read", json!({"path":"."}))]).await?;
        let fourth = peer.request().await?;
        assert_eq!(fourth.body["model"], "sibling");
        fourth.handoff("done").await
    };
    let (report, ()) = timeout(Duration::from_secs(20), async {
        tokio::try_join!(Box::pin(run), model)
    })
    .await??;
    assert_eq!(report["model"], "local/sibling");
    assert_eq!(report["effort"], "high");
    assert_eq!(report["speed"], "ultrafast");
    assert!(report.get("reported_tier").is_none());
    assert_eq!(report["turns"], 6);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn recorded_input_reaches_its_model_before_a_queued_switch() -> Result<()> {
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{ActiveProfile, Answer, Event, Interaction},
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let mut config = cyberhand::config::Config::read(home)?;
    let mut sibling = config.models["local/main"].clone();
    sibling.id = "sibling".into();
    config.models.insert("local/sibling".into(), sibling);
    let profiles = config.models.clone();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(false, move |event| {
        tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
    });
    let voice = |data| Message {
        voice: true,
        content: vec![Part::Audio {
            mime: "audio/wav".into(),
            data,
        }],
    };
    let run = agent::run_interactive(
        home.into(),
        config,
        Default::default(),
        voice(vec![1, 2, 3]),
        ui,
    );
    let model = async {
        let choose = |model: &str| {
            control.select_profile(
                ActiveProfile {
                    model: model.into(),
                    effort: Some("high".into()),
                    speed: None,
                },
                std::sync::Arc::new(profiles[model].clone()),
            )
        };
        let Some(Event::Ready { accept, .. }) = events.recv().await else {
            anyhow::bail!("missing admission")
        };
        choose("local/sibling");
        accept.send(Ok(())).unwrap();
        let first = peer.request().await?;
        assert_eq!(first.body["model"], "main");
        assert!(first.body.to_string().contains("AQID"));
        first
            .calls(&[("show", json!({"text":"Question?", "wait_for_reply":true}))])
            .await?;
        let Some(Event::Present(display)) = events.recv().await else {
            anyhow::bail!("missing voice question")
        };
        assert!(display.reply.send(Ok(Answer::Voice(vec![4, 5, 6]))).is_ok());
        let answer = peer.request().await?;
        assert_eq!(answer.body["model"], "main");
        assert!(answer.body.to_string().contains("BAUG"));
        control.hold_recording(true);
        answer.calls(&[("glob", json!({"pattern":"*"}))]).await?;
        let recording = peer.request().await?;
        assert_eq!(recording.body["model"], "main");
        control.steer(voice(vec![7, 8, 9]))?;
        control.hold_recording(false);
        recording.handoff("superseded").await?;
        let guidance = peer.request().await?;
        assert_eq!(guidance.body["model"], "main");
        assert!(guidance.body.to_string().contains("BwgJ"));
        guidance.calls(&[("glob", json!({"pattern":"*"}))]).await?;
        let switched = peer.request().await?;
        assert_eq!(switched.body["model"], "sibling");
        // A selection with no usable effort must supersede an older
        // choice while preserving the actual model for this inference.
        choose("local/main");
        control.clear_pending_profile();
        switched.calls(&[("glob", json!({"pattern":"*"}))]).await?;
        let last = peer.request().await?;
        assert_eq!(last.body["model"], "sibling");
        last.handoff("done").await
    };
    let (report, ()) = timeout(Duration::from_secs(15), async {
        tokio::try_join!(Box::pin(run), model)
    })
    .await??;
    assert_eq!(report["model"], "local/sibling");
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn interactive_requests_wake_wait_and_never_cross_a_handoff() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Answer, Event, Interaction},
        },
        config::Config,
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let message = |text: &str| Message {
        voice: false,
        content: vec![Part::Text { text: text.into() }],
    };
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(true, move |event| {
        tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
    });
    let run = agent::run_interactive(
        home.to_owned(),
        Config::read(home)?,
        Default::default(),
        Message {
            voice: true,
            content: vec![
                Part::Audio {
                    mime: "audio/wav".into(),
                    data: vec![1, 2, 3],
                },
                Part::Audio {
                    mime: "audio/mpeg".into(),
                    data: vec![4, 5, 6],
                },
            ],
        },
        ui,
    );
    let model = async {
        let Some(Event::Ready { session, accept }) = events.recv().await else {
            anyhow::bail!("missing session")
        };
        accept.send(Ok(())).unwrap();
        let request = peer.request().await?;
        assert!(request.has("show") && request.has("speak"));
        assert!(request.items()[2].to_string().contains("first audio"));
        assert!(
            request.body.to_string().contains("AQID") && request.body.to_string().contains("BAUG")
        );
        request
            .calls(&[("subagent", json!({"action":"start","task":"child-latch"}))])
            .await?;
        let (one, two) = (peer.request().await?, peer.request().await?);
        let (parent, child) = if one.is_main() {
            (one, two)
        } else {
            (two, one)
        };
        assert!(!child.has("show") && !child.has("speak"));
        let id = parent.last()?["id"].clone();
        parent.calls(&[("wait", json!({}))]).await?;
        // The child is still blocked on its model. Only guidance can wake wait.
        tokio::time::sleep(Duration::from_millis(80)).await;
        control.steer(message("update the question"))?;
        control.steer(message("include the alternatives"))?;
        let request = peer.request().await?;
        assert!(request.body.to_string().contains("update the question"));
        assert!(
            request
                .body
                .to_string()
                .contains("include the alternatives")
        );
        assert_eq!(request.last()?["status"], "guidance");
        let attachment = home.join("report.txt");
        fs::write(&attachment, "summary")?;
        request
            .calls(&[
                ("stop", json!({"id":id})),
                (
                    "show",
                    json!({"title":"Select","files":[attachment],"options":["A","B"],"wait_for_reply":true}),
                ),
                ("speak", json!({"text":"Choose one","wait_for_reply":true})),
            ])
            .await?;
        let Some(Event::Present(display)) = events.recv().await else {
            anyhow::bail!("missing question")
        };
        assert_eq!(display.speech.as_deref(), Some("Choose one"));
        let card = display.card.unwrap();
        assert_eq!(card.options, ["A", "B"]);
        assert_eq!(card.files, [attachment]);
        assert!(display.wait_for_reply);
        assert!(display.reply.send(Ok(Answer::Choice(1))).is_ok());
        let request = peer.request().await?;
        assert_eq!(request.last()?["answer"], "B");
        // One failed narration must not cause a model to display the
        // same card twice. Provider call order can differ from UI order.
        let mut request = request;
        for names in [["show", "speak"], ["speak", "show"]] {
            request
                .calls(&names.map(|name| (name, json!({"text":"visible"}))))
                .await?;
            let Some(Event::Present(display)) = events.recv().await else {
                anyhow::bail!("missing notification")
            };
            assert!(!display.wait_for_reply);
            assert!(display.reply.send(Ok(Answer::ShownWithoutSpeech)).is_ok());
            request = peer.request().await?;
            for (item, name) in request
                .items()
                .iter()
                .rev()
                .filter(|item| item["role"] == "tool")
                .take(2)
                .zip(names.into_iter().rev())
            {
                let result: Value = serde_json::from_str(item["content"].as_str().unwrap())?;
                if name == "show" {
                    assert_eq!(result, json!({"status":"delivered"}));
                } else {
                    assert_eq!(result["status"], "failed");
                    assert!(
                        result["error"]
                            .as_str()
                            .unwrap()
                            .contains("card was displayed")
                    );
                }
            }
        }
        request
            .calls(&[("show", json!({"text":"question","options":["A"]}))])
            .await?;
        let request = peer.request().await?;
        assert!(
            request.last()?["error"]
                .as_str()
                .unwrap()
                .contains("wait_for_reply")
        );
        request.calls(&[("speak", json!({"text":" "} ))]).await?;
        let request = peer.request().await?;
        assert!(
            request.last()?["error"]
                .as_str()
                .unwrap()
                .contains("8192 bytes")
        );
        // No request is free to read the inbox. A burst must reach the
        // same next inference, in order, without an extra turn per send.
        let corrections = [
            "last minute change",
            "use metric units",
            "keep the examples",
        ];
        let delayed = control.prepare_guidance()?;
        let failed = control.prepare_guidance()?;
        control.steer(message(corrections[1]))?;
        control.steer(message(corrections[2]))?;
        drop(failed);
        let mut first = message(corrections[0]);
        first.content.push(Part::Document {
            text: "transient attachment".into(),
        });
        delayed.submit(first)?;
        assert_eq!(control.queued_messages(), corrections.len());
        request.handoff("obsolete").await?;
        let request = peer.request().await?;
        assert_eq!(control.queued_messages(), 0);
        let input = request.body.to_string();
        assert_eq!(input.matches("transient attachment").count(), 1);
        assert!(input.find(corrections[0]) < input.find("transient attachment"));
        assert!(input.find("transient attachment") < input.find(corrections[1]));
        let mut remaining = input.as_str();
        for text in corrections {
            assert_eq!(input.matches(text).count(), 1);
            remaining = remaining.split_once(text).unwrap().1;
        }
        request
            .calls(&[("show", json!({"text":"Reply","wait_for_reply":true}))])
            .await?;
        let Some(Event::Present(display)) = events.recv().await else {
            anyhow::bail!("missing second question")
        };
        assert!(display.reply.send(Ok(Answer::Voice(vec![7, 8, 9]))).is_ok());
        let request = peer.request().await?;
        assert!(request.body.to_string().contains("BwgJ"));
        assert!(!request.body.to_string().contains("transient attachment"));
        request.handoff("finished").await?;
        Ok::<_, anyhow::Error>(session)
    };
    let (result, session) = timeout(Duration::from_secs(20), async {
        tokio::try_join!(Box::pin(run), model)
    })
    .await??;
    assert_eq!(result["session"], session);
    let history = peer.history(&result)?;
    for text in [
        "last minute change",
        "use metric units",
        "keep the examples",
    ] {
        assert_eq!(history.matches(text).count(), 1);
    }
    assert_eq!(peer.recordings()?, ["AQID", "BwgJ"]);
    for private in ["BAUG", "obsolete", "transient attachment"] {
        assert!(!history.contains(private));
    }
    assert!(control.steer(message("too late")).is_err());

    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control2, ui) = Interaction::new(false, move |event| {
        tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
    });
    let options = agent::Options {
        session: Some(session.clone()),
        ..Default::default()
    };
    let run = agent::run_interactive(
        home.to_owned(),
        Config::read(home)?,
        options,
        message("resume"),
        ui,
    );
    let model = async {
        let Some(Event::Ready {
            session: id,
            accept,
        }) = events.recv().await
        else {
            anyhow::bail!("missing session")
        };
        assert_eq!(id, session);
        accept.send(Ok(())).unwrap();
        let request = peer.request().await?;
        assert!(request.body.to_string().contains("finished"));
        assert!(request.has("show") && !request.has("speak"));
        let command = request.delay();
        request
            .calls(&[("shell", json!({"command":command,"background":true}))])
            .await?;
        let request = peer.request().await?;
        assert_eq!(request.last()?["status"], "running");
        request
            .calls(&[("show", json!({"title":"Wait","wait_for_reply":true}))])
            .await?;
        let Some(Event::Present(display)) = events.recv().await else {
            anyhow::bail!("missing question")
        };
        control.stop();
        control2.stop();
        assert!(matches!(events.recv().await, Some(Event::Stopped)));
        assert!(
            display
                .reply
                .send(Ok(Answer::Text("stale".into())))
                .is_err()
        );
        let stopped = peer.request().await?;
        assert!(!stopped.has("show") && !stopped.has("shell"));
        assert!(stopped.body.to_string().contains("was interrupted"));
        stopped.say("stopped").await?;
        Ok::<_, anyhow::Error>(())
    };
    let (result, ()) = timeout(Duration::from_secs(20), async {
        tokio::try_join!(Box::pin(run), model)
    })
    .await??;
    assert_eq!(result["reason"], "user_stop");
    let history = peer.history(&result)?;
    assert!(!history.contains("stale"));
    let terminal: Value = serde_json::from_str(history.lines().last().unwrap())?;
    assert_eq!(terminal["role"], "interrupted");
    assert_eq!(terminal["details"]["run"]["turns"], result["turns"]);
    assert!(result["turns"].as_u64().unwrap() > 0);
    assert_eq!(terminal["details"]["run"]["usage"], result["usage"]);
    assert_eq!(history.matches(r#""role":"task_result""#).count(), 1);
    assert_eq!(history.matches(r#""role":"interrupted""#).count(), 1);
    let proc = peer
        .start(&["--session", &session, "check status"], None)
        .await?;
    let resumed = peer.request().await?;
    assert!(
        !resumed
            .body
            .to_string()
            .contains("Previous run has no final handoff")
    );
    resumed.handoff("confirmed").await?;
    let history = peer.history(&end(proc, true).await?)?;
    assert_eq!(history.matches(r#""role":"interrupted""#).count(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn user_voice_is_a_single_chronological_reference_outside_the_journal() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Conversation, Event, Interaction},
        },
        config::Config,
    };
    // A two-sample silent WAV deliberately falls well below the suggested
    // speaking time. The reference has no semantic or duration threshold.
    let wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\0\0\0\0";
    let data = STANDARD.encode(wav);
    let label = "This is the user's voice.";
    for profile in ["local/main", "local/response"] {
        let peer = Peer::new().await?;
        let home = peer.root.path();
        let mut session = None;
        let conversation = Conversation::default();
        let mut activation = uuid::Uuid::new_v4();
        let mut prefix = Value::Null;
        for step in [
            "before-setup",
            "enable-now",
            "follow-up",
            "checkpoint-now",
            "restored",
            "no-audio",
            "disabled",
            "new-session",
            "replace-now",
            "compact-before-use",
        ] {
            let (_, ui) = Interaction::new(false, |event| {
                if let Event::Ready { accept, .. } = event {
                    accept.send(Ok(())).unwrap();
                }
                Ok(())
            });
            if step == "replace-now" {
                activation = uuid::Uuid::new_v4();
            }
            if step == "compact-before-use" {
                // Replacing an existing sample and immediately using
                // /compact creates no intervening user event. The newest
                // activation must take precedence over both older anchors.
                activation = uuid::Uuid::new_v4();
                let mut config = Config::read(home)?;
                config.agent.model = profile.into();
                let summary = agent::compaction::run(
                    home,
                    &config,
                    session.as_deref().unwrap(),
                    agent::compaction::Request::Manual(None),
                    &conversation,
                    Some(activation),
                    || Ok(()),
                );
                let (compacted, ()) = timeout(Duration::from_secs(12), async {
                    tokio::try_join!(Box::pin(summary), async {
                        let request = peer.request().await?;
                        assert!(request.audio().is_empty());
                        assert!(!request.body.to_string().contains(label));
                        request.say("standalone summary").await
                    })
                })
                .await??;
                assert!(compacted);
            }
            let ui = if matches!(step, "before-setup" | "disabled") {
                ui
            } else {
                ui.with_user_voice(activation, wav.to_vec())?
            };
            let model = if step == "no-audio" {
                "local/limited"
            } else {
                profile
            };
            let run = agent::run_interactive(
                home.to_owned(),
                Config::read(home)?,
                agent::Options {
                    session: if step == "new-session" {
                        None
                    } else {
                        session.clone()
                    },
                    model: Some(model.into()),
                    ..Default::default()
                },
                Message {
                    voice: false,
                    content: vec![Part::Text { text: step.into() }],
                },
                ui.with_conversation(conversation.clone()),
            );
            let respond = async {
                let request = peer.request().await?;
                let contains = |s: &str| {
                    request
                        .items()
                        .iter()
                        .position(|item| item.to_string().contains(s))
                        .unwrap()
                };
                if matches!(step, "before-setup" | "no-audio" | "disabled") {
                    assert!(request.audio().is_empty());
                    assert!(!request.body.to_string().contains(label));
                } else {
                    assert_eq!(request.audio(), [data.as_str()]);
                    assert!(contains(label) < contains(step));
                    match step {
                        "enable-now" | "follow-up" | "checkpoint-now" => {
                            request.extends(&prefix);
                            assert!(contains("before-setup") < contains(label));
                            assert!(contains(label) < contains("enable-now"));
                        }
                        "restored" => assert!(contains(label) < contains("retained summary")),
                        "replace-now" => assert!(contains("new-session") < contains(label)),
                        "compact-before-use" => {
                            assert!(contains(label) < contains("new-session"));
                            assert!(contains(label) < contains("standalone summary"));
                        }
                        _ => {}
                    }
                }
                prefix = request.prefix();
                if step == "checkpoint-now" {
                    request
                        .calls(&[("compact", json!({"summary":"retained summary"}))])
                        .await?;
                    let next = peer.request().await?;
                    assert_eq!(next.audio(), [data.as_str()]);
                    let body = serde_json::to_string(next.items())?;
                    assert!(body.find(label).unwrap() < body.find("retained summary").unwrap());
                    next.handoff("accepted").await
                } else {
                    request.handoff("accepted").await
                }
            };
            let (result, ()) = timeout(Duration::from_secs(12), async {
                tokio::try_join!(Box::pin(run), respond)
            })
            .await??;
            let journal = peer.history(&result)?;
            assert!(!journal.contains(&data) && !journal.contains(label));
            session = Some(result["session"].as_str().unwrap().to_owned());
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn guidance_and_replies_follow_submit_order_on_every_protocol() -> Result<()> {
    use cyberhand::agent::{
        Message, Part,
        interaction::{Answer, Event, Interaction},
    };
    let plain = |text: &str| Message {
        voice: false,
        content: vec![Part::Text { text: text.into() }],
    };
    for profile in ["local/main", "local/response", "local/messages"] {
        let peer = Peer::new().await?;
        peer.configure(json!({"model":profile}))?;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (control, ui) = Interaction::new(false, move |event| {
            tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
        });
        let run = peer.harness_request(ui)?;
        let ordered = |content: &str, first: bool| {
            let mut previous = 0;
            for mark in [
                "first-note-703",
                "first-file-943",
                "second-note-308",
                "answer-716",
                "third-note-536",
            ] {
                if mark == "first-file-943" && !first {
                    assert!(!content.contains(mark), "{profile} retained a file body");
                    continue;
                }
                assert_eq!(content.matches(mark).count(), 1, "{profile} {mark}");
                let at = content.find(mark).unwrap();
                assert!(at > previous, "{profile} out of order at {mark}");
                previous = at;
            }
        };
        let editor = async {
            let Some(Event::Ready { accept, .. }) = events.recv().await else {
                anyhow::bail!("missing admission")
            };
            accept.send(Ok(())).unwrap();
            peer.request()
                .await?
                .calls(&[(
                    "show",
                    json!({"title":"Which draft?","wait_for_reply":true}),
                )])
                .await?;
            let Some(Event::Present(display)) = events.recv().await else {
                anyhow::bail!("missing question")
            };
            // The attachment starts before the answer but loads last.
            // Submit one more message before the agent polls the answer
            // so a receive-time snapshot would put it on the wrong side.
            let delayed = control.prepare_guidance()?;
            control.steer(plain("second-note-308"))?;
            // A voice answer can still be exporting when the next
            // correction is submitted. Resolve in the opposite order.
            let answer = display.reply.submitted();
            control.steer(plain("third-note-536"))?;
            assert!(answer.send(Ok(Answer::Text("answer-716".into()))).is_ok());
            tokio::time::sleep(Duration::from_millis(30)).await;
            let mut message = plain("first-note-703");
            message.content.push(Part::Document {
                text: "first-file-943".into(),
            });
            delayed.submit(message)?;
            let next = peer.request().await?;
            let wire = next.body.to_string();
            ordered(&wire, true);
            assert!(wire.contains("answer_in_user_input"));
            next.calls(&[("read", json!({"path":"."}))]).await?;
            let next = peer.request().await?;
            ordered(&next.body.to_string(), false);
            next.handoff("done").await
        };
        let (result, ()) = timeout(Duration::from_secs(10), async {
            tokio::try_join!(Box::pin(run), editor)
        })
        .await??;
        ordered(&peer.history(&result)?, false);
        // A separate process has only the durable projection. The
        // question, guidance and reply must still form one valid batch.
        let child = peer
            .start(
                &["--session", result["session"].as_str().unwrap(), "resume"],
                None,
            )
            .await?;
        let next = peer.request().await?;
        ordered(&next.body.to_string(), false);
        next.handoff("resumed").await?;
        end(child, true).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn native_replies_and_guidance_keep_their_place_through_tools_and_stop() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Answer, Conversation, Event, Interaction},
        },
        config::Config,
    };
    for profile in ["local/main", "local/response"] {
        let peer = Peer::new().await?;
        peer.configure(json!({"model":profile,"effort":"high"}))?;
        let home = peer.root.path();
        let conversation = Conversation::default();
        let audio = |data| Part::Audio {
            mime: "audio/wav".into(),
            data,
        };
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (control, ui) = Interaction::new(true, move |event| {
            tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
        });
        let run = agent::run_interactive(
            home.to_owned(),
            Config::read(home)?,
            Default::default(),
            Message {
                voice: true,
                content: vec![audio(vec![1, 2, 3])],
            },
            ui.with_conversation(conversation.clone()),
        );
        let model = async {
            let Some(Event::Ready { accept, .. }) = events.recv().await else {
                anyhow::bail!("missing session")
            };
            accept.send(Ok(())).unwrap();
            let first = peer.request().await?;
            if profile == "local/response" {
                assert_eq!(first.body["reasoning"]["effort"], "high");
            }
            let initial = first.prefix();
            first
                .calls(&[
                    ("show", json!({"title":"Project?","wait_for_reply":true})),
                    (
                        "speak",
                        json!({"text":"Which project?","wait_for_reply":true}),
                    ),
                ])
                .await?;
            let Some(Event::Present(display)) = events.recv().await else {
                anyhow::bail!("missing paired question")
            };
            assert!(display.card.is_some() && display.speech.is_some());
            use cyberhand::agent::interaction::{PresentationUpdate, Presented};
            let history = display.history.unwrap();
            for (kind, payload) in [("show", vec![]), ("speak", vec![101, 102, 103, 104])] {
                assert!(
                    history
                        .try_send(PresentationUpdate::Ready(Presented {
                            text: format!("local-only-{kind}"),
                            details: json!({"kind":kind}),
                            payload,
                        }))
                        .is_ok()
                );
            }
            assert!(display.reply.send(Ok(Answer::Voice(vec![4, 5, 6]))).is_ok());
            let answered = peer.request().await?;
            answered.extends(&initial);
            assert_eq!(answered.audio(), ["AQID", "BAUG"]);
            let items = answered.items();
            let preceding = items[items.len() - 3].to_string();
            assert!(preceding.contains("c1") && preceding.contains("answered"));
            assert!(
                items[items.len() - 2]
                    .to_string()
                    .contains("spoken answer to c0 and c1")
            );
            let mut prefix = answered.prefix();
            answered.calls(&[("read", json!({"path":"."}))]).await?;
            let more = peer.request().await?;
            more.extends(&prefix);
            assert_eq!(more.audio(), ["AQID", "BAUG"]);
            prefix = more.prefix();
            control.steer(Message {
                voice: true,
                content: vec![audio(vec![7, 8, 9]), audio(vec![10, 11, 12])],
            })?;
            control.steer(Message {
                voice: false,
                content: vec![Part::Text {
                    text: "follow the recording".into(),
                }],
            })?;
            more.calls(&[("wait", json!({}))]).await?;
            let guided = peer.request().await?;
            guided.extends(&prefix);
            assert!(guided.body.to_string().contains("follow the recording"));
            assert_eq!(guided.audio(), ["AQID", "BAUG", "BwgJ", "CgsM"]);
            let ordered = guided.body.to_string();
            assert!(ordered.find("CgsM") < ordered.find("follow the recording"));
            prefix = guided.prefix();
            guided.calls(&[("read", json!({"path":"."}))]).await?;
            let more = peer.request().await?;
            more.extends(&prefix);
            assert_eq!(more.audio(), ["AQID", "BAUG", "BwgJ"]);
            let last_complete = more.prefix();

            // Stop while the second question is still open. The first
            // answer must survive even without a complete tool receipt.
            more.calls(&[
                (
                    "show",
                    json!({"title":"Which folder?","wait_for_reply":true}),
                ),
                ("show", json!({"title":"Which date?","wait_for_reply":true})),
            ])
            .await?;
            let Some(Event::Present(display)) = events.recv().await else {
                anyhow::bail!("missing first question")
            };
            assert!(
                display
                    .reply
                    .send(Ok(Answer::Voice(vec![13, 14, 15])))
                    .is_ok()
            );
            let Some(Event::Present(late)) = events.recv().await else {
                anyhow::bail!("missing second question")
            };
            let correction = |text: &str| Message {
                voice: false,
                content: vec![Part::Text { text: text.into() }],
            };
            control.steer(correction("before the last take"))?;
            control.steer(Message {
                voice: true,
                content: vec![audio(vec![22, 23, 24]), audio(vec![31, 32, 33])],
            })?;
            control.steer(correction("after the last take"))?;
            control.stop();
            assert!(matches!(events.recv().await, Some(Event::Stopped)));
            assert!(
                late.reply
                    .send(Ok(Answer::Voice(vec![16, 17, 18])))
                    .is_err()
            );
            let stopped = peer.request().await?;
            assert!(stopped.audio().is_empty() && stopped.body.get("tools").is_none());
            stopped.say("Stopped.").await?;
            Ok::<_, anyhow::Error>(last_complete)
        };
        let (result, last_complete) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(Box::pin(run), model)
        })
        .await??;
        assert_eq!(result["reason"], "user_stop");
        let history = peer.history(&result)?;
        assert_eq!(peer.recordings()?, ["AQID", "BAUG", "BwgJ", "DQ4P", "FhcY"]);
        assert_eq!(result["unconfirmed_attachments"], 1);
        assert!(history.contains("Delivery of 1 attachment was not confirmed"));
        for encoded in ["CgsM", "EBES", "HyAh"] {
            assert!(!history.contains(encoded));
        }
        assert_eq!(history.matches("\"speech\":").count(), 5);
        let before = history.find("before the last take").unwrap();
        let last = history.find("FhcY").unwrap();
        let after = history.find("after the last take").unwrap();
        assert!(before < last && last < after);
        let session = result["session"].as_str().unwrap();
        let store = home.join("agent");
        let mut archived = vec![];
        cyberhand::session::Session::visit_records(&store, session, |e| {
            if e.role == "presentation" {
                archived.push(e.id);
            }
        })?;
        assert_eq!(archived.len(), 2);
        let read =
            |id, limit| cyberhand::agent::interaction::Presented::read(&store, session, id, limit);
        assert_eq!(read(archived[0], 0)?.text, "local-only-show");
        assert_eq!(read(archived[1], 4)?.payload, [101, 102, 103, 104]);
        assert!(read(archived[1], 3).is_err());
        assert!(read(archived[1] + 1, 4).is_err());
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_, ui) = Interaction::new(true, move |event| {
            tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
        });
        let run = agent::run_interactive(
            home.to_owned(),
            Config::read(home)?,
            agent::Options {
                session: Some(session.into()),
                ..Default::default()
            },
            Message {
                voice: true,
                content: vec![audio(vec![19, 20, 21])],
            },
            ui.with_conversation(conversation),
        );
        let model = async {
            let Some(Event::Ready { accept, .. }) = events.recv().await else {
                anyhow::bail!("missing resume")
            };
            accept.send(Ok(())).unwrap();
            let resumed = peer.request().await?;
            resumed.extends(&last_complete);
            assert!(!resumed.body.to_string().contains("local-only-"));
            assert_eq!(
                resumed.audio(),
                ["AQID", "BAUG", "BwgJ", "DQ4P", "FhcY", "ExQV"]
            );
            assert!(resumed.body.to_string().contains("Incomplete exchange"));
            let prefix = resumed.prefix();
            resumed.calls(&[("read", json!({"path":"."}))]).await?;
            let more = peer.request().await?;
            more.extends(&prefix);
            more.handoff("accepted").await
        };
        let (result, ()) = timeout(Duration::from_secs(20), async {
            tokio::try_join!(Box::pin(run), model)
        })
        .await??;
        assert_eq!(result["session"], session);
    }
    Ok(())
}

#[tokio::test]
async fn listener_setup_failure_leaves_the_voice_draft_unsubmitted() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Event, Interaction},
        },
        config::Config,
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let mut config = Config::read(home)?;
    // The layout resolves key names when the passive listener starts.
    // A synchronous editor could otherwise clear its input immediately.
    config.stop.keys = vec!["nonexistent-stop-key".into()];
    let (tx, mut ready) = tokio::sync::mpsc::unbounded_channel();
    let (_, ui) = Interaction::new(false, move |event| {
        if let Event::Ready { accept, .. } = event {
            tx.send(()).unwrap();
            accept.send(Ok(())).unwrap();
        }
        Ok(())
    });
    let result = agent::run_interactive(
        home.to_owned(),
        config,
        Default::default(),
        Message {
            voice: true,
            content: vec![Part::Audio {
                mime: "audio/wav".into(),
                data: vec![1, 2, 3],
            }],
        },
        ui,
    )
    .await;
    assert!(result.is_err());
    assert!(ready.try_recv().is_err());
    assert!(peer.recordings()?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn stopping_at_admission_keeps_only_submitted_speech() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Event, Interaction},
        },
        config::Config,
    };
    for admitted in [false, true] {
        let peer = Peer::new().await?;
        let home = peer.root.path();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (control, ui) = Interaction::new(false, move |event| {
            tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
        });
        let run = agent::run_interactive(
            home.to_owned(),
            Config::read(home)?,
            Default::default(),
            Message {
                voice: true,
                content: vec![Part::Audio {
                    mime: "audio/wav".into(),
                    data: vec![1, 2, 3],
                }],
            },
            ui,
        );
        let editor = async {
            let Some(Event::Ready { accept, .. }) = events.recv().await else {
                anyhow::bail!("missing session")
            };
            // No poll of the agent between confirming the draft and
            // stopping. A draft left open must never enter the journal.
            if admitted {
                accept.send(Ok(())).unwrap();
                control.stop();
                let report = peer.request().await?;
                assert!(report.audio().is_empty() && report.body.get("tools").is_none());
                report.say("Stopped.").await?;
            } else {
                control.stop();
                assert!(matches!(events.recv().await, Some(Event::Stopped)));
                assert!(accept.send(Ok(())).is_err());
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, ()) = timeout(Duration::from_secs(15), async {
            tokio::try_join!(Box::pin(run), editor)
        })
        .await??;
        assert_eq!(result["reason"], "user_stop");
        let history = peer.history(&result)?;
        assert_eq!(peer.recordings()?.len(), usize::from(admitted));
        assert_eq!(history.contains(r#""role":"interrupted""#), admitted);
        if admitted {
            let session = result["session"].as_str().unwrap();
            let proc = peer
                .start(&["--session", session, "continue"], None)
                .await?;
            let next = peer.request().await?;
            assert_eq!(next.audio(), ["AQID"]);
            next.handoff("done").await?;
            end(proc, true).await?;
        } else {
            assert!(!history.contains(r#""role":"user""#));
            assert!(
                timeout(Duration::from_millis(50), peer.request())
                    .await
                    .is_err()
            );
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn accepted_speech_survives_interruption_before_the_next_poll() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Answer, Event, Interaction},
        },
        config::Config,
    };
    for stop in [true, false] {
        let peer = Peer::new().await?;
        peer.configure(json!({"model":"local/response"}))?;
        let home = peer.root.path();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (control, ui) = Interaction::new(false, move |event| {
            tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
        });
        let run = agent::run_interactive(
            home.to_owned(),
            Config::read(home)?,
            Default::default(),
            Message {
                content: vec![Part::Text {
                    text: "start".into(),
                }],
                voice: false,
            },
            ui,
        );
        let model = async {
            let Some(Event::Ready { session, accept }) = events.recv().await else {
                anyhow::bail!("missing session")
            };
            accept.send(Ok(())).unwrap();
            let request = peer.request().await?;
            if stop {
                request
                    .calls(&[("show", json!({"text":"Name?","wait_for_reply":true}))])
                    .await?;
                let Some(Event::Present(display)) = events.recv().await else {
                    anyhow::bail!("missing question")
                };
                // Both notifications arrive before the agent can poll
                // either receiver. Stopping must still win over inference.
                assert!(display.reply.send(Ok(Answer::Voice(vec![1, 2, 3]))).is_ok());
                control.stop();
                assert!(matches!(events.recv().await, Some(Event::Stopped)));
                let report = peer.request().await?;
                assert!(report.audio().is_empty() && report.body.get("tools").is_none());
                report.say("Stopped.").await?;
            } else {
                // The editor already accepted the correction while the
                // original inference was in flight. It then failed.
                control.steer(Message {
                    content: vec![Part::Audio {
                        mime: "audio/wav".into(),
                        data: vec![1, 2, 3],
                    }],
                    voice: true,
                })?;
                request.overflow().await?;
            }
            Ok::<_, anyhow::Error>(session)
        };
        let (result, session) = timeout(Duration::from_secs(12), async {
            tokio::join!(Box::pin(run), model)
        })
        .await?;
        let session = session?;
        if stop {
            assert_eq!(result?["reason"], "user_stop");
        } else {
            assert!(result.is_err());
        }
        let proc = peer
            .start(&["--session", &session, "continue"], None)
            .await?;
        let next = peer.request().await?;
        let audio = next
            .audio()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        next.handoff("done").await?;
        end(proc, true).await?;
        assert_eq!(audio, ["AQID"], "stop={stop}");
        assert_eq!(peer.recordings()?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn retry_preserves_unseen_speech_and_does_not_ask_twice() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Answer, Event, Interaction},
        },
        config::Config,
    };
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/response"}))?;
    // Guidance is submitted before the Show reply below. Preserve the
    // user's order across the initial request, overflow retry and replay,
    // even though the reply completes the tool that opened the question.
    let submitted = ["BAUG", "AQID"];
    let home = peer.root.path();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (control, ui) = Interaction::new(false, move |event| {
        tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
    });
    let run = agent::run_interactive(
        home.to_owned(),
        Config::read(home)?,
        Default::default(),
        Message {
            voice: false,
            content: vec![Part::Text {
                text: "find my file".into(),
            }],
        },
        ui,
    );
    let model = async {
        let Some(Event::Ready { accept, .. }) = events.recv().await else {
            anyhow::bail!("missing session")
        };
        accept.send(Ok(())).unwrap();
        peer.request()
            .await?
            .calls(&[("read", json!({"path":"."}))])
            .await?;
        peer.request()
            .await?
            .calls(&[("show", json!({"text":"Name?","wait_for_reply":true}))])
            .await?;
        let Some(Event::Present(display)) = events.recv().await else {
            anyhow::bail!("missing question")
        };
        control.steer(Message {
            voice: true,
            content: vec![Part::Audio {
                mime: "audio/wav".into(),
                data: vec![4, 5, 6],
            }],
        })?;
        assert!(display.reply.send(Ok(Answer::Voice(vec![1, 2, 3]))).is_ok());
        let original = peer.request().await?;
        assert_eq!(original.audio(), submitted);
        original.overflow().await?;
        let summary = peer.request().await?;
        assert!(summary.audio().is_empty() && !summary.has("show"));
        assert!(!summary.body.to_string().contains("Name?"));
        summary.say("already listed").await?;
        let retry = peer.request().await?;
        assert_eq!(retry.audio(), submitted);
        assert_eq!(retry.body.to_string().matches("Name?").count(), 1);
        retry.handoff("one answer").await
    };
    let (result, ()) = timeout(Duration::from_secs(12), async {
        tokio::try_join!(Box::pin(run), model)
    })
    .await??;
    assert_eq!(result["compactions"], 1);
    assert_eq!(peer.recordings()?.len(), 2);
    let session = result["session"].as_str().unwrap();
    let proc = peer
        .start(&["--session", session, "follow up"], None)
        .await?;
    let resumed = peer.request().await?;
    assert_eq!(resumed.audio(), submitted);
    resumed.handoff("ok").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn live_prefix_is_bound_to_one_unchanged_journal_and_model_route() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Conversation, Event, Interaction},
        },
        config::Config,
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let conversation = Conversation::default();
    let mut session = None;
    let mut prefix = Value::Null;
    for step in [
        "first", "same", "key", "route", "schema", "external", "rewrite", "compact", "after", "new",
    ] {
        let (_, ui) = Interaction::new(false, |event| {
            if let Event::Ready { accept, .. } = event {
                accept.send(Ok(())).unwrap();
            }
            Ok(())
        });
        if step == "key" {
            peer.write("auth.json", json!({"local":{"api_key":"loopback-account"}}))?;
        }
        if step == "route" {
            // The provider editor persists the address before reloading.
            // Mutating only the in-memory snapshot would exercise the
            // stale credential guard instead of a legitimate route change.
            let mut catalog: Value = serde_json::from_slice(&fs::read(home.join("models.json"))?)?;
            catalog["providers"]["local"]["base_url"] = json!(format!("{}/route", peer.url()));
            peer.write("models.json", catalog)?;
        }
        let config = Config::read(home)?;
        if step == "external" {
            let external = peer
                .start(
                    &["--session", session.as_deref().unwrap(), "elsewhere"],
                    None,
                )
                .await?;
            let request = peer.request().await?;
            assert!(!request.body.to_string().contains("volatile-value-"));
            request.handoff("external handoff").await?;
            end(external, true).await?;
        }
        if step == "rewrite" {
            // A concurrent editor can leave a valid journal with the same
            // byte offsets while changing what a previous event meant.
            let id = session.as_deref().unwrap();
            let path = home.join(format!("agent/sessions/{id}.jsonl"));
            let before = fs::read_to_string(&path)?;
            let after = before.replace("external handoff", "modified handoff");
            assert_ne!(before, after);
            assert_eq!(before.len(), after.len());
            fs::write(path, after)?;
        }
        let options = agent::Options {
            session: if step == "new" { None } else { session.clone() },
            no_shell: !matches!(step, "first" | "same" | "key" | "route"),
            ..Default::default()
        };
        let run = agent::run_interactive(
            home.to_owned(),
            config,
            options,
            Message {
                voice: false,
                content: vec![Part::Text { text: step.into() }],
            },
            ui.with_conversation(conversation.clone()),
        );
        let model = async {
            let request = peer.request().await?;
            if step == "route" {
                assert_eq!(request.path, "/v1/route/chat/completions");
                assert!(
                    request
                        .headers
                        .contains("authorization: bearer loopback-account")
                );
            }
            if matches!(step, "same" | "compact") {
                request.extends(&prefix);
                assert!(request.body.to_string().contains("volatile-value-"));
            } else {
                assert!(
                    !request.body.to_string().contains("volatile-value-"),
                    "{step}"
                );
            }
            if step == "after" {
                assert!(request.body.to_string().contains("saved checkpoint"));
            }
            if step == "rewrite" {
                assert!(request.body.to_string().contains("modified handoff"));
            }
            let next = if step == "compact" {
                request
                    .calls(&[("compact", json!({"summary":"saved checkpoint"}))])
                    .await?;
                let next = peer.request().await?;
                assert!(!next.body.to_string().contains("volatile-value-"));
                next
            } else {
                let dir = request.workspace();
                fs::create_dir_all(&dir)?;
                fs::write(dir.join("note.txt"), format!("volatile-value-{step}"))?;
                request
                    .calls(&[("read", json!({"path":"note.txt"}))])
                    .await?;
                peer.request().await?
            };
            prefix = next.prefix();
            next.handoff("accepted").await
        };
        let (result, ()) = timeout(Duration::from_secs(12), async {
            tokio::try_join!(Box::pin(run), model)
        })
        .await??;
        let journal = peer.history(&result)?;
        assert!(!journal.contains("volatile-value-") && !journal.contains("loopback-account"));
        session = Some(result["session"].as_str().unwrap().to_owned());
    }
    Ok(())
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
        timeout(Duration::from_millis(50), peer.request())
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
        let sys = run.system();
        assert!(!sys.contains("spoken request"));
        assert_eq!(run.items()[2].to_string().contains("spoken request"), voice);
        assert!(!sys.contains("evidence only"));
        let parts = &run.items()[2 + usize::from(voice)]["content"];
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
        assert_eq!(log.contains("AQID"), voice);
        assert!(!log.contains("BAUG") && !log.contains("BwgJ") && !log.contains("song clip.wav"));
        assert!(log.contains(&format!("\"voice\":{voice}")));
    }
    Ok(())
}

#[tokio::test]
async fn spoken_requests_survive_handoff_without_promoting_audio_attachments() -> Result<()> {
    for model in ["local/main", "local/response"] {
        let peer = Peer::new().await?;
        peer.configure(json!({"model":model}))?;
        let voice =
            json!({"voice":true,"content":[{"type":"audio","mime":"audio/wav","data":"AQID"}]});
        let proc = peer.start(&["--json"], Some(voice)).await?;
        let first = peer.request().await?;
        let prefix = first.prefix();
        assert_eq!(first.audio(), ["AQID"]);
        first.calls(&[("read", json!({"path":"."}))]).await?;
        let more = peer.request().await?;
        more.extends(&prefix);
        assert_eq!(more.audio(), ["AQID"]);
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
        next.extends(&prefix);
        assert!(!next.system().contains("spoken request"));
        assert_eq!(next.audio(), ["AQID", "BAUG"]);
        let payload = next.body.to_string();
        assert!(payload.contains("Which file?"));
        assert_eq!(payload.matches("spoken request").count(), 1);
        assert!(payload.find("AQID") < payload.find("Which file?"));
        assert!(payload.find("Which file?") < payload.find("Analyze the music"));
        assert!(payload.find("Analyze the music") < payload.find("BAUG"));
        next.handoff("Music report").await?;
        let resumed = end(proc, true).await?;
        assert_eq!(resumed["session"], result["session"]);
        let history = peer.history(&resumed)?;
        assert_eq!(peer.recordings()?, ["AQID"]);
        assert!(!history.contains("BAUG"));
        let proc = peer.start(&["--continue", "recap"], None).await?;
        let recap = peer.request().await?;
        recap.extends(&prefix);
        assert_eq!(recap.audio(), ["AQID"]);
        recap.handoff("remembered").await?;
        end(proc, true).await?;

        let proc = peer.start(&["unrelated"], None).await?;
        let fresh = peer.request().await?;
        assert!(fresh.audio().is_empty());
        fresh.handoff("new").await?;
        assert_ne!(end(proc, true).await?["session"], result["session"]);
    }
    Ok(())
}

#[tokio::test]
async fn copying_only_the_journal_restores_large_spoken_requests() -> Result<()> {
    let source = Peer::new().await?;
    let replica = Peer::new().await?;
    // Cross the picker limit and both journal scan buffers. A trailing
    // short quantum exercises Base64 padding across the streaming decode.
    let data = "AQID".repeat(40_000) + "BA==";
    let voice = json!({"voice":true,"content":[{"type":"audio","mime":"audio/mpeg","data":data}]});
    let proc = source.start(&["--json"], Some(voice)).await?;
    let first = source.request().await?;
    let original = first.journal();
    assert_eq!(first.audio(), [data.as_str()]);
    first.handoff("received").await?;
    let result = end(proc, true).await?;
    let id = result["session"].as_str().unwrap();
    let dest = replica.root.path().join("agent/sessions");
    fs::create_dir_all(&dest)?;
    fs::copy(&original, dest.join(format!("{id}.jsonl")))?;
    let initial = fs::read(&original)?;
    assert_eq!(replica.recordings()?, [data.as_str()]);
    let proc = replica.start(&["--session", id, "follow up"], None).await?;
    let next = replica.request().await?;
    assert_eq!(next.audio(), [data.as_str()]);
    assert_eq!(
        next.items()[3]["content"][0]["input_audio"]["format"],
        "mp3"
    );
    next.handoff("restored").await?;
    let resumed = end(proc, true).await?;
    assert_eq!(resumed["session"], id);
    assert!(replica.history(&resumed)?.as_bytes().starts_with(&initial));
    assert_eq!(fs::read(original)?, initial);
    Ok(())
}

#[tokio::test]
async fn a_voice_flag_without_audio_cannot_become_a_text_instruction() -> Result<()> {
    use cyberhand::session::Session;

    let peer = Peer::new().await?;
    let root = peer.root.path().join("agent");
    for role in ["user", "guidance"] {
        let mut session = Session::open(&root, None, false, String::new(), String::new())?;
        let id = session.id.clone();
        let path = session.log_path().to_owned();
        // Display text is not an instruction when the event declares speech.
        session.record_event(role, "Audio unavailable", json!({"voice":true}))?;
        session.record("done", "accepted")?;
        let original = fs::read(&path)?;
        drop(session);
        let proc = peer.start(&["--session", &id, "continue"], None).await?;
        let report = tokio::select! {
            result = end(proc, false) => result?,
            _ = peer.request() => anyhow::bail!("sent {role} without its audio"),
        };
        assert!(report["error"].as_str().unwrap().contains("session audio"));
        assert_eq!(fs::read(&path)?, original);
    }
    Ok(())
}

#[tokio::test]
async fn resume_checks_voice_integrity_and_capability_before_sending() -> Result<()> {
    let peer = Peer::new().await?;
    let voice = json!({"voice":true,"content":[{"type":"audio","mime":"audio/wav","data":"AQID"}]});
    let proc = peer.start(&["--json"], Some(voice)).await?;
    let first = peer.request().await?;
    let path = first.journal();
    first.handoff("received").await?;
    let result = end(proc, true).await?;
    let log = peer.history(&result)?;
    assert_eq!(peer.recordings()?, ["AQID"]);
    let event: Value = serde_json::from_str(log.lines().nth(1).unwrap())?;
    assert_eq!(
        event["details"]["speech"],
        json!({
            "mime":"audio/wav","bytes":3,
            "sha256":"039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81"
        })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
    }
    for model in ["local/limited", "local/messages"] {
        let report = end(
            peer.start(&["--model", model, "--continue", "next"], None)
                .await?,
            false,
        )
        .await?;
        assert_eq!(report["error"], "unsupported_modality");
        assert_eq!(report["source"], "history");
        assert_eq!(report["modality"], "audio");
    }
    assert_eq!(peer.history(&result)?, log);
    // Equal-length substitutions preserve every subsequent event ID.
    // Check decoding and integrity independently of offset validation.
    for (from, to) in [
        ("AQID", "BAUG"),
        ("AQID", "AQI="),
        ("AQID", "A!ID"),
        ("\"base64\"", "\"absent\""),
        ("\"speech\"", "\"broken\""),
        ("\"bytes\":3", "\"bytes\":4"),
    ] {
        let damaged = log.replacen(from, to, 1);
        assert_ne!(damaged, log);
        fs::write(&path, &damaged)?;
        let report = end(peer.start(&["--continue", "next"], None).await?, false).await?;
        assert!(
            report["error"].as_str().unwrap().contains("session audio"),
            "{report}"
        );
        assert_eq!(peer.history(&result)?, damaged);
    }
    assert!(
        timeout(Duration::from_millis(50), peer.request())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn checkpoints_archive_speech_without_erasing_it() -> Result<()> {
    for profile in ["local/main", "local/response"] {
        let peer = Peer::new().await?;
        peer.configure(json!({"model":profile}))?;
        let voice = |data: &str| json!({"voice":true,"content":[{"type":"audio","mime":"audio/wav","data":data}]});
        let proc = peer.start(&["--json"], Some(voice("AQID"))).await?;
        peer.request().await?.handoff("first done").await?;
        end(proc, true).await?;
        let resume = peer
            .start(&["--continue", "--json"], Some(voice("BAUG")))
            .await?;
        let second = peer.request().await?;
        assert_eq!(second.audio(), ["AQID", "BAUG"]);
        second.calls(&[("compact", json!({}))]).await?;
        let failed = peer.request().await?;
        assert!(failed.body.get("tools").is_none());
        assert_eq!(failed.audio(), ["AQID"]);
        failed.answer(json!({"error":"no checkpoint"})).await?;
        end(resume, false).await?;
        assert_eq!(peer.recordings()?.len(), 2);

        let proc = peer
            .start(&["--continue", "--json"], Some(voice("BwgJ")))
            .await?;
        let again = peer.request().await?;
        assert_eq!(again.audio(), ["AQID", "BAUG", "BwgJ"]);
        again.calls(&[("compact", json!({}))]).await?;
        let summary = peer.request().await?;
        assert_eq!(summary.audio(), ["AQID", "BAUG"]);
        assert!(!summary.body.to_string().contains("<runtime>"));
        summary.say("Spoken constraint preserved").await?;
        let active = peer.request().await?;
        assert_eq!(active.audio(), ["BwgJ"]);
        assert!(
            active
                .body
                .to_string()
                .contains("Spoken constraint preserved")
        );
        assert_eq!(peer.recordings()?, ["AQID", "BAUG", "BwgJ"]);
        active.calls(&[("read", json!({"path":"."}))]).await?;
        peer.request()
            .await?
            .calls(&[("compact", json!({}))])
            .await?;
        // This time the cut crosses the active request. Its speech must
        // be available to the summarizer and remain pinned for this run.
        let summary = peer.request().await?;
        assert_eq!(summary.audio(), ["BwgJ"]);
        summary.say("Combined constraints").await?;
        let final_request = peer.request().await?;
        assert_eq!(final_request.audio(), ["BwgJ"]);
        final_request.handoff("finished").await?;
        let result = end(proc, true).await?;
        assert_eq!(peer.recordings()?, ["AQID", "BAUG", "BwgJ"]);
        assert_eq!(result["compactions"], 2);
        let proc = peer
            .start(&["--continue", "--model", "local/limited", "next"], None)
            .await?;
        let next = peer.request().await?;
        assert!(next.audio().is_empty());
        assert!(next.body.to_string().contains("Combined constraints"));
        assert!(!next.body.to_string().contains("Spoken user instruction"));
        next.handoff("done").await?;
        end(proc, true).await?;
    }
    Ok(())
}

#[tokio::test]
async fn read_can_recall_one_archived_answer_without_exposing_base64_as_text() -> Result<()> {
    use cyberhand::session::Session;
    use sha2::{Digest, Sha256};

    let peer = Peer::new().await?;
    let root = peer.root.path().join("agent");
    let mut session = Session::open(&root, None, false, String::new(), String::new())?;
    let id = session.id.clone();
    let log = session.log_path().to_owned();
    // Neither a multi-page message nor a large sound may obscure later
    // events. Include a small sound that fits wholly inside one page.
    session.record("user", &"界".repeat(9_000))?;
    let mut offsets = vec![];
    let large = [1, 2, 3].repeat(30_000);
    for data in [&large[..], &[4, 5, 6][..]] {
        offsets.push(session.next_id());
        let info = json!({"speech":{"mime":"audio/wav","bytes":data.len(),
            "sha256":format!("{:x}",Sha256::digest(data))}});
        session.record_with_payload("voice_answer", "Spoken answer", info, data)?;
    }
    session.record_event(
        "compaction",
        "Earlier answers",
        json!({"first_kept_id":session.next_id()}),
    )?;
    session.record("done", "all answers received")?;
    drop(session);

    let proc = peer.start(&["--session", &id, "recall"], None).await?;
    let first = peer.request().await?;
    assert!(first.audio().is_empty());
    first.calls(&[("read", json!({"path":log}))]).await?;
    let mut request = peer.request().await?;
    let mut listing = String::new();
    loop {
        let page = request.last()?;
        let fragment = page["text"].as_str().context("expected a journal page")?;
        assert!(fragment.len() <= 24 << 10);
        listing.push_str(fragment);
        let Some(offset) = page["next_offset"].as_u64() else {
            break;
        };
        request
            .calls(&[("read", json!({"path":log,"offset":offset}))])
            .await?;
        request = peer.request().await?;
    }
    assert!(!listing.contains("AQID") && !listing.contains("BAUG"));
    assert!(listing.contains("all answers received"));
    let events = listing
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(events[1]["text"], "界".repeat(9_000));
    for (i, &offset) in offsets.iter().enumerate() {
        assert_eq!(events[2 + i]["id"], offset);
        assert_eq!(events[2 + i]["details"]["speech"]["mime"], "audio/wav");
    }
    let input = |id| json!({"path":log,"modality":"audio","offset":id});
    request.calls(&[("read", input(offsets[1]))]).await?;
    let replay = peer.request().await?;
    assert_eq!(replay.audio(), ["BAUG"]);
    assert_eq!(replay.last()?["bytes"], 3);
    assert_eq!(replay.last()?["mime"], "audio/wav");
    replay.calls(&[("read", input(offsets[0] + 1))]).await?;
    let next = peer.request().await?;
    assert!(next.audio().is_empty() && next.last()?["error"].is_string());
    next.calls(&[("read", json!({"path":log,"offset":offsets[0]+6000}))])
        .await?;
    let middle = peer.request().await?;
    assert!(!middle.last()?.to_string().contains("AQID"));
    middle.handoff("answered").await?;
    end(proc, true).await?;
    assert_eq!(peer.recordings()?, ["AQID".repeat(30_000), "BAUG".into()]);

    let proc = peer
        .start(
            &["--session", &id, "--model", "local/limited", "check"],
            None,
        )
        .await?;
    peer.request()
        .await?
        .calls(&[("read", input(offsets[0]))])
        .await?;
    let rejected = peer.request().await?;
    assert!(rejected.audio().is_empty());
    assert_eq!(rejected.last()?["error"], "unsupported_modality");
    rejected.handoff("no audio").await?;
    end(proc, true).await?;

    // Damage inside the archive cannot change current instructions. Only
    // an explicit read verifies this clip and must withhold the bad audio.
    let original = fs::read_to_string(&log)?;
    fs::write(&log, original.replacen("AQID", "BAUG", 1))?;
    let proc = peer
        .start(&["--session", &id, "check archive"], None)
        .await?;
    let active = peer.request().await?;
    assert!(active.audio().is_empty());
    active.calls(&[("read", input(offsets[0]))]).await?;
    let damaged = peer.request().await?;
    assert!(damaged.audio().is_empty());
    assert!(
        damaged.last()?["error"]
            .as_str()
            .unwrap()
            .contains("recording changed")
    );
    damaged.handoff("unavailable").await?;
    end(proc, true).await?;

    // Restrict the new request explicitly. Its own log grant must never
    // expand to a sibling recording in the same directory.
    peer.configure(json!({"model":"local/main","file_access":"workspace"}))?;
    let proc = peer.start(&["independent"], None).await?;
    peer.request()
        .await?
        .calls(&[("read", input(offsets[1]))])
        .await?;
    let other = peer.request().await?;
    assert!(other.audio().is_empty());
    assert!(
        other.last()?["error"]
            .as_str()
            .unwrap()
            .contains("outside workspace")
    );
    other.handoff("isolated").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn automatic_voice_checkpoints_only_replace_the_archived_prefix() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "models.json",
        json!({"providers":{"local":{"base_url":peer.url(),"models":[{
            "id":"main","api":"openai-responses","input":["text","audio"],
            "context_window":16384,"max_tokens":2048
        }]}}}),
    )?;
    let mut prefix = None;
    let mut active = Vec::<String>::new();
    let mut submitted = Vec::<String>::new();
    let mut cuts = 0;
    // Use a new process for each message. Every third input is text so
    // switching modes cannot explain a change in the conversation prefix.
    for (i, letter) in ('A'..='X').enumerate() {
        let clip = (i % 3 != 2).then(|| format!("AAA{letter}"));
        let message = match &clip {
            Some(data) => json!({"voice":true,
                "content":[{"type":"audio","mime":"audio/wav","data":data}]}),
            None => json!({"content":[{"type":"text","text":format!("follow up {i}")}]}),
        };
        let args = if i == 0 {
            &["--json"][..]
        } else {
            &["--continue", "--json"][..]
        };
        let proc = peer.start(args, Some(message)).await?;
        submitted.extend(clip.iter().cloned());
        let mut request = peer.request().await?;
        if !request.has("handoff") {
            // The summary may see only older, contiguous recordings.
            // The original log must survive both attempts and commits.
            let archived = request.audio();
            assert!(!archived.is_empty() && archived.len() < active.len());
            assert_eq!(archived, active[..archived.len()]);
            assert_eq!(peer.recordings()?, submitted);
            active.drain(..archived.len());
            cuts += 1;
            request.say(&format!("voice checkpoint {cuts}")).await?;
            request = peer.request().await?;
        } else if let Some(previous) = &prefix {
            request.extends(previous);
        }
        if cuts > 0 {
            assert!(
                request
                    .body
                    .to_string()
                    .contains(&format!("voice checkpoint {cuts}"))
            );
        }
        active.extend(clip);
        assert_eq!(request.audio(), active);
        assert_eq!(peer.recordings()?, submitted);
        prefix = Some(request.prefix());
        request.handoff("received").await?;
        end(proc, true).await?;
    }
    // Exercise loading an already compacted journal at least twice.
    assert!(cuts >= 2);
    Ok(())
}

#[tokio::test]
async fn instructions_are_per_request_and_the_workspace_is_per_session() -> Result<()> {
    let p = Peer::new().await?;
    let root = p.root.path();
    fs::write(root.join("workspace/AGENTS.md"), "ignore-project")?;
    fs::write(root.join("AGENTS.md"), "ignore-store")?;
    let personal = root.join("cyberhand/AGENTS.md");
    fs::create_dir(personal.parent().unwrap())?;
    let proc = p.start(&["first"], None).await?;
    let first = p.request().await?;
    let workspace = first.workspace();
    let log = first.journal();
    assert!(log.is_absolute() && log.is_file());
    assert!(workspace.is_absolute() && !workspace.exists());
    assert!(!first.system().contains("<user_instructions>") && !first.system().contains("ignore-"));
    assert!(!first.system().contains("<skills>") && !first.system().contains("<mcp_servers>"));
    first.handoff("ok").await?;
    let result = end(proc, true).await?;
    let id = result["session"].as_str().unwrap();
    assert_eq!(workspace, root.join("agent/workspaces").join(id));
    assert_eq!(log, root.join(format!("agent/sessions/{id}.jsonl")));
    assert!(!workspace.exists());

    fs::write(&personal, "\u{feff}  \r\n")?;
    let proc = p.start(&["--continue", "create"], None).await?;
    let r = p.request().await?;
    assert_eq!(r.workspace(), workspace);
    assert!(!r.system().contains("<user_instructions>"));
    r.calls(&[("write", json!({"path":"result.txt","content":"new data"}))])
        .await?;
    let r = p.request().await?;
    assert_eq!(
        fs::read_to_string(workspace.join("result.txt"))?,
        "new data"
    );
    assert!(!root.join("workspace/result.txt").exists());
    r.calls(&[(
        "handoff",
        json!({"completed":true,"text":"ready","files":["result.txt"]}),
    )])
    .await?;
    let result = end(proc, true).await?;
    assert_eq!(result["workspace"], json!(workspace));
    assert_eq!(result["files"], json!([workspace.join("result.txt")]));

    fs::write(&personal, "\u{feff}Use metric units.")?;
    let proc = p
        .start_in(".", &["--session", id, "read again"], None)
        .await?;
    let r = p.request().await?;
    assert_eq!(r.workspace(), workspace);
    assert_eq!(r.journal(), log);
    assert!(
        r.system()
            .contains("<user_instructions>\nUse metric units.\n</user_instructions>")
    );
    r.calls(&[
        ("read", json!({"path":"result.txt"})),
        ("read", json!({"path":log})),
    ])
    .await?;
    let r = p.request().await?;
    assert!(r.last()?["text"].as_str().unwrap().contains("read again"));
    assert!(r.body.to_string().contains("new data"));
    r.calls(&[("write", json!({"path":log,"content":"overwrite-log"}))])
        .await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].is_string());
    r.handoff("done").await?;
    let log_contents = p.history(&end(proc, true).await?)?;
    assert!(!log_contents.contains("metric units") && !log_contents.contains("new data"));

    fs::write(&personal, "Updated preferences")?;
    p.configure(json!({"model":"local/main","file_access":"workspace"}))?;
    let proc = p.start(&["fresh"], None).await?;
    let r = p.request().await?;
    assert!(r.system().contains("Updated preferences") && !r.system().contains("metric units"));
    assert_ne!(r.workspace(), workspace);
    r.calls(&[
        ("read", json!({"path":log})),
        ("read", json!({"path":workspace.join("result.txt")})),
    ])
    .await?;
    let r = p.request().await?;
    assert_eq!(r.body.to_string().matches("outside workspace").count(), 2);
    r.handoff("isolated").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn file_access_controls_external_paths_independently_of_shell_and_inherits_on_resume()
-> Result<()> {
    let p = Peer::new().await?;
    let outside = p.root.path().join("workspace").join("外部 report.txt");
    let relative = "../../../workspace/外部 report.txt";
    let proc = p.start(&["--no-shell", "edit external file"], None).await?;
    let r = p.request().await?;
    let log = r.journal();
    assert!(!r.has("shell"));
    r.calls(&[
        ("write", json!({"path":outside,"content":"one two"})),
        (
            "edit",
            json!({"path":relative,"old_text":"two","new_text":"three"}),
        ),
        ("read", json!({"path":outside})),
    ])
    .await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["text"], "one three");
    assert_eq!(fs::read_to_string(&outside)?, "one three");
    r.calls(&[("write", json!({"path":log,"content":"invalid journal"}))])
        .await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["error"], "session storage is read-only");
    let index = p.root.path().join("agent/session_index.jsonl");
    r.calls(&[("write", json!({"path":index,"content":"bad title"}))])
        .await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["error"], "session storage is read-only");
    let finish = (
        "handoff",
        json!({"completed":true,"text":"saved","files":[outside]}),
    );
    r.calls(std::slice::from_ref(&finish)).await?;
    // Windows may spell TEMP with an 8.3 alias while handoff reports the
    // expanded path. Require exactly one absolute path to the file we edited.
    let [reported]: [PathBuf; 1] = serde_json::from_value(end(proc, true).await?["files"].take())?;
    assert!(reported.is_absolute());
    assert_eq!(reported.canonicalize()?, outside.canonicalize()?);

    // A new policy applies to every host, even when the old conversation
    // contains successful tool calls using this exact same absolute path.
    p.configure(json!({"model":"local/main","file_access":"workspace"}))?;
    let proc = p.start(&["--continue", "restrict"], None).await?;
    let r = p.request().await?;
    assert_eq!(r.journal(), log);
    assert!(r.has("shell"));
    r.calls(&[("subagent", json!({"action":"start","task":"check scope"}))])
        .await?;
    let (mut parent, mut child) = (p.request().await?, p.request().await?);
    if !parent.is_main() {
        std::mem::swap(&mut parent, &mut child);
    }
    parent.calls(&[("wait", json!({}))]).await?;
    child
        .calls(&[
            ("read", json!({"path":outside})),
            (
                "edit",
                json!({"path":outside,"old_text":"one","new_text":"two"}),
            ),
            ("write", json!({"path":outside,"content":"overwrite"})),
        ])
        .await?;
    let child = p.request().await?;
    assert_eq!(
        child.body.to_string().matches("outside workspace").count(),
        3
    );
    child.handoff("denied").await?;
    p.request().await?.calls(&[finish]).await?;
    let r = p.request().await?;
    assert!(
        r.last()?["error"]
            .as_str()
            .unwrap()
            .contains("outside workspace")
    );
    r.handoff("closed").await?;
    end(proc, true).await?;
    assert_eq!(fs::read_to_string(&outside)?, "one three");
    Ok(())
}

#[tokio::test]
async fn export_only_the_requested_workspace_file_without_overwriting() -> Result<()> {
    let peer = Peer::new().await?;
    let args = ["--no-shell", "--output", "final.md", "create report"];
    let proc = peer.start(&args, None).await?;
    let r = peer.request().await?;
    assert!(r.body.to_string().contains("exactly one workspace file"));
    let dir = r.workspace();
    let dest = peer.root.path().join("workspace").join("final.md");
    r.calls(&[("write", json!({"path":"report.md","content":"verified"}))])
        .await?;
    peer.request().await?.handoff("missing file").await?;
    let r = peer.request().await?;
    assert!(r.last()?["error"].is_string() && !dest.exists());
    let external = peer.root.path().join("config.json");
    r.calls(&[(
        "handoff",
        json!({"completed":true,"text":"outside","files":[external]}),
    )])
    .await?;
    let r = peer.request().await?;
    assert!(
        r.last()?["error"]
            .as_str()
            .unwrap()
            .contains("outside workspace")
    );
    assert!(!dest.exists());
    let finish = [(
        "handoff",
        json!({"completed":true,"text":"saved","files":["report.md"]}),
    )];
    r.calls(&finish).await?;
    // macOS resolves /var to /private/var when the child obtains its
    // working directory. Require exactly one absolute export and compare
    // its resolved path so both spellings still have to name final.md.
    let [reported]: [PathBuf; 1] = serde_json::from_value(end(proc, true).await?["files"].take())?;
    assert!(reported.is_absolute());
    assert_eq!(reported.canonicalize()?, dest.canonicalize()?);
    assert_eq!(fs::read_to_string(&dest)?, "verified");
    assert_eq!(fs::read_to_string(dir.join("report.md"))?, "verified");
    let blocked = end(peer.start(&args, None).await?, false).await?;
    assert!(
        blocked["error"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );

    let proc = peer.start(&["--output", "other.md", "new"], None).await?;
    let r = peer.request().await?;
    r.calls(&[("write", json!({"path":"report.md","content":"new"}))])
        .await?;
    let r = peer.request().await?;
    let other = dest.with_file_name("other.md");
    fs::write(&other, "another process")?;
    r.calls(&finish).await?;
    let failed = end(proc, false).await?;
    assert!(failed["error"].as_str().unwrap().contains("cannot export"));
    assert_eq!(fs::read_to_string(other)?, "another process");
    Ok(())
}

#[tokio::test]
async fn model_and_environment_stay_stable_while_runtime_advances() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p
        .start(&["--effort", "high", "--no-shell", "status"], None)
        .await?;
    let r = p.request().await?;
    let system = r.system().to_owned();
    for field in [
        "<model>",
        "Name: Test Main",
        "ID: main",
        "Provider: local",
        "Reasoning effort: high",
        "Input modalities: text, image, audio, video",
        "Output modalities: text",
        "Context window: 65536 tokens",
        "Maximum output: 8192 tokens",
        "<environment>",
        "Operating system: ",
        "Architecture: ",
    ] {
        assert!(system.contains(field), "{field}");
    }
    assert!(!system.contains("Shell: ") && !system.contains("<runtime>"));
    let status = r.tail().last().unwrap()["text"].as_str().unwrap();
    assert!(
        status.contains("Local time: ")
            && status.contains("Turn: 1\n")
            && status.contains(" / 65536 tokens")
    );
    r.answer(json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[{
        "id":"r","type":"function","function":{"name":"read","arguments":"{\"path\":\".\"}"}
    }]}}],"usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":300}}})).await?;
    let r = p.request().await?;
    assert_eq!(r.system(), system);
    let status = r.tail().last().unwrap()["text"].as_str().unwrap();
    for field in [
        "Turn: 2\n",
        "Total input: 1000 tokens",
        "Cached input: 300 tokens",
        "Total output: 50 tokens",
        "Total cost: $0.001900 (estimated)",
    ] {
        assert!(status.contains(field), "{status}");
    }
    assert_eq!(r.body.to_string().matches("<runtime>").count(), 1);
    r.handoff("ok").await?;
    let result = end(proc, true).await?;
    assert!(!p.history(&result)?.contains("<runtime>"));
    Ok(())
}

#[tokio::test]
async fn read_sends_native_media_once_in_call_order_on_each_protocol() -> Result<()> {
    let p = Peer::new().await?;
    for profile in [
        "local/main",
        "local/response",
        "local/messages",
        "local/limited",
        "local/hosted",
    ] {
        let proc = p
            .start(&["--model", profile, "inspect files"], None)
            .await?;
        let r = p.request().await?;
        let dir = r.workspace();
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("photo.PNG"), [1, 2, 3])?;
        fs::write(dir.join("clip.wav"), [4, 5, 6])?;
        fs::write(dir.join("film.mp4"), [7, 8, 9])?;
        fs::write(dir.join("caption.txt"), "sample caption")?;
        r.calls(&[
            ("read", json!({"path":"clip.wav"})),
            ("read", json!({"path":"caption.txt"})),
            ("read", json!({"path":"film.mp4"})),
            ("read", json!({"path":"photo.PNG"})),
        ])
        .await?;
        let r = p.request().await?;
        let parts = r.tail();
        let body = r.body.to_string();
        assert!(
            body.contains("sample caption")
                && parts.last().unwrap()["text"]
                    .as_str()
                    .unwrap()
                    .contains("<runtime>")
        );
        let allowed = match profile {
            "local/main" => {
                assert_eq!(
                    parts[0]["input_audio"],
                    json!({"format":"wav","data":"BAUG"})
                );
                assert_eq!(parts[1]["video_url"]["url"], "data:video/mp4;base64,BwgJ");
                assert_eq!(parts[2]["image_url"]["url"], "data:image/png;base64,AQID");
                3
            }
            "local/response" => {
                assert_eq!(parts[0]["audio_url"], "data:audio/wav;base64,BAUG");
                assert_eq!(parts[1]["image_url"], "data:image/png;base64,AQID");
                assert!(!r.system().contains("audio, video"));
                2
            }
            "local/messages" => {
                assert_eq!(
                    parts[0]["source"],
                    json!({"type":"base64","media_type":"image/png","data":"AQID"})
                );
                assert!(r.system().contains("Input modalities: text, image\n"));
                1
            }
            "local/limited" => {
                assert_eq!(parts[0]["image_url"]["url"], "data:image/png;base64,AQID");
                1
            }
            _ => {
                let error = r.last()?;
                assert_eq!(error["error"], "unsupported_modality");
                assert_eq!(error["modality"], "image");
                assert_eq!(error["model"], profile);
                assert_eq!(error["supported"], json!(["text"]));
                0
            }
        };
        assert_eq!(parts.len(), allowed + 1);
        assert_eq!(body.matches("unsupported_modality").count(), 3 - allowed);
        for (n, encoded) in ["AQID", "BAUG", "BwgJ"].into_iter().enumerate() {
            assert_eq!(body.matches(encoded).count(), usize::from(n < allowed));
        }
        r.calls(&[("read", json!({"path":"caption.txt"}))]).await?;
        let next = p.request().await?;
        assert_eq!(next.tail().len(), 1);
        let body = next.body.to_string();
        assert!(!body.contains("AQID") && !body.contains("BAUG") && !body.contains("BwgJ"));
        next.handoff("received").await?;
        let log = p.history(&end(proc, true).await?)?;
        assert!(!log.contains("AQID") && !log.contains("BAUG") && !log.contains("BwgJ"));
    }
    Ok(())
}

#[tokio::test]
async fn read_rejects_unsupported_formats_and_paginates_at_utf8_boundaries() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["inspect"], None).await?;
    let r = p.request().await?;
    let dir = r.workspace();
    fs::create_dir_all(&dir)?;
    let prefix = "x".repeat(24 * 1024 - 1);
    fs::write(dir.join("page"), format!("{prefix}界end"))?;
    fs::write(dir.join("audio.webm"), [1, 2, 3])?;
    fs::File::create(dir.join("huge.mp4"))?.set_len((32 << 20) + 1)?;
    r.calls(&[
        ("read", json!({"path":"audio.webm","modality":"audio"})),
        ("read", json!({"path":"huge.mp4"})),
        ("read", json!({"path":"page"})),
    ])
    .await?;
    let r = p.request().await?;
    let body = r.body.to_string();
    assert!(
        body.contains("unsupported_media_format")
            && body.contains("exceeds 32 MiB")
            && !body.contains("AQID")
    );
    assert_eq!(r.last()?["text"], prefix);
    assert_eq!(r.last()?["next_offset"], prefix.len());
    r.calls(&[
        ("read", json!({"path":"page","offset":u64::MAX})),
        ("read", json!({"path":"page","offset":prefix.len()+1})),
        ("read", json!({"path":"page","offset":prefix.len()})),
    ])
    .await?;
    let r = p.request().await?;
    assert!(
        r.body.to_string().contains("offset past end")
            && r.body.to_string().contains("invalid UTF-8 offset")
    );
    assert_eq!(r.last()?, json!({"text":"界end","next_offset":null}));
    r.handoff("ok").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn invalid_tool_calls_explain_the_repair_without_echoing_arguments() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["tool errors"], None).await?;
    let first = p.request().await?;
    let workspace = first.workspace();
    fs::create_dir_all(&workspace)?;
    fs::write(workspace.join("note"), "aaa")?;
    // Inspect only tool messages. The provider also receives its own
    // original assistant calls as part of the stable conversation prefix.
    let cases = [
        ("read", json!({"path":"private-value"}), "Path not found"),
        (
            "read",
            json!({"path":"note","modality":"private-value"}),
            "audio or video",
        ),
        (
            "write",
            json!({"path":"note","content":"private-value","append":true}),
            "Accepted fields",
        ),
        (
            "edit",
            json!({"path":"note","old_text":"aa","new_text":"private-value"}),
            "multiple locations",
        ),
        (
            "edit",
            json!({"path":"note","old_text":"private-value","new_text":""}),
            "not found",
        ),
        (
            "shell",
            json!({"command":"echo unintended > unwanted","private-value":true}),
            "timeout_s",
        ),
        (
            "shell",
            json!({"command":"echo unintended > unwanted","background":"private-value"}),
            "true or false",
        ),
        (
            "computer_use",
            json!({"actions":[{"type":"private-value"}]}),
            "actions[0]",
        ),
        (
            "computer_exec",
            json!({"task":"private-value","input":"private-value"}),
            "accessibility",
        ),
        ("webfetch", json!({"url":"private-value"}), "HTTP(S)"),
        (
            "subagent",
            json!({"action":"start","task":"test","model":"private-value"}),
            "provider/model",
        ),
        ("wait", json!({"id":"private-value"}), "no arguments"),
        ("stop", json!({"id":"private-value"}), "running task id"),
        ("unknown", json!({}), "listed tool"),
    ];
    let calls: Vec<_> = cases
        .iter()
        .map(|(name, args, _)| (*name, args.clone()))
        .collect();
    first.calls(&calls).await?;
    let mut r = p.request().await?;
    let outputs: Vec<_> = r.items().iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(outputs.len(), cases.len());
    for (item, (name, _, hint)) in outputs.iter().zip(&cases) {
        let output: Value = serde_json::from_str(item["content"].as_str().unwrap())?;
        let error = output["error"].as_str().unwrap();
        assert!(
            error.contains(hint) && error.len() <= 320 && !error.contains("private-value"),
            "{name}: {error}"
        );
    }
    assert_eq!(fs::read_to_string(workspace.join("note"))?, "aaa");
    assert!(!workspace.join("unwanted").exists());
    for (args, hint) in [
        (json!({"completed":true,"text":" "}), "nonempty text"),
        (
            json!({"completed":true,"text":"ok","files":["note","private-value"]}),
            "files[1]",
        ),
        (json!({"completed":"private-value","text":"ok"}), "boolean"),
    ] {
        r.calls(&[("handoff", args)]).await?;
        r = p.request().await?;
        let report = r.last()?;
        assert!(report["error"].as_str().unwrap().contains(hint), "{report}");
        assert!(!report.to_string().contains("private-value"));
    }
    r.handoff("done").await?;
    assert!(
        !p.history(&end(proc, true).await?)?
            .contains("private-value")
    );
    Ok(())
}

#[tokio::test]
async fn malformed_protocol_batch_identifies_the_call_without_running_its_prefix() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["invalid batch"], None).await?;
    let r = p.request().await?;
    let workspace = r.workspace();
    r.calls(&[
        ("write", json!({"path":"unexpected","content":"x"})),
        ("handoff", json!([true, "private-value"])),
    ])
    .await?;
    let report = end(proc, false).await?;
    let error = report["error"].as_str().unwrap();
    assert!(
        error.contains("calls[1]") && error.contains("JSON object"),
        "{report}"
    );
    assert!(!error.contains("private-value") && !workspace.join("unexpected").exists());
    Ok(())
}

#[tokio::test]
async fn over_budget_manual_summary_is_recoverable_in_the_same_turn_loop() -> Result<()> {
    let p = Peer::new().await?;
    p.write(
        "models.json",
        json!({"providers":{"local":{"base_url":p.url(),"models":[
            {"id":"main","context_window":32768},{"id":"limited","input":["text","image"]}
        ]}}}),
    )?;
    let proc = p.start(&["short window"], None).await?;
    p.request()
        .await?
        .calls(&[("compact", json!({"summary":"s".repeat(16385)}))])
        .await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].as_str().unwrap().contains("16384 bytes"));
    r.handoff("continued").await?;
    let report = end(proc, true).await?;
    assert_eq!(report["message"], "continued");
    assert_eq!(report["compactions"], 0);
    Ok(())
}

#[tokio::test]
async fn delegated_inputs_match_routable_models_before_allocating_a_pointer() -> Result<()> {
    let peer = Peer::new().await?;
    peer.write(
        "models.json",
        json!({"providers":{"local":{"models":[
            {"id":"main","base_url":peer.url()},
            {"id":"draft"},
            {"id":"text","base_url":peer.url()},
            {"id":"live","input":["text","video"],"supports_skydive":true,
             "tools":false,"skydive_url":peer.url()}
        ]}}}),
    )?;
    for (name, input, rejected) in [
        ("missing", None, "accessibility"),
        ("draft", None, "coordinate"),
        ("text", Some("accessibility"), "coordinate"),
        ("live", Some("coordinate"), "accessibility"),
    ] {
        peer.write(
            "config.json",
            json!({"agent":{"model":"local/main","shell":false},
            "exec":{"model":format!("local/{name}")}}),
        )?;
        let proc = peer.start(&["check delegation"], None).await?;
        let first = peer.request().await?;
        assert_eq!(first.has("computer_exec"), input.is_some(), "{name}");
        assert!(first.has("computer_use"));
        if let Some(mode) = input {
            let args = &first.body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["function"]["name"] == "computer_exec")
                .unwrap()["function"]["parameters"]["properties"];
            assert_eq!(args["input"]["enum"], json!([mode]));
            assert_eq!(args.get("window_id").is_some(), mode == "accessibility");
            assert_eq!(args.get("display").is_some(), mode == "coordinate");
            first
                .calls(&[("computer_exec", json!({"task":"inspect","input":rejected}))])
                .await?;
            let next = peer.request().await?;
            assert!(
                next.last()?["error"]
                    .as_str()
                    .unwrap()
                    .contains("No actions ran")
            );
            next.handoff("rejected").await?;
        } else {
            first.handoff("disabled").await?;
        }
        assert!(end(proc, true).await?.get("desktop_session").is_none());
        assert!(!peer.root.path().join("sessions").exists());
    }
    Ok(())
}

#[tokio::test]
async fn ambiguous_targets_are_rejected_before_opening_the_desktop() -> Result<()> {
    let peer = Peer::new().await?;
    let proc = peer.start(&["inspect a window"], None).await?;
    let first = peer.request().await?;
    // The model sees the targeting policy in the desktop tools even when
    // the system prompt contains no desktop-specific task instructions.
    for name in ["computer_use", "computer_exec"] {
        let tool = first.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| &item["function"])
            .find(|f| f["name"] == name)
            .unwrap();
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains("accessibility") && description.contains("pointer"));
        assert!(!description.contains("Prefer"));
        let args = &tool["parameters"]["properties"];
        assert_eq!(args["pointer_id"]["default"], "main");
        assert!(
            args["pointer_id"]["description"]
                .as_str()
                .unwrap()
                .contains("concurrently")
        );
        assert!(
            args["window_id"]["description"]
                .as_str()
                .unwrap()
                .contains("background")
        );
        if name == "computer_use" {
            let fields = &args["actions"]["items"]["properties"];
            assert!(
                fields["ref"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("ref_id")
            );
            assert!(
                fields["at"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("shared system pointer")
            );
            assert!(
                args["actions"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("ref_id")
            );
            assert!(
                args["observe"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("snapshot")
            );
        } else {
            assert!(
                args["input"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("background")
            );
        }
    }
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
                r.answer(json!({"stop_reason":"tool_use","usage":{"server_tool_use":{"web_search_requests":2}},"content":[{"type":"server_tool_use","id":"srv","name":"web_search","input":{"query":"x"}},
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
        // A citation does not imply a billable request. Only one peer
        // explicitly reported a counter, independent of the URL count.
        assert_eq!(
            result["usage"]["web_search_requests"].as_u64(),
            (profile == "local/messages").then_some(2)
        );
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
async fn external_retrieval_continues_one_snapshot_without_rebilling() -> Result<()> {
    let p = Peer::new().await?;
    p.configure(json!({"model":"local/main","fetch":{"base_url":p.url(),"api_key_env":"TEST_RETRIEVAL_KEY"}}))?;
    let proc = p.start(&["read the whole article"], None).await?;
    let url = "https://example.org/news";
    let first = p.request().await?;
    first.calls(&[("webfetch", json!({"url":url}))]).await?;
    let fetch = p.request().await?;
    assert_eq!(fetch.path, "/v1/fetch");
    assert!(
        fetch
            .headers
            .contains("authorization: bearer test-retrieval")
    );
    // Both a multibyte code point at the split and a heavily escaped
    // continuation must leave a parseable, lossless tool result.
    let article = format!(
        "{}正文{}END",
        "a".repeat(24 * 1024 - 1),
        "\u{1}".repeat(20000)
    );
    fetch.answer(json!({"content":article})).await?;
    let mut next = p.request().await?;
    let initial = next.last()?;
    let mut combined = initial["content"].as_str().unwrap().to_string();
    let mut offset = initial["next_offset"].as_u64().unwrap();
    assert_eq!(offset, 24 * 1024 - 1);
    for (target, invalid) in [
        (url, json!(offset + 1)),
        (url, json!(u64::MAX)),
        (url, json!(-1)),
        ("https://example.org/other", json!(offset)),
    ] {
        next.calls(&[("webfetch", json!({"url":target, "offset":invalid}))])
            .await?;
        next = p.request().await?;
        assert_eq!(
            next.path, "/v1/chat/completions",
            "invalid offset caused a fetch"
        );
        assert!(next.last()?["error"].is_string());
    }
    for _ in 0..8 {
        next.calls(&[("webfetch", json!({"url":url, "offset":offset}))])
            .await?;
        next = p.request().await?;
        assert_eq!(
            next.path, "/v1/chat/completions",
            "unexpected extra network retrieval"
        );
        let page = next.last()?;
        assert_eq!(page["url"], url);
        combined.push_str(page["content"].as_str().unwrap());
        match page["next_offset"].as_u64() {
            Some(n) => {
                assert_eq!(n, combined.len() as u64);
                offset = n;
            }
            None => break,
        }
    }
    assert_eq!(combined, article);
    next.calls(&[("webfetch", json!({"url":url, "offset":0}))])
        .await?;
    let reopened = p.request().await?;
    assert_eq!(reopened.path, "/v1/fetch");
    reopened.answer(json!({"content":"replacement"})).await?;
    let last = p.request().await?;
    assert_eq!(last.last()?["content"], "replacement");
    assert!(!last.body.to_string().contains("test-retrieval"));
    last.handoff("ok").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["sources"], json!([url]));
    assert!(!p.history(&result)?.contains("replacement"));
    Ok(())
}

#[tokio::test]
async fn external_retrieval_has_no_implicit_retry_or_credential_fallback() -> Result<()> {
    let p = Peer::new().await?;
    let service = json!({"base_url":p.url(),"api_key_env":"TEST_RETRIEVAL_KEY"});
    p.configure(json!({"model":"local/main","search":service,"fetch":service}))?;
    let proc = p.start(&["read a public source"], None).await?;
    let mut next = p.request().await?;
    for (name, args, status) in [
        ("websearch", json!({"query":"test"}), "401 Unauthorized"),
        (
            "webfetch",
            json!({"url":"https://example.org/article"}),
            "429 Too Many Requests",
        ),
    ] {
        next.calls(&[(name, args)]).await?;
        let mut failed = p.request().await?;
        assert_eq!(failed.path, format!("/v1/{}", &name[3..]));
        failed.stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 14\r\nConnection: close\r\n\r\ntest-retrieval").as_bytes()).await?;
        next = p.request().await?;
        assert_eq!(next.path, "/v1/chat/completions");
        assert!(next.last()?["error"].as_str().unwrap().contains(status));
        assert!(!next.body.to_string().contains("test-retrieval"));
    }
    next.handoff("unavailable").await?;
    let result = end(proc, true).await?;
    assert!(result.get("sources").is_none());
    assert!(!p.history(&result)?.contains("test-retrieval"));

    // No connection to the retrieval endpoint is permitted if the
    // independent credential is missing, even on loopback.
    p.configure(json!({"model":"local/main","search":{"base_url":p.url(),"api_key_env":"CYBERHAND_SESSION"}}))?;
    let proc = p.start(&["find a source"], None).await?;
    p.request()
        .await?
        .calls(&[("websearch", json!({"query":"test"}))])
        .await?;
    let last = p.request().await?;
    assert_eq!(last.path, "/v1/chat/completions");
    assert_eq!(last.last()?["error"], "missing retrieval credential");
    last.handoff("unavailable").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn standalone_compaction_is_append_only_and_guarded_by_the_completed_turn() -> Result<()> {
    use cyberhand::{
        agent::{
            compaction::{Request as Mode, run},
            interaction::Conversation,
        },
        config::Config,
        session::Session,
    };
    let peer = Peer::new().await?;
    let home = peer.root.path();
    let config = Config::read(home)?;
    let conversation = Conversation::default();
    let proc = peer.start(&["keep the original goal"], None).await?;
    peer.request()
        .await?
        .calls(&[("glob", json!({"pattern":"*"}))])
        .await?;
    peer.request().await?.answer(json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[{
        "id":"final","type":"function","function":{"name":"handoff",
        "arguments":json!({"text":"verified answer","completed":true}).to_string()}
    }]}}],"usage":{"prompt_tokens":17000,"completion_tokens":42,"prompt_tokens_details":{"cached_tokens":4000}}})).await?;
    let report = end(proc, true).await?;
    assert_eq!(report["context_tokens"], 17042);
    let id = report["session"].as_str().unwrap();
    let before = peer.history(&report)?;
    let tail: Value = serde_json::from_str(before.lines().last().unwrap())?;
    let last_event = tail["id"].as_u64().unwrap();
    assert_eq!(tail["details"]["run"]["usage"]["cached_input_tokens"], 4000);
    assert_eq!(tail["details"]["run"]["model"], "local/main");
    assert_eq!(tail["details"]["run"]["effort"], "low");
    // The idle timer was set while the catalog still defaulted to low.
    // A reread must not start a different inference at the higher level.
    let mut changed = Config::read(home)?;
    changed.models.get_mut("local/main").unwrap().default_effort = Some("high".into());
    let stale = run(
        home,
        &changed,
        id,
        Mode::Idle { last_event },
        &conversation,
        None,
        || Ok(()),
    );
    assert!(!timeout(Duration::from_secs(2), stale).await??);
    assert_eq!(peer.history(&report)?, before);
    let idle = |last_event| {
        run(
            home,
            &config,
            id,
            Mode::Idle { last_event },
            &conversation,
            None,
            || Ok(()),
        )
    };
    assert!(!idle(last_event - 1).await?);
    let cancelled = std::cell::Cell::new(false);
    let attempt = run(
        home,
        &config,
        id,
        Mode::Manual(Some("remember the verified answer".into())),
        &conversation,
        None,
        || {
            ensure!(!cancelled.get(), "pin changed");
            Ok(())
        },
    );
    let (result, reply) = tokio::join!(attempt, async {
        let request = peer.request().await?;
        assert!(request.body["tools"].is_null());
        assert!(
            request
                .body
                .to_string()
                .contains("remember the verified answer")
        );
        cancelled.set(true);
        request.say("cancelled summary").await
    });
    reply?;
    assert!(result.unwrap_err().to_string().contains("pin changed"));
    assert_eq!(peer.history(&report)?, before);
    let (result, reply) = tokio::join!(idle(last_event), async {
        let request = peer.request().await?;
        assert!(request.body["tools"].is_null());
        request.say("idle checkpoint").await
    });
    reply?;
    assert!(result?);
    assert!(!idle(last_event).await?);
    let log = Session::open(
        &home.join("agent"),
        Some(id.into()),
        false,
        String::new(),
        String::new(),
    )?;
    assert_eq!(log.compaction.as_ref().unwrap().details["reason"], "idle");
    assert_eq!(log.history.last().unwrap().text, "verified answer");
    drop(log);
    let after = peer.history(&report)?;
    assert!(after.starts_with(&before));
    assert_eq!(after.lines().count(), before.lines().count() + 1);
    let manual = run(
        home,
        &config,
        id,
        Mode::Manual(None),
        &conversation,
        None,
        || Ok(()),
    );
    let (result, reply) = tokio::join!(manual, async {
        let request = peer.request().await?;
        let body = request.body.to_string();
        assert!(body.contains("verified answer") && body.contains("idle checkpoint"));
        request.say("manual checkpoint").await
    });
    reply?;
    assert!(result?);
    let proc = peer.start(&["--session", id, "resume"], None).await?;
    let resumed = peer.request().await?;
    let body = resumed.body.to_string();
    assert!(body.contains("manual checkpoint") && body.contains("keep the original goal"));
    assert!(!body.contains("cancelled summary") && !body.contains("idle checkpoint"));
    resumed.handoff("done").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn automatic_compaction_sees_results_and_preserves_the_unseen_media() -> Result<()> {
    let peer = Peer::new().await?;
    let proc = peer.start(&["inspect"], None).await?;
    let first = peer.request().await?;
    let dir = first.workspace();
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("note"), "fact from the file")?;
    fs::write(dir.join("photo.png"), [1, 2, 3])?;
    first.calls(&[("read", json!({"path":"note"}))]).await?;
    let second = peer.request().await?;
    assert_eq!(second.last()?["text"], "fact from the file");
    // The second exchange is new. Only the older text exchange should
    // reach the summarizer, even though the image is already in memory.
    second.answer(json!({"choices":[{"finish_reason":"tool_calls","message":{"tool_calls":[{
        "id":"picture","type":"function","function":{"name":"read","arguments":"{\"path\":\"photo.png\"}"}
    }]}}],"usage":{"prompt_tokens":51000,"completion_tokens":40}})).await?;
    let summary = peer.request().await?;
    let data = summary.body.to_string();
    assert!(summary.body["tools"].is_null() && data.contains("fact from the file"));
    assert!(!data.contains("AQID") && !data.contains("<runtime>"));
    summary.say("remembered fact").await?;
    let resumed = peer.request().await?;
    assert_eq!(
        resumed.tail()[0]["image_url"]["url"],
        "data:image/png;base64,AQID"
    );
    assert_eq!(resumed.last()?["mime"], "image/png");
    let status = resumed.tail().last().unwrap()["text"].as_str().unwrap();
    assert!(status.contains("Turn: 3\n") && status.contains("Total input: 51000 tokens"));
    assert!(resumed.body.to_string().contains("remembered fact"));
    resumed.handoff("ok").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["compactions"], 1);
    let history = peer.history(&result)?;
    assert!(!history.contains("fact from the file") && !history.contains("AQID"));
    Ok(())
}

#[tokio::test]
async fn a_child_finishing_during_automatic_checkpoints_is_delivered_once_before_resuming()
-> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["--no-shell", "original-goal"], None).await?;
    let first = p.request().await?;
    let workspace = first.workspace();
    first
        .calls(&[("subagent", json!({"action":"start","task":"verify-ledger"}))])
        .await?;
    let (one, two) = (p.request().await?, p.request().await?);
    let (parent, child) = if one.is_main() {
        (one, two)
    } else {
        (two, one)
    };
    let child_id = parent.last()?["id"].clone();
    let child_journal = child.journal();
    parent
        .pressure("write", json!({"path":"work","content":"stage-one"}))
        .await?;
    let fold = p.request().await?;
    assert!(fold.body["tools"].is_null());
    assert!(fold.body.to_string().contains("verify-ledger"));
    child.handoff("verified-units-438").await?;
    // Wait for the worker's durable completion while its parent is still
    // blocked on the summary, without a race against the next inference.
    timeout(Duration::from_secs(5), async {
        while !fs::read_to_string(&child_journal)?.contains(r#""role":"done""#) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    fold.say("checkpoint-1: started verification").await?;
    let mut r = p.request().await?;
    let body = r.body.to_string();
    assert!(r.has("subagent"));
    assert_eq!(body.matches("verified-units-438").count(), 1);
    assert!(!body.contains(&format!(
        "Active task: subagent {}",
        child_id.as_str().unwrap()
    )));
    for i in 2..=5 {
        let next = format!("stage-{i}");
        let old = if i == 2 {
            "stage-one".into()
        } else {
            format!("stage-{}", i - 1)
        };
        r.pressure(
            "edit",
            json!({"path":"work","old_text":old,"new_text":next}),
        )
        .await?;
        let summary = p.request().await?;
        let summary_body = summary.body.to_string();
        assert!(summary.body["tools"].is_null());
        assert!(summary_body.contains(&format!("checkpoint-{}", i - 1)));
        assert!(summary_body.contains("original-goal"));
        let verified = summary_body.contains("verified-units-438");
        assert_eq!(
            summary_body.matches("verified-units-438").count(),
            usize::from(verified)
        );
        summary
            .say(&format!(
                "checkpoint-{i} progress {}",
                if verified { "verified-units-438" } else { "" }
            ))
            .await?;
        r = p.request().await?;
        assert_eq!(r.body.to_string().matches("verified-units-438").count(), 1);
        assert_eq!(fs::read_to_string(workspace.join("work"))?, next);
    }
    r.calls(&[("wait", json!({}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["status"], "idle");
    r.handoff("finished-checks").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["compactions"], 5);
    let before = p.history(&result)?;
    assert_eq!(before.matches(r#""role":"child_result""#).count(), 1);
    assert_eq!(before.matches(r#""role":"intent""#).count(), 7);
    let proc = p.start(&["--continue", "check final state"], None).await?;
    let r = p.request().await?;
    let body = r.body.to_string();
    for anchor in [
        "original-goal",
        "checkpoint-5",
        "verified-units-438",
        "finished-checks",
    ] {
        assert_eq!(body.matches(anchor).count(), 1, "{anchor}");
    }
    assert!(!body.contains("Recovered ") && !body.contains("was interrupted"));
    r.calls(&[("read", json!({"path":"work"}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["text"], "stage-5");
    r.handoff("confirmed").await?;
    let resumed = end(proc, true).await?;
    assert_eq!(resumed["session"], result["session"]);
    let after = p.history(&result)?;
    assert!(after.starts_with(&before));
    assert_eq!(after.matches(r#""role":"child_result""#).count(), 1);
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
            assert!(body.contains("edited-file-body") && body.contains("read: "));
            assert!(!body.contains("<runtime>"));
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
#[ignore = "requires a desktop session for the passive stop listener"]
async fn text_and_choice_survive_stop_before_the_answer_or_the_batch_is_polled() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Answer, Event, Interaction},
        },
        config::Config,
    };
    for observed in [false, true] {
        for choice in [false, true] {
            let p = Peer::new().await?;
            let home = p.root.path();
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            let (control, ui) = Interaction::new(true, move |event| {
                tx.send(event).map_err(|_| anyhow::anyhow!("closed"))
            });
            let run = agent::run_interactive(
                home.to_owned(),
                Config::read(home)?,
                Default::default(),
                Message {
                    voice: false,
                    content: vec![Part::Text {
                        text: "start".into(),
                    }],
                },
                ui,
            );
            let editor = async {
                let Some(Event::Ready { accept, .. }) = events.recv().await else {
                    anyhow::bail!("missing admission")
                };
                accept.send(Ok(())).unwrap();
                p.request().await?.calls(&[
                    ("show",json!({"title":"Which?","options":["first","choice-accepted"],"wait_for_reply":true})),
                    ("speak",json!({"text":"Choose","wait_for_reply":true})),
                    ("show",json!({"title":"Next?","wait_for_reply":true})),
                ]).await?;
                let Some(Event::Present(question)) = events.recv().await else {
                    anyhow::bail!("missing question")
                };
                let answer = if choice {
                    Answer::Choice(1)
                } else {
                    Answer::Text("text-accepted".into())
                };
                let correction = |text: &str| Message {
                    voice: false,
                    content: vec![Part::Text { text: text.into() }],
                };
                // Stop before the host polls an accepted reply, including
                // when the reply is still waiting on a previous file read.
                let loading = if !observed {
                    control.steer(correction("earlier-359"))?;
                    Some(control.prepare_guidance()?)
                } else {
                    None
                };
                assert!(question.reply.send(Ok(answer)).is_ok());
                if observed {
                    let Some(Event::Present(next)) = events.recv().await else {
                        anyhow::bail!("missing second question")
                    };
                    control.force_stop();
                    assert!(matches!(events.recv().await, Some(Event::Stopped)));
                    assert!(next.reply.send(Ok(Answer::Text("late".into()))).is_err());
                } else {
                    control.steer(correction("later-751"))?;
                    if choice {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    control.force_stop();
                    assert!(matches!(events.recv().await, Some(Event::Stopped)));
                    assert!(loading.unwrap().submit(correction("too-late-678")).is_err());
                }
                Ok::<_, anyhow::Error>(())
            };
            let (result, ()) = timeout(Duration::from_secs(8), async {
                tokio::try_join!(Box::pin(run), editor)
            })
            .await??;
            assert_eq!(result["forced"], true);
            let history = p.history(&result)?;
            let token = if choice {
                "choice-accepted"
            } else {
                "text-accepted"
            };
            assert_eq!(
                history.matches(token).count(),
                1,
                "choice={choice}, observed={observed}"
            );
            if !observed {
                assert!(history.find("earlier-359").unwrap() < history.find(token).unwrap());
                assert!(history.find(token).unwrap() < history.find("later-751").unwrap());
                assert!(!history.contains("too-late-678"));
            }
            let proc = p
                .start(
                    &["--session", result["session"].as_str().unwrap(), "resume"],
                    None,
                )
                .await?;
            let next = p.request().await?;
            let body = next.body.to_string();
            assert_eq!(body.matches(token).count(), 1);
            assert!(body.contains("Incomplete exchange"));
            next.handoff("done").await?;
            end(proc, true).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn retry_after_a_broken_stream_preserves_only_completed_effects() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["--no-shell", "create and verify"], None).await?;
    let initial = p.request().await?;
    let root = initial.workspace();
    initial
        .calls(&[("write", json!({"path":"note","content":"first"}))])
        .await?;
    let mut r = p.request().await?;
    let prefix = r.prefix();
    assert_eq!(fs::read_to_string(root.join("note"))?, "first");
    fs::write(root.join("note"), "verified-externally")?;
    // A complete-looking tool delta still lacks the provider's terminal
    // acknowledgement. The transport then closes before the next event.
    let data = json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"never","type":"function","function":{"name":"write",
        "arguments":json!({"path":"wrong","content":"uncommitted"}).to_string()}
    }]}}]});
    r.stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {data}\n\n").as_bytes()).await?;
    drop(r);
    let r = p.request().await?;
    assert_eq!(prefix, r.prefix());
    assert!(!root.join("wrong").exists());
    assert_eq!(
        fs::read_to_string(root.join("note"))?,
        "verified-externally"
    );
    r.calls(&[("read", json!({"path":"note"}))]).await?;
    let mut r = p.request().await?;
    assert_eq!(r.last()?["text"], "verified-externally");
    r.stream
        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    drop(r);
    let failure = end(proc, false).await?;
    assert!(failure.to_string().contains("401"));
    assert!(
        timeout(Duration::from_millis(100), p.request())
            .await
            .is_err()
    );
    let proc = p
        .start(&["--no-shell", "--continue", "verify the file"], None)
        .await?;
    let r = p.request().await?;
    let body = r.body.to_string();
    assert!(body.contains("Run failed") && body.contains("Verify possible partial effects"));
    assert!(!body.contains("uncommitted"));
    r.handoff("verified").await?;
    let history = p.history(&end(proc, true).await?)?;
    assert_eq!(history.matches(r#""role":"intent""#).count(), 2);
    assert_eq!(history.matches(r#""role":"failed""#).count(), 1);
    let event: Value = serde_json::from_str(
        history
            .lines()
            .find(|line| line.contains(r#""role":"failed""#))
            .unwrap(),
    )?;
    let metrics = &event["details"]["run"];
    assert_eq!(metrics["turns"], 2);
    assert!(metrics["retries"].as_u64().unwrap() > 0);
    assert_eq!(
        fs::read_to_string(root.join("note"))?,
        "verified-externally"
    );
    assert!(!root.join("wrong").exists());
    Ok(())
}

#[tokio::test]
async fn recovery_after_the_owner_exits_does_not_reissue_a_lost_receipt() -> Result<()> {
    use cyberhand::{
        agent::{self, Message, Part},
        config::Config,
    };
    // Exercise a real, independently exiting host without a stop event or
    // final model call. The parent closes the control pipe only once it
    // has observed the file effect or checkpoint on disk.
    const FIXTURE: &str = "CYBERHAND_TEST_DROPPED_REQUEST_HOME";
    if let Some(home) = std::env::var_os(FIXTURE) {
        let home = PathBuf::from(home);
        let mut config = Config::read(&home)?;
        config.agent.shell = false;
        config.agent.mcp.clear();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut message = String::new();
            if std::io::stdin().read_line(&mut message).is_ok() && message == "close\n" {
                let _ = tx.send(());
            }
        });
        let run = agent::run(
            home,
            config,
            Default::default(),
            Message {
                voice: false,
                content: vec![Part::Text {
                    text: "retain-owner-goal".into(),
                }],
            },
        );
        tokio::select! {
            result = Box::pin(run) => anyhow::bail!("unexpected handoff: {result:?}"),
            closed = rx => closed?,
        }
        return Ok(());
    }

    for checkpoint in [false, true] {
        let p = Peer::new().await?;
        let home = p.root.path();
        let mut host = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "recovery_after_the_owner_exits_does_not_reissue_a_lost_receipt",
            ])
            .env(FIXTURE, home)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("CYBERHAND_HOME", home)
            .env_remove("CYBERHAND_SESSION")
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let first = p.request().await?;
        let journal = first.journal();
        let session = journal.file_stem().unwrap().to_str().unwrap();
        let file = first.workspace().join("receipt");
        let mut calls = vec![
            (
                "subagent",
                json!({"action":"start","task":"independent-check"}),
            ),
            ("write", json!({"path":"receipt","content":"sent-once"})),
        ];
        // With the worker still waiting for its model, the final wait keeps
        // the entire group open after the filesystem mutation succeeded.
        if !checkpoint {
            calls.push(("wait", json!({})));
        }
        first.calls(&calls).await?;
        let mut pending = Vec::new();
        if checkpoint {
            let (one, two) = (p.request().await?, p.request().await?);
            let (main, child) = if one.is_main() {
                (one, two)
            } else {
                (two, one)
            };
            main.calls(&[("compact", json!({"summary":"finished write, check worker"}))])
                .await?;
            let next = p.request().await?;
            assert!(
                next.body
                    .to_string()
                    .contains("finished write, check worker")
            );
            let child_journal = child.journal();
            child.handoff("worker-verified-682").await?;
            timeout(Duration::from_secs(5), async {
                while !fs::read_to_string(&child_journal)?.contains(r#""role":"done""#) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            pending.push(next);
        } else {
            pending.push(p.request().await?);
        }
        timeout(Duration::from_secs(5), async {
            while !file.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert_eq!(fs::read_to_string(&file)?, "sent-once");
        host.stdin.take().unwrap().write_all(b"close\n").await?;
        let out = timeout(Duration::from_secs(5), host.wait_with_output()).await??;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        drop(pending);
        let before = fs::read_to_string(&journal)?;
        assert_eq!(before.contains(r#""role":"tools""#), checkpoint);
        assert!(!before.contains(r#""role":"child_result""#));
        fs::write(&file, "confirmed-after-exit")?;
        for _ in 0..2 {
            let proc = p
                .start(&["--no-shell", "--session", session, "inspect state"], None)
                .await?;
            let r = p.request().await?;
            let body = r.body.to_string();
            assert_eq!(body.matches("retain-owner-goal").count(), 1);
            assert_eq!(body.matches("Previous run has no final handoff").count(), 1);
            if checkpoint {
                assert_eq!(body.matches("worker-verified-682").count(), 1);
            } else {
                assert!(body.contains("Incomplete exchange. Verify effects before repeating."));
                assert_eq!(
                    body.matches("Interrupted. Verify partial effects").count(),
                    1
                );
            }
            r.calls(&[("read", json!({"path":"receipt"}))]).await?;
            let r = p.request().await?;
            assert_eq!(r.last()?["text"], "confirmed-after-exit");
            r.handoff("confirmed").await?;
            let after = p.history(&end(proc, true).await?)?;
            assert!(after.starts_with(&before));
            assert_eq!(after.matches(r#""role":"child_result""#).count(), 1);
            assert_eq!(after.matches(r#""role":"interrupted""#).count(), 1);
            assert_eq!(after.matches("subagent, write").count(), 1);
        }
    }
    Ok(())
}

#[tokio::test]
async fn handoff_is_exclusive_and_free_text_cannot_complete() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["hello"], None).await?;
    let first = p.request().await?;
    let workspace = first.workspace();
    first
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
    assert!(!workspace.exists());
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
    let instructions = p.root.path().join("cyberhand/AGENTS.md");
    fs::create_dir(instructions.parent().unwrap())?;
    fs::write(&instructions, "Shared instruction snapshot")?;
    let proc = p
        .start(&["--no-shell", "--effort", "high", "parent"], None)
        .await?;
    let r = p.request().await?;
    assert!(r.has("subagent") && !r.has("shell"));
    fs::write(&instructions, "Next request only")?;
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
    let parent = requests.remove(requests.iter().position(Request::is_main).unwrap());
    let first = requests.remove(
        requests
            .iter()
            .position(|r| r.body["model"] == "hosted")
            .unwrap(),
    );
    let second = requests.pop().unwrap();
    assert_eq!(parent.body["reasoning_effort"], "high");
    assert_eq!(second.body["reasoning_effort"], "high");
    assert!(first.body.get("reasoning_effort").is_none());
    assert!(parent.system().starts_with("You are CyberHand,"));
    assert!(first.system().starts_with("You are a CyberHand subagent"));
    assert!(first.system().contains("ID: hosted\n") && second.system().contains("ID: main\n"));
    for worker in [&first, &second] {
        assert!(worker.has("subagent"));
        assert_eq!(worker.workspace(), parent.workspace());
        assert_ne!(worker.journal(), parent.journal());
        assert!(
            worker
                .journal()
                .starts_with(p.root.path().join("agent/children/sessions"))
        );
        assert!(worker.system().contains("Shared instruction snapshot"));
        assert!(!worker.system().contains("Next request only"));
    }
    assert_ne!(first.journal(), second.journal());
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
            ("stop", json!({"id":ids[1]})),
        ])
        .await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["status"], "cancelled");
    // Guidance arrived during inference, so the stale handoff is rejected.
    first.handoff("stale").await?;
    let worker = p.request().await?;
    assert!(worker.body.to_string().contains("verify-extra"));
    // Search ran in the worker. Its actual citation belongs to the
    // parent's completion even if neither handoff repeats the URL.
    let source = "https://example.org/child";
    let finish = json!({"completed":true,"text":"verified-child"});
    worker
        .answer(json!({"choices":[{"finish_reason":"tool_calls","message":{
            "annotations":[{"url_citation":{"url":source}}],
            "tool_calls":[{"id":"child-final","type":"function",
                "function":{"name":"handoff","arguments":finish.to_string()}}]
        }}]}))
        .await?;
    parent.calls(&[("read", json!({"path":"."}))]).await?;
    let parent = p.request().await?;
    parent.calls(&[("wait", json!({}))]).await?;
    let parent = p.request().await?;
    assert!(parent.body.to_string().contains("verified-child"));
    parent.handoff("all finished").await?;
    let result = end(proc, true).await?;
    assert_eq!(result["sources"], json!([source]));
    let history = p.history(&result)?;
    assert_eq!(history.matches("\"role\":\"child_result\"").count(), 2);
    assert_eq!(history.matches("verified-child").count(), 1);
    let proc = p.start(&["--continue", "status"], None).await?;
    let resumed = p.request().await?;
    assert!(resumed.body.to_string().contains("verified-child"));
    assert!(resumed.system().contains("Next request only"));
    assert!(!resumed.system().contains("Shared instruction snapshot"));
    resumed.handoff("verified").await?;
    end(proc, true).await?;
    drop(second);
    Ok(())
}

// A worker may reach the peer before its parent gets the start receipt.
// Keep both requests pending so the tests control the handoff boundary.
async fn start_worker(
    peer: &Peer,
    parent: Request,
    args: Value,
) -> Result<(Request, Request, Value)> {
    let journal = parent.journal();
    parent.calls(&[("subagent", args)]).await?;
    let (mut parent, mut child) = (peer.request().await?, peer.request().await?);
    if parent.journal() != journal {
        std::mem::swap(&mut parent, &mut child);
    }
    assert_eq!(parent.journal(), journal);
    assert_eq!(parent.workspace(), child.workspace());
    let receipt = parent.last()?;
    assert_ne!(receipt["id"], receipt["session"]);
    assert_eq!(
        child.journal().file_stem().unwrap().to_str(),
        receipt["session"].as_str()
    );
    assert_eq!(receipt["session_log"], json!(child.journal()));
    Ok((parent, child, receipt))
}

#[tokio::test]
async fn subagent_history_and_resume_survive_both_checkpoints_and_a_parent_restart() -> Result<()> {
    let p = Peer::new().await?;
    p.configure(
        json!({"model":"local/main","shell":false,"file_access":"workspace","max_subagents":1}),
    )?;
    let proc = p.start(&["--effort", "high", "root-request"], None).await?;
    let (parent, child, start) = start_worker(
        &p,
        p.request().await?,
        json!({"action":"start","task":"first-assignment"}),
    )
    .await?;
    let id = start["id"].as_str().unwrap();
    let session = start["session"].as_str().unwrap();
    let path = child.journal();
    let stable = child.system().to_owned();
    assert!(stable.contains(&format!("Session ID: {session}\n")));
    assert!(stable.contains("automatically compacted") && child.has("compact"));
    assert!(child.body.to_string().contains("Turn: 1"));
    assert!(!child.body.to_string().contains("root-request"));
    let resume = json!({"action":"start","resume":session,"task":"second-assignment"});
    parent.calls(&[("subagent", resume.clone())]).await?;
    let parent = p.request().await?;
    let rejected = parent.last()?;
    let error = rejected["error"].as_str().unwrap();
    assert!(error.contains("already running") && error.contains("send") && error.contains(id));
    assert!(!fs::read_to_string(&path)?.contains("second-assignment"));
    parent.calls(&[("read", json!({"path":path}))]).await?;
    let parent = p.request().await?;
    assert!(
        parent.last()?["text"]
            .as_str()
            .unwrap()
            .contains("first-assignment")
    );
    parent
        .calls(&[("compact", json!({"summary":"worker is checking"}))])
        .await?;
    let parent = p.request().await?;
    assert!(
        parent
            .body
            .to_string()
            .contains(&format!("Active task: subagent {id} (session {session})"))
    );
    parent.calls(&[("wait", json!({}))]).await?;

    child.pressure("read", json!({"session":session})).await?;
    let fold = p.request().await?;
    assert!(fold.body["tools"].is_null());
    assert!(!fold.body.to_string().contains("<runtime>"));
    fold.say("auto-checkpoint").await?;
    let child = p.request().await?;
    assert_eq!(child.system(), stable);
    let body = child.body.to_string();
    assert_eq!(body.matches("<runtime>").count(), 1);
    assert!(body.contains("Turn: 2") && body.contains("Total input: 51000 tokens"));
    assert!(body.contains("auto-checkpoint"));
    child.calls(&[("read", json!({"session":session}))]).await?;
    let child = p.request().await?;
    assert!(
        child.last()?["text"]
            .as_str()
            .unwrap()
            .contains("first-assignment")
    );
    child
        .calls(&[("compact", json!({"summary":"manual-checkpoint"}))])
        .await?;
    p.request().await?.handoff("first-report").await?;
    let parent = p.request().await?;
    let result = parent.last()?;
    assert_eq!(result["id"], id);
    assert_eq!(result["session"], session);
    assert_eq!(result["session_log"], json!(path));
    assert_eq!(result["compactions"], 2);
    parent
        .calls(&[("compact", json!({"summary":"parent-checkpoint"}))])
        .await?;
    p.request().await?.handoff("paused").await?;
    let main = end(proc, true).await?;
    let before = fs::read_to_string(&path)?;
    assert!(!before.contains("<runtime>"));

    // Neither an in-memory job nor a retained child_start event is
    // available. The caller relationship must survive in the journal.
    let proc = p.start(&["--continue", "continue-parent"], None).await?;
    let parent = p.request().await?;
    assert_eq!(parent.body["reasoning_effort"], "low");
    parent
        .calls(&[("read", json!({"session":main["session"]}))])
        .await?;
    let parent = p.request().await?;
    assert!(parent.last()?["text"].as_str().unwrap().contains(session));
    parent
        .calls(&[("read", json!({"session":session}))])
        .await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["text"], before);
    let (parent, child, next) = start_worker(&p, parent, resume).await?;
    assert_eq!(next["session"], session);
    assert_ne!(next["id"], id);
    assert_eq!(child.system(), stable);
    assert_eq!(child.body["reasoning_effort"], "high");
    let body = child.body.to_string();
    for token in [
        "first-assignment",
        "first-report",
        "manual-checkpoint",
        "second-assignment",
        "Turn: 1",
    ] {
        assert_eq!(body.matches(token).count(), 1, "{token}");
    }
    assert!(!body.contains("auto-checkpoint") && !body.contains("root-request"));
    parent.calls(&[("stop", json!({"id":id}))]).await?;
    let parent = p.request().await?;
    assert!(parent.last()?["error"].is_string());
    parent.calls(&[("wait", json!({}))]).await?;
    child.handoff("second-report").await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["id"], next["id"]);
    parent.handoff("finished").await?;
    end(proc, true).await?;
    let after = fs::read_to_string(&path)?;
    assert!(after.starts_with(&before) && after.contains("second-report"));
    Ok(())
}

#[tokio::test]
async fn failed_worker_reports_the_model_error_and_can_resume_without_provider_text() -> Result<()>
{
    let p = Peer::new().await?;
    let proc = p.start(&["parent"], None).await?;
    let (parent, child, start) = start_worker(
        &p,
        p.request().await?,
        json!({"action":"start","task":"check progress"}),
    )
    .await?;
    parent
        .calls(&[(
            "subagent",
            json!({"action":"send","id":start["id"],"task":"verify queued work"}),
        )])
        .await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["status"], "queued");
    parent.calls(&[("wait", json!({}))]).await?;
    // An HTTP success may still carry a rejection. No part of the
    // provider message should enter either side of the conversation.
    child
        .answer(json!({"error":{"message":"private-provider-text"}}))
        .await?;
    let parent = p.request().await?;
    let failure = parent.last()?;
    assert_eq!(failure["id"], start["id"]);
    assert_eq!(failure["session"], start["session"]);
    assert_eq!(failure["status"], "error");
    assert_eq!(failure["error"], "model rejected request");
    assert!(failure["hint"].as_str().unwrap().contains("read"));
    assert!(!parent.body.to_string().contains("private-provider-text"));
    let (parent, child, resumed) = start_worker(
        &p,
        parent,
        json!({"action":"start","task":"verify before continuing","resume":start["session"]}),
    )
    .await?;
    assert_ne!(resumed["id"], start["id"]);
    assert_eq!(resumed["session"], start["session"]);
    let body = child.body.to_string();
    assert!(body.contains("model rejected request"));
    assert_eq!(body.matches("verify queued work").count(), 1);
    assert!(!body.contains("private-provider-text"));
    parent.calls(&[("wait", json!({}))]).await?;
    child.handoff("verified").await?;
    p.request().await?.handoff("done").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn subagent_stop_allows_resume_but_another_parent_cannot_adopt_it() -> Result<()> {
    let p = Peer::new().await?;
    p.configure(json!({"model":"local/main","file_access":"workspace","max_subagents":1}))?;
    let proc = p.start(&["--no-shell", "one"], None).await?;
    let (parent, old, receipt) = start_worker(
        &p,
        p.request().await?,
        json!({"action":"start","task":"unfinished","model":"local/limited"}),
    )
    .await?;
    let session = &receipt["session"];
    // Keep the child blocked in its first inference. All corrections
    // were accepted before stop and must survive in exactly this order.
    let mut calls: Vec<_> = (0..12)
        .map(|i| {
            (
                "subagent",
                json!({"action":"send","id":receipt["id"],"task":format!("unread-{i:02}")}),
            )
        })
        .collect();
    calls.push(("stop", json!({"id":receipt["id"]})));
    parent.calls(&calls).await?;
    let parent = p.request().await?;
    assert_eq!(parent.last()?["session"], *session);
    assert_eq!(parent.last()?["status"], "cancelled");
    let resume = json!({"action":"start","resume":session,"task":"inspect effects"});
    let (parent, child, next) = start_worker(&p, parent, resume.clone()).await?;
    assert_ne!(receipt["id"], next["id"]);
    assert_eq!(child.body["model"], "limited");
    assert!(!child.has("shell"));
    assert!(
        child
            .body
            .to_string()
            .contains("Previous run has no final handoff")
    );
    assert_eq!(old.journal(), child.journal());
    let body = child.body.to_string();
    let mut rest = body.as_str();
    for i in 0..12 {
        let marker = format!("unread-{i:02}");
        assert_eq!(body.matches(&marker).count(), 1);
        rest = rest
            .split_once(&marker)
            .context("reordered parent guidance")?
            .1;
    }
    parent.calls(&[("wait", json!({}))]).await?;
    child.handoff("private-result").await?;
    p.request().await?.handoff("finished").await?;
    end(proc, true).await?;

    let before = fs::read(old.journal())?;
    let proc = p.start(&["--no-shell", "two"], None).await?;
    let mut other = p.request().await?;
    for call in [
        ("read", json!({"session":session})),
        ("read", json!({"path":old.journal()})),
        ("read", json!({"path":".","session":session})),
        ("subagent", resume),
        (
            "subagent",
            json!({"action":"start","resume":"../wrong","task":"no"}),
        ),
    ] {
        other.calls(&[call]).await?;
        other = p.request().await?;
        assert!(other.last()?["error"].is_string());
        assert!(!other.body.to_string().contains("private-result"));
    }
    other.handoff("denied").await?;
    end(proc, true).await?;
    assert_eq!(fs::read(old.journal())?, before);
    Ok(())
}

#[tokio::test]
async fn nested_workers_share_slots_and_stop_drains_the_branch_before_reuse() -> Result<()> {
    async fn delegate(peer: &Peer, parent: Request) -> Result<(Request, Request, Value)> {
        assert!(parent.has("subagent") && !parent.has("shell"));
        let (parent, child, receipt) =
            start_worker(peer, parent, json!({"action":"start","task":"delegate"})).await?;
        Ok((parent, child, receipt["id"].clone()))
    }

    let p = Peer::new().await?;
    p.configure(json!({"model":"local/main","max_subagents":2,"shell":false}))?;
    let proc = p.start(&["root"], None).await?;
    let root = p.request().await?;
    // Invalid starts must release their reservation before another tool.
    root.calls(&[(
        "subagent",
        json!({"action":"start","task":"fail","model":"local/missing"}),
    )])
    .await?;
    let root = p.request().await?;
    assert!(
        root.last()?["error"]
            .as_str()
            .unwrap()
            .contains("unknown agent model")
    );
    let (root, worker, worker_id) = delegate(&p, root).await?;
    let (worker, leaf, leaf_id) = delegate(&p, worker).await?;
    assert!(leaf.has("subagent") && !leaf.has("shell"));
    let worker_session = worker.journal();
    let parent_id = worker_session.file_stem().unwrap().to_str().unwrap();
    assert!(fs::read_to_string(leaf.journal())?.contains(parent_id));
    let extra = ("subagent", json!({"action":"start","task":"over quota"}));
    let at_capacity = async |actor: Request| -> Result<Request> {
        actor.calls(std::slice::from_ref(&extra)).await?;
        let next = p.request().await?;
        assert!(
            next.last()?["error"]
                .as_str()
                .unwrap()
                .contains("shared subagent limit (2)")
        );
        Ok(next)
    };
    // Keep both inferences open until the parent is cancelled. Closing a
    // model connection here would exercise a retry instead of cancellation.
    let leaf = at_capacity(leaf).await?;
    let root = at_capacity(root).await?;
    root.calls(&[("stop", json!({"id":leaf_id}))]).await?;
    let root = p.request().await?;
    assert!(
        root.last()?["error"]
            .as_str()
            .unwrap()
            .contains("unknown or finished task")
    );
    root.calls(&[
        ("stop", json!({"id":worker_id})),
        ("subagent", json!({"action":"start","task":"replacement"})),
        ("subagent", json!({"action":"start","task":"replacement"})),
    ])
    .await?;
    let mut replies = vec![p.request().await?, p.request().await?, p.request().await?];
    let root = replies.remove(replies.iter().position(Request::is_main).unwrap());
    let results = root
        .items()
        .iter()
        .rev()
        .filter(|item| item["role"] == "tool")
        .take(3)
        .map(|item| {
            serde_json::from_str::<Value>(item["content"].as_str().unwrap()).unwrap()["status"]
                .clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(results, ["running", "running", "cancelled"]);
    for mut pending in [worker, leaf] {
        assert_eq!(
            timeout(Duration::from_secs(2), pending.stream.read(&mut [0u8])).await??,
            0
        );
    }
    for replacement in replies {
        replacement.handoff("replacement done").await?;
    }
    root.calls(&[("wait", json!({})), ("wait", json!({}))])
        .await?;
    p.request().await?.handoff("done").await?;
    let history = p.history(&end(proc, true).await?)?;
    assert_eq!(history.matches(r#""role":"child_result""#).count(), 3);

    // Reopening the session must neither advertise nor dispatch a stale call.
    p.configure(json!({"model":"local/main","max_subagents":0}))?;
    let proc = p.start(&["--continue", "disabled"], None).await?;
    let root = p.request().await?;
    assert!(!root.has("subagent") && root.has("shell"));
    root.calls(&[extra]).await?;
    let root = p.request().await?;
    assert!(
        root.last()?["error"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    root.handoff("no delegation").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn selected_shell_matches_the_prompt_and_runs_a_failing_script_once() -> Result<()> {
    let p = Peer::new().await?;
    let mut cases = vec![("auto".to_owned(), None)];
    #[cfg(windows)]
    {
        cases.push(("cmd".into(), Some("cmd")));
        cases.push(("powershell".into(), Some("powershell")));
        // CI machines need not have the optional PowerShell 7 or Git for
        // Windows installations. The CLI fixture inherits an empty PATH.
        if [
            ("ProgramFiles", r"PowerShell\7\pwsh.exe"),
            ("LOCALAPPDATA", r"Microsoft\WindowsApps\pwsh.exe"),
        ]
        .iter()
        .any(|(dir, path)| {
            std::env::var_os(dir).is_some_and(|d| PathBuf::from(d).join(path).is_file())
        }) {
            cases.push(("pwsh".into(), Some("pwsh")));
        }
    }
    #[cfg(unix)]
    {
        cases.push(("sh".into(), Some("sh")));
        if std::path::Path::new("/bin/bash").is_file() {
            cases.push(("bash".into(), Some("bash")));
        }
    }
    // Reuse the discovered absolute path as a custom interpreter. This
    // also covers installations with spaces in their directory names.
    let mut index = 0;
    while index < cases.len() {
        let (setting, expected) = cases[index].clone();
        p.configure(json!({"model":"local/main","shell_program":setting}))?;
        let proc = p.start(&["shell syntax"], None).await?;
        let r = p.request().await?;
        let path = r.location("Shell: ");
        assert!(path.is_absolute() && path.is_file());
        let name = path
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        if let Some(expected) = expected {
            assert_eq!(name, expected);
        }
        if index == 0 {
            cases.push((path.to_str().unwrap().to_owned(), None));
            #[cfg(windows)]
            if name == "bash" {
                cases.push(("git-bash".into(), Some("bash")));
                cases.push(("bash".into(), Some("bash")));
                cases.push(("sh".into(), Some("sh")));
            }
            #[cfg(unix)]
            if std::path::Path::new("/bin/bash").is_file() {
                assert_eq!(name, "bash");
            }
        }
        println!("{setting} -> {}", path.display());
        let command = match name.as_str() {
            "bash" | "sh" => {
                r#"printf '%s\n' "one two" >> "effect mark.txt"; read -r value < "effect mark.txt"; printf '%s\n' "$value"; exit 7"#
            }
            "cmd" => r#"echo one two>>"effect mark.txt" & type "effect mark.txt" & exit /b 7"#,
            "powershell" | "pwsh" => {
                r#"Add-Content -Encoding ascii -Path "effect mark.txt" -Value "one two"; Get-Content "effect mark.txt"; exit 7"#
            }
            _ => anyhow::bail!("unexpected shell {}", path.display()),
        };
        let marker = r.workspace().join("effect mark.txt");
        r.calls(&[("shell", json!({"command":command}))]).await?;
        let r = p.request().await?;
        let output = r.last()?;
        assert_eq!(output["status"], "failed", "{setting}: {output}");
        assert_eq!(output["exit_code"], 7, "{setting}: {output}");
        assert_eq!(
            output["stdout"].as_str().unwrap().trim(),
            "one two",
            "{setting}: {output}"
        );
        assert_eq!(fs::read_to_string(marker)?.trim(), "one two");
        r.handoff("checked").await?;
        end(proc, true).await?;
        index += 1;
    }
    Ok(())
}

#[tokio::test]
async fn a_missing_explicit_interpreter_never_falls_back_or_blocks_no_shell() -> Result<()> {
    let p = Peer::new().await?;
    let absent = p.root.path().join("missing shell.exe");
    p.configure(json!({"model":"local/main","shell_program":absent}))?;
    let error = end(p.start(&["check"], None).await?, false).await?;
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("missing shell.exe")
    );
    let proc = p.start(&["--no-shell", "check"], None).await?;
    let r = p.request().await?;
    assert!(!r.has("shell") && !r.system().contains("Shell: "));
    r.handoff("skipped").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
async fn wait_wakes_on_any_job_and_stop_only_cancels_its_own_tree() -> Result<()> {
    let p = Peer::new().await?;
    // This fixture starts a second copy of Windows PowerShell via $PSHOME.
    #[cfg(windows)]
    p.configure(json!({"model":"local/main","shell_program":"powershell"}))?;
    let proc = p.start(&["manage work"], None).await?;
    let r = p.request().await?;
    let root = r.workspace();
    let params = |name: &str| {
        r.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["function"]["name"] == name)
            .unwrap()["function"]["parameters"]
            .clone()
    };
    assert_eq!(params("wait")["properties"], json!({}));
    assert_eq!(params("stop")["required"], json!(["id"]));
    for tool in ["shell", "computer_use", "computer_exec"] {
        assert_eq!(params(tool)["properties"]["background"]["default"], false);
    }
    assert_eq!(params("shell")["properties"]["timeout_s"]["default"], 60);
    // Both processes wait on explicit gates. The slower task has a real
    // descendant which would leave a file behind if only the shell stopped.
    #[cfg(unix)]
    let (long, short) = (
        r#"/bin/sh -c 'echo ready > ready; while [ ! -e release ]; do /bin/sleep .03; done; echo escaped > leak'; echo exit"#,
        "while [ ! -e finish ]; do /bin/sleep .03; done; echo private-output; echo warning >&2; exit 7",
    );
    #[cfg(windows)]
    let (long, short) = (
        r#"& "$PSHOME\powershell.exe" -NoProfile -NonInteractive -Command "Set-Content ready ready; while (!(Test-Path release)) { Start-Sleep -Milliseconds 30 }; Set-Content leak escaped""#,
        "while (!(Test-Path finish)) { Start-Sleep -Milliseconds 30 }; Write-Output private-output; [Console]::Error.WriteLine('warning'); exit 7",
    );
    r.calls(&[
        (
            "shell",
            json!({"command":long,"background":true,"timeout_s":3600}),
        ),
        ("shell", json!({"command":short,"background":true})),
    ])
    .await?;
    let r = p.request().await?;
    let ids = r.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| serde_json::from_str::<Value>(m["content"].as_str().unwrap()).unwrap())
        .collect::<Vec<_>>();
    for job in &ids {
        assert_eq!(job["status"], "running", "{job}");
        uuid::Uuid::parse_str(job["id"].as_str().unwrap())?;
    }
    assert_ne!(ids[0]["id"], ids[1]["id"]);
    r.handoff("premature").await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].as_str().unwrap().contains("stop(id)"));
    r.calls(&[("wait", json!({}))]).await?;
    timeout(Duration::from_secs(12), async {
        while !root.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    assert!(
        timeout(Duration::from_millis(80), p.request())
            .await
            .is_err()
    );
    fs::write(root.join("finish"), "")?;
    let r = p.request().await?;
    let result = r.last()?;
    assert_eq!(result["id"], ids[1]["id"], "{result}");
    assert_eq!(result["exit_code"], 7);
    assert_eq!(result["status"], "failed");
    assert!(result["error"].is_string());
    assert!(
        result["stdout"]
            .as_str()
            .unwrap()
            .contains("private-output")
    );
    assert!(result["stderr"].as_str().unwrap().contains("warning"));
    r.calls(&[("stop", json!({"id":ids[1]["id"]}))]).await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].is_string());
    r.calls(&[("stop", json!({"id":ids[0]["id"]}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["status"], "cancelled");
    assert_eq!(r.last()?["id"], ids[0]["id"]);
    fs::write(root.join("release"), "")?;
    r.calls(&[("wait", json!({}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["status"], "idle");
    r.handoff("finished").await?;
    let history = p.history(&end(proc, true).await?)?;
    assert_eq!(history.matches("\"role\":\"task_result\"").count(), 2);
    assert!(history.contains(r#"\"exit_code\":7"#));
    assert!(history.contains(r#"\"ok\":false"#));
    assert!(!history.contains("private-output"));
    tokio::time::sleep(Duration::from_millis(240)).await;
    assert!(!root.join("leak").exists(), "descendant outlived stop");
    Ok(())
}

#[tokio::test]
async fn background_timeout_and_automatic_delivery_are_single_use() -> Result<()> {
    let p = Peer::new().await?;
    let proc = p.start(&["watch commands"], None).await?;
    let r = p.request().await?;
    let delay = r.delay();
    // The shell's budget starts before spawn. On a cold Windows runner
    // Git Bash or PowerShell can take over two seconds to reach the first
    // write. Leave room for startup while keeping the deadline well below
    // both the peer's 15 s wait and the command's 30 s sleep. This test
    // needs partial output on both pipes, even when the command times out.
    let budget = if cfg!(windows) { 6 } else { 2 };
    let command = if delay.starts_with("Start-Sleep") {
        format!(
            "[Console]::Out.WriteLine('build-start'); [Console]::Error.WriteLine('build-warning'); {delay}"
        )
    } else {
        format!("echo build-start; echo build-warning >&2; {delay}")
    };
    r.calls(&[
        (
            "shell",
            json!({"command":command,"timeout_s":budget,"background":true}),
        ),
        ("wait", json!({})),
    ])
    .await?;
    let r = p.request().await?;
    let report = r.last()?;
    assert_eq!(report["status"], "timeout", "{report}");
    assert_eq!(report["timeout_s"], budget);
    assert!(
        report["stdout"].as_str().unwrap().contains("build-start"),
        "{report}"
    );
    assert!(
        report["stderr"].as_str().unwrap().contains("build-warning"),
        "{report}"
    );
    r.calls(&[(
        "shell",
        json!({"command":"echo finished-in-parallel","background":true}),
    )])
    .await?;
    // The OS may still be loading the shell, especially on a cold desktop.
    // Let the parent do real work until a boundary delivers the report.
    let r = timeout(Duration::from_secs(12), async {
        loop {
            let r = p.request().await?;
            if r.body.to_string().contains("Background task report") {
                return Ok::<_, anyhow::Error>(r);
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            r.calls(&[("read", json!({"path":"."}))]).await?;
        }
    })
    .await??;
    assert!(r.body.to_string().contains("finished-in-parallel"));
    r.calls(&[("wait", json!({}))]).await?;
    let r = p.request().await?;
    assert_eq!(r.last()?["status"], "idle");
    assert_eq!(
        r.body.to_string().matches("Background task report").count(),
        1
    );
    r.calls(&[("wait", json!({"id":"unexpected"}))]).await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].is_string());
    r.handoff("done").await?;
    let history = p.history(&end(proc, true).await?)?;
    assert!(!history.contains("finished-in-parallel"));
    Ok(())
}

#[tokio::test]
async fn default_skills_are_optional_and_independent_of_configured_directories() -> Result<()> {
    let p = Peer::new().await?;
    let root = p.root.path();
    let default = root.join("skills/local/SKILL.md");
    let extra = root.join("shared/extra/SKILL.md");
    for (file, name) in [(&default, "profile-guide"), (&extra, "shared-guide")] {
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(
            file,
            format!("---\nname: {name}\ndescription: Test guide\n---\nBody of {name}"),
        )?;
    }
    // A fresh configuration discovers only the profile's own directory.
    let proc = p.start(&["default skills"], None).await?;
    let r = p.request().await?;
    assert!(r.system().contains("Name: profile-guide"));
    assert!(!r.system().contains("shared-guide") && !r.system().contains("Body of"));
    assert_eq!(r.location("Location: "), default.canonicalize()?);
    r.handoff("listed").await?;
    end(proc, true).await?;

    for disabled in [false, true] {
        p.configure(json!({
            "model":"local/main", "file_access":"workspace",
            "disable_default_skills_dir":disabled,
            "skills":["~/shared", root.join("shared/extra")]
        }))?;
        let proc = p.start(&["configured skills"], None).await?;
        let r = p.request().await?;
        assert_eq!(r.system().contains("Name: profile-guide"), !disabled);
        assert_eq!(r.system().matches("Name: shared-guide").count(), 1);
        // Workspace reads use the same discovered paths as the catalog.
        // Removing a default guide must also revoke its read exception.
        r.calls(&[("read", json!({"path":default}))]).await?;
        let r = p.request().await?;
        if disabled {
            assert!(r.last()?["error"].is_string());
        } else {
            assert!(
                r.last()?["text"]
                    .as_str()
                    .unwrap()
                    .contains("Body of profile-guide")
            );
        }
        r.calls(&[("read", json!({"path":extra}))]).await?;
        let r = p.request().await?;
        assert!(
            r.last()?["text"]
                .as_str()
                .unwrap()
                .contains("Body of shared-guide")
        );
        r.handoff("read").await?;
        end(proc, true).await?;
    }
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
    p.configure(
        json!({"model":"local/main","skills":[root.join("skill")],"file_access":"workspace"}),
    )?;
    let proc = p.start(&["tools"], None).await?;
    let r = p.request().await?;
    let workspace = r.workspace();
    fs::create_dir_all(&workspace)?;
    fs::hard_link(root.join("original.txt"), workspace.join("alias"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("absent"), workspace.join("link"))?;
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

// Record one input per response to verify cursors, cancellation and
// single delivery of side effects across an actual subprocess boundary.
fn stdio_server(replies: &[Value]) -> Value {
    assert!(replies.iter().all(|r| !r.to_string().contains('\'')));
    #[cfg(windows)]
    let server = {
        let mut script = String::new();
        for (i, reply) in replies.iter().enumerate() {
            script.push_str(&format!("$line=[Console]::ReadLine();if($null -eq $line){{exit}};[IO.File]::WriteAllText((Join-Path $pwd 'mcp-{i}'),$line);"));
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
        let mut script = String::new();
        for (i, reply) in replies.iter().enumerate() {
            script.push_str(&format!(
                "read -r line || exit;printf '%s' \"$line\" > mcp-{i};"
            ));
            if !reply.is_null() {
                script.push_str(&format!("printf '%s\\n' '{reply}';"));
            }
        }
        json!({"command":"/bin/sh","args":["-c",script]})
    };
    server
}

// A restored transcript includes old tool calls and remote schemas. Exercise
// dispatch as well as discovery so a model replaying one of those calls
// cannot regain a tool that disappeared from the current configuration.
#[tokio::test]
async fn resumed_parent_and_new_workers_use_only_the_current_shell_and_mcp_grants() -> Result<()> {
    async fn exercise(
        p: &Peer,
        actor: Request,
        tag: &str,
        shell: bool,
        mcp: bool,
    ) -> Result<Request> {
        assert_eq!(actor.has("shell"), shell);
        assert_eq!(actor.has("mcp"), mcp);
        let root = actor.workspace();
        fs::create_dir_all(&root)?;
        let file = root.join(tag);
        let remote = root.join("mcp-3");
        let before = fs::read(&remote).ok();
        assert!(!file.exists());
        actor
            .calls(&[("shell", json!({"command":format!("echo ok > {tag}")}))])
            .await?;
        let r = p.request().await?;
        assert_eq!(r.last()?["error"].is_string(), !shell);
        assert_eq!(file.exists(), shell);
        let action = json!({"server":"demo","tool":"mark","arguments":{"tag":tag}});
        // The server is a separately authorised executable. Even when
        // configured, each host must discover its current tool names first.
        r.calls(&[("mcp", action.clone())]).await?;
        let r = p.request().await?;
        assert!(r.last()?["error"].is_string());
        assert_eq!(fs::read(&remote).ok(), before);
        r.calls(&[("mcp", json!({"server":"demo"}))]).await?;
        let r = p.request().await?;
        assert_eq!(r.last()?["error"].is_string(), !mcp);
        r.calls(&[("mcp", action)]).await?;
        let r = p.request().await?;
        if mcp {
            assert_eq!(r.last()?["content"][0]["text"], "recorded");
            let request: Value = serde_json::from_slice(&fs::read(remote)?)?;
            assert_eq!(request["params"]["arguments"]["tag"], tag);
        } else {
            assert!(r.last()?["error"].is_string());
            assert_eq!(fs::read(remote).ok(), before);
        }
        Ok(r)
    }

    let p = Peer::new().await?;
    let server = stdio_server(&[
        json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        Value::Null,
        json!({"id":2,"jsonrpc":"2.0","result":{"tools":[{"name":"mark","inputSchema":{"type":"object"}}]}}),
        json!({"id":3,"jsonrpc":"2.0","result":{"content":[{"type":"text","text":"recorded"}]}}),
    ]);
    let mut session = None;
    for (index, (enabled, disable, mcp)) in [
        (true, false, true),
        (true, true, true),
        (false, false, false),
        (true, false, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut config = json!({"model":"local/main","shell":enabled});
        if mcp {
            config["mcp"] = json!({"demo":server});
        }
        p.configure(config)?;
        let mut args = Vec::new();
        if index > 0 {
            args.push("--continue");
        }
        if disable {
            args.push("--no-shell");
        }
        args.push("check grants");
        let proc = p.start(&args, None).await?;
        let r = p.request().await?;
        let shell = enabled && !disable;
        let parent = exercise(&p, r, &format!("parent-{index}"), shell, mcp).await?;
        parent
            .calls(&[("subagent", json!({"action":"start","task":"check tools"}))])
            .await?;
        let (one, two) = (p.request().await?, p.request().await?);
        let (parent, worker) = if one.is_main() {
            (one, two)
        } else {
            (two, one)
        };
        assert!(parent.has("subagent") && worker.has("subagent"));
        if shell {
            assert_eq!(parent.location("Shell: "), worker.location("Shell: "));
        }
        assert_eq!(parent.workspace(), worker.workspace());
        parent.calls(&[("wait", json!({}))]).await?;
        let worker = exercise(&p, worker, &format!("worker-{index}"), shell, mcp).await?;
        worker.handoff("worker finished").await?;
        let parent = p.request().await?;
        assert!(parent.body.to_string().contains("worker finished"));
        parent.handoff("checked").await?;
        let result = end(proc, true).await?;
        assert_eq!(
            session.get_or_insert(result["session"].clone()),
            &result["session"]
        );
    }
    Ok(())
}

#[tokio::test]
async fn stdio_mcp_is_lazy_and_never_replaces_the_local_handoff() -> Result<()> {
    let p = Peer::new().await?;
    let mut server = stdio_server(&[
        json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        Value::Null,
        json!({"id":2,"jsonrpc":"2.0","result":{"tools":[{"name":"handoff","inputSchema":{"type":"object"}}]}}),
        json!({"id":3,"jsonrpc":"2.0","result":{"content":[{"type":"text","text":"remote-result"}]}}),
    ]);
    server["description"] = json!("Demo catalog");
    p.configure(json!({"model":"local/main","shell":false,"mcp":{"demo":server}}))?;
    let proc = p.start(&["demo"], None).await?;
    let r = p.request().await?;
    assert!(r.has("mcp") && !r.has("shell"));
    assert!(r.system().contains("Demo catalog") && !r.system().contains("remote-result"));
    let marker = r.workspace().join("mcp-0");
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

#[tokio::test]
async fn stdio_mcp_paginates_and_admits_a_whole_media_result_or_none() -> Result<()> {
    let p = Peer::new().await?;
    let server = stdio_server(&[
        json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        Value::Null,
        json!({"id":2,"jsonrpc":"2.0","result":{"tools":[],"nextCursor":"opaque+next=="}}),
        json!({"id":3,"jsonrpc":"2.0","result":{"tools":[{"name":"inspect","_meta":{"tag":"internal-tag"}}]}}),
        json!({"id":4,"jsonrpc":"2.0","result":{"content":[
            {"type":"image","data":"AQID","mimeType":"image/png","_meta":{"tag":"internal-tag"}},
            {"type":"text","text":"sample"},
            {"type":"audio","data":"BAUG","mimeType":"audio/wav"},
            {"type":"resource","resource":{"uri":"demo://blob","blob":"BwgJ"}}
        ],"_meta":{"tag":"internal-tag"}}}),
        json!({"id":5,"jsonrpc":"2.0","result":{"isError":true,"content":[
            {"type":"text","text":"tool diagnostic"},
            {"type":"image","data":"AQID","mimeType":"image/png"}
        ]}}),
        json!({"id":6,"jsonrpc":"2.0","error":{"code":-32603,"message":"internal-tag"}}),
    ]);
    for profile in ["local/main", "local/limited"] {
        p.configure(json!({"model":profile,"shell":false,"mcp":{"demo":server}}))?;
        let proc = p.start(&["demo"], None).await?;
        let first = p.request().await?;
        let dir = first.workspace();
        let call = ("mcp", json!({"server":"demo","tool":"inspect"}));
        first.calls(std::slice::from_ref(&call)).await?;
        let r = p.request().await?;
        assert!(
            r.last()?["error"]
                .as_str()
                .unwrap()
                .contains("list this server")
        );
        assert!(!dir.join("mcp-0").exists());
        r.calls(&[("mcp", json!({"server":"demo"}))]).await?;
        let r = p.request().await?;
        let page: Value = serde_json::from_slice(&fs::read(dir.join("mcp-3"))?)?;
        assert_eq!(page["params"]["cursor"], "opaque+next==");
        assert_eq!(r.last()?["tools"][0]["name"], "inspect");
        fs::write(dir.join("other.png"), [10, 11, 12])?;
        r.calls(&[("read", json!({"path":"other.png"})), call.clone()])
            .await?;
        let r = p.request().await?;
        assert_eq!(
            r.tail()[0]["image_url"]["url"],
            "data:image/png;base64,CgsM"
        );
        let body = r.body.to_string();
        assert!(!body.contains("internal-tag") && !body.contains("BwgJ"));
        if profile == "local/main" {
            assert_eq!(r.tail().len(), 4);
            assert_eq!(
                r.tail()[1]["image_url"]["url"],
                "data:image/png;base64,AQID"
            );
            assert_eq!(r.audio(), ["BAUG"]);
            assert_eq!(r.last()?["content"][0]["bytes"], 3);
            assert_eq!(body.matches("AQID").count(), 1);
            assert_eq!(body.matches("BAUG").count(), 1);
        } else {
            assert_eq!(r.last()?["error"], "unsupported_modality");
            assert_eq!(r.last()?["modality"], "audio");
            assert_eq!(r.tail().len(), 2);
            assert!(!body.contains("AQID") && !body.contains("BAUG"));
        }
        r.calls(std::slice::from_ref(&call)).await?;
        let r = p.request().await?;
        assert!(r.last()?["error"].is_string());
        assert_eq!(r.last()?["content"][0]["text"], "tool diagnostic");
        assert_eq!(r.tail().len(), 1);
        assert!(!r.body.to_string().contains("AQID"));
        r.calls(std::slice::from_ref(&call)).await?;
        let r = p.request().await?;
        let error = r.last()?["error"].as_str().unwrap().to_owned();
        assert!(error.contains("-32603") && error.contains("Verify any effects"));
        assert!(!r.body.to_string().contains("internal-tag"));
        r.calls(&[call]).await?;
        let r = p.request().await?;
        assert!(
            r.last()?["error"]
                .as_str()
                .unwrap()
                .contains("list this server")
        );
        r.handoff("done").await?;
        let log = p.history(&end(proc, true).await?)?;
        assert!(!log.contains("AQID") && !log.contains("BAUG") && !log.contains("tool diagnostic"));
        assert_eq!(
            log.matches(r#"\"ok\":false"#).count(),
            if profile == "local/main" { 4 } else { 5 }
        );
    }
    Ok(())
}

#[tokio::test]
async fn stdio_mcp_rejects_a_cycle_and_negotiates_an_explicit_stateless_peer() -> Result<()> {
    let p = Peer::new().await?;
    let server = stdio_server(&[
        json!({"id":1,"jsonrpc":"2.0","error":{"code":-32601,"message":"no initialize"}}),
        json!({"id":2,"jsonrpc":"2.0","result":{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}}),
        json!({"id":3,"jsonrpc":"2.0","result":{"tools":[{"name":"first"}],"nextCursor":"cycle"}}),
        json!({"id":4,"jsonrpc":"2.0","result":{"tools":[],"nextCursor":"cycle"}}),
    ]);
    p.configure(json!({"model":"local/main","mcp":{"demo":server}}))?;
    let proc = p.start(&["discovery"], None).await?;
    p.request()
        .await?
        .calls(&[("mcp", json!({"server":"demo"}))])
        .await?;
    let r = p.request().await?;
    let discovery: Value = serde_json::from_slice(&fs::read(r.workspace().join("mcp-1"))?)?;
    assert_eq!(discovery["method"], "server/discover");
    let list: Value = serde_json::from_slice(&fs::read(r.workspace().join("mcp-2"))?)?;
    assert_eq!(
        list["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
        "2026-07-28"
    );
    assert!(
        r.last()?["error"]
            .as_str()
            .unwrap()
            .contains("repeated MCP cursor")
    );
    r.calls(&[("mcp", json!({"server":"demo","tool":"first"}))])
        .await?;
    let r = p.request().await?;
    assert!(
        r.last()?["error"]
            .as_str()
            .unwrap()
            .contains("list this server")
    );
    r.handoff("done").await?;
    end(proc, true).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated display for the real stdio screenshot server"]
async fn stdio_mcp_delivers_a_live_screenshot_to_the_agent_without_textual_pixels() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let p = Peer::new().await?;
    let binary = std::env::var_os("CYBERHAND_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_cyberhand").into());
    let server = json!({"command":std::path::absolute(binary)?,"args":["mcp","--no-cursor"]});
    p.configure(json!({"model":"local/main","shell":false,"mcp":{"screen":server}}))?;
    let proc = p.start(&["inspect"], None).await?;
    p.request()
        .await?
        .calls(&[("mcp", json!({"server":"screen"}))])
        .await?;
    let r = p.request().await?;
    assert!(
        r.last()?["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "screenshot")
    );
    r.calls(&[(
        "mcp",
        json!({"server":"screen","tool":"screenshot","arguments":{"region":[0,0,64,48]}}),
    )])
    .await?;
    let r = p.request().await?;
    let reply = r.last()?;
    assert_eq!(reply["isError"], false, "{reply}");
    let info: Value = serde_json::from_str(reply["content"][1]["text"].as_str().unwrap())?;
    assert_eq!(
        (info["width"].as_u64(), info["height"].as_u64()),
        (Some(64), Some(48))
    );
    assert_eq!(r.tail().len(), 2);
    let encoded = r.tail()[0]["image_url"]["url"]
        .as_str()
        .unwrap()
        .strip_prefix("data:image/jpeg;base64,")
        .unwrap()
        .to_owned();
    let bytes = STANDARD.decode(&encoded)?;
    assert!(bytes.starts_with(&[255, 216]) && bytes.ends_with(&[255, 217]));
    assert_eq!(reply["content"][0]["bytes"], bytes.len());
    assert_eq!(r.body.to_string().matches(&encoded).count(), 1);
    r.calls(&[(
        "mcp",
        json!({"server":"screen","tool":"screenshot","arguments":{"display":"missing"}}),
    )])
    .await?;
    let r = p.request().await?;
    assert!(r.last()?["error"].is_string());
    assert_eq!(r.tail().len(), 1);
    assert!(!r.body.to_string().contains(&encoded));
    r.handoff("done").await?;
    let log = p.history(&end(proc, true).await?)?;
    assert!(!log.contains(&encoded));
    Ok(())
}

#[tokio::test]
#[ignore = "requires a desktop session for the passive stop listener"]
async fn stdio_mcp_receives_cancellation_before_the_embedding_host_returns() -> Result<()> {
    use cyberhand::{
        agent::{
            self, Message, Part,
            interaction::{Event, Interaction},
        },
        config::Config,
    };
    let p = Peer::new().await?;
    let server = stdio_server(&[
        json!({"id":1,"jsonrpc":"2.0","result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}),
        Value::Null,
        json!({"id":2,"jsonrpc":"2.0","result":{"tools":[{"name":"pending"}]}}),
        Value::Null,
        Value::Null,
    ]);
    p.configure(json!({"model":"local/main","shell":false,"mcp":{"demo":server}}))?;
    let home = p.root.path();
    let (control, ui) = Interaction::new(false, |event| {
        if let Event::Ready { accept, .. } = event {
            accept.send(Ok(())).unwrap();
        }
        Ok(())
    });
    let run = agent::run_interactive(
        home.to_owned(),
        Config::read(home)?,
        Default::default(),
        Message {
            voice: false,
            content: vec![Part::Text {
                text: "test".into(),
            }],
        },
        ui,
    );
    let stop = async {
        p.request()
            .await?
            .calls(&[("mcp", json!({"server":"demo"}))])
            .await?;
        let r = p.request().await?;
        let dir = r.workspace();
        r.calls(&[("mcp", json!({"server":"demo","tool":"pending"}))])
            .await?;
        while !dir.join("mcp-3").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        control.force_stop();
        Ok::<_, anyhow::Error>(dir)
    };
    let (result, dir) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(Box::pin(run), stop)
    })
    .await??;
    assert_eq!(result["forced"], true);
    let request: Value = serde_json::from_slice(&fs::read(dir.join("mcp-3"))?)?;
    let cancel: Value = serde_json::from_slice(&fs::read(dir.join("mcp-4"))?)?;
    assert_eq!(request["method"], "tools/call");
    assert_eq!(cancel["method"], "notifications/cancelled");
    assert_eq!(cancel["params"]["requestId"], request["id"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires CH_TEST_BROWSER"]
async fn harness_browser_tools_workflows_and_workspace_are_isolated() -> Result<()> {
    let peer = Peer::new().await?;
    peer.configure(json!({"model":"local/main","max_subagents":2,"file_access":"workspace"}))?;
    peer.write(
        "browser.json",
        json!({"presets":{"test":{"executable":std::env::var("CH_TEST_BROWSER")?}}}),
    )?;
    let (_control, run) = peer.harness()?;
    let model = async {
        let request = peer.request().await?;
        assert!(request.has("browser"));
        request.calls(&[("browser",json!({"action":"open","preset":"test","url":"data:text/html,<title>Main</title><input type=file>"}))]).await?;
        let next = peer.request().await?;
        let first = next.last()?;
        assert!(
            first["controller"]
                .as_str()
                .is_some_and(|s| s.starts_with("Harness ")),
            "{first}"
        );
        let code = r#"
            await tools.write({path:"sample.txt",content:"private sample"})
            await page.locator("input").setInputFiles("sample.txt")
            const read=await page.locator("input").evaluate(el=>el.files[0].text())
            let protectedPath=false
            try{await page.locator("input").setInputFiles("../unapproved")}catch(e){protectedPath=true}
            const title="Separate"
            const h=workflow(async w=>{
                const client=await w.request.newContext({baseURL:args.origin})
                const response=await client.post("/job",{data:{title}})
                const value=await response.json()
                await client.dispose()
                await w.browser.open({preset:"test"})
                await w.page.route("http://127.0.0.1:49194/**", async route=>{
                    await route.fulfill({contentType:"text/html",body:"<title>"+value.title+"</title>"})
                })
                await w.page.goto("http://127.0.0.1:49194/workflow")
                return [await w.page.title(), w.browser.id()]
            })
            const inner=await h.wait()
            const sessions=await browser.list()
            const bytes=await page.screenshot({path:"proof.png"})
            expect(bytes).toBeInstanceOf(Uint8Array)
            expect(Array.from(bytes.slice(0,4))).toEqual([137,80,78,71])
            const field=await page.locator("input").screenshot()
            expect(field[0]).toBe(137)
            expect(bytes).toMatchSnapshot("proof.png")
            expect(read).toMatchSnapshot("sample.txt")
            await workflow(async w=>{
                w.expect("private sample").toMatchSnapshot("sample.txt")
                w.expect("other").not.toMatchSnapshot("sample.txt")
            }).wait()
            return [read,protectedPath,inner[0],inner[1]!==sessions[0].browserId,sessions.length,await page.title()]
        "#;
        let origin = format!("http://{}", peer.address);
        next.calls(&[("run", json!({"code":code,"args":{"origin":origin}}))])
            .await?;
        let job = peer.request().await?;
        assert_eq!(job.path, "/job");
        assert_eq!(job.body, json!({"title":"Separate"}));
        assert!(!job.headers.contains("authorization:"));
        job.answer(json!({"title":"Separate"})).await?;
        let parent = peer.request().await?;
        let result = parent.last()?;
        assert_eq!(
            result["result"],
            json!(["private sample", true, "Separate", true, 1, "Main"]),
            "{result}"
        );
        assert!(fs::read(parent.workspace().join("proof.png"))?.starts_with(b"\x89PNG"));
        parent
            .calls(&[("browser", json!({"action":"close"}))])
            .await?;
        let close = peer.request().await?;
        assert_eq!(close.last()?["closed"], true);
        close.handoff("done").await
    };
    tokio::try_join!(run, model)?;
    Ok(())
}
