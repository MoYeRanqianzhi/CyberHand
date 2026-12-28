//! The default stdio server is read-only. A host can additionally enable
//! isolated browser tools. No model is needed by either transport.
use super::{resident, testing::mcp as tests_mcp};
use crate::browser::{Controller, mcp as web};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::{
    Action, Computer, Options, Request, Response,
    desktop::{Cancellation, Region},
    ipc::MAX_REQUEST,
    session,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env,
    io::{self, BufWriter, Write},
    path::PathBuf,
};

const CURRENT: &str = "2025-11-25";
const STATELESS: &str = "2026-07-28";
const VERSIONS: [&str; 4] = [CURRENT, "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_PENDING: usize = 8;
const MAX_IMAGE: usize = 32 << 20;

fn server_info() -> Value {
    json!({"name":"cyberhand","version":env!("CARGO_PKG_VERSION")})
}

fn catalog() -> Value {
    json!({"tools":[
        {"name":"screenshot",
         "description":"See the current desktop as a JPEG image with its pixel dimensions, absolute origin and CyberHand task UUID. Primary display by default. Each call starts a new task unless a session or resume is requested.",
         "inputSchema":{"type":"object","additionalProperties":false,"properties":{
            "display":{"type":"string","description":"Output ID from list_displays. Makes region coordinates local to this output."},
            "region":{"type":"array","items":{"type":"integer"},"minItems":4,"maxItems":4,
                "description":"[x,y,width,height] in physical pixels on one output. Without display, x and y are signed desktop coordinates."},
            "session":{"type":"string","description":"An existing CyberHand desktop task UUID. Omit resume when supplying it."},
            "resume":{"type":"boolean","description":"Reuse this identified conversation's last task. If unknown, supply its CyberHand session instead."}
         }},
         "annotations":{"readOnlyHint":true,"openWorldHint":false}},
        {"name":"list_displays","description":"List the available display IDs, primary flag, origins and pixel dimensions. Does not start a task.",
         "inputSchema":{"type":"object","additionalProperties":false,"properties":{}},
         "annotations":{"readOnlyHint":true,"openWorldHint":false}}
    ]})
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Screenshot {
    display: Option<String>,
    region: Option<[i32; 4]>,
    session: Option<String>,
    resume: bool,
}

// A client may serve many conversations through one long-lived server.
// Prefer request metadata to a variable inherited when the server started.
// The ID is only a history index, never a path or an authorization token.
fn caller(client: &str, meta: &Value) -> Result<String> {
    let name = client.to_ascii_lowercase();
    let keys: &[&str] = if name.contains("codex") {
        if let Some(value) = meta.get("threadId") {
            let id = value.as_str().context("invalid thread ID")?;
            ensure!(
                !id.trim().is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control),
                "invalid thread ID"
            );
            return Ok(format!("CODEX_THREAD_ID:{id}"));
        }
        &["CODEX_THREAD_ID", "CODEX_SESSION_ID"]
    } else if name == "pi" || name.starts_with("pi-") {
        &["PI_SESSION_ID"]
    } else if name.contains("claude") {
        &["CLAUDE_CODE_SESSION_ID"]
    } else if name.contains("opencode") {
        &["OPENCODE_SESSION_ID"]
    } else if name.contains("gemini") {
        &["GEMINI_SESSION_ID"]
    } else if name == "dsh" || name.contains("deepseek") {
        &["DSH_SESSION_ID"]
    } else {
        &[]
    };
    Ok(session::caller(|key| {
        keys.contains(&key).then(|| env::var(key).ok()).flatten()
    }))
}

fn request(client: &str, mut params: Value, no_cursor: bool) -> Result<Request> {
    let args = match params.get_mut("arguments") {
        None => json!({}),
        Some(value) if value.is_object() => value.take(),
        _ => bail!("arguments must be an object"),
    };
    match params["name"].as_str() {
        Some("list_displays") => {
            ensure!(args == json!({}), "list_displays takes no arguments");
            Request::for_caller(Action::ListDisplays, Options::default(), String::new())
        }
        Some("screenshot") => {
            let shot: Screenshot =
                serde_json::from_value(args).context(
                    "Screenshot accepts display, region [x,y,width,height], session and resume (boolean)."
                )?;
            ensure!(
                !(shot.resume && shot.session.is_some()),
                "Use session for a task UUID or resume for the previous task. Omit the other field."
            );
            let action = match shot.region {
                Some([x, y, width, height]) => {
                    ensure!(
                        width > 0 && height > 0,
                        "expected a positive width and height"
                    );
                    Action::ScreenshotRegion(Region {
                        at: [x, y],
                        size: [width, height],
                    })
                }
                None => Action::Screenshot,
            };
            Request::for_caller(
                action,
                Options {
                    session: shot.session,
                    resume: shot.resume,
                    display: shot.display,
                    no_cursor,
                    ..Options::default()
                },
                caller(client, &params["_meta"])?,
            )
        }
        _ => bail!("Unknown desktop tool. Choose screenshot or list_displays."),
    }
}

mod http;

pub(super) use web::Transport;

impl Transport {
    fn address(&self) -> Result<Option<(&str, u16)>> {
        let Some(port) = self.port else {
            ensure!(
                self.host.is_none() && self.allowed_hosts.is_none(),
                "HTTP host settings require a port"
            );
            return Ok(None);
        };
        let host = match self.host.as_deref() {
            None | Some("localhost") => "127.0.0.1",
            Some(value) => {
                ensure!(
                    !value.is_empty() && !value.chars().any(char::is_whitespace),
                    "expected an HTTP listen address"
                );
                value
            }
        };
        Ok(Some((host, port)))
    }
}

// One output follows each request through queuing and execution. HTTP
// callers can complete out of order without routing by a peer-chosen ID.
enum Output {
    Stdio,
    Response(tokio::sync::mpsc::Sender<Value>, bool),
    Events(tokio::sync::mpsc::Sender<Value>),
}

impl Output {
    fn send(self, message: Value) -> Result<()> {
        match self {
            Self::Stdio => {
                // Buffer the envelope without copying a large screenshot.
                let mut out = BufWriter::new(io::stdout().lock());
                serde_json::to_writer(&mut out, &message)?;
                out.write_all(b"\n")?;
                out.flush()?;
            }
            Self::Response(tx, _) => {
                let _ = tx.try_send(message);
            }
            Self::Events(tx) => tx
                .try_send(message)
                .map_err(|_| anyhow::anyhow!("MCP event stream closed or full"))?,
        }
        Ok(())
    }
    // Streamable HTTP can carry a server request on the tool's response
    // stream only when the client accepts SSE. JSON-only callers get the
    // ordinary host workspace with no extra round trip.
    fn roots(&self) -> Result<Roots> {
        let id = json!(uuid::Uuid::new_v4().to_string());
        let request = json!({"jsonrpc":"2.0","id":id,"method":"roots/list","params":{}});
        match self {
            Self::Response(_, false) => return Ok(Roots::Off),
            Self::Response(tx, true) | Self::Events(tx) => tx
                .try_send(request)
                .map_err(|_| anyhow::anyhow!("MCP response stream closed or full"))?,
            Self::Stdio => Self::Stdio.send(request)?,
        }
        Ok(Roots::Pending {
            id,
            until: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
        })
    }

    fn error(self, id: Value, code: i32, message: &str) -> Result<()> {
        self.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
    }
    fn reply(self, id: Value, result: Value) -> Result<()> {
        let mut envelope = json!({"jsonrpc":"2.0","id":id});
        envelope["result"] = result;
        self.send(envelope)
    }
}

enum Input {
    Stdio(tokio::sync::mpsc::Receiver<Result<Vec<u8>>>),
    Http(http::Inbox),
}
impl Input {
    async fn read(&mut self, idle: bool) -> Result<Option<(Vec<u8>, Output)>> {
        match self {
            Self::Stdio(rx) => tokio::select! {
                _=tokio::signal::ctrl_c()=>Ok(None),
                line=rx.recv()=>Ok(line.transpose()?.map(|line|(line,Output::Stdio))),
            },
            Self::Http(inbox) => Ok(inbox.read(idle).await),
        }
    }
}

fn content(response: Response) -> Value {
    let mut info = response.info;
    let mut blocks = Vec::with_capacity(2);
    if let Some(data) = response.jpeg {
        if data.len() > MAX_IMAGE {
            info["status"] = json!("error");
            info["error"] = json!("screenshot exceeds 32 MiB, request a smaller region");
        } else {
            let mut image = json!({"type":"image","mimeType":"image/jpeg"});
            image["data"] = Value::String(STANDARD.encode(data));
            blocks.push(image);
        }
    }
    blocks.push(json!({"type":"text","text":info.to_string()}));
    let mut result = json!({"isError":info["status"]!="ok"});
    result["content"] = Value::Array(blocks);
    result
}

struct Call {
    id: Value,
    output: Output,
    stateless: bool,
    request: Work,
    cancel: Cancellation,
}

// The desktop is a single resource. Browser callers from separate
// conversations can progress independently, while commands inside a
// conversation retain their order, including release on cancellation.
struct Active {
    id: Value,
    cancel: Cancellation,
    owner: Option<Controller>,
}
impl Work {
    // The request being resumed already owns its conversation's queue.
    // These controls do not execute page code or release script resources.
    fn debugger(&self) -> bool {
        matches!(self,Self::Browser{name,..} if matches!(name.as_str(),"resume"|"debug_status"|"sessions"))
    }
    fn owner(&self) -> Option<&Controller> {
        match self {
            Self::Browser { owner, .. } | Self::Test { owner, .. } => Some(owner),
            Self::Desktop(_) => None,
        }
    }
}

enum Work {
    Desktop(Box<Request>),
    Test {
        owner: Controller,
        name: String,
        args: Value,
    },
    Browser {
        owner: Controller,
        name: String,
        args: Value,
    },
}

fn work(
    client: &str,
    mut params: Value,
    no_cursor: bool,
    server_id: Option<&str>,
    testing: bool,
) -> Result<Work> {
    if let Some(server_id) = server_id
        && let Some(name) = params["name"].as_str().and_then(|n| {
            if testing {
                Some(n)
            } else {
                n.strip_prefix("browser_")
            }
        })
    {
        let name = name.to_owned();
        let meta = &params["_meta"];
        let mut id = caller(client, meta)?;
        for key in [
            "threadId",
            "conversationId",
            "sessionId",
            "io.modelcontextprotocol/sessionId",
        ] {
            if let Some(value) = meta.get(key) {
                let value = value
                    .as_str()
                    .context("invalid MCP conversation identity")?;
                ensure!(
                    !value.trim().is_empty()
                        && value.len() <= 1024
                        && !value.chars().any(char::is_control),
                    "invalid MCP conversation identity"
                );
                id = format!("{key}:{value}");
                break;
            }
        }
        // Independent stdio hosts can use identical client and thread
        // names. The process identity never comes from tool arguments.
        let owner = Controller::mcp(client, server_id, &id);
        let args = params
            .as_object_mut()
            .unwrap()
            .remove("arguments")
            .unwrap_or(json!({}));
        ensure!(args.is_object(), "arguments must be an object");
        return Ok(if testing {
            Work::Test { owner, name, args }
        } else {
            Work::Browser { owner, name, args }
        });
    }
    ensure!(!testing, "expected a test tool name");
    Ok(Work::Desktop(Box::new(request(client, params, no_cursor)?)))
}

// A single roots exchange gates the first stateful browser call. The
// dispatcher remains live for cancellation, ping and unrelated work.
// Ignore late responses so an active script's directory cannot change.
#[derive(Default)]
enum Roots {
    #[default]
    Off,
    Offered,
    Pending {
        id: Value,
        until: tokio::time::Instant,
    },
    Received(Value),
}

#[derive(Default)]
struct Server {
    roots: Roots,
    no_cursor: bool,
    browser: Option<String>,
    testing: bool,
    browser_only: bool,
    tools: web::Tools,
    client: Option<String>,
    initialized: bool,
    queue: VecDeque<Call>,
}

impl Server {
    fn receive(&mut self, line: &[u8], running: &[Active], output: Output) -> Result<()> {
        if line.len() > MAX_REQUEST {
            return output.error(Value::Null, -32600, "MCP request exceeds 512 KiB");
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(line) else {
            return output.error(Value::Null, -32700, "Invalid JSON");
        };
        if message["jsonrpc"] == "2.0"
            && message.get("method").is_none()
            && message.get("id").is_some()
            && (message.get("result").is_some() || message.get("error").is_some())
        {
            if let Roots::Pending { id, .. } = &self.roots
                && message["id"] == *id
            {
                self.roots = if message.get("error").is_none() {
                    message
                        .pointer_mut("/result/roots")
                        .map(|value| Roots::Received(value.take()))
                        .unwrap_or_default()
                } else {
                    Roots::Off
                };
            }
            return Ok(());
        }
        if message["jsonrpc"] != "2.0" || !message["method"].is_string() {
            return output.error(Value::Null, -32600, "Invalid JSON-RPC request");
        }
        let params = message
            .get_mut("params")
            .map(Value::take)
            .unwrap_or_else(|| json!({}));
        let method = message["method"].as_str().unwrap();
        let Some(id) = message.get("id") else {
            // Never answer notifications, including unknown extensions.
            match method {
                "notifications/initialized" if self.client.is_some() => self.initialized = true,
                "notifications/cancelled" => {
                    let target = &params["requestId"];
                    if let Some(current) = running.iter().find(|a| a.id == *target) {
                        current.cancel.cancel();
                    }
                    self.queue.retain(|call| call.id != *target);
                }
                _ => (),
            }
            return Ok(());
        };
        if !(id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 4096)) {
            return output.error(
                Value::Null,
                -32600,
                "Expected an integer or string request ID",
            );
        }
        if running.iter().any(|a| a.id == *id) || self.queue.iter().any(|c| c.id == *id) {
            return output.error(Value::Null, -32600, "Duplicate active request ID");
        }
        let id = id.clone();
        if !params.is_object() {
            return output.error(id, -32602, "Expected an object for params");
        }
        if method == "ping" {
            return output.reply(id, json!({}));
        }
        if method == "initialize" {
            if self.client.is_some() {
                return output.error(id, -32600, "Already initialized");
            }
            let (Some(version), Some(client)) = (
                params["protocolVersion"].as_str(),
                params["clientInfo"]["name"].as_str(),
            ) else {
                return output.error(id, -32602, "Missing client name or protocol version");
            };
            let version = if VERSIONS.contains(&version) {
                version
            } else {
                CURRENT
            };
            if !params["capabilities"]["roots"].is_object() {
                self.roots = Roots::Off;
            }
            self.client = Some(client.into());
            return output.reply(
                id,
                json!({"protocolVersion":version,
                "serverInfo":server_info(),"capabilities":{"tools":{}}}),
            );
        }

        // Stateless clients include metadata with every request and can
        // list or call tools immediately. Never cache that client identity.
        let meta = &params["_meta"];
        let version = meta.get("io.modelcontextprotocol/protocolVersion");
        let stateless = version.is_some();
        let client = if let Some(version) = version {
            if version != STATELESS {
                return output.error(id, -32022, "Unsupported stateless MCP version");
            }
            if method == "server/discover" {
                return output.reply(
                    id,
                    json!({"resultType":"complete","supportedVersions":[STATELESS],
                    "capabilities":{"tools":{}},
                    "cacheScope":"private","ttlMs":0,
                    "_meta":{"io.modelcontextprotocol/serverInfo":server_info()}}),
                );
            }
            let Some(name) = meta["io.modelcontextprotocol/clientInfo"]["name"].as_str() else {
                return output.error(id, -32602, "Missing client information");
            };
            name.to_owned()
        } else if self.initialized {
            self.client.as_ref().unwrap().clone()
        } else {
            return output.error(id, -32002, "MCP server is not initialized");
        };
        match method {
            "tools/list" if params.get("cursor").is_some_and(|c| !c.is_null()) => {
                output.error(id, -32602, "No further tools")
            }
            "tools/list" => {
                let mut tools = if self.testing {
                    tests_mcp::catalog()
                } else if self.browser_only {
                    json!({"tools":[]})
                } else {
                    catalog()
                };
                if self.browser.is_some() && !self.testing {
                    tools["tools"]
                        .as_array_mut()
                        .unwrap()
                        .extend(self.tools.catalog());
                }
                if stateless {
                    tools["resultType"] = json!("complete");
                    tools["ttlMs"] = json!(0);
                    tools["cacheScope"] = json!("private");
                }
                output.reply(id, tools)
            }
            "tools/call" => {
                if self.queue.len() + running.len() >= MAX_PENDING {
                    return output.error(id, -32000, "Too many pending tool calls");
                }
                if self.browser_only
                    && !params["name"]
                        .as_str()
                        .is_some_and(|n| n.starts_with("browser_"))
                {
                    return output.error(id, -32602, "expected a browser tool name");
                }
                // A direct call by name must not re-enable a tool
                // omitted from the negotiated catalog.
                if !self.testing
                    && self.browser.is_some()
                    && let Some(name) = params["name"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("browser_"))
                    && !self.tools.enabled(name)
                {
                    return output.error(id, -32602, "Browser tool disabled by the host");
                }
                match work(
                    &client,
                    params,
                    self.no_cursor,
                    self.browser.as_deref(),
                    self.testing,
                ) {
                    Ok(request) => {
                        if !stateless
                            && matches!(request, Work::Browser { .. })
                            && matches!(self.roots, Roots::Offered)
                        {
                            self.roots = output.roots()?;
                        }
                        self.queue.push_back(Call {
                            id,
                            stateless,
                            output,
                            request,
                            cancel: Cancellation::default(),
                        });
                        Ok(())
                    }
                    // The outer message describes the schema. The parser's
                    // source can quote arbitrary client arguments.
                    Err(e) => output.error(id, -32602, &e.to_string()),
                }
            }
            _ => output.error(id, -32601, "Method not found"),
        }
    }
}

/// A single computer retains the short-lived native capture resources.
/// Poll input while the native reader is working, so a cancellation can
/// suppress both queued work and delivery of an in-flight observation.
pub(super) async fn serve(
    home: PathBuf,
    no_cursor: bool,
    options: web::Options,
    mut transport: Transport,
) -> Result<()> {
    let enabled = options.browser.is_some();
    let gateway = web::Gateway::with_transport(home.clone(), options, &mut transport)?;
    if let Some(address) = transport.address()? {
        ensure!(
            enabled,
            "use --browser with --port. Desktop tools require stdio"
        );
        return Box::pin(http::serve(
            address,
            transport.allowed_hosts.as_deref(),
            &gateway,
            None,
        ))
        .await;
    }
    let computer = Computer::new(home)?;
    let result = drive(
        Input::Stdio(resident::input()?),
        Some(computer),
        no_cursor,
        enabled,
        &gateway,
        None,
    )
    .await;
    gateway.shutdown().await;
    result
}

// A test server has no desktop computer. Its only browsers belong to
// test workers, whose fixtures are released before the transport exits.
pub(super) async fn serve_tests(
    home: PathBuf,
    flags: tests_mcp::Flags,
    transport: Transport,
) -> Result<()> {
    let gateway = web::Gateway::new(home.clone(), web::Options::default())?;
    let address = transport.address()?;
    let tests = tests_mcp::Service::new(home, flags);
    if let Some(address) = address {
        return Box::pin(http::serve(
            address,
            transport.allowed_hosts.as_deref(),
            &gateway,
            Some(&tests),
        ))
        .await;
    }
    let result = Box::pin(drive(
        Input::Stdio(resident::input()?),
        None,
        false,
        false,
        &gateway,
        Some(&tests),
    ))
    .await;
    tests.shutdown().await;
    result
}

async fn drive(
    mut input: Input,
    computer: Option<Computer>,
    no_cursor: bool,
    browser: bool,
    gateway: &web::Gateway,
    tests: Option<&tests_mcp::Service>,
) -> Result<()> {
    let mut peer = gateway.clone();
    let mut server = Server {
        roots: if browser && gateway.requests_roots() {
            Roots::Offered
        } else {
            Roots::Off
        },
        no_cursor,
        browser: (browser || tests.is_some()).then(|| uuid::Uuid::new_v4().to_string()),
        testing: tests.is_some(),
        browser_only: browser && computer.is_none(),
        tools: gateway.tools.clone(),
        ..Server::default()
    };
    let mut active = Vec::<Active>::new();
    let mut futures = FuturesUnordered::new();
    loop {
        if let Roots::Received(roots) = &server.roots {
            peer.select_root(roots);
            server.roots = Roots::Off;
        }
        let deadline = match server.roots {
            Roots::Pending { until, .. } => Some(until),
            _ => None,
        };
        while let Some(index) = server.queue.iter().position(|call| {
            if deadline.is_some() && !call.stateless && matches!(call.request, Work::Browser { .. })
            {
                return false;
            }
            call.request.debugger()
                || !active
                    .iter()
                    .any(|other| other.owner.as_ref() == call.request.owner())
        }) {
            let call = server.queue.remove(index).unwrap();
            active.push(Active {
                id: call.id.clone(),
                cancel: call.cancel.clone(),
                owner: call.request.owner().cloned(),
            });
            let selected = if call.stateless { gateway } else { &peer };
            futures.push(Box::pin(execute(
                call,
                computer.as_ref(),
                selected.clone(),
                tests,
            )));
        }
        tokio::select! {
            line = input.read(active.is_empty()) => {
                let Some((line,output)) = line? else {
                    for call in active { call.cancel.cancel(); }
                    if tests.is_some() || browser {
                        // Let interrupted workers and pending browser calls
                        // return their fixtures before final shutdown.
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(6), async {
                            while futures.next().await.is_some() {}
                        }).await;
                    }
                    return Ok(())
                };
                server.receive(&line, &active, output)?;
            }
            Some((id, result, output)) = futures.next(), if !futures.is_empty() => {
                let index = active.iter().position(|a| a.id == id).unwrap();
                let current = active.swap_remove(index);
                if !current.cancel.is_cancelled() {
                    output.reply(id, result)?;
                }
                if browser && current.owner.is_some() { gateway.reap().await; }
            }
            _ = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                server.roots = Roots::Off;
            }
            _ = gateway.expire(), if browser => gateway.reap().await,
        }
    }
}

