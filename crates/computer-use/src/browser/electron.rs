//! Electron exposes two independent inspectors. The Chromium connection
//! controls renderer pages. Only the owning app keeps the main process
//! connection, and only a host grant exposes evaluation there to a script.
use super::{
    Browser, Tab,
    actions::text,
    handles::argument,
    launch::Process,
    value,
    wire::{Transport, Wire},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::ChildStderr, time::timeout};
use uuid::Uuid;

/// A trusted, user-installed Electron application, not a generic browser
/// channel. The host fixes the executable, arguments and environment.
/// The runtime receives a new private user data directory for every
/// launch. Main-process evaluation carries the application's OS authority.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElectronLaunch {
    pub executable_path: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Enable main-process evaluation, BrowserWindow handles and console
    /// events. By default the inspector is private to lifecycle management.
    #[serde(default)]
    pub allow_main_process: bool,
    /// Startup deadline in milliseconds. Defaults to 30 seconds.
    #[serde(default)]
    pub timeout: Option<u64>,
}

// Once the app has decided to exit, Node waits until its inspector
// goes away. A passive browser and an in-flight command both have to
// release it without requiring a second request from the controller.
struct Inspector<T>(T);
impl<T: Transport> Transport for Inspector<T> {
    async fn receive(&mut self) -> Result<Option<Value>> {
        let frame = self.0.receive().await?;
        if frame
            .as_ref()
            .is_some_and(|v| v["method"] == "NodeRuntime.waitingForDisconnect")
        {
            self.0.close().await;
            return Ok(None);
        }
        Ok(frame)
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        self.0.send(command).await
    }
    async fn flush(&mut self) -> Result<()> {
        self.0.flush().await
    }
    async fn close(&mut self) {
        self.0.close().await
    }
}

// Only the trusted local driver may share this inspector with its
// own application channel. A regular browser view never inherits it.
#[derive(Clone)]
pub(super) struct Main {
    pub(super) node: Wire,
    module: String,
    granted: bool,
    // Never export native IDs to an interpreter. The owner is scoped to
    // this launch and the renderer has a separate handle store.
    handles: Arc<Mutex<HashMap<Uuid, Value>>>,
}

// Inspect only the two startup announcements from this child's stderr.
// An application can print arbitrary text. Never treat a hostname, query
// string or non-local inspector URL as an instruction to connect.
fn endpoint(line: &[u8], prefix: &str, path: &str) -> Option<String> {
    let text = std::str::from_utf8(line)
        .ok()?
        .trim()
        .strip_prefix(prefix)?;
    let addr = text.strip_prefix("ws://127.0.0.1:")?;
    let (port, tail) = addr.split_once('/')?;
    let port = port.parse::<u16>().ok().filter(|n| *n > 0)?;
    let id = Uuid::parse_str(tail.strip_prefix(path)?).ok()?;
    Some(format!("ws://127.0.0.1:{port}/{path}{id}"))
}

async fn endpoints(mut stderr: ChildStderr) -> Result<(String, String)> {
    let mut main = None;
    let mut chrome = None;
    let mut row = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = stderr.read(&mut chunk).await?;
        ensure!(
            n > 0,
            "Electron exited before both inspectors opened. Check the executable, app arguments and inspector fuse"
        );
        for &byte in &chunk[..n] {
            if byte != b'\n' {
                if row.len() < 4096 {
                    row.push(byte)
                }
                continue;
            }
            if main.is_none() {
                main = endpoint(&row, "Debugger listening on ", "");
            }
            if chrome.is_none() {
                chrome = endpoint(&row, "DevTools listening on ", "devtools/browser/");
            }
            row.clear();
            if let (Some(main), Some(chrome)) = (&main, &chrome) {
                // Continue draining without storing application logs.
                // The pipe reaches EOF when the owned process exits.
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
                });
                return Ok((main.clone(), chrome.clone()));
            }
        }
    }
}

