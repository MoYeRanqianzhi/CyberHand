//! A dedicated server keeps the test invocation itself suspended, including
//! worker fixtures, project servers and global cleanup. Browser tools borrow
//! that invocation's live page. Nothing is published to the resident CLI.
mod tools;

use super::{
    Args,
    config::{self, Options},
    discover::{self, Case, Group},
    report, source,
};
use crate::browser::{Controller, Pool, mcp::Gateway};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::desktop::Cancellation;
use serde_json::{Value, json};
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    pin::Pin,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, oneshot},
    time::Instant,
};
pub(in crate::cli) use tools::catalog;

#[derive(clap::Args, Clone)]
pub(in crate::cli) struct Flags {
    /// Trusted test configuration file or project directory.
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Force headless browser fixtures even for a headed project.
    #[arg(long)]
    headless: bool,
    /// Use this host's named browser preset for the test fixtures.
    #[arg(long)]
    preset: Option<String>,
    /// Allow this trusted configuration to start webServer shell commands.
    #[arg(long)]
    allow_web_server: bool,
    /// Allow test reports and hooks to receive local Git author and patch data.
    #[arg(long)]
    allow_git_info: bool,
    /// Explicitly expose one named variable to the project's tests.
    #[arg(long, value_name = "NAME")]
    test_env: Vec<String>,
}

// Only request selection is controlled by the peer. The actual test key,
// browser pool and return channel are chosen by the scheduler.
enum Target {
    Failure { id: String, title: String },
    Seed { project: String, file: String },
}

struct Inspection {
    target: Target,
    selected: OnceCell<String>,
    ready: RefCell<Option<oneshot::Sender<Checkpoint>>>,
}

pub(super) struct Run {
    inspection: Option<Inspection>,
    pub cancel: Cancellation,
}

impl Run {
    pub fn select(&self, plan: &mut [Group]) -> Result<Option<BTreeSet<String>>> {
        let Some(inspect) = &self.inspection else {
            return Ok(None);
        };
        let mut key = None;
        for group in plan {
            for case in &mut group.cases {
                case.retries = Default::default();
                match &inspect.target {
                    Target::Failure { id, title } => {
                        if &case.key != id {
                            continue;
                        }
                        ensure!(
                            case.title() == title,
                            "test title does not match the selected ID"
                        );
                    }
                    Target::Seed { project, file } => {
                        if &group.name != project || &group.relative != file {
                            continue;
                        }
                    }
                }
                ensure!(
                    key.replace(case.key.clone()).is_none(),
                    "expected a single test in the selected file"
                );
            }
        }
        let id =
            key.context("selected test not found, refresh test_list or check the seed file")?;
        inspect
            .selected
            .set(id.clone())
            .expect("one collection per invocation");
        Ok(Some(BTreeSet::from([id])))
    }

    pub fn mode(&self, key: &str) -> Option<&'static str> {
        let inspect = self.inspection.as_ref()?;
        if inspect.selected.get()? != key {
            return None;
        }
        Some(match inspect.target {
            Target::Seed { .. } => "seed",
            Target::Failure { .. } => "failure",
        })
    }

    pub async fn pause(
        &self,
        options: &Options,
        pool: &Pool,
        owner: &Controller,
        group: &Group,
        case: &Case,
        mut event: Value,
    ) -> Result<Value> {
        let mode = self.mode(&case.key).context("unselected test checkpoint")?;
        let gateway = Gateway::for_test(
            options.home.clone(),
            options.root.clone(),
            pool,
            owner,
            &event["page"],
        )
        .await?;
        for error in event["errors"].as_array_mut().into_iter().flatten() {
            group.code.map_error(error);
        }
        let (release, resumed) = oneshot::channel();
        let ready = self
            .inspection
            .as_ref()
            .unwrap()
            .ready
            .take()
            .context("duplicate checkpoint")?;
        let details = json!({"status":"paused","reason":mode,"test":group.describe(case),
            "errors":event["errors"],"page":event["page"]});
        ready
            .send(Checkpoint {
                gateway,
                owner: owner.clone(),
                details,
                release,
            })
            .map_err(|_| anyhow::anyhow!("test inspection cancelled"))?;
        // All cleanup stays in the original future. No executor task or
        // blocking thread polls an interpreter while the model is thinking.
        let _ = resumed.await;
        Ok(Value::Null)
    }
}

struct Checkpoint {
    gateway: Gateway,
    owner: Controller,
    details: Value,
    release: oneshot::Sender<()>,
}

type Job = Pin<Box<dyn Future<Output = Result<Value>>>>;
struct Paused {
    checkpoint: Checkpoint,
    job: Job,
    journal: Option<tools::Journal>,
    _slot: OwnedSemaphorePermit,
}

impl Paused {
    async fn finish(self) -> Result<Value> {
        let _ = self.checkpoint.release.send(());
        tokio::time::timeout(Duration::from_secs(30), self.job)
            .await
            .context("test fixture cleanup timed out")?
    }
}

pub(in crate::cli) struct Service {
    home: PathBuf,
    flags: Flags,
    paused: RefCell<BTreeMap<String, Paused>>,
    slots: std::sync::Arc<Semaphore>,
}