async fn execute(
    call: Call,
    computer: Option<&Computer>,
    gateway: web::Gateway,
    tests: Option<&tests_mcp::Service>,
) -> (Value, Value, Output) {
    let mut answer = match call.request {
        Work::Desktop(request) => content(
            computer
                .unwrap()
                .execute_cancellable(*request, &call.cancel)
                .await,
        ),
        Work::Test { owner, name, args } => {
            Box::pin(tests.unwrap().call(&owner, &name, args, &call.cancel)).await
        }
        Work::Browser { owner, name, args } => {
            // The browser pool is shared. Cancellation only consumes
            // the identity assigned to this invocation's interpreter.
            let result = tokio::select! {
                biased;
                _ = call.cancel.cancelled() => None,
                value = gateway.content(&owner, &name, args) => Some(value)
            };
            match result {
                Some(row) => row,
                None => {
                    if !matches!(name.as_str(), "resume" | "debug_status" | "sessions") {
                        gateway.release(&owner).await;
                    }
                    Value::Null
                }
            }
        }
    };
    if call.stateless {
        answer["resultType"] = json!("complete");
    }
    (call.id, answer, call.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_matches_the_exact_id_without_touching_other_work() -> Result<()> {
        let mut server = Server::default();
        let running = Cancellation::default();
        let current = json!(1);
        let queue = |id| Call {
            id,
            output: Output::Stdio,
            stateless: false,
            request: Work::Desktop(Box::new(
                Request::for_caller(Action::ListDisplays, Options::default(), String::new())
                    .unwrap(),
            )),
            cancel: Cancellation::default(),
        };
        server.queue.push_back(queue(json!("1")));
        server.queue.push_back(queue(json!(2)));
        for id in [json!("unknown"), json!("1"), json!(1)] {
            let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                               "params":{"requestId":id}});
            server.receive(
                &serde_json::to_vec(&cancel)?,
                &[Active {
                    id: current.clone(),
                    cancel: running.clone(),
                    owner: None,
                }],
                Output::Stdio,
            )?;
            assert_eq!(running.is_cancelled(), id == 1);
        }
        assert_eq!(server.queue.len(), 1);
        assert_eq!(server.queue[0].id, 2);
        Ok(())
    }

    #[test]
    fn task_identity_cannot_come_from_model_supplied_arguments() {
        for args in [
            json!({"caller":"a"}),
            json!({"threadId":"a"}),
            json!({"path":"screen.jpg"}),
            json!({"_meta":{"threadId":"a"}}),
            json!({"no_cursor":true}),
            json!({"region":[-1,0,3]}),
            json!({"region":[0,0,1,0]}),
        ] {
            assert!(
                request(
                    "codex-mcp-client",
                    json!({"name":"screenshot","arguments":args}),
                    false
                )
                .is_err()
            );
        }
        assert!(caller("codex-mcp-client", &json!({"threadId":""})).is_err());
        assert_eq!(caller("unknown", &json!({"threadId":"a"})).unwrap(), "");
        assert_eq!(
            caller("codex-mcp-client", &json!({"threadId":"a"})).unwrap(),
            "CODEX_THREAD_ID:a"
        );
    }
}