impl Browser {
    /// Start an application and control its windows as regular pages.
    /// No application module or command is executed in the embedding
    /// process. Use [Self::first_electron_window] for a delayed first page.
    pub async fn launch_electron(options: ElectronLaunch) -> Result<Self> {
        let deadline = options.timeout.unwrap_or(30_000);
        let launch = async {
            let (process, stderr) = Process::electron(&options)?;
            let pid = process.leader.id().context("Electron child exited")?;
            let (inspect, cdp) = endpoints(stderr).await?;
            let (main, renderer) = tokio::try_join!(
                tokio_tungstenite::connect_async(inspect),
                tokio_tungstenite::connect_async(cdp)
            )?;
            let node = Wire::start(Inspector(main.0));
            let renderer = Wire::websocket(renderer.0);
            // Bind both inspectors to the actual child before enabling
            // auto-attachment or acquiring any remote object handles.
            let identity = node
                .call(
                    "",
                    "Runtime.evaluate",
                    json!({"expression":"process.pid","returnByValue":true}),
                )
                .await?;
            ensure!(
                value(identity)? == pid,
                "unexpected Electron inspector process"
            );
            let processes = renderer
                .call("", "SystemInfo.getProcessInfo", json!({}))
                .await?;
            ensure!(
                processes["processInfo"].as_array().is_some_and(|list| list
                    .iter()
                    .any(|p| p["type"] == "browser" && p["id"] == pid)),
                "unexpected Electron browser process"
            );
            node.call(
                "",
                "NodeRuntime.notifyWhenWaitingForDisconnect",
                json!({"enabled":true}),
            )
            .await?;
            let module=node.call("","Runtime.evaluate",json!({
                "expression":"(typeof require === 'function' ? require : process.getBuiltinModule('module').createRequire(process.execPath))('electron')",
                "objectGroup":"application",
            })).await?;
            let module = module["result"]["objectId"]
                .as_str()
                .filter(|_| module.get("exceptionDetails").is_none())
                .context("Electron main module unavailable")?
                .to_owned();
            if options.allow_main_process {
                node.call("", "Runtime.enable", json!({})).await?;
            }
            let mut browser = Self::from_cdp(renderer, true, None).await?;
            browser.process = Some(process);
            browser.electron = Some(Box::new(Main {
                node,
                module,
                granted: options.allow_main_process,
                handles: Default::default(),
            }));
            browser.init_downloads("").await?;
            Ok::<_, anyhow::Error>(browser)
        };
        if deadline == 0 {
            return launch.await;
        }
        timeout(Duration::from_millis(deadline), launch)
            .await
            .context("Electron startup timed out")?
    }

    /// Return the first still-open application window without creating
    /// an about:blank tab. Zero waits until a window opens or the app exits.
    pub async fn first_electron_window(&self, deadline: Duration) -> Result<Tab> {
        ensure!(self.electron.is_some(), "expected an Electron application");
        let waiting = self.wire.wait(|s| {
            s.targets
                .iter()
                .find(|t| t.info.kind == "page" && !t.storage_document)
                .map(|t| t.info.clone())
        });
        if deadline.is_zero() {
            return waiting.await;
        }
        timeout(deadline, waiting)
            .await
            .context("timed out waiting for an Electron window")?
    }

    /// Run a trusted function in the main inspector as
    /// `(electron, arg) => jsonValue`. This can call privileged APIs.
    pub async fn electron_evaluate(&self, function: &str, arg: Value) -> Result<Value> {
        let app = self
            .electron
            .as_ref()
            .context("expected an Electron application")?;
        ensure!(
            app.granted,
            "main-process evaluation requires allowMainProcess"
        );
        let source = format!("function(arg){{return ({function}\n)(this,arg)}}");
        value(app.call(&source, vec![json!({"value":arg})], false).await?)
    }

