//! A custom reporter owns a private interpreter for the invocation.
//! It pulls events from Rust, so a callback can await without running
//! any worker code inside the reporter or extending a browser's lease.
use super::{config::Options, discover::Group, global, report};
use crate::script::{Event, Reply, Script};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

pub(super) type Stream = Option<mpsc::Sender<Value>>;

pub(super) struct Reporters(Vec<Session>);

pub(super) struct Session {
    // Only an explicitly authorized serializer can send structured
    // messages to the editor. Local reporters cannot address this sink.
    sink: Option<super::server::Sink>,
    name: String,
    file: Option<PathBuf>,
    script: Script,
    next: Option<Reply>,
    output: Vec<u8>,
    preprocess: bool,
    changes: BTreeMap<String, Value>,
}

impl Session {
    pub(super) async fn serializer(
        module: &super::source::Program,
        sink: super::server::Sink,
    ) -> Result<Self> {
        let mut session = Self {
            name: "serializer".into(),
            file: None,
            script: module.reporter(json!({"serializer":true}))?,
            next: None,
            output: vec![],
            preprocess: false,
            changes: BTreeMap::new(),
            sink: Some(sink),
        };
        let ready = session.send(Value::Null).await?;
        session.preprocess = ready["preprocess"] == true;
        Ok(session)
    }

    // An exception or a timeout can end the interpreter before the
    // runner unwinds. Its completed future must never be polled again.
    pub(super) fn active(&self) -> bool {
        self.next.is_some()
    }

    pub(super) fn messages(&mut self) -> Vec<Value> {
        self.sink.as_mut().map_or_else(Vec::new, |sink| sink.take())
    }

    pub(super) async fn send(&mut self, message: Value) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(30), self.advance(message))
            .await
            .context("reporter callback timed out")?
            .with_context(|| format!("reporter {}", self.name))
    }

    async fn advance(&mut self, message: Value) -> Result<Value> {
        let editing = message["event"] == "preprocess";
        let exiting = message["event"] == "exit";
        if let Some(reply) = self.next.take() {
            let _ = reply.send(Ok(message));
        }
        let mut count = 0;
        loop {
            match self.script.next().await {
                Event::Done(value) => {
                    let result = value?;
                    ensure!(exiting, "reporter stopped before onExit");
                    return Ok(result);
                }
                Event::Call(call) => {
                    let p = call.args;
                    match p["op"].as_str() {
                        Some("next") if !exiting => {
                            self.next = Some(call.reply);
                            return Ok(p);
                        }
                        Some("emit") => {
                            self.sink
                                .as_mut()
                                .context("reporter has no editor")?
                                .emit(
                                    p.get("value")
                                        .context("expected a serializer value")?
                                        .clone(),
                                )
                                .await?;
                        }
                        Some("write") => {
                            let text = p["text"].as_str().context("invalid reporter output")?;
                            ensure!(
                                self.output.len() + text.len() <= 8 << 20,
                                "reporter output exceeds 8 MiB"
                            );
                            self.output.extend_from_slice(text.as_bytes());
                        }
                        Some("modify") if editing => {
                            let action = p["action"]
                                .as_str()
                                .context("missing preprocessing action")?;
                            ensure!(
                                matches!(action, "exclude" | "skip" | "fail" | "fixme"),
                                "unknown preprocessing action"
                            );
                            ensure!(
                                p["reason"].is_null()
                                    || p["reason"].as_str().is_some_and(|s| s.len() <= 1024),
                                "invalid preprocessing reason"
                            );
                            for item in p["ids"].as_array().context("missing preprocessing IDs")? {
                                let id = item
                                    .as_str()
                                    .filter(|s| s.len() == 64)
                                    .context("invalid preprocessing ID")?;
                                count += 1;
                                ensure!(count <= 40_000, "too many preprocessing decisions");
                                self.changes.insert(
                                    id.into(),
                                    json!({"type":action,"description":p["reason"]}),
                                );
                            }
                        }
                        _ => bail!("invalid reporter operation"),
                    }
                    let _ = call.reply.send(Ok(Value::Null));
                }
            }
        }
    }

    // Feed declarations in batches rather than serializing a large suite
    // into the script argument. Imported attempts are sent separately.
    pub(super) async fn load(
        &mut self,
        config: &Value,
        rows: impl Iterator<Item = Value>,
    ) -> Result<()> {
        self.send(json!({"event":"configure","config":config}))
            .await?;
        let mut batch = vec![];
        for row in rows {
            batch.push(row);
            if batch.len() == 32 {
                self.send(json!({"event":"load","rows":batch})).await?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            self.send(json!({"event":"load","rows":batch})).await?;
        }
        Ok(())
    }
}

