//! A custom inspector lives in one script, so a browser command cannot
//! block the interpreter while waiting for that same script to reply.
//! Park the *original* operation between turns, including during attach.
//! A ticket resumes exactly one turn. Neither input nor uploads replay.
use super::{Access, Browser, Controller, Engine, Pool, profile::Profile, session_name};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{CdpOptions, CdpTransport};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, pin::Pin, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

pub(super) struct Stream {
    run: Uuid,
    commands: mpsc::Sender<Value>,
    events: mpsc::Receiver<Value>,
}

impl CdpTransport for Stream {
    async fn receive(&mut self) -> Result<Option<Value>> {
        Ok(self.events.recv().await)
    }
    async fn send(&mut self, command: Value) -> Result<()> {
        self.commands
            .send(command)
            .await
            .context("script transport closed")
    }
    async fn flush(&mut self) -> Result<()> {
        Ok(())
    }
    async fn close(&mut self) {}
}

impl Stream {
    pub(super) fn run(&self) -> Uuid {
        self.run
    }

    pub(super) async fn attach(self, profile: &Profile, p: &Value) -> Result<Browser> {
        // A script can supply protocol messages, never a grant to share
        // host paths or a reason to disclose a preset's private headers.
        ensure!(
            profile.is_local != Some(true)
                && profile.launch.profile.is_none()
                && profile.electron.is_none()
                && [
                    "preset",
                    "headers",
                    "endpointURL",
                    "wsEndpoint",
                    "extension"
                ]
                .iter()
                .all(|key| p.get(key).is_none()),
            "a script transport cannot use a host endpoint, preset, headers or local files"
        );
        let ms = p
            .get("timeout")
            .map(|v| v.as_u64().context("invalid connection timeout"))
            .transpose()?
            .unwrap_or(30_000);
        let options = CdpOptions {
            timeout: Duration::from_millis(if ms == 0 { 300_000 } else { ms.min(300_000) }),
            artifacts: profile.launch.artifacts.clone(),
            no_defaults: profile.no_defaults,
            ..Default::default()
        };
        match profile.launch.browser {
            Engine::Chromium => Browser::connect_cdp_transport(self, options).await,
            Engine::WebKit => Browser::connect_webkit_transport(self, options).await,
            _ => bail!("expected a Chromium or WebKit transport"),
        }
    }
}

type Operation = Pin<Box<dyn Future<Output = Result<Value>>>>;
struct Pending {
    action: String,
    ticket: Uuid,
    operation: Operation,
}

struct Port {
    owner: String,
    name: String,
    run: Uuid,
    browser: Option<String>,
    pending: Option<Pending>,
    commands: mpsc::Receiver<Value>,
    events: mpsc::Sender<Value>,
}

#[derive(Default)]
pub(super) struct Store(BTreeMap<Uuid, Port>);

impl Store {
    // Drop suspended operations before waiting on a session mutex.
    // A cancelled attachment may not have published a browser ID yet.
    pub(super) fn release(&mut self, owner: &Controller, run: Option<Uuid>) {
        self.0
            .retain(|_, port| port.owner != owner.key || run.is_some_and(|id| id != port.run));
    }

    pub(super) fn pending(&self, owner: &Controller, name: Option<&str>) -> bool {
        self.0.values().any(|port| {
            port.owner == owner.key && port.pending.is_some() && name.is_none_or(|v| v == port.name)
        })
    }
}

impl Port {
    fn pair(owner: &Controller, name: &str, run: Uuid) -> (Self, Stream) {
        let (tx, commands) = mpsc::channel(32);
        let (events, rx) = mpsc::channel(128);
        (
            Self {
                owner: owner.key.clone(),
                name: name.to_owned(),
                run,
                browser: None,
                pending: None,
                commands,
                events,
            },
            Stream {
                run,
                commands: tx,
                events: rx,
            },
        )
    }