fn content(value: Value, failed: bool) -> Result<Value> {
    let text = value.to_string();
    ensure!(
        text.len() <= 8 << 20,
        "narrow the test selection to reduce the response"
    );
    Ok(json!({"isError":failed, "content":[{"type":"text","text":text}]}))
}

impl Service {
    pub fn new(home: PathBuf, flags: Flags) -> Self {
        Self {
            home,
            flags,
            paused: Default::default(),
            slots: std::sync::Arc::new(Semaphore::new(8)),
        }
    }

    // Each HTTP peer owns independent conversations and teardown.
    // Only the host's bound on simultaneously live fixtures is shared.
    pub fn peer(&self) -> Self {
        Self {
            home: self.home.clone(),
            flags: self.flags.clone(),
            paused: Default::default(),
            slots: self.slots.clone(),
        }
    }

    fn args(&self) -> Args {
        Args {
            config: self.flags.config.clone(),
            preset: self.flags.preset.clone(),
            allow_web_server: self.flags.allow_web_server,
            allow_git_info: self.flags.allow_git_info,
            test_env: self.flags.test_env.clone(),
            // A peer may invoke tests, never enable a reporter or request
            // an update to the project's tracked snapshot baselines.
            reporter: vec!["null".into()],
            quiet: true,
            update_snapshots: Some(crate::agent::browser::SnapshotUpdate::None),
            ..Default::default()
        }
    }

    pub async fn shutdown(&self) {
        let sessions = self.paused.take();
        futures_util::future::join_all(sessions.into_values().map(|paused| async move {
            if let Err(error) = paused.finish().await {
                eprintln!("test cleanup failed: {error:#}");
            }
        }))
        .await;
    }

