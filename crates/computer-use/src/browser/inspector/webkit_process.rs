//! On Windows the WebKit shell can apply the last context's curl proxy
//! to already open pages. Keep a proxied nonpersistent store in its own
//! shell. Only the outer Playwright protocol contains process-local page
//! and context IDs. Renderer payloads and user values stay untouched.
use super::{Client, Engine, Launch, Pipe, State, text};
use crate::browser::{
    launch::{self, Leader},
    pipe,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};

type Event = (u64, Option<Value>);

pub(super) struct Launcher {
    executable: Option<PathBuf>,
    headed: bool,
    settings: std::collections::BTreeMap<String, launch::BrowserPreference>,
    args: Vec<String>,
    env: std::collections::BTreeMap<String, String>,
    events: mpsc::Sender<Event>,
}
pub(super) struct Input {
    main: mpsc::Receiver<Result<Value>>,
    children: mpsc::Receiver<Event>,
    state: Arc<Mutex<State>>,
}
pub(super) struct Child {
    output: mpsc::Sender<Value>,
    leader: Leader,
    downloads: HashSet<String>,
    context: String,
}

pub(super) fn owner(value: &Value) -> Option<u64> {
    value
        .as_str()?
        .strip_prefix("wk/")?
        .split_once('/')?
        .0
        .parse()
        .ok()
}

fn qualify(data: &mut Value, key: &str, child: u64) {
    if let Some(value) = data.get_mut(key)
        && let Some(raw) = value.as_str()
    {
        *value = json!(format!("wk/{child}/{raw}"));
    }
}

impl Input {
    pub(super) fn new(
        options: &Launch,
        main: mpsc::Receiver<Result<Value>>,
        state: Arc<Mutex<State>>,
    ) -> (Arc<Launcher>, Self) {
        let (events, children) = mpsc::channel(16);
        (
            Arc::new(Launcher {
                executable: options.executable.clone(),
                headed: options.headed,
                settings: options.webkit_settings.clone(),
                args: options.args.clone(),
                env: options.env.clone(),
                events,
            }),
            Self {
                main,
                children,
                state,
            },
        )
    }

    pub(super) async fn recv(&mut self) -> Option<Result<Value>> {
        loop {
            let (id, value) = tokio::select! {
                msg=self.main.recv()=>return msg,
                child=self.children.recv()=>child?,
            };
            let mut s = self.state.lock().unwrap();
            let Some(peer) = s.children.get_mut(&id) else {
                continue;
            };
            let Some(mut message) = value else {
                // Retire only this peer. A no-op acknowledgement wakes
                // the inspector so it can drain the queued detach events.
                s.remove_child(id);
                return Some(Ok(json!({"id":0})));
            };
            qualify(&mut message, "pageProxyId", id);
            if let Some(method) = message["method"]
                .as_str()
                .filter(|m| m.starts_with("Playwright."))
            {
                if let Some(guid) = message["params"]["uuid"].as_str() {
                    match method {
                        "Playwright.downloadCreated" => {
                            peer.downloads.insert(guid.to_owned());
                        }
                        "Playwright.downloadFinished" => {
                            peer.downloads.remove(guid);
                        }
                        _ => {}
                    }
                }
                for key in ["pageProxyId", "browserContextId", "openerId"] {
                    qualify(&mut message["params"], key, id);
                }
            } else if let Some(result) = message.get_mut("result") {
                qualify(result, "pageProxyId", id);
            }
            return Some(Ok(message));
        }
    }
}

impl State {
    fn remove_child(&mut self, id: u64) -> Option<Child> {
        let peer = self.children.remove(&id)?;
        self.contexts.remove(&peer.context);
        let tabs: Vec<_> = self
            .pages
            .iter()
            .filter(|(_, p)| p.context == peer.context)
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in tabs {
            self.detach(&sid)
        }
        self.pending.retain(|_, p| p.child != Some(id));
        self.downloads
            .retain(|guid, _| !peer.downloads.contains(guid));
        Some(peer)
    }
}

impl Launcher {
    // No startup page or persistent profile is needed for the private
    // context. Reuse the normal environment filter and Windows job.
    fn start(&self) -> Result<(Leader, Pipe)> {
        let exe = match &self.executable {
            Some(path) => path.clone(),
            None => Engine::WebKit.executable()?,
        };
        let mut cmd = launch::command(&exe)?;
        cmd.args(["--inspector-pipe", "--no-startup-window"]);
        launch::webkit_settings(&mut cmd, &self.settings)?;
        // Separate profile processes need the same paint source as
        // the initial view for pages with fixed-position content.
        #[cfg(windows)]
        cmd.arg("--disable-accelerated-compositing");
        if !self.headed {
            cmd.arg("--headless");
        }
        cmd.args(&self.args).envs(&self.env);
        pipe::spawn(&mut cmd)
    }
}