    async fn step(&mut self, id: Uuid, mut work: Pending) -> Result<Value> {
        // No timer runs between browser operations. While a call awaits
        // a reply, occasionally yield even without output so a delayed
        // onmessage or onclose can run on a sequential script host.
        let mut messages = Vec::new();
        tokio::select! {
            biased;
            done=&mut work.operation => return done,
            command=self.commands.recv() => {
                let Some(command) = command else { return work.operation.await };
                messages.push(command);
                while messages.len()<16 {
                    let Ok(command)=self.commands.try_recv() else {break};
                    messages.push(command);
                }
            }
            _=tokio::time::sleep(Duration::from_millis(50))=>{}
        }
        work.ticket = Uuid::new_v4();
        let mut row = json!({"_cdpTurn":{"port":id.to_string(),"ticket":work.ticket.to_string()}});
        row["_cdpTurn"]["commands"] = Value::Array(messages);
        self.pending = Some(work);
        Ok(row)
    }
}

impl Pool {
    pub(super) async fn custom_transport(
        &self,
        home: &Path,
        owner: &Controller,
        access: Access,
        mut p: Value,
        upload: Option<tempfile::TempDir>,
    ) -> Result<Value> {
        ensure!(
            access != Access::Direct,
            "a custom transport requires a script"
        );
        let run = Uuid::parse_str(p["_site"]["run"].as_str().context("missing script owner")?)?;
        let name = session_name(&p)?.to_owned();
        let action = p["action"]
            .as_str()
            .context("expected a browser action")?
            .to_owned();
        // A borrowed inspector can only serve its owning browser.
        // It must not park controller-wide work or publish the stream
        // to a second client that cannot drive this interpreter.
        ensure!(
            !matches!(action.as_str(), "bind" | "launch-server" | "close-all"),
            "this operation is unavailable on script transports"
        );
        let mut turn = p.as_object_mut().unwrap().remove("_cdpTurn").unwrap();
        ensure!(turn.is_object(), "expected transport metadata");
        let parse = |v: &Value| -> Result<Uuid> {
            Ok(Uuid::parse_str(
                v.as_str().context("invalid transport identifier")?,
            )?)
        };
        let ticket = turn.get("ticket").map(parse).transpose()?;
        let (id, mut port, stream) = if let Some(key) = turn.get("port") {
            let id = parse(key)?;
            let mut store = self.5.borrow_mut();
            let port = store.0.get(&id).context("script transport closed")?;
            ensure!(
                port.owner == owner.key
                    && port.run == run
                    && port.name == name
                    && port.browser.as_deref() == p["browserId"].as_str(),
                "wrong transport owner or browser"
            );
            ensure!(
                port.pending.as_ref().map(|job| job.ticket) == ticket
                    && port.pending.as_ref().is_none_or(|job| job.action == action),
                "wrong transport continuation"
            );
            (id, store.0.remove(&id).unwrap(), None)
        } else {
            ensure!(
                action == "attach" && ticket.is_none() && turn.get("abort").is_none(),
                "open the script transport first"
            );
            ensure!(
                self.5.borrow().0.len() < 64,
                "close an unused transport first"
            );
            ensure!(
                !self.5.borrow().pending(owner, Some(&name)),
                "session is busy"
            );
            let (port, stream) = Port::pair(owner, &name, run);
            (Uuid::new_v4(), port, Some(stream))
        };
        if turn["abort"] == true {
            return Ok(json!({"closed":true}));
        }
        if let Value::Array(messages) = turn["messages"].take() {
            for message in messages {
                ensure!(message.is_object(), "expected a protocol object");
                port.events
                    .try_send(message)
                    .context("script transport closed or full")?;
            }
        }
        let work = if let Some(job) = port.pending.take() {
            job
        } else {
            // Keep the shared sessions and grants but never hold a strong
            // reference to the store which owns this future.
            let mut pool = self.clone();
            pool.5 = Default::default();
            let home = home.to_owned();
            let owner = owner.clone();
            let operation = Box::pin(async move {
                pool.dispatch(&home, &owner, access, p, upload, stream)
                    .await
            });
            Pending {
                action: action.clone(),
                ticket: Uuid::nil(),
                operation,
            }
        };
        let mut result = port.step(id, work).await;
        let suspended = port.pending.is_some();
        if !suspended
            && action == "attach"
            && let Ok(row) = &mut result
        {
            port.browser = row["browserId"].as_str().map(String::from);
            row["_cdpPort"] = json!(id.to_string());
        }
        if suspended
            || (port.browser.is_some()
                && !matches!(action.as_str(), "close" | "detach")
                && !port.events.is_closed())
        {
            self.5.borrow_mut().0.insert(id, port);
        }
        result
    }
}
