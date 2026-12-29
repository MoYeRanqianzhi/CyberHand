//! A single loopback editor owns one configuration, watch set and global
//! fixture lifetime. Protocol requests select tests, never the workspace
//! or an executable. Only the host can grant additional side effects.
mod live;
mod transport;
mod watch;

use super::{
    Args,
    config::{self, Options},
    discover, global, inline,
    reporter::{self, Reporters},
    source,
    web_server::Environment,
    worker,
};
use crate::agent::browser::SnapshotUpdate;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::desktop::Cancellation;
pub(super) use live::{Run, Sink};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
use transport::Client;

#[derive(clap::Args)]
pub(in crate::cli) struct Flags {
    /// Trusted configuration file or test directory.
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Loopback IP address or localhost.
    #[arg(long, default_value = "localhost")]
    host: String,
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Trusted browser settings available to this project.
    #[arg(long)]
    preset: Option<String>,
    /// Permit webServer commands from the trusted project.
    #[arg(long)]
    allow_web_server: bool,
    /// Include local Git author and patch information.
    #[arg(long)]
    allow_git_info: bool,
    /// Expose only these host variables to the tests.
    #[arg(long, value_name = "NAME")]
    test_env: Vec<String>,
    /// Permit editor requests to install the standard browser packages.
    #[arg(long)]
    allow_install: bool,
    /// Permit snapshot and inline source changes requested by the editor.
    #[arg(long)]
    allow_updates: bool,
    /// Authorize this project-relative JS/TS serializer for initialize.
    #[arg(long, value_name = "FILE")]
    allow_serializer: Option<String>,
    /// Absolute path to an editor accepting --goto file:line:column.
    #[arg(long)]
    editor: Option<PathBuf>,
}