    pub(super) async fn electron_command(&mut self, action: &str, p: &Value) -> Result<Value> {
        let target = if action == "electron-window" {
            let page = self.page(Some(text(p, "tab")?))?;
            Some(page.attached(|t| t.native.clone())?)
        } else {
            None
        };
        let app = self
            .electron
            .as_mut()
            .context("expected an Electron application")?;
        let events = action == "electron-events";
        let work = async {
            if events {
                let after = p["after"].as_u64();
                let wait_ms = p["waitMs"].as_u64().unwrap_or_default().min(200);
                let cursor = self.wire.state(|s| s.sequence);
                if let Some(after) = after
                    && wait_ms > 0
                {
                    let _ = timeout(Duration::from_millis(wait_ms), async {
                        tokio::select! {
                            _=self.wire.wait(|s|(s.sequence>cursor).then_some(()))=>{},
                            _=app.node.wait(|s|(s.sequence>after).then_some(()))=>{},
                        }
                    })
                    .await;
                }
                let (sequence, logs) = app.console(after, p["console"] == true)?;
                let closed = app.node.state(|s| s.disconnected.is_some())
                    || self.wire.state(|s| s.disconnected.is_some());
                let windows = self.wire.state(|s| {
                    s.targets
                        .iter()
                        .filter(|t| t.info.kind == "page" && !t.storage_document)
                        .map(|t| t.info.id.clone())
                        .collect::<Vec<_>>()
                });
                return Ok(
                    json!({"after":sequence,"messages":logs,"windows":windows,"closed":closed}),
                );
            }
            ensure!(
                app.granted,
                "main-process evaluation requires allowMainProcess"
            );
            if let Some(target) = target {
                let result=app.call("function(id){const contents=this.webContents.fromDevToolsTargetId(id); const win=contents && this.BrowserWindow.fromWebContents(contents); if(!win)throw Error('No BrowserWindow for page');return win}",
                    vec![json!({"value":target})],true).await?;
                return app.remember(&result["result"]);
            }
            app.evaluate(action, p).await
        };
        let ms = p["timeout"].as_u64().unwrap_or(30_000);
        if ms == 0 {
            return work.await;
        }
        timeout(Duration::from_millis(ms), work)
            .await
            .context("Electron command timed out")?
    }
}