// The shell cannot publish a page before creation of its only context.
// Finish both startup commands before publishing the output channel.
async fn initialize(pipe: &mut Pipe, options: Value) -> Result<String> {
    for (id, method, params) in [
        (1, "Playwright.enable", json!({})),
        (2, "Playwright.createContext", options),
    ] {
        pipe.output
            .send(json!({"id":id,"method":method,"params":params}))
            .await
            .map_err(|_| anyhow::anyhow!("WebKit context pipe closed"))?;
        loop {
            let reply = pipe
                .input
                .recv()
                .await
                .context("WebKit context disconnected")??;
            if reply["id"] != id {
                continue;
            }
            ensure!(
                reply.get("error").is_none(),
                "WebKit {method}: {}",
                reply["error"]["message"]
            );
            if id == 2 {
                return Ok(text(&reply["result"], "browserContextId")?.to_owned());
            }
            break;
        }
    }
    unreachable!()
}

impl Child {
    async fn close(mut self) {
        let _ = timeout(Duration::from_secs(3), async {
            let _ = self
                .output
                .send(json!({"id":0,"method":"Playwright.close","params":{}}))
                .await;
            let _ = self.leader.wait().await;
        })
        .await;
    }
}

impl Client {
    pub(super) async fn isolated_context(&self, options: Value) -> Result<Value> {
        let id = self.state(|s| -> Result<u64> {
            ensure!(
                s.children.len() < 64,
                "close unused WebKit proxy contexts first"
            );
            s.sequence = s
                .sequence
                .checked_add(1)
                .context("inspector sequence exhausted")?;
            Ok(s.sequence)
        })?;
        let launcher = self.launcher.clone();
        let (leader, mut pipe) = tokio::task::spawn_blocking(move || launcher.start()).await??;
        let raw = timeout(Duration::from_secs(20), initialize(&mut pipe, options))
            .await
            .context("WebKit context did not initialize")??;
        let context = format!("wk/{id}/{raw}");
        let events = self.launcher.events.clone();
        self.state(|s| {
            s.contexts.insert(context.clone());
            s.children.insert(
                id,
                Child {
                    leader,
                    output: pipe.output,
                    context: context.clone(),
                    downloads: HashSet::new(),
                },
            );
        });
        tokio::spawn(async move {
            while let Some(Ok(msg)) = pipe.input.recv().await {
                if events.send((id, Some(msg))).await.is_err() {
                    return;
                }
            }
            let _ = events.send((id, None)).await;
        });
        Ok(json!({"browserContextId":context}))
    }

    pub(super) fn destination(&self, id: u64, data: &mut Value) -> Result<mpsc::Sender<Value>> {
        if self.firefox {
            return Ok(self.output.clone());
        }
        // Strip only the native envelope selected by the host. A stale
        // child ID must never fall through to the primary browser.
        let key = if data.get("pageProxyId").is_some() {
            "/pageProxyId"
        } else if data["params"].get("pageProxyId").is_some() {
            "/params/pageProxyId"
        } else {
            "/params/browserContextId"
        };
        let peer = data.pointer(key).and_then(owner);
        let peer = if data["method"] == "Playwright.cancelDownload" {
            let guid = text(&data["params"], "uuid")?;
            self.state(|s| {
                s.children
                    .iter()
                    .find_map(|(id, child)| child.downloads.contains(guid).then_some(*id))
            })
        } else {
            peer
        };
        let Some(peer) = peer else {
            return Ok(self.output.clone());
        };
        if let Some(raw) = data.pointer_mut(key) {
            *raw = json!(raw.as_str().unwrap().splitn(3, '/').nth(2).unwrap());
        }
        self.state(|s| {
            let peer_channel = &s
                .children
                .get(&peer)
                .context("WebKit context closed")?
                .output;
            s.pending
                .get_mut(&id)
                .context("inspector call retired")?
                .child = Some(peer);
            Ok(peer_channel.clone())
        })
    }

    pub(super) async fn close_isolated(&self, id: u64, params: Value) -> Result<Value> {
        if !self.state(|s| s.children.contains_key(&id)) {
            return Ok(json!({}));
        }
        let result = self.root("Playwright.deleteContext", params).await?;
        if let Some(peer) = self.state(|s| s.remove_child(id)) {
            peer.close().await;
        }
        Ok(result)
    }

    pub(super) async fn close_children(&self) {
        let children = self.state(|s| std::mem::take(&mut s.children));
        futures_util::future::join_all(children.into_values().map(Child::close)).await;
    }
}
