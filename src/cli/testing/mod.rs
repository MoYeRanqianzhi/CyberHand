//! Test files register cases in a browser-free pass. The scheduler
//! replays only selected groups in isolated interpreters. Rust owns
//! timeouts and all resources, including during fixture teardown.
mod blob;
mod config;
mod coverage;
mod discover;
mod git_info;
mod global;
pub(in crate::cli) mod init;
mod inline;
pub(in crate::cli) mod mcp;
pub(super) mod merge;
mod perfetto;
mod perform;
mod report;
mod reporter;
pub(in crate::cli) mod server;
mod source;
pub(crate) use source::{page_modules, run_modules};
mod trace;
mod tsconfig;
mod ui;
mod web_server;
mod worker;

use crate::script::Event;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::time::Instant;

#[derive(clap::Args, Default)]
pub(super) struct Args {
    #[command(flatten)]
    ui: ui::Flags,
    /// File patterns, optionally followed by :line or :line:column.
    filters: Vec<String>,
    /// Custom arguments following -- are visible to tests in config.argv.
    #[arg(last = true, value_name = "ARG")]
    argv: Vec<String>,
    /// Test directory or JS, TS, JSON or JSONC configuration file.
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Use one tsconfig for configuration, hooks and all test imports.
    #[arg(long)]
    tsconfig: Option<PathBuf>,
    /// Restrict execution to projects. Wildcards are accepted.
    #[arg(long,num_args=1..)]
    project: Vec<String>,
    /// Create a project for each selected engine without a project list.
    #[arg(long,value_parser=["chromium","firefox","webkit","all"])]
    browser: Option<String>,
    /// Named browser launch settings from the host's private catalog.
    #[arg(long)]
    preset: Option<String>,
    /// Collect and filter tests without running hooks, fixtures or cases.
    #[arg(long)]
    list: bool,
    /// Run cases matching a title, file name, project or tag.
    #[arg(short, long)]
    grep: Option<String>,
    /// Exclude cases matching a regular expression.
    #[arg(short = 'G', long)]
    grep_invert: Option<String>,
    /// Include tests and suites named in a text file.
    #[arg(long)]
    test_list: Option<PathBuf>,
    /// Exclude tests and suites named in a text file.
    #[arg(long)]
    test_list_invert: Option<PathBuf>,
    /// Number of concurrent workers or percentage of logical cores.
    #[arg(short = 'j', long)]
    workers: Option<String>,
    /// Allow independent tests from a single file to run in parallel.
    #[arg(long)]
    fully_parallel: bool,
    /// Run each case this many times.
    #[arg(long)]
    repeat_each: Option<usize>,
    /// Retry an unexpected outcome in a fresh worker.
    #[arg(long)]
    retries: Option<usize>,
    /// Run just one partition, for example 2/3.
    #[arg(long)]
    shard: Option<String>,
    /// Randomize group order. Supply a seed for a reproducible order.
    #[arg(long,num_args=0..=1,default_missing_value="random")]
    shuffle: Option<String>,
    /// Stop after this many unexpected failures (0 disables the limit).
    #[arg(long)]
    max_failures: Option<usize>,
    /// Stop after the first failure.
    #[arg(short = 'x')]
    fail_fast: bool,
    /// Fail collection if a test or suite uses .only.
    #[arg(long)]
    forbid_only: bool,
    /// Return a failure when a retry passes an initially failing case.
    #[arg(long)]
    fail_on_flaky_tests: bool,
    /// Succeed when filters select no tests.
    #[arg(long)]
    pass_with_no_tests: bool,
    /// Do not automatically include dependency and teardown projects.
    #[arg(long)]
    no_deps: bool,
    /// Run only failures from the last completed invocation.
    #[arg(long)]
    last_failed: bool,
    /// Select test files and their imports changed since a local Git revision.
    #[arg(long, num_args=0..=1, default_missing_value="HEAD", value_name="REVISION")]
    only_changed: Option<String>,
    /// Path to the last-run index inside the project.
    #[arg(long)]
    last_failed_file: Option<PathBuf>,
    /// Test timeout in milliseconds. Zero disables it.
    #[arg(long)]
    timeout: Option<u64>,
    /// Suite timeout in milliseconds. Zero disables it.
    #[arg(long)]
    global_timeout: Option<u64>,
    /// Show browser windows.
    #[arg(long)]
    headed: bool,
    /// Pause at the first page action of each test in an inspector or a CLI session.
    #[arg(long, value_enum, num_args = 0..=1, default_missing_value = "inspector")]
    debug: Option<crate::browser::ipc::test::Mode>,
    /// CLI controller permitted to inspect a paused test.
    #[arg(long, requires = "debug")]
    controller: Option<String>,
    /// Generate page.perform callbacks with an explicitly enabled model.
    #[arg(long, value_enum, default_value = "none")]
    run_agents: perform::Mode,
    /// Configured model profile for page.perform. Defaults to agent.model.
    #[arg(long, requires = "run_agents")]
    agent_model: Option<String>,
    /// Browser tracing mode.
    #[arg(long)]
    trace: Option<String>,
    /// Accept missing or changed snapshots. Without a mode, use changed.
    #[arg(short='u',long,num_args=0..=1,default_missing_value="changed",value_enum)]
    update_snapshots: Option<crate::agent::browser::SnapshotUpdate>,
    /// Emit a patch, mark conflicts, or rewrite inline ARIA literals.
    #[arg(long, value_enum)]
    update_source_method: Option<inline::Method>,
    /// Skip screenshot and snapshot comparisons.
    #[arg(long)]
    ignore_snapshots: bool,
    /// Directory for test artifacts inside the configuration root.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Allow this trusted test configuration to start webServer shell commands.
    #[arg(long)]
    allow_web_server: bool,
    /// Allow test reports and hooks to receive local Git author and patch data.
    #[arg(long)]
    allow_git_info: bool,
    /// Expose this named host variable to the test interpreters. Repeat for more.
    #[arg(long, value_name = "NAME")]
    test_env: Vec<String>,
    /// Comma-separated reporters, for example json,html,junit.
    #[arg(long, value_delimiter = ',')]
    reporter: Vec<String>,
    /// Include additional reporters alongside configured ones.
    #[arg(long, value_delimiter = ',')]
    add_reporter: Vec<String>,
    /// Omit per-test progress lines.
    #[arg(long)]
    quiet: bool,
}

