//! Resolve file, project and command-line defaults once. Worker options
//! are data. Launch authority remains with the host's browser presets.
use super::{
    Args, collect,
    discover::{External, Retries},
    source, tsconfig,
    web_server::{self, Environment, Spec},
};
use crate::agent::browser::SnapshotUpdate;
use anyhow::{Context, Result, bail, ensure};
use globset::GlobBuilder;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RetryStrategy {
    Immediate,
    Deferred,
    Isolated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum PreserveOutput {
    Always,
    Never,
    FailuresOnly,
}

pub(super) struct Options {
    pub home: PathBuf,
    pub debug: Option<(crate::browser::ipc::test::Mode, crate::browser::Controller)>,
    pub ui: Option<std::rc::Rc<super::ui::Session>>,
    pub mcp: Option<super::mcp::Run>,
    pub server: Option<super::server::Run>,
    pub root: PathBuf,
    tsconfig: Option<PathBuf>,
    external: External,
    pub config: Value,
    pub projects: Vec<Project>,
    pub servers: Vec<Spec>,
    pub allow_web_server: bool,
    pub environment: std::cell::RefCell<Environment>,
    pub setup: Vec<PathBuf>,
    pub teardown: Vec<PathBuf>,
    pub workers: usize,
    pub output: PathBuf,
    pub preserve_output: PreserveOutput,
    pub last_run: PathBuf,
    pub reporters: Vec<Reporter>,
    pub shard: Option<(usize, usize)>,
    pub seed: Option<u64>,
    pub max_failures: usize,
    pub retry_strategy: RetryStrategy,
    pub global_timeout: u64,
    pub update_snapshots: SnapshotUpdate,
    pub source_method: super::inline::Method,
    pub run_agents: super::perform::Mode,
    pub agent_model: Option<String>,
    pub fail_flaky: bool,
    pub forbid_only: bool,
    pub quiet: bool,
}

pub(super) struct Project {
    pub name: String,
    pub settings: Value,
    pub servers: Vec<Spec>,
    pub directory: PathBuf,
    pub output: PathBuf,
    pub workers: usize,
    pub retries: Retries,
    pub repeat: usize,
    pub timeout: u64,
    pub dependencies: Vec<usize>,
    pub teardown: bool,
    pub selected: bool,
    pub included: bool,
}

pub(super) fn file(args: &Args) -> Result<(PathBuf, Option<PathBuf>)> {
    let location = args
        .config
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()
        .context("missing test configuration or directory")?;
    if location.is_file() {
        return Ok((location.parent().unwrap().to_owned(), Some(location)));
    }
    for prefix in ["cyberhand", "playwright"] {
        for ext in ["ts", "js", "mts", "mjs", "cts", "cjs", "json", "jsonc"] {
            let path = location.join(format!("{prefix}.config.{ext}"));
            if path.try_exists()? {
                ensure!(
                    path.is_file() && !path.is_symlink(),
                    "expected a regular test configuration"
                );
                return Ok((location, Some(path)));
            }
        }
    }
    Ok((location, None))
}

async fn read(path: &Path, tsconfig: Option<&Path>, environment: &Environment) -> Result<Value> {
    if matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("json" | "jsonc")
    ) {
        let text = source::read(path)?;
        let mut bytes = text.trim_start_matches('\u{feff}').as_bytes().to_vec();
        crate::config::strip_jsonc(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    } else {
        collect(
            &source::module(path.parent().unwrap(), path, tsconfig, &External::default())?,
            true,
            json!(environment),
        )
        .await
    }
}

pub(super) fn relative(path: &Path) -> Result<&Path> {
    ensure!(!path.as_os_str().is_empty() && path.components().all(|part|matches!(part,Component::Normal(name) if !name.eq_ignore_ascii_case(".git") && !name.to_string_lossy().contains(':')) || part==Component::CurDir),
        "expected a relative path inside the test workspace");
    Ok(path)
}

fn concurrency(count: &str) -> Result<usize> {
    let n = if let Some(percent) = count.strip_suffix('%') {
        let value = percent.parse::<usize>()?;
        ensure!(
            (1..=100).contains(&value),
            "expected a CPU percentage from 1% through 100%"
        );
        (std::thread::available_parallelism().map_or(1, usize::from) * value / 100).clamp(1, 64)
    } else {
        count.parse()?
    };
    ensure!((1..=64).contains(&n), "use 1 to 64 workers");
    Ok(n)
}

pub(super) fn number(value: &Value, key: &str, default: u64) -> Result<u64> {
    let Some(item) = value.get(key) else {
        return Ok(default);
    };
    item.as_u64()
        .filter(|v| *v <= u32::MAX as u64)
        .with_context(|| format!("expected nonnegative integer {key}"))
}

fn flag(value: &Value, key: &str) -> Result<bool> {
    value.get(key).map_or(Ok(false), |item| {
        item.as_bool()
            .with_context(|| format!("expected boolean {key}"))
    })
}

fn settings(args: &Args, config: &Value) -> Result<Vec<Value>> {
    if let Some(browser) = args.browser.as_deref() {
        ensure!(
            config.get("projects").is_none(),
            "choose --project for a multi-project configuration"
        );
        return Ok(["chromium", "firefox", "webkit"]
            .iter()
            .filter(|b| browser == "all" || browser == **b)
            .map(|b| json!({"name":b,"use":{"browserName":b}}))
            .collect());
    }
    match config.get("projects") {
        Some(value) => Ok(value.as_array().context("expected projects array")?.clone()),
        None => Ok(vec![json!({})]),
    }
}

/// A reporter can occur more than once with different destinations.
/// Preserve its options instead of folding entries by name.
pub(super) struct Reporter {
    pub name: String,
    pub settings: Value,
    pub module: Option<PathBuf>,
}

/// Only the selected built-in reporter sees these overrides. They are
/// read after constructing the script-visible configuration, so a worker
/// still receives only the environment explicitly allowed by its host.
fn reporter_environment(reporter: &mut Reporter, root: &Path) -> Result<()> {
    let name = reporter.name.as_str();
    if !matches!(
        name,
        "html" | "junit" | "json" | "blob" | "list" | "failures" | "dot" | "line" | "github"
    ) {
        return Ok(());
    }
    let prefix = format!("PLAYWRIGHT_{}_", name.to_ascii_uppercase());
    let read = |suffix: &str| {
        std::env::var(format!("{prefix}{suffix}"))
            .ok()
            .filter(|s| !s.is_empty())
    };
    let settings = &mut reporter.settings;
    let mut boolean = |suffix: &str, key: &str| -> Result<()> {
        if let Some(s) = read(suffix) {
            settings[key] = json!(!matches!(s.to_ascii_lowercase().as_str(), "false" | "0"));
        }
        flag(settings, key)?;
        Ok(())
    };
    if matches!(name, "list" | "failures" | "dot" | "line" | "github") {
        boolean("OMIT_TAGS", "omitTags")?;
        if name == "list" {
            boolean("PRINT_STEPS", "printSteps")?;
            boolean("PRINT_FAILURES_INLINE", "printFailuresInline")?;
        }
        return Ok(());
    }
    if name != "blob" {
        boolean("ONLY_FAILURES", "onlyFailures")?;
    }
    if name == "html" {
        boolean("NO_SNIPPETS", "noSnippets")?;
        boolean("NO_COPY_PROMPT", "noCopyPrompt")?;
        boolean("DO_NOT_INLINE_ASSETS", "doNotInlineAssets")?;
        boolean("MERGE_FILES", "mergeFiles")?;
        for (suffix, key) in [
            ("TITLE", "title"),
            ("ATTACHMENTS_BASE_URL", "attachmentsBaseURL"),
            ("OPEN", "open"),
            ("HOST", "host"),
        ] {
            if let Some(value) = read(suffix) {
                settings[key] = json!(value);
            }
        }
        if let Some(port) = read("PORT") {
            settings["port"] = json!(port.parse::<u16>().context("invalid HTML report port")?);
        }
        if let Some(port) = settings.get("port") {
            ensure!(
                port.as_u64().is_some_and(|n| n <= u16::MAX as u64),
                "invalid HTML report port"
            );
        }
        if let Some(mode) = settings.get("open") {
            ensure!(
                matches!(mode.as_str(), Some("always" | "on-failure" | "never")),
                "expected HTML open mode always, on-failure or never"
            );
        }
        super::report::html::base_url(settings)?;
    } else if name == "junit" {
        boolean("INCLUDE_RETRIES", "includeRetries")?;
        boolean("STRIP_ANSI", "stripANSIControlSequences")?;
        boolean("OMIT_TAGS", "omitTags")?;
        boolean("INCLUDE_PROJECT_IN_TEST_NAME", "includeProjectInTestName")?;
        boolean("ADD_FILE_ATTRIBUTE", "addFileAttribute")?;
        for (suffix, key) in [
            ("SUITE_NAME", "suiteName"),
            ("SUITE_ID", "suiteId"),
            ("FILE_ROOT", "fileRoot"),
        ] {
            if let Some(value) = read(suffix) {
                settings[key] = json!(value);
            }
        }
    }
    // An environment path is relative to the invoking directory. The
    // same workspace boundary and no-clobber policy apply to every path.
    let output = |value: String| -> Result<PathBuf> {
        let path = std::path::absolute(value)?;
        // The workspace was canonicalized and may have the Windows
        // verbatim prefix even when the invoking directory does not.
        let base = path
            .ancestors()
            .find(|dir| dir.canonicalize().ok().as_deref() == Some(root))
            .context("report path must be inside the configuration root")?;
        let relative_path = path.strip_prefix(base)?;
        if relative_path.as_os_str().is_empty() {
            return Ok(PathBuf::from("."));
        }
        Ok(relative(relative_path)?.to_owned())
    };
    if let Some(path) = read("OUTPUT_DIR") {
        settings[if name == "html" {
            "outputFolder"
        } else {
            "outputDir"
        }] = json!(output(path)?);
    }
    if name != "html" {
        if let Some(path) = read("OUTPUT_FILE") {
            settings["outputFile"] = json!(output(path)?);
        }
        if let Some(path) = read("OUTPUT_NAME") {
            settings["fileName"] = json!(relative(Path::new(&path))?);
        }
    }
    Ok(())
}

fn reporters(args: &Args, config: &Value, root: &Path) -> Result<Vec<Reporter>> {
    let mut specs = Vec::new();
    if !args.reporter.is_empty() {
        specs.extend(args.reporter.iter().cloned().map(Value::String));
    } else if let Some(value) = config.get("reporter") {
        match value {
            Value::String(_) => specs.push(value.clone()),
            Value::Array(items) => specs.extend(items.iter().cloned()),
            _ => bail!("invalid reporter configuration"),
        }
    }
    specs.extend(args.add_reporter.iter().cloned().map(Value::String));
    ensure!(specs.len() <= 32, "too many reporters");
    specs
        .into_iter()
        .map(|spec| {
            let (name, settings) = if let Some(items) = spec.as_array() {
                ensure!((1..=2).contains(&items.len()), "use [reporter, options]");
                (
                    &items[0],
                    items.get(1).cloned().unwrap_or_else(|| json!({})),
                )
            } else {
                (&spec, json!({}))
            };
            let name = name.as_str().context("invalid reporter name")?.to_owned();
            ensure!(settings.is_object(), "expected options for reporter {name}");
            let module = if matches!(
                name.as_str(),
                "json"
                    | "html"
                    | "junit"
                    | "dot"
                    | "list"
                    | "line"
                    | "failures"
                    | "github"
                    | "blob"
                    | "perfetto"
                    | "coverage"
                    | "null"
            ) {
                None
            } else {
                Some(
                    source::resolve(root, root, &name)
                        .with_context(|| format!("unsupported reporter {name}"))?,
                )
            };
            for key in ["outputFile", "outputDir", "outputFolder", "fileName"] {
                if let Some(value) = settings.get(key) {
                    relative(Path::new(
                        value.as_str().context("expected a relative report path")?,
                    ))?;
                }
            }
            Ok(Reporter {
                name,
                settings,
                module,
            })
        })
        .collect()
}

// Resolve every declared hook before the first one can acquire resources.
// FullConfig exposes the first resolved path, even for an ordered list.
fn hooks(config: &mut Value, root: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let paths = match &config[name] {
        Value::Null => return Ok(vec![]),
        Value::Array(paths) => paths.as_slice(),
        value => std::slice::from_ref(value),
    };
    ensure!(paths.len() <= 16, "too many {name} hooks");
    let files = paths
        .iter()
        .map(|value| {
            let path = value
                .as_str()
                .filter(|p| !p.is_empty())
                .with_context(|| format!("expected {name} file name"))?;
            source::resolve(root, root, path)
        })
        .collect::<Result<Vec<_>>>()?;
    config[name] = json!(files.first());
    Ok(files)
}

impl Options {
    pub fn module(&self, path: &Path) -> Result<source::Program> {
        source::module(&self.root, path, self.tsconfig.as_deref(), &self.external)
    }

    pub async fn load(args: &Args, home: PathBuf) -> Result<Self> {
        Self::from_config(args, home, file(args)?, false).await
    }

    pub async fn load_merge(args: &Args, home: PathBuf) -> Result<Self> {
        // A report archive never nominates a configuration or a script.
        // Only an explicit merge configuration supplies reporter options.
        let location = if args.config.is_some() {
            file(args)?
        } else {
            (std::env::current_dir()?.canonicalize()?, None)
        };
        Self::from_config(args, home, location, true).await
    }

    async fn from_config(
        args: &Args,
        home: PathBuf,
        (root, path): (PathBuf, Option<PathBuf>),
        merging: bool,
    ) -> Result<Self> {
        // Only a command-line override is known while evaluating the
        // configuration itself. Its own tsconfig setting applies later.
        let mut tsconfig = args
            .tsconfig
            .as_ref()
            .map(|path| tsconfig::explicit(&root, &std::path::absolute(path)?))
            .transpose()?;
        // Configuration, hooks and workers get only explicitly named
        // values. No interpreter obtains a view of the host environment.
        let mut environment = Environment::new();
        for name in &args.test_env {
            ensure!(
                !name.is_empty() && !name.contains(['=', '\0']),
                "invalid test environment name"
            );
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.clone(), value);
            }
        }
        let mut config = match &path {
            Some(path) => read(path, tsconfig.as_deref(), &environment)
                .await
                .with_context(|| format!("reading {}", path.display()))?,
            None => json!({}),
        };
        ensure!(config.is_object(), "expected a test configuration object");
        if merging {
            // Merge hosts often have no checkout of the original tests,
            // setup hooks or browsers.
            config.as_object_mut().unwrap().retain(|key, _| {
                matches!(
                    key.as_str(),
                    "reporter"
                        | "outputDir"
                        | "failOnFlakyTests"
                        | "quiet"
                        | "reportSlowTests"
                        | "metadata"
                        | "tsconfig"
                        | "build"
                )
            });
        }
        if tsconfig.is_none()
            && let Some(file) = config.get("tsconfig")
        {
            tsconfig = Some(tsconfig::explicit(
                &root,
                Path::new(file.as_str().context("expected a tsconfig path")?),
            )?);
        }
        if let Some(file) = &tsconfig {
            config["tsconfig"] = json!(file);
        }
        let update_snapshots = match args.update_snapshots {
            Some(mode) => mode,
            None => config
                .get("updateSnapshots")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default(),
        };
        config["updateSnapshots"] = json!(update_snapshots);
        // A project cannot authorize rewriting its own generated code.
        // Explicit CLI selection still permits the normal update modes.
        let source_method = match args.update_source_method {
            None if args.run_agents != super::perform::Mode::None => super::inline::Method::Patch,
            Some(method) => method,
            None => config
                .get("updateSourceMethod")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default(),
        };
        config["updateSourceMethod"] = json!(source_method);
        let setup = hooks(&mut config, &root, "globalSetup")?;
        let teardown = hooks(&mut config, &root, "globalTeardown")?;
        let (servers, base) = web_server::specs(&config["webServer"])?;
        if !config["webServer"].is_object() {
            config["webServer"] = Value::Null;
        }
        if let Some(url) = &base {
            environment.insert("PLAYWRIGHT_TEST_BASE_URL".into(), url.clone());
        }
        let workers = if args.debug.is_some() {
            1
        } else if let Some(value) = args.workers.as_deref() {
            concurrency(value)?
        } else if let Some(value) = config.get("workers") {
            concurrency(
                &value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned),
            )?
        } else {
            concurrency("50%")?
        };
        let slow = config
            .as_object_mut()
            .unwrap()
            .entry("reportSlowTests")
            .or_insert(json!({}));
        if !slow.is_null() {
            ensure!(slow.is_object(), "expected reportSlowTests options or null");
            let max = number(slow, "max", 5)?;
            let threshold = slow.get("threshold").map_or(Ok(300_000.0), |v| {
                v.as_f64()
                    .filter(|n| *n >= 0.0)
                    .context("expected a nonnegative reportSlowTests threshold in milliseconds")
            })?;
            *slow = json!({"max":max,"threshold":threshold});
        }
        let preserve_output = serde_json::from_value(
            config
                .as_object_mut()
                .unwrap()
                .entry("preserveOutput")
                .or_insert(json!("always"))
                .clone(),
        )
        .context("expected preserveOutput always, never or failures-only")?;
        let output_dir = |row: &Value, fallback: &Path| -> Result<PathBuf> {
            let dir = match (&args.output, row.get("outputDir")) {
                (Some(cli), _) => cli.as_path(),
                (_, Some(value)) => {
                    Path::new(value.as_str().context("expected an outputDir path")?)
                }
                _ => fallback,
            };
            Ok(relative(dir)?.to_owned())
        };
        let output = output_dir(&config, Path::new("test-results"))?;
        let last_run = args
            .last_failed_file
            .clone()
            .unwrap_or_else(|| output.join(".last-run.json"));
        relative(&last_run)?;
        let max_failures = if args.fail_fast || args.debug.is_some() {
            1
        } else {
            args.max_failures
                .unwrap_or(number(&config, "maxFailures", 0)? as usize)
        };
        let global_timeout = args
            .global_timeout
            .unwrap_or(number(&config, "globalTimeout", 0)?);
        ensure!(
            global_timeout <= u32::MAX as u64,
            "global timeout too large"
        );
        let retry_strategy = serde_json::from_value(
            config
                .as_object_mut()
                .unwrap()
                .entry("retryStrategy")
                .or_insert(json!("immediate"))
                .clone(),
        )
        .context("expected retryStrategy immediate, deferred or isolated")?;
        let fail_flaky = args.fail_on_flaky_tests || flag(&config, "failOnFlakyTests")?;
        let forbid_only = args.forbid_only || flag(&config, "forbidOnly")?;
        let quiet = args.quiet || flag(&config, "quiet")?;
        let mut reporters = reporters(args, &config, &root)?;
        let shard = if let Some(value) = &args.shard {
            let (index, count) = value
                .split_once('/')
                .context("expected shard current/total")?;
            Some((index.parse::<usize>()?, count.parse::<usize>()?))
        } else if config["shard"].is_object() {
            Some((
                number(&config["shard"], "current", 0)? as usize,
                number(&config["shard"], "total", 0)? as usize,
            ))
        } else {
            None
        };
        if let Some((i, n)) = shard {
            ensure!(
                i > 0 && i <= n && n <= u32::MAX as usize,
                "invalid shard current/total"
            )
        }
        let seed = match args.shuffle.as_deref() {
            Some("random") => Some((uuid::Uuid::new_v4().as_u128() & 0xffff_ffff) as u64),
            Some(n) => Some(n.parse()?),
            None => None,
        };
        let mut projects = vec![];
        let mut names = BTreeSet::new();
        let selectors = args
            .project
            .iter()
            .map(|pattern| {
                Ok(GlobBuilder::new(pattern)
                    .case_insensitive(true)
                    .build()?
                    .compile_matcher())
            })
            .collect::<Result<Vec<_>>>()?;
        let mut matched = BTreeSet::new();
        for mut row in settings(args, &config)? {
            ensure!(row.is_object(), "expected a project object");
            let name = row
                .get("name")
                .map_or(Ok(""), |v| v.as_str().context("invalid project name"))?
                .to_owned();
            ensure!(names.insert(name.clone()), "duplicate project name {name}");
            for (i, matcher) in selectors.iter().enumerate() {
                if matcher.is_match(&name) {
                    matched.insert(i);
                }
            }
            let selected = if selectors.is_empty() {
                row.get("default")
                    .map_or(Ok(true), |_| flag(&row, "default"))?
            } else {
                selectors.iter().any(|m| m.is_match(&name))
            };
            let (local_servers, project_base) = web_server::specs(&row["webServer"])?;
            row["webServer"] = match row["webServer"].take() {
                Value::Null => json!([]),
                array @ Value::Array(_) => array,
                single => json!([single]),
            };
            for key in [
                "testDir",
                "testMatch",
                "testIgnore",
                "grep",
                "grepInvert",
                "timeout",
                "repeatEach",
                "retries",
                "metadata",
                "expect",
                "fullyParallel",
                "snapshotDir",
                "snapshotPathTemplate",
                "ignoreSnapshots",
                "respectGitIgnore",
            ] {
                if row.get(key).is_none()
                    && let Some(value) = config.get(key)
                {
                    row[key] = value.clone()
                }
            }
            // An explicit testDir may intentionally point into a
            // generated, ignored directory. Projects can override either default.
            let respect = if row.get("respectGitIgnore").is_some() {
                flag(&row, "respectGitIgnore")?
            } else {
                row.get("testDir").is_none()
            };
            row["respectGitIgnore"] = json!(respect);
            let directory = root.join(row["testDir"].as_str().unwrap_or("."));
            let directory = if !directory.try_exists()? {
                // An empty project can declare testDir before it has any
                // files. Only publication of the chosen seed creates it.
                let local = relative(
                    directory
                        .strip_prefix(&root)
                        .context("testDir must be inside the configuration directory")?,
                )?;
                source::local(&root, &root, &local.to_string_lossy().replace('\\', "/"))?
            } else {
                let dir = directory
                    .canonicalize()
                    .with_context(|| format!("missing testDir in {name}"))?;
                ensure!(
                    dir.is_dir() && dir.starts_with(&root),
                    "testDir must be inside the configuration directory"
                );
                dir
            };
            let timeout = if args.debug.is_some() {
                0
            } else {
                args.timeout.unwrap_or(number(&row, "timeout", 30000)?)
            };
            let retries = match args.retries {
                Some(count) => Retries::parse(&json!(count))?,
                None => row
                    .get("retries")
                    .map(Retries::parse)
                    .transpose()?
                    .unwrap_or_default(),
            };
            let repeat = args
                .repeat_each
                .unwrap_or(number(&row, "repeatEach", 1)? as usize);
            ensure!(
                timeout <= u32::MAX as u64 && (1..=10000).contains(&repeat),
                "invalid timeout or repeat count"
            );
            // FullProject exposes the resolved project setting. A
            // smaller global pool limits scheduling independently, and
            // an omitted project override stays absent from FullProject.
            let cap = if let Some(value) = row.get("workers") {
                let limit = concurrency(
                    &value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned),
                )?;
                let limit = if args.debug.is_some() { 1 } else { limit };
                row["workers"] = json!(limit);
                limit.min(workers)
            } else {
                workers
            };
            let mut options = config.get("use").cloned().unwrap_or_else(|| json!({}));
            ensure!(options.is_object(), "expected use options");
            if let Some(extra) = row.get("use") {
                options.as_object_mut().unwrap().extend(
                    extra
                        .as_object()
                        .context("expected project use options")?
                        .clone(),
                );
            }
            if let Some(value) = &args.preset {
                options["preset"] = json!(value)
            }
            if let Some(value) = &args.trace {
                options["trace"] = json!(value)
            } else if args.ui.enabled() && options.get("trace").is_none() {
                options["trace"] = json!({"mode":"on","snapshots":{"dom":true,"aria":true,"screen":true},"screenshots":true,"sources":true});
            }
            if args.headed || args.debug.is_some() {
                options["headless"] = json!(false)
            }
            if options["browserName"].is_null() {
                options["browserName"] = options
                    .get("defaultBrowserType")
                    .cloned()
                    .unwrap_or(json!("chromium"))
            }
            if options.get("baseURL").is_none()
                && let Some(url) = project_base.as_ref().or(base.as_ref())
            {
                options["baseURL"] = json!(url);
            }
            row["use"] = options;
            row["name"] = json!(name);
            row["testDir"] = json!(directory);
            let project_output = output_dir(&row, &output)?;
            row["outputDir"] = json!(root.join(&project_output));
            row["timeout"] = json!(timeout);
            row["retries"] = json!(retries.max);
            row["repeatEach"] = json!(repeat);
            row["fullyParallel"] = json!(args.fully_parallel || flag(&row, "fullyParallel")?);
            row["ignoreSnapshots"] = json!(args.ignore_snapshots || flag(&row, "ignoreSnapshots")?);
            projects.push(Project {
                name,
                settings: row,
                servers: local_servers,
                directory,
                output: project_output,
                workers: cap,
                timeout,
                retries,
                repeat,
                selected,
                included: selected,
                dependencies: vec![],
                teardown: false,
            });
        }
        for (i, pattern) in args.project.iter().enumerate() {
            ensure!(matched.contains(&i), "no project matched {pattern}")
        }
        if !args.no_deps {
            dependencies(&mut projects)?
        }
        let tags = match config.get("tag") {
            None => Vec::new(),
            Some(Value::String(tag)) => vec![tag.clone()],
            Some(value) => serde_json::from_value::<Vec<String>>(value.clone())
                .context("expected tag to be a string or an array of strings")?,
        };
        ensure!(
            tags.iter().all(|tag| tag.starts_with('@')),
            "test tags must start with @"
        );
        config["tags"] = json!(tags);
        config["argv"] = json!(args.argv);
        config["version"] = json!(env!("CARGO_PKG_VERSION"));
        config["shard"] =
            json!(shard.map(|(current, total)| json!({"current":current,"total":total})));
        config["fullyParallel"] = json!(args.fully_parallel || flag(&config, "fullyParallel")?);
        if config["metadata"].is_null() {
            config["metadata"] = json!({})
        }
        // Send names once. The interpreter binds them to the same
        // FullProject objects, excluding implicit dependencies.
        config["filteredProjects"] = json!(
            projects
                .iter()
                .filter(|p| p.selected)
                .map(|p| &p.name)
                .collect::<Vec<_>>()
        );
        let mut resolved = Vec::new();
        for project in &projects {
            let mut row = project.settings.clone();
            row["snapshotDir"] = json!(match row["snapshotDir"].as_str() {
                Some(path) => root.join(relative(Path::new(path))?),
                None => project.directory.clone(),
            });
            if row["metadata"].is_null() {
                row["metadata"] = json!({})
            }
            if row["dependencies"].is_null() {
                row["dependencies"] = json!([])
            }
            resolved.push(row);
        }
        config["projects"] = Value::Array(resolved);
        config["workers"] = json!(workers);
        config["rootDir"] = json!(root);
        config["configFile"] = json!(path);
        config["globalTimeout"] = json!(global_timeout);
        config["maxFailures"] = json!(max_failures);
        config["forbidOnly"] = json!(forbid_only);
        config["failOnFlakyTests"] = json!(fail_flaky);
        config["quiet"] = json!(quiet);
        config["reporter"] = Value::Array(
            reporters
                .iter()
                .map(|v| json!([v.name, v.settings]))
                .collect(),
        );
        for reporter in &mut reporters {
            reporter_environment(reporter, &root)?;
        }
        if !merging {
            super::git_info::capture(&root, &mut config, &environment, args.allow_git_info)?;
        }
        Ok(Self {
            home,
            ui: None,
            mcp: None,
            server: None,
            debug: args
                .debug
                .map(|mode| {
                    crate::browser::Controller::cli(args.controller.as_deref())
                        .map(|owner| (mode, owner))
                })
                .transpose()?,
            root,
            tsconfig,
            external: External::new(&config["build"])?,
            config,
            projects,
            servers,
            allow_web_server: args.allow_web_server,
            environment: std::cell::RefCell::new(environment),
            setup,
            teardown,
            workers,
            output,
            preserve_output,
            last_run,
            reporters,
            shard,
            seed,
            max_failures,
            retry_strategy,
            global_timeout,
            update_snapshots,
            source_method,
            run_agents: args.run_agents,
            agent_model: args.agent_model.clone(),
            fail_flaky,
            forbid_only,
            quiet,
        })
    }
}

