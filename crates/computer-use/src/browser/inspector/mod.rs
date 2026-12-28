//! Native inspector transports. Juggler addresses a page by session. The
//! WebKit shell has a stable page proxy and a replaceable renderer behind
//! it. A command is bound to the renderer that received it. A replacement
//! never inherits an unresolved call, an object or an execution world.
mod commands;
mod cookies;
mod dom;
mod emulation;
mod events;
mod network;
mod recorder;
mod runtime;
mod screencast;
mod scripts;
#[cfg(windows)]
mod webkit_process;
mod webview;
mod worker;

use super::{Engine, Launch, pipe::Pipe, wire::Transport};
use anyhow::{Context, Result, bail, ensure};
pub(super) use cookies::cookie;
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

pub(super) struct Inspector {
    client: Client,
    #[cfg(not(windows))]
    input: mpsc::Receiver<Result<Value>>,
    #[cfg(windows)]
    input: webkit_process::Input,
    work: FuturesUnordered<BoxFuture<'static, Value>>,
    // Attachment effects arrive as a contiguous batch ending in resume.
    // Keep only this batch ordered, leaving user calls concurrent.
    startup: HashMap<String, oneshot::Receiver<()>>,
}

#[derive(Clone)]
struct Client {
    firefox: bool,
    webview: bool,
    renderer: Option<String>,
    proxy: Option<super::Proxy>,
    output: mpsc::Sender<Value>,
    #[cfg(windows)]
    launcher: Arc<webkit_process::Launcher>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    #[cfg(windows)]
    children: HashMap<u64, webkit_process::Child>,
    // Browser.enable consumes preferences once. Page operations only
    // clone the shared state handle, never the preference strings.
    user_prefs: Vec<Value>,
    sequence: u64,
    world_id: i64,
    // The map belongs to a single private pipe, never to a process-wide
    // registry. Small protocol IDs are routinely reused across browsers.
    pages: HashMap<String, Page>,
    pending: HashMap<u64, Pending>,
    events: VecDeque<Value>,
    contexts: std::collections::HashSet<String>,
    // WebKit supplies the filename after announcing the transfer.
    downloads: HashMap<String, Value>,
}

struct Pending {
    #[cfg(windows)]
    child: Option<u64>,
    session: String,
    renderer: String,
    reply: oneshot::Sender<Result<Value>>,
}

#[derive(Default)]
struct Page {
    native: String,
    // Stock Web Inspector offers only the document world. The native
    // shell keeps separate isolated worlds for every frame.
    view_dom: Option<dom::ViewDom>,
    navigation: Option<oneshot::Sender<Value>>,
    view_input: Option<(i64, String)>,
    // A dedicated worker has its own runtime and object table. Its
    // commands must go through the creating page and original renderer.
    worker: Option<worker::Owner>,
    workers: HashMap<String, String>,
    worker_sockets: HashMap<String, String>,
    context: String,
    target: String,
    opener: Option<String>,
    root: String,
    frames: BTreeMap<String, Value>,
    worlds: BTreeMap<i64, World>,
    // An input promise lives exactly as long as its isolated world.
    // Native execution context IDs can be reused after navigation.
    listeners: BTreeMap<i64, oneshot::Sender<()>>,
    objects: HashMap<String, (i64, String)>,
    network: network::Network,
    scripts: scripts::Scripts,
    overrides: BTreeMap<&'static str, (&'static str, Value)>,
    dialog: Option<String>,
    cast: screencast::Cast,
    cast_tail: Option<oneshot::Receiver<()>>,
    chooser: u64,
    paused: bool,
    provisional: HashMap<String, Vec<Value>>,
}

#[derive(Clone)]
struct World {
    raw: Value,
    frame: String,
    name: String,
}

impl Page {
    // The shared frame API names the top frame after its stable target.
    // Preserve the native ID for the inverse translation when navigating.
    fn frame(&self, raw: &str) -> String {
        if raw == self.root {
            self.native.clone()
        } else {
            raw.to_owned()
        }
    }
    fn raw_frame(&self, key: &str) -> Result<&str> {
        if key == self.native {
            ensure!(!self.root.is_empty(), "frame has no active document");
            Ok(&self.root)
        } else {
            self.frames
                .get_key_value(key)
                .map(|(k, _)| k.as_str())
                .context("frame detached")
        }
    }
    fn world(&self, frame: &str, name: &str) -> Result<i64> {
        let name = if self.view_dom.is_some() && name == "CyberHand" {
            ""
        } else {
            name
        };
        self.worlds
            .iter()
            .rev()
            .find(|(_, w)| w.frame == frame && w.name == name)
            .map(|(id, _)| *id)
            .context("frame has no active document")
    }
    fn clear(&mut self) {
        self.worlds.clear();
        if let Some(dom) = &mut self.view_dom {
            dom.reset();
        }
        self.view_input = None;
        self.listeners.clear();
        self.scripts.readers.clear();
        self.objects.clear();
    }
    fn remove_world(&mut self, id: i64) {
        self.worlds.remove(&id);
        if self
            .view_input
            .as_ref()
            .is_some_and(|(world, _)| *world == id)
        {
            self.view_input = None;
        }
        self.listeners.remove(&id);
        self.scripts.readers.retain(|(world, _), _| *world != id);
        self.objects.retain(|_, (world, _)| *world != id);
    }
}