// Collection and configuration are pure. Refuse browser work before
// dispatch, including operations that might otherwise open a local file.
async fn collect(code: &source::Program, config: bool, env: Value) -> Result<Value> {
    let tail = if config {
        "return JSON.parse(JSON.stringify(__chModule0.default,(_,v)=>v instanceof RegExp?{$regex:v.source,flags:v.flags}:v));"
    } else {
        ""
    };
    let mut script = code.script(json!({"collect":true,"env":env}), tail)?;
    let mut cases = vec![];
    let run = async {
        loop {
            match script.next().await {
                Event::Done(result) => {
                    let value = result?;
                    if config {
                        ensure!(
                            value.is_object(),
                            "expected export default defineConfig(...)"
                        );
                        return Ok(value);
                    }
                    ensure!(
                        value.as_u64() == Some(cases.len() as u64),
                        "inconsistent test count"
                    );
                    return Ok(Value::Array(cases));
                }
                Event::Call(mut call) => {
                    if !config
                        && call.name == "testRunner"
                        && call.args["event"] == "discoveryError"
                    {
                        let location = &call.args["location"];
                        bail!(
                            "{}:{}:{}: {}",
                            location["file"].as_str().unwrap_or("test"),
                            location["line"].as_u64().unwrap_or(1),
                            location["column"].as_u64().unwrap_or(1),
                            call.args["message"]
                                .as_str()
                                .unwrap_or("invalid fixture declaration")
                        );
                    }
                    // Parse dependency names from the function text only.
                    // A listing never invokes a fixture or acquires resources.
                    if !config && call.name == "testRunner" && call.args["event"] == "dependencies"
                    {
                        let source = call.args["source"].as_str().context("missing callback")?;
                        let parsed = source::dependencies(source)
                            .map(|names| json!(names))
                            .map_err(|error| json!({"error":error.to_string()}));
                        let _ = call.reply.send(parsed);
                        continue;
                    }
                    ensure!(
                        !config && call.name == "testRunner" && call.args["event"] == "collect",
                        "test collection and configuration cannot perform external operations"
                    );
                    let batch = call.args["cases"]
                        .as_array_mut()
                        .context("invalid test declarations")?;
                    ensure!(
                        cases.len() + batch.len() <= 10000,
                        "too many tests in a single file"
                    );
                    cases.append(batch);
                    let _ = call.reply.send(Ok(Value::Null));
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), run)
        .await
        .context("test collection timed out")?
}

impl Args {
    pub async fn execute(mut self, home: PathBuf, out: &mut Value) -> Result<()> {
        // Only a direct test command carries the operator's invocation.
        // A test launched inside an MCP server must never inherit that
        // server's command line or its connection settings.
        self.argv = std::env::args_os()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        *out = json!({});
        if self.ui.enabled() {
            *out = Box::pin(ui::serve(&self, home)).await?;
            return Ok(());
        }
        self.invoke(home, out, None).await
    }

    async fn invoke(
        &self,
        home: PathBuf,
        out: &mut Value,
        session: Option<std::rc::Rc<ui::Session>>,
    ) -> Result<()> {
        let start = Instant::now();
        let mut options = config::Options::load(self, home).await?;
        options.ui = session;
        Box::pin(self.run_with(options, out, start)).await
    }

    // A test server binds the selected project and its seed to the
    // same evaluated configuration used for collection and execution.
    async fn run_with(
        &self,
        mut options: config::Options,
        out: &mut Value,
        start: Instant,
    ) -> Result<()> {
        let mut reporters = reporter::Reporters::new(&mut options).await?;
        let plan = Box::pin(ui::startup(
            &options,
            discover::plan(self, &options, &mut reporters),
        ))
        .await?;
        if let Some(ui) = &options.ui {
            ui.collected(&options, &plan)?;
            if ui.listing() {
                return Ok(());
            }
        }
        if options.ui.is_some() || options.mcp.is_some() || options.server.is_some() {
            let included = plan
                .iter()
                .map(|g| g.project)
                .collect::<std::collections::BTreeSet<_>>();
            for (i, project) in options.projects.iter_mut().enumerate() {
                project.included = included.contains(&i)
            }
        }
        let count = plan.iter().map(|group| group.cases.len()).sum::<usize>();
        if count == 0
            && !self.pass_with_no_tests
            && options.shard.is_none()
            && !self.last_failed
            && self.only_changed.is_none()
            && self.test_list.is_none()
            && self.test_list_invert.is_none()
        {
            bail!("no tests found")
        }
        if let Some(server) = &options.server {
            server.begin(&options, &plan).await?;
        }
        reporters.begin(&options, &plan).await?;
        if self.list {
            let cases = plan
                .iter()
                .flat_map(|group| {
                    group.cases.iter().map(|case| {
                        let mut item = group.describe(case);
                        // A declaration has no attempts. Report it as unexecuted
                        // without manufacturing a result, a duration or a worker.
                        item["outcome"] = json!("skipped");
                        item["results"] = json!([]);
                        item
                    })
                })
                .collect::<Vec<_>>();
            let elapsed = start.elapsed();
            *out = report::summary(
                &options,
                cases,
                vec![],
                false,
                elapsed,
                report::start_time(elapsed),
            );
            out["listed"] = json!(true);
            reporters.end(out).await?;
            let base = options
                .output
                .join(uuid::Uuid::new_v4().simple().to_string());
            report::write_reports(&options, &base, out)?;
            return reporters.exit(&options.root, out).await;
        }
        // Dropping the invocation releases owned jobs even while a
        // server is waiting for readiness or a worker is suspended.
        let results = tokio::select! {
            result=Box::pin(reporters.run(&options,plan,start))=>result?,
            _=tokio::signal::ctrl_c()=>bail!("test run interrupted")
        };
        if options.ui.as_ref().is_some_and(|ui| ui.stopped()) {
            bail!("test run interrupted")
        }
        *out = report::finish(&options, results, start.elapsed(), &mut reporters).await?;
        Ok(())
    }
}