impl Main {
    // Close the WebContents directly so a navigation racing with a
    // close request does not pin a renderer on Target.closeTarget.
    pub(super) async fn close_contents(&self, id: &str, unload: bool) -> Result<()> {
        let source = "function(id,unload){
            const page=this.webContents.fromDevToolsTargetId(id);
            if(page&&!page.isDestroyed())page.close({waitForBeforeUnload:unload});
        }";
        let result = self
            .call(
                source,
                vec![json!({"value":id}), json!({"value":unload})],
                false,
            )
            .await;
        if self.node.state(|s| s.disconnected.is_none()) {
            result?;
        }
        Ok(())
    }

    pub(super) async fn quit(&self) {
        // Queue quit after acknowledging the command, then detach so
        // the Node runtime doesn't block waiting for a debugger.
        let _ = timeout(
            Duration::from_secs(2),
            self.call(
                "function(){ setImmediate(() => this.app.quit()) }",
                vec![],
                false,
            ),
        )
        .await;
    }

    async fn call(&self, source: &str, args: Vec<Value>, remote: bool) -> Result<Value> {
        let response = self
            .node
            .protocol_call(
                "",
                "Runtime.callFunctionOn",
                json!({
                    "objectId":self.module,"functionDeclaration":source,"arguments":args,
                    "awaitPromise":true,"returnByValue":!remote,"objectGroup":"application"
                }),
            )
            .await?;
        if response.get("exceptionDetails").is_some() {
            return value(response);
        }
        Ok(response)
    }

    // Snapshot a bounded number of messages first. Converting arguments
    // to real handles outside the inspector lock keeps its reader free.
    pub(super) fn console(
        &mut self,
        after: Option<u64>,
        capture: bool,
    ) -> Result<(u64, Vec<Value>)> {
        let (cursor, events) = self.node.state(|s| {
            let Some(after) = after.filter(|_| self.granted && capture) else {
                return (s.sequence, vec![]);
            };
            let mut messages = Vec::new();
            let mut bytes = 0;
            for (index, entry) in &s.history {
                if *index <= after || entry["method"] != "Runtime.consoleAPICalled" {
                    continue;
                }
                let p = &entry["params"];
                bytes += p.to_string().len();
                if !messages.is_empty() && (messages.len() >= 64 || bytes > 256 << 10) {
                    return (index - 1, messages);
                }
                messages.push(p.clone());
            }
            (s.sequence, messages)
        });
        let mut messages = vec![];
        for p in events {
            let mut args = vec![];
            let mut labels = vec![];
            for arg in p["args"].as_array().into_iter().flatten().take(64) {
                let label = arg["value"]
                    .as_str()
                    .or_else(|| arg["description"].as_str())
                    .or_else(|| arg["unserializableValue"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if arg["type"] == "undefined" {
                            "undefined".into()
                        } else {
                            arg["value"].to_string()
                        }
                    });
                labels.push(label);
                args.push(self.remember(arg)?);
            }
            let frame = &p["stackTrace"]["callFrames"][0];
            messages.push(json!({"type":p["type"],"text":labels.join(" "),"args":args,
                "location":{"url":frame["url"].as_str().unwrap_or_default(),"lineNumber":frame["lineNumber"].as_u64().unwrap_or_default(),
                "columnNumber":frame["columnNumber"].as_u64().unwrap_or_default()},"timestamp":p["timestamp"]}));
        }
        Ok((cursor, messages))
    }

    fn remember(&mut self, object: &Value) -> Result<Value> {
        ensure!(object.is_object(), "missing Electron evaluation result");
        let mut handles = self.handles.lock().unwrap();
        ensure!(handles.len() < 1024, "dispose unused Electron handles");
        let key = Uuid::new_v4();
        handles.insert(key, argument(object));
        Ok(
            json!({"id":key.to_string(),"type":object.get("subtype").unwrap_or(&object["type"]),
            "preview":object.get("unserializableValue").or_else(||object.get("value")).filter(|v|v.to_string().len()<=256)}),
        )
    }

    fn handle(&self, id: &Value) -> Result<Value> {
        let id = Uuid::parse_str(id.as_str().context("expected Electron handle")?)?;
        self.handles
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .context("unknown, disposed or foreign Electron handle")
    }

    async fn evaluate(&mut self, action: &str, p: &Value) -> Result<Value> {
        let owner = p.get("handle").map(|id| self.handle(id)).transpose()?;
        let (source, args, remote) = match action {
            "electron-handle-dispose" => {
                let id = Uuid::parse_str(text(p, "handle")?)?;
                let entry = self.handles.lock().unwrap().remove(&id);
                if let Some(arg) = entry
                    && let Some(object) = arg.get("objectId")
                {
                    self.node
                        .call("", "Runtime.releaseObject", json!({"objectId":object}))
                        .await?;
                }
                return Ok(Value::Null);
            }
            "electron-handle-properties" => {
                let arg = owner.context("expected Electron handle")?;
                let Some(id) = arg.get("objectId") else {
                    return Ok(json!([]));
                };
                let data = self
                    .node
                    .call(
                        "",
                        "Runtime.getProperties",
                        json!({"objectId":id,"ownProperties":true}),
                    )
                    .await?;
                let mut items = Vec::new();
                for entry in data["result"]
                    .as_array()
                    .context("missing Electron properties")?
                {
                    if entry["enumerable"] == true
                        && let Some(v) = entry.get("value")
                    {
                        let handle = self.remember(v)?;
                        items.push(json!([entry["name"], handle]));
                    }
                }
                return Ok(Value::Array(items));
            }
            "electron-handle-property" => (
                "function(object,key){return object[key]}".to_string(),
                vec![
                    owner.context("expected Electron handle")?,
                    json!({"value":text(p,"name")?}),
                ],
                true,
            ),
            "electron-handle-json" => (
                include_str!("return.js").to_owned(),
                vec![owner.context("expected Electron handle")?],
                false,
            ),
            "electron-handle-eval" => {
                let code = text(p, "code")?;
                let remote = p["remote"] == true;
                let mut args = vec![
                    owner.unwrap_or_else(|| json!({"objectId":self.module})),
                    json!({"value":p["arg"]}),
                ];
                for id in p["handles"].as_array().into_iter().flatten() {
                    args.push(self.handle(id)?)
                }
                // A string evaluates as a script. A function receives the
                // Electron module (or receiver) followed by one argument.
                let call = if p["expression"] == true {
                    args.push(json!({"value":code}));
                    "(0,eval)(refs.pop())".to_owned()
                } else {
                    format!(
                        "({code}\n)(receiver,({})(input,refs))",
                        include_str!("argument.js")
                    )
                };
                let expression = if remote {
                    call
                } else {
                    format!("({})(await {call})", include_str!("return.js"))
                };
                (
                    format!("async function(receiver,input,...refs){{return {expression}}}"),
                    args,
                    remote,
                )
            }
            _ => bail!("unknown Electron operation"),
        };
        let result = self.call(&source, args, remote).await?;
        if remote {
            self.remember(&result["result"])
        } else {
            value(result)
        }
    }
}