// There is no persistent test compiler cache. Resolving the configuration
// is sufficient for a one-shot command. Reports, previous failures and
// test outputs are user data and must survive cache invalidation.
pub(in crate::cli) fn clear_cache(config: Option<PathBuf>) -> Result<Value> {
    let (root, _) = config::file(&Args {
        config,
        ..Default::default()
    })?;
    Ok(json!({"status":"ok","root":watch::display(&root),"cleared":0,"persistentCache":false}))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Parameters {
    locations: Vec<String>,
    projects: Vec<String>,
    grep: Option<String>,
    grep_invert: Option<String>,
    only_changed: bool,
    test_ids: Option<BTreeSet<String>>,
    headed: Option<bool>,
    workers: Value,
    max_failures: Option<usize>,
    update_snapshots: Option<SnapshotUpdate>,
    update_source_method: Option<inline::Method>,
    reporters: Vec<String>,
    trace: Option<String>,
    video: Option<String>,
    reuse_context: Option<bool>,
    connect_ws_endpoint: Option<String>,
    timeout: Option<u64>,
    action_timeout: Option<u64>,
    pause_at_end: bool,
    pause_on_error: bool,
}

impl Flags {
    fn args(&self, p: &Parameters) -> Result<Args> {
        let mut update = p.update_snapshots;
        if !self.allow_updates {
            ensure!(
                matches!(
                    update,
                    None | Some(SnapshotUpdate::None | SnapshotUpdate::Default)
                ),
                "snapshot updates require --allow-updates"
            );
            update = Some(SnapshotUpdate::None);
        }
        for mode in [&p.video, &p.trace].into_iter().flatten() {
            ensure!(matches!(mode.as_str(), "on" | "off"), "expected on or off")
        }
        let workers = match &p.workers {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            n if n.is_u64() => Some(n.to_string()),
            _ => bail!("expected a worker count or percentage"),
        };
        // Custom module paths must never come from a WebSocket request.
        let mut reporters = p.reporters.clone();
        ensure!(
            reporters.iter().all(|v| matches!(
                v.as_str(),
                "null"
                    | "list"
                    | "line"
                    | "dot"
                    | "github"
                    | "json"
                    | "html"
                    | "blob"
                    | "junit"
                    | "coverage"
                    | "perfetto"
                    | "failures"
            )),
            "only built-in reporters are available"
        );
        if reporters.is_empty() {
            reporters.push("null".into())
        }
        Ok(Args {
            config: self.config.clone(),
            preset: self.preset.clone(),
            test_env: self.test_env.clone(),
            allow_git_info: self.allow_git_info,
            allow_web_server: self.allow_web_server,
            project: p.projects.clone(),
            filters: p.locations.clone(),
            grep: p.grep.clone(),
            grep_invert: p.grep_invert.clone(),
            only_changed: p.only_changed.then(|| "HEAD".into()),
            headed: p.headed == Some(true),
            trace: p.trace.clone(),
            timeout: p.timeout,
            workers,
            max_failures: p.max_failures,
            update_snapshots: update,
            update_source_method: p.update_source_method,
            retries: Some(0),
            repeat_each: Some(1),
            reporter: reporters,
            quiet: true,
            pass_with_no_tests: true,
            ..Default::default()
        })
    }
}

// Link the operator's selection before accepting a connection. An editor
// may identify that exact module, but its string is never a filesystem
// lookup. New invocations get independent interpreters of the pinned code.
struct Trusted {
    name: String,
    path: PathBuf,
    program: source::Program,
}

impl Trusted {
    fn load(flags: &Flags, name: &str) -> Result<Self> {
        let (root, _) = config::file(&Args {
            config: flags.config.clone(),
            ..Default::default()
        })?;
        let path = source::resolve(&root, &root, &name.replace('\\', "/"))?;
        let program = source::module(&root, &path, None, &Default::default())?;
        Ok(Self {
            name: name.to_owned(),
            path,
            program,
        })
    }

    fn matches(&self, name: &str) -> bool {
        self.name == name || watch::display(&self.path) == watch::display(Path::new(name))
    }
}

struct Global {
    options: Options,
    setup: global::Setup,
    report: Vec<Value>,
    serialized: bool,
    // Only the variables actually changed by a setup hook travel to
    // the client. Unchanged host variables remain inside the runner.
    changes: Vec<(String, Option<String>)>,
}

impl Global {
    fn apply(&self, env: &mut Environment) {
        for (key, value) in &self.changes {
            if let Some(value) = value {
                env.insert(key.clone(), value.clone());
            } else {
                env.remove(key);
            }
        }
    }

    async fn finish(mut self, mut errors: Vec<Value>) -> Value {
        let start = Instant::now();
        let limit = worker::deadline(start, self.options.global_timeout);
        Box::pin(self.setup.finish(&self.options, limit, &mut errors)).await;
        let status = if errors.is_empty() {
            "passed"
        } else {
            "failed"
        };
        // The setup reporter has already exited. Preserve its data for
        // teardown without mixing built-in entries into a custom format.
        if self.serialized {
            return json!({"report":self.report,"status":status,"errors":errors});
        }
        self.report.extend(errors.iter().map(live::error));
        self.report.push(live::end(status, start.elapsed()));
        json!({"report":self.report,"status":status})
    }
}

struct Session<'a> {
    flags: &'a Flags,
    trusted: Option<&'a Trusted>,
    serializer: Option<&'a source::Program>,
    home: PathBuf,
    client: Client,
    close_on_disconnect: bool,
    global: Option<Global>,
    watch: watch::Watch,
}