    pub async fn call(
        &self,
        owner: &Controller,
        name: &str,
        mut args: Value,
        cancel: &Cancellation,
    ) -> Value {
        let key = owner.storage_key();
        // The transport serializes this owner's calls. Take the entry out
        // before an await so other conversations can operate concurrently.
        let mut paused = self.paused.borrow_mut().remove(key);
        let result = Box::pin(self.dispatch(&mut paused, name, &mut args, cancel)).await;
        if let Some(session) = paused {
            if cancel.is_cancelled() {
                session
                    .checkpoint
                    .gateway
                    .release(&session.checkpoint.owner)
                    .await;
            }
            self.paused.borrow_mut().insert(key.to_owned(), session);
        }
        result.unwrap_or_else(
            |e| json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]}),
        )
    }

    async fn dispatch(
        &self,
        paused: &mut Option<Paused>,
        name: &str,
        p: &mut Value,
        cancel: &Cancellation,
    ) -> Result<Value> {
        if let Some(action) = name.strip_prefix("browser_") {
            let active = paused
                .as_mut()
                .context("use planner_setup_page, generator_setup_page or test_debug first")?;
            let checkpoint = &active.checkpoint;
            if matches!(action, "resume" | "close") {
                ensure!(p == &json!({}), "test completion takes no arguments");
                let out = paused.take().unwrap().finish().await?;
                return content(json!({"status":"resumed","report":out}), false);
            }
            ensure!(tools::browser_tool(action), "not a test browser tool");
            let intent = p.as_object_mut().unwrap().remove("intent");
            ensure!(
                intent.as_ref().is_none_or(Value::is_string),
                "expected a string intent"
            );
            let recording = active.journal.is_some();
            let operation = async {
                let locator = if recording && p["target"].is_string() {
                    checkpoint.gateway.locator(&checkpoint.owner, p).await.ok()
                } else {
                    None
                };
                let result = Box::pin(checkpoint.gateway.content(
                    &checkpoint.owner,
                    action,
                    p.take(),
                ))
                .await;
                (locator, result)
            };
            let (locator, result) = tokio::select! {
                biased;
                _=cancel.cancelled()=>return Ok(Value::Null),
                output=Box::pin(operation)=>output,
            };
            if let Some(log) = &mut active.journal {
                log.record(action, intent, locator, result["isError"] == false);
            }
            return Ok(result);
        }
        tools::validate(name, p)?;
        if name.starts_with("planner_") && name != "planner_setup_page" {
            let root = config::file(&self.args())?.0;
            return content(tools::plan(name, &root, p)?, false);
        }
        if matches!(name, "generator_write_test" | "generator_read_log") {
            let log = paused
                .as_ref()
                .and_then(|s| s.journal.as_ref())
                .context("use generator_setup_page first")?;
            return content(log.output(name, p)?, false);
        }
        let mut args = self.args();
        let setup = matches!(name, "planner_setup_page" | "generator_setup_page");
        let inspect = setup || name == "test_debug";
        args.list = name == "test_list";
        args.pass_with_no_tests = args.list;
        if name == "test_run" {
            if let Some(locations) = p.get("locations") {
                args.filters = serde_json::from_value(locations.clone())?;
            }
            if let Some(projects) = p.get("projects") {
                args.project = serde_json::from_value(projects.clone())?;
            }
        }
        if inspect {
            args.headed = !self.flags.headless
                && std::env::var_os("CI").is_none()
                && (!cfg!(target_os = "linux")
                    || std::env::var_os("DISPLAY").is_some()
                    || std::env::var_os("WAYLAND_DISPLAY").is_some());
            if !setup {
                args.timeout = Some(0)
            }
            args.workers = Some("1".into());
            args.retries = Some(0);
            args.global_timeout = Some(0);
            if setup {
                args.repeat_each = Some(1);
                if let Some(project) = p["project"].as_str() {
                    args.project = vec![project.to_owned()];
                }
            }
        }
        let mut options = Box::pin(Options::load(&args, self.home.clone())).await?;
        if self.flags.headless || name == "test_debug" {
            for (i, project) in options.projects.iter_mut().enumerate() {
                let settings = &mut project.settings["use"];
                if self.flags.headless {
                    settings["headless"] = json!(true)
                }
                if name == "test_debug" {
                    settings["actionTimeout"] = json!(5000)
                }
                options.config["projects"][i]["use"] = settings.clone();
            }
        }
        let (ready, mut waiting) = oneshot::channel();
        let mut journal = None;
        let target = if setup {
            let (project, path, create) = seed(&options, p)?;
            if create {
                report::publish(
                    &options.root,
                    path.strip_prefix(&options.root)?,
                    SEED.as_bytes(),
                )?;
            }
            if name == "generator_setup_page" {
                journal = Some(tools::Journal::new(
                    &options.root,
                    project,
                    &path,
                    &p["plan"],
                )?);
            }
            let file = path
                .strip_prefix(&project.directory)?
                .to_string_lossy()
                .replace('\\', "/");
            Some(Target::Seed {
                project: project.name.clone(),
                file,
            })
        } else if inspect {
            Some(Target::Failure {
                id: p["test"]["id"].as_str().unwrap().into(),
                title: p["test"]["title"].as_str().unwrap().into(),
            })
        } else {
            None
        };
        let inspection = target.map(|target| Inspection {
            target,
            selected: OnceCell::new(),
            ready: RefCell::new(Some(ready)),
        });
        options.mcp = Some(Run {
            inspection,
            cancel: cancel.clone(),
        });
        if !args.list
            && let Some(previous) = paused.take()
        {
            previous.finish().await?;
        }
        // Entries leave the map during a browser command. Count reservations
        // as well as paused jobs so concurrent setups cannot exceed the cap.
        let slot = if inspect {
            Some(
                self.slots
                    .clone()
                    .try_acquire_owned()
                    .context("too many suspended tests, finish a test with browser_resume")?,
            )
        } else {
            None
        };
        let mut job: Job = Box::pin(async move {
            let mut out = Value::Null;
            Box::pin(args.run_with(options, &mut out, Instant::now())).await?;
            Ok(out)
        });
        tokio::select! {
            biased;
            _=cancel.cancelled()=>{
                // Let workers observe cancellation, run project teardown
                // and close browsers. A stuck hook cannot hold stdio open.
                let _ = tokio::time::timeout(Duration::from_secs(5),job).await;
                Ok(Value::Null)
            }
            out=&mut job=>{
                let out = out?;
                let failed = out["result"]=="failed" || setup;
                content(out,failed)
            }
            Ok(checkpoint)=&mut waiting,if inspect=>{
                let result = content(checkpoint.details.clone(), false)?;
                *paused=Some(Paused { checkpoint, job, journal, _slot:slot.unwrap() });
                Ok(result)
            }
        }
    }
}

pub(super) const SEED: &str = "import { test } from '@playwright/test'\n\ntest('seed', async ({ page }) => {\n    // Navigate or prepare the application here. Keep the page open for inspection.\n    await page.goto('about:blank')\n})\n";

pub(super) fn seed<'a>(
    options: &'a Options,
    args: &Value,
) -> Result<(&'a config::Project, PathBuf, bool)> {
    let project = options
        .projects
        .iter()
        .enumerate()
        .find(|(index, p)| {
            if let Some(name) = args["project"].as_str() {
                return name == p.name && !p.teardown;
            }
            p.selected
                && !p.teardown
                && !options
                    .projects
                    .iter()
                    .any(|q| q.included && !q.teardown && q.dependencies.contains(index))
        })
        .context("no matching seed project")?
        .1;
    let files = discover::project_files(options, project)?;
    let root = &options.root;
    let dir = &project.directory;
    if let Some(name) = args["seedFile"].as_str() {
        for base in [dir, root] {
            let path = source::local(root, base, name)?;
            if files.contains(&path) {
                return Ok((project, path, false));
            }
        }
        bail!("seed file not found in this project's tests")
    }
    if let Some(path) = files
        .into_iter()
        .find(|p| p.file_name().unwrap().to_string_lossy().contains("seed"))
    {
        return Ok((project, path, false));
    }
    let path = dir.strip_prefix(root)?.join("seed.spec.ts");
    ensure!(
        discover::TestFiles::new(project)?.accepts(&root.join(&path)),
        "seed.spec.ts is excluded by this project, specify a matching seedFile"
    );
    Ok((project, root.join(path), true))
}