pub(super) fn declarations(groups: &[Group]) -> impl Iterator<Item = Value> {
    groups.iter().flat_map(|g| {
        g.cases.iter().map(move |case| {
            let mut row = g.describe(case);
            row["modes"] = json!(case.modes());
            row
        })
    })
}

impl Reporters {
    pub async fn new(options: &mut Options) -> Result<Self> {
        let mut sessions = vec![];
        let mut prints = false;
        for reporter in &options.reporters {
            let Some(path) = &reporter.module else {
                prints |= matches!(
                    reporter.name.as_str(),
                    "line" | "list" | "dot" | "github" | "failures"
                );
                continue;
            };
            let module = options.module(path)?;
            let mut session = Session {
                name: reporter.name.clone(),
                sink: None,
                file: reporter.settings["outputFile"].as_str().map(PathBuf::from),
                script: module.reporter(json!({"settings":reporter.settings}))?,
                next: None,
                output: vec![],
                preprocess: false,
                changes: BTreeMap::new(),
            };
            let ready = session.send(Value::Null).await?;
            session.preprocess = ready["preprocess"] == true;
            prints |= ready["printsToStdio"] == true;
            sessions.push(session);
        }
        // With only silent custom reporters the CLI still shows test
        // progress on stderr. Keep the user's FullConfig unchanged.
        if !sessions.is_empty() && !prints && !options.quiet {
            options.reporters.push(super::config::Reporter {
                name: "line".into(),
                settings: json!({}),
                module: None,
            });
        }
        Ok(Self(sessions))
    }

    pub async fn preprocess(
        &mut self,
        options: &Options,
        groups: &mut Vec<Group>,
        primary: impl Fn(usize) -> bool,
    ) -> Result<bool> {
        let mut unsharded = false;
        // The editor's serializer is a reporter too. Apply its decisions
        // before sharding and enforce the same dependency boundaries.
        let mut serializer = match options.server.as_ref().and_then(|s| s.serializer.as_ref()) {
            Some(session) => Some(session.lock().await),
            None => None,
        };
        for session in self
            .0
            .iter_mut()
            .chain(serializer.as_deref_mut())
            .filter(|s| s.preprocess)
        {
            session.load(&options.config, declarations(groups)).await?;
            let answer = session.send(json!({"event":"preprocess"})).await?;
            unsharded |= answer["unsharded"] == true;
            for group in &mut *groups {
                for case in &group.cases {
                    ensure!(
                        primary(group.project) || !session.changes.contains_key(&case.key),
                        "reporters cannot change setup or teardown projects"
                    );
                }
                group.cases.retain_mut(|case| {
                    session
                        .changes
                        .remove(&case.key)
                        .is_none_or(|change| case.mark(change))
                });
            }
            ensure!(
                session.changes.is_empty(),
                "unknown test in reporter decision"
            );
            groups.retain(|g| !g.cases.is_empty());
        }
        Ok(unsharded)
    }

    pub async fn begin(&mut self, options: &Options, groups: &[Group]) -> Result<()> {
        for session in &mut self.0 {
            session.load(&options.config, declarations(groups)).await?;
            session.send(json!({"event":"begin"})).await?;
        }
        Ok(())
    }