impl Session<'_> {
    async fn options(&self, p: &Parameters) -> Result<(Args, Options)> {
        let args = self.flags.args(p)?;
        let mut options = config::Options::load(&args, self.home.clone()).await?;
        if let Some(global) = &self.global {
            global.apply(options.environment.get_mut());
        }
        // Global hooks and the shared server belong to runGlobalSetup.
        // A run still starts and releases its selected project servers.
        options.setup.clear();
        options.teardown.clear();
        options.servers.clear();
        for (i, project) in options.projects.iter_mut().enumerate() {
            let settings = &mut project.settings["use"];
            if let Some(value) = p.headed {
                settings["headless"] = json!(!value)
            }
            if let Some(value) = &p.video {
                settings["video"] = json!(value)
            }
            if let Some(value) = p.reuse_context {
                settings["reuseContext"] = json!(value)
            }
            if let Some(value) = p.action_timeout {
                settings["actionTimeout"] = json!(value)
            }
            if let Some(value) = &p.connect_ws_endpoint {
                settings["connectOptions"] = json!({"wsEndpoint":value});
            }
            options.config["projects"][i]["use"] = settings.clone();
        }
        Ok((args, options))
    }

    async fn teardown(&mut self) -> Value {
        if let Some(state) = self.global.take() {
            Box::pin(state.finish(vec![])).await
        } else {
            json!({"status":"passed","report":[]})
        }
    }

    async fn setup(
        &mut self,
        cancel: Cancellation,
        serializer: Option<&mut reporter::Session>,
    ) -> Result<Value> {
        let previous = self.teardown().await;
        if previous["status"] != "passed" {
            return Ok(previous);
        }
        let start = Instant::now();
        let p = Parameters::default();
        let mut options = config::Options::load(&self.flags.args(&p)?, self.home.clone()).await?;
        let before = options.environment.borrow().clone();
        let mut serializer = serializer;
        let report = if let Some(session) = &mut serializer {
            session.load(&options.config, std::iter::empty()).await?;
            vec![]
        } else {
            vec![live::configure(&options)]
        };
        let mut errors = vec![];
        let limit = worker::deadline(start, options.global_timeout);
        options.server = Some(Run::new(self.client.clone(), cancel, &p));
        let setup = Box::pin(global::Setup::start(&options, limit, &None, &mut errors)).await;
        // A retained setup must not keep the event sender or an old
        // cancellation token alive past the request which created it.
        options.server = None;
        let after = options.environment.get_mut();
        let changes = before
            .keys()
            .chain(after.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|key| before.get(*key) != after.get(*key))
            .map(|key| (key.clone(), after.get(key).cloned()))
            .collect::<Vec<_>>();
        let mut state = Global {
            options,
            setup,
            report,
            serialized: serializer.is_some(),
            changes,
        };
        let mut status = if errors.is_empty() {
            "passed"
        } else {
            "failed"
        }
        .to_owned();
        if let Some(session) = serializer {
            match live::finish(session, &status, &errors, start.elapsed()).await {
                Ok(outcome) => {
                    if errors.is_empty() {
                        status = outcome;
                    }
                    state.report = session.messages();
                }
                Err(error) => {
                    state.finish(errors).await;
                    return Err(error);
                }
            }
        }
        if status != "passed" {
            let mut result = state.finish(errors).await;
            result["status"] = json!(status);
            result["env"] = json!([]);
            return Ok(result);
        }
        let result = json!({"report":state.report,"env":state.changes,"status":"passed"});
        self.global = Some(state);
        Ok(result)
    }

    async fn list(
        &mut self,
        p: &Parameters,
        files: bool,
        cancel: Cancellation,
        serializer: Option<&live::Serializer>,
    ) -> Result<Value> {
        let start = Instant::now();
        let (args, mut options) = self.options(p).await?;
        if let Some(session) = serializer {
            session
                .lock()
                .await
                .load(&options.config, std::iter::empty())
                .await?;
        }
        let groups = if files {
            None
        } else {
            let mut server = Run::new(self.client.clone(), cancel, p);
            server.serializer = serializer.cloned();
            options.server = Some(server);
            let mut reporters = Reporters::new(&mut options).await?;
            let groups = Box::pin(super::ui::startup(
                &options,
                discover::plan(&args, &options, &mut reporters),
            ))
            .await?;
            self.watch.record(&options, &groups);
            Some(groups)
        };
        if let Some(serializer) = serializer {
            let mut session = serializer.lock().await;
            if let Some(groups) = &groups {
                session
                    .load(&options.config, reporter::declarations(groups))
                    .await?;
            } else {
                live::files(&mut session, &options).await?;
            }
            self.watch.configure(options)?;
            session.send(json!({"event":"begin"})).await?;
            let status = live::finish(&mut session, "passed", &[], start.elapsed()).await?;
            return Ok(json!({"status":status,"report":session.messages()}));
        }
        let mut report = live::declarations(&options, groups.as_deref())?;
        self.watch.configure(options)?;
        report.push(live::end("passed", start.elapsed()));
        Ok(json!({"status":"passed","report":report}))
    }

    async fn run(&mut self, p: &Parameters, cancel: Cancellation) -> Result<Value> {
        let start = Instant::now();
        let mut output = Value::Null;
        let serializer = match self.serializer {
            Some(module) => Some(Rc::new(Mutex::new(
                reporter::Session::serializer(module, Sink::Live(self.client.clone())).await?,
            ))),
            None => None,
        };
        let result = async {
            let (args, mut options) = self.options(p).await?;
            if let Some(session) = &serializer {
                session
                    .lock()
                    .await
                    .load(&options.config, std::iter::empty())
                    .await?;
            }
            let mut server = Run::new(self.client.clone(), cancel.clone(), p);
            server.serializer = serializer.clone();
            options.server = Some(server);
            Box::pin(args.run_with(options, &mut output, start)).await
        }
        .await;
        let status = if cancel.is_cancelled() {
            "interrupted"
        } else if result.is_err() {
            "failed"
        } else if output["timedOut"] == true {
            "timedout"
        } else {
            output["result"].as_str().unwrap_or("failed")
        };
        let mut errors = vec![];
        if let Err(error) = result
            && !cancel.is_cancelled()
        {
            errors.push(json!({"message":format!("{error:#}")}));
        }
        // Terminal reporters share the final outcome, including all retries.
        // Resize the editor's text only. A server never changes the parent
        // process's own console or writes progress to its discovery stream.
        for reporter in &p.reporters {
            if !matches!(reporter.as_str(), "line" | "list" | "dot" | "failures") {
                continue;
            }
            for test in output["tests"].as_array().into_iter().flatten() {
                let outcome = test["outcome"].as_str().unwrap_or("unexpected");
                if reporter == "failures" && outcome != "unexpected" {
                    continue;
                }
                let text = if reporter == "dot" {
                    match outcome {
                        "expected" => ".",
                        "skipped" => "°",
                        "flaky" => "±",
                        _ => "F",
                    }
                    .to_owned()
                } else {
                    let line = format!(
                        "[{}] {outcome} {}",
                        test["project"].as_str().unwrap_or_default(),
                        test["titlePath"]
                    );
                    let width = self
                        .client
                        .terminal
                        .map_or(usize::MAX, |(cols, _)| usize::from(cols.max(1)));
                    line.chars().take(width).collect::<String>() + "\n"
                };
                if self.client.intercept {
                    self.client
                        .event("stdio", json!({"type":"stdout","text":text}))
                        .await?;
                } else {
                    eprint!("{text}");
                }
            }
        }
        errors.extend(output["errors"].as_array().into_iter().flatten().cloned());
        if let Some(serializer) = serializer {
            let mut session = serializer.lock().await;
            if !session.active() {
                bail!("serializer failed: {}", Value::Array(errors));
            }
            let status = live::finish(&mut session, status, &errors, start.elapsed()).await?;
            return Ok(json!({"status":status}));
        }
        for error in errors {
            self.client.event("report", live::error(&error)).await?;
        }
        self.client
            .event("report", live::end(status, start.elapsed()))
            .await?;
        self.client
            .event("report", json!({"method":"onExit"}))
            .await?;
        Ok(json!({"status":status}))
    }

    async fn dispatch(&mut self, method: &str, args: Value, cancel: Cancellation) -> Result<Value> {
        match method {
            "initialize" => {
                self.serializer = match &args["serializer"] {
                    Value::Null => None,
                    Value::String(name) if name.is_empty() => None,
                    Value::String(name) => Some(
                        &self
                            .trusted
                            .filter(|m| m.matches(name))
                            .context("serializer must match --allow-serializer")?
                            .program,
                    ),
                    _ => bail!("expected a serializer module name"),
                };
                self.client.intercept = args["interceptStdio"] == true;
                self.close_on_disconnect = args["closeOnDisconnect"] == true;
                self.watch.directories(args["watchTestDirs"] == true)?;
            }
            "stopTests" | "ping" => {}
            "resizeTerminal" => {
                let cols = u16::try_from(args["cols"].as_u64().context("missing columns")?)?;
                let rows = u16::try_from(args["rows"].as_u64().context("missing rows")?)?;
                self.client.terminal = Some((cols, rows));
            }
            "open" => {
                let program = self
                    .flags
                    .editor
                    .as_ref()
                    .context("set --editor to open source locations")?;
                let loc = &args["location"];
                let path = self
                    .watch
                    .source(Path::new(loc["file"].as_str().context("missing file")?))?;
                let line = loc["line"].as_u64().unwrap_or(1);
                let col = loc["column"].as_u64().unwrap_or(1);
                let mut child = tokio::process::Command::new(program)
                    .arg("--goto")
                    .arg(format!("{}:{line}:{col}", path.display()))
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()?;
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
            }
            "checkBrowsers" => {
                let response =
                    crate::browser::install::browsers(&self.home, &json!({"list":true})).await?;
                let present = response["result"]["packages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["installed"].is_string() || p["playwrightCache"].is_string())
                    || response["result"]["channels"]
                        .as_object()
                        .is_some_and(|channels| channels.values().any(Value::is_string));
                return Ok(json!({"hasBrowsers":present}));
            }
            "installBrowsers" => {
                ensure!(
                    self.flags.allow_install,
                    "installBrowsers requires --allow-install"
                );
                let request = json!({});
                tokio::select! {
                    result=crate::browser::install::browsers(&self.home,&request)=>{result?;}
                    _=cancel.cancelled()=>bail!("installation interrupted")
                }
            }
            "runGlobalTeardown" => return Ok(self.teardown().await),
            "clearCache" => self.watch.clear()?,
            "runGlobalSetup" | "listFiles" | "listTests" => {
                let serializer = match self.serializer {
                    Some(module) => Some(Rc::new(Mutex::new(
                        reporter::Session::serializer(
                            module,
                            Sink::Collect {
                                items: vec![],
                                bytes: 0,
                            },
                        )
                        .await?,
                    ))),
                    None => None,
                };
                let result = if method == "runGlobalSetup" {
                    let mut held = match &serializer {
                        Some(session) => Some(session.lock().await),
                        None => None,
                    };
                    Box::pin(self.setup(cancel, held.as_deref_mut())).await
                } else {
                    Box::pin(self.list(
                        &serde_json::from_value(args)?,
                        method == "listFiles",
                        cancel,
                        serializer.as_ref(),
                    ))
                    .await
                };
                let error = match result {
                    Ok(result) => return Ok(result),
                    Err(error) => error,
                };
                let issue = json!({"message":format!("{error:#}")});
                if let Some(serializer) = serializer {
                    let mut session = serializer.lock().await;
                    if !session.active() {
                        return Err(error);
                    }
                    let status =
                        live::finish(&mut session, "failed", &[issue], Duration::ZERO).await?;
                    return Ok(json!({"status":status,"report":session.messages(),"env":[]}));
                }
                return Ok(
                    json!({"status":"failed","env":[],"report":[live::error(&issue),live::end("failed",Duration::ZERO)]}),
                );
            }
            "runTests" => return Box::pin(self.run(&serde_json::from_value(args)?, cancel)).await,
            "watch" | "findRelatedTestFiles" => {
                let (_, options) = self.options(&Parameters::default()).await?;
                self.watch.configure(options)?;
                if method == "watch" {
                    self.watch
                        .select(serde_json::from_value(args["fileNames"].clone())?)?;
                } else {
                    return self
                        .watch
                        .related(serde_json::from_value(args["files"].clone())?);
                }
            }
            _ => bail!("unknown test server command {method}"),
        }
        Ok(Value::Null)
    }
}