// A WebKit renderer message is wrapped in an acknowledged proxy command.
// Both envelopes carry the same ID. A successful outer receipt never
// resolves the inner call, but a failed delivery must reject it promptly.
#[derive(Clone, Copy)]
enum Scope<'a> {
    Browser,
    Proxy(&'a str),
    Renderer(&'a str, &'a str),
}

impl Inspector {
    pub(super) fn new(pipe: Pipe, options: &Launch) -> Self {
        let state = Arc::new(Mutex::new(State {
            user_prefs: if options.browser == Engine::Firefox {
                commands::firefox_preferences(options)
            } else {
                vec![]
            },
            ..Default::default()
        }));
        #[cfg(windows)]
        let (launcher, input) = webkit_process::Input::new(options, pipe.input, Arc::clone(&state));
        Self {
            client: Client {
                firefox: options.browser == Engine::Firefox,
                webview: false,
                renderer: None,
                proxy: options.proxy.clone(),
                output: pipe.output,
                #[cfg(windows)]
                launcher,
                state,
            },
            #[cfg(not(windows))]
            input: pipe.input,
            #[cfg(windows)]
            input,
            work: FuturesUnordered::new(),
            startup: HashMap::new(),
        }
    }
    fn enqueue(&mut self, command: Value) -> Result<()> {
        ensure!(
            self.work.len() < 1024,
            "too many pending browser operations"
        );
        let mut client = self.client.clone();
        let session = command["sessionId"].as_str().unwrap_or_default();
        let method = command["method"].as_str().unwrap_or_default();
        if !client.firefox
            && !session.is_empty()
            && !matches!(
                method,
                "Inspector.provisional"
                    | "Page.startScreencast"
                    | "Page.stopScreencast"
                    | "Page.screencastFrameAck"
            )
        {
            client.renderer =
                client.state(|s| s.pages.get(session).map(|page| page.target.clone()));
        }
        let before = if matches!(
            method,
            "Inspector.readRecording"
                | "Inspector.readBinding"
                | "Inspector.startRecorder"
                | "Page.screencastFrameAck"
        ) {
            None
        } else {
            self.startup.remove(session)
        };
        let after = if method == "Inspector.initialize"
            || (before.is_some() && method != "Runtime.runIfWaitingForDebugger")
        {
            let (tx, rx) = oneshot::channel();
            self.startup.insert(session.to_owned(), rx);
            Some(tx)
        } else {
            None
        };
        // Cancellation can enqueue a stop and a new start while the
        // previous generation is still waiting for its native reply.
        // Serialize only the transitions of this proxy. Frame acks must
        // still be able to run during startup and while stopping.
        let cast = if matches!(method, "Page.startScreencast" | "Page.stopScreencast") {
            client.state(|s| {
                s.pages.get_mut(session).map(|page| {
                    let (tx, rx) = oneshot::channel();
                    (page.cast_tail.replace(rx), tx)
                })
            })
        } else {
            None
        };
        self.work.push(Box::pin(async move {
            if let Some(before) = before {
                let _ = before.await;
            }
            let cast_ready = if let Some((previous, ready)) = cast {
                if let Some(wait) = previous {
                    let _ = wait.await;
                }
                Some(ready)
            } else {
                None
            };
            let id = &command["id"];
            let method = command["method"].as_str().unwrap_or_default();
            let session = command["sessionId"].as_str().unwrap_or_default();
            let result = client.command(session, method, &command["params"]).await;
            drop(cast_ready);
            drop(after);
            match result {
                Ok(result) => json!({"id":id,"result":result}),
                Err(error) => json!({"id":id,"error":{"message":format!("{error:#}")}}),
            }
        }));
        Ok(())
    }
}