    pub async fn run(
        &mut self,
        options: &Options,
        plan: Vec<Group>,
        start: Instant,
    ) -> Result<report::Results> {
        if self.0.is_empty() && options.ui.is_none() && options.server.is_none() {
            return global::run(options, plan, start, None).await;
        }
        // A bounded queue decouples callbacks from individual worker
        // deadlines. A failed reporter closes its receiver, but all
        // workers and global cleanup hooks still have to unwind.
        let (tx, mut rx) = mpsc::channel::<Value>(32);
        let consume = async move {
            while let Some(event) = rx.recv().await {
                if let Some(ui) = &options.ui {
                    ui.event(&event)
                }
                if let Some(server) = &options.server {
                    server.event(&options.root, &event).await?;
                }
                for session in &mut self.0 {
                    session.send(event.clone()).await?;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let (results, reported) =
            tokio::join!(global::run(options, plan, start, Some(tx)), consume);
        reported?;
        results
    }

    pub async fn replay(&mut self, options: &Options, out: &Value) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let tests = out["tests"].as_array().unwrap();
        let mut config = options.config.clone();
        config["projects"] = out["projects"].clone();
        config["filteredProjects"] = Value::Array(
            out["projects"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].clone())
                .collect(),
        );
        config["workers"] = out["workers"].clone();
        for session in &mut self.0 {
            session
                .load(
                    &config,
                    tests.iter().map(|test| {
                        let mut row = Value::Object(
                            test.as_object()
                                .unwrap()
                                .iter()
                                .filter(|(key, _)| key.as_str() != "results")
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                        );
                        row["expectedStatus"] = test["results"][0]["expectedStatus"].clone();
                        row
                    }),
                )
                .await?;
            session.send(json!({"event":"begin"})).await?;
            for test in tests {
                for row in test["results"].as_array().unwrap() {
                    session
                        .send(json!({"event":"replay","id":test["testId"],"row":row}))
                        .await?;
                }
            }
        }
        Ok(())
    }

    pub async fn end(&mut self, out: &mut Value) -> Result<()> {
        let mut status = if out["timedOut"] == true {
            json!("timedout")
        } else {
            out["result"].clone()
        };
        for session in &mut self.0 {
            for error in out["errors"].as_array().into_iter().flatten() {
                session.send(json!({"event":"error","error":error})).await?;
            }
            let reply=session.send(json!({"event":"end","status":status,"duration":out["duration"],"startTime":out["startTime"]})).await?;
            if let Some(value) = reply.get("status") {
                ensure!(
                    matches!(
                        value.as_str(),
                        Some("passed" | "failed" | "timedout" | "interrupted")
                    ),
                    "invalid reporter result"
                );
                status = value.clone();
                out["result"] = value.clone();
                out["status"] = json!(if value == "passed" { "ok" } else { "error" });
            }
        }
        Ok(())
    }

    pub async fn exit(&mut self, root: &Path, out: &mut Value) -> Result<()> {
        for (i, session) in self.0.iter_mut().enumerate() {
            session.send(json!({"event":"exit"})).await?;
            if let Some(path) = &session.file {
                let path = report::publish(root, path, &session.output)?;
                out["reports"][format!("custom-{}", i + 1)] = json!(path);
            } else if !session.output.is_empty() {
                print_log("reporter", std::str::from_utf8(&session.output)?);
            }
        }
        Ok(())
    }
}

// Prefix every line so output originating in a test cannot inject a
// workflow command. Strip terminal controls while retaining Unicode.
pub(super) fn print_log(label: &str, text: &str) {
    for line in report::strip_ansi(text).lines() {
        let line = line
            .chars()
            .filter(|c| !c.is_control() || *c == '\t')
            .collect::<String>();
        eprintln!("[{label}] {line}");
    }
}