// A teardown waits for every consumer of its setup, including indirect
// dependents. Build this ordering separately from the success condition
// so a failed dependent can still be cleaned up.
fn dependencies(projects: &mut [Project]) -> Result<()> {
    let mut teardowns = vec![];
    for index in 0..projects.len() {
        let resolve = |name: &Value| -> Result<usize> {
            let s = name.as_str().context("expected a project name")?;
            projects
                .iter()
                .position(|p| p.name == s)
                .with_context(|| format!("unknown project {s}"))
        };
        if let Some(name) = projects[index].settings.get("teardown") {
            teardowns.push((index, resolve(name)?))
        }
        let deps = projects[index]
            .settings
            .get("dependencies")
            .map(|values| {
                values
                    .as_array()
                    .context("invalid dependencies")?
                    .iter()
                    .map(resolve)
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        projects[index].dependencies = deps;
    }
    let mut closure = projects
        .iter()
        .map(|p| p.dependencies.iter().copied().collect::<BTreeSet<_>>())
        .collect::<Vec<_>>();
    for k in 0..projects.len() {
        let from = closure[k].clone();
        for set in &mut closure {
            if set.contains(&k) {
                set.extend(&from)
            }
        }
    }
    for (i, deps) in closure.iter().enumerate() {
        ensure!(!deps.contains(&i), "circular project dependencies");
        if projects[i].selected {
            for &dep in deps {
                projects[dep].included = true
            }
        }
    }
    for (setup, end) in teardowns {
        ensure!(
            setup != end
                && projects[end].dependencies.is_empty()
                && closure.iter().all(|c| !c.contains(&end)),
            "teardown projects cannot have dependencies or dependents"
        );
        projects[end].teardown = true;
        if projects[setup].included {
            projects[end].included = true;
            projects[end].dependencies.extend(
                closure
                    .iter()
                    .enumerate()
                    .filter_map(|(i, set)| (i == setup || set.contains(&setup)).then_some(i)),
            );
        }
    }
    Ok(())
}