impl Transport for Inspector {
    async fn receive(&mut self) -> Result<Option<Value>> {
        loop {
            if let Some(event) = self.client.state(|s| s.events.pop_front()) {
                if matches!(
                    event["method"].as_str(),
                    Some(
                        "Inspector.readRecording"
                            | "Inspector.readBinding"
                            | "Inspector.startRecorder"
                    )
                ) {
                    self.enqueue(event)?;
                    continue;
                }
                return Ok(Some(event));
            }
            // Poll native calls and events together. An outstanding eval,
            // route or dialog must not hold up input from the same page.
            tokio::select! {
                biased;
                Some(reply) = self.work.next(), if !self.work.is_empty() => {
                    if !reply["id"].is_null() { return Ok(Some(reply)); }
                    if let Some(error)=reply.get("error") { bail!("initializing browser target: {}",error["message"]) }
                }
                value = self.input.recv() => {
                    let Some(value) = value else { return Ok(None) };
                    let action = self.client.receive(value?)?;
                    if let Some(action)=action { self.enqueue(action)? }
                }
            }
        }
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        self.enqueue(command)
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    async fn close(&mut self) {}
}

impl Client {
    fn state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }
    fn page<T>(&self, sid: &str, f: impl FnOnce(&mut Page) -> Result<T>) -> Result<T> {
        self.state(|s| {
            let page = s.pages.get_mut(sid).context("browser tab closed")?;
            // An async operation may yield while resolving a receiver.
            // Never continue that operation in a replacement renderer.
            ensure!(
                self.renderer
                    .as_ref()
                    .is_none_or(|target| target == &page.target),
                "Execution context was destroyed."
            );
            f(page)
        })
    }
    async fn send(&self, scope: Scope<'_>, method: &str, params: Value) -> Result<Value> {
        self.request(scope, method, params, None).await
    }

    // Waiting for a trusted interaction has no fixed duration. The
    // isolated document owns that wait and cancels it when removed.
    async fn request(
        &self,
        scope: Scope<'_>,
        method: &str,
        params: Value,
        stop: Option<oneshot::Receiver<()>>,
    ) -> Result<Value> {
        if self.webview {
            match scope {
                Scope::Browser => ensure!(
                    method == "Inspector.connect",
                    "{method} needs the WebKit browser process"
                ),
                Scope::Proxy(_) => ensure!(
                    method.starts_with("Target.") || method == "Inspector.disconnect",
                    "{method} needs the WebKit browser process"
                ),
                Scope::Renderer(..) => {}
            }
        }
        let (tx, rx) = oneshot::channel();
        let (session, renderer) = match scope {
            Scope::Browser => ("", ""),
            Scope::Proxy(sid) => (sid, ""),
            Scope::Renderer(sid, target) => (sid, target),
        };
        let (id, mut data, owner) = self.state(|s| -> Result<_> {
            let owner = match scope {
                Scope::Renderer(..) => s
                    .pages
                    .get(session)
                    .context("browser target closed")?
                    .worker
                    .clone(),
                _ => None,
            };
            s.sequence = s
                .sequence
                .checked_add(1)
                .context("inspector sequence exhausted")?;
            let id = s.sequence;
            if s.pending.len() >= 1024 {
                s.pending.retain(|_, p| !p.reply.is_closed());
                ensure!(
                    s.pending.len() < 1024,
                    "too many pending inspector commands"
                );
            }
            s.pending.insert(
                id,
                Pending {
                    #[cfg(windows)]
                    child: None,
                    session: session.into(),
                    renderer: renderer.into(),
                    reply: tx,
                },
            );
            Ok((id, json!({"id":id,"method":method,"params":params}), owner))
        })?;
        let session = if let Some(owner) = &owner {
            data = owner.wrap(id, data, self.firefox)?;
            &owner.parent
        } else {
            session
        };
        if !session.is_empty() {
            if self.firefox {
                data["sessionId"] = json!(session)
            } else {
                if !renderer.is_empty() {
                    data = json!({"id":id,"method":"Target.sendMessageToTarget","params":{
                        "targetId":renderer,"message":serde_json::to_string(&data)?
                    }});
                }
                data["pageProxyId"] = json!(session)
            }
        }
        let reply = async {
            #[cfg(windows)]
            let output = self.destination(id, &mut data)?;
            #[cfg(not(windows))]
            let output = &self.output;
            output
                .send(data)
                .await
                .map_err(|_| anyhow::anyhow!("browser pipe closed"))?;
            rx.await.context("inspector disconnected")?
        };
        let result = if let Some(stop) = stop {
            tokio::select! {result=reply=>result,_=stop=>Ok(Value::Null)}
        } else {
            tokio::time::timeout(Duration::from_secs(60), reply)
                .await
                .context("inspector command timed out")
                .and_then(|reply| reply)
        };
        self.state(|s| s.pending.remove(&id));
        result.with_context(|| method.to_owned())
    }
    async fn root(&self, method: &str, params: Value) -> Result<Value> {
        self.send(Scope::Browser, method, params).await
    }
    async fn proxy(&self, sid: &str, method: &str, params: Value) -> Result<Value> {
        self.send(Scope::Proxy(sid), method, params).await
    }
    async fn render(&self, sid: &str, method: &str, params: Value) -> Result<Value> {
        let target = self.page(sid, |p| Ok(p.target.clone()))?;
        self.send(Scope::Renderer(sid, &target), method, params)
            .await
    }
}

fn fields(source: &Value, keys: &[&str]) -> Value {
    let mut out = json!({});
    for key in keys {
        if let Some(value) = source.get(key) {
            out[key] = value.clone()
        }
    }
    out
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .with_context(|| format!("inspector message missing {key}"))
}
