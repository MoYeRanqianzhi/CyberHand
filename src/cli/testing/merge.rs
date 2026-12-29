//! Read Playwright blob reports as inert data. The original checkout and
//! browser are unnecessary. No event may select a local file to read or
//! an extraction path, including when the report came from another OS.
use super::{blob, config::Options, report, worker};
use crate::agent::files;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;
use zip::ZipArchive;

#[derive(clap::Args)]
pub(in crate::cli) struct Args {
    /// Directory of Playwright or CyberHand blob ZIPs.
    directory: PathBuf,
    /// Configuration for output reporters, without executing tests or hooks.
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// One or more output formats, such as html,json,junit.
    #[arg(long, value_delimiter = ',')]
    reporter: Vec<String>,
    /// Directory under the configuration root for the merged artifacts.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Suppress progress output.
    #[arg(long)]
    quiet: bool,
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .with_context(|| format!("expected {field} in blob event"))
}

fn time(value: &Value) -> Result<u64> {
    let t = value
        .as_f64()
        .filter(|n| (0.0..=253_402_300_799_999.).contains(n))
        .context("invalid report time")?;
    Ok(t as u64)
}

#[derive(Default)]
struct Merged {
    tests: Vec<Value>,
    projects: BTreeMap<String, Value>,
    metadata: serde_json::Map<String, Value>,
    errors: Vec<Value>,
    ids: BTreeSet<String>,
    first: Option<u64>,
    last: u64,
    workers: usize,
    timed_out: bool,
    failed: bool,
    flaky: bool,
    resources: u64,
    bytes: u64,
}

#[derive(Default)]
struct Shard {
    tests: Vec<Value>,
    index: BTreeMap<String, usize>,
    // Keys include the test ID. Result and step IDs are local to the
    // emitting worker and need not be unique across different tests.
    running: BTreeMap<(String, String), Attempt>,
    version: u64,
    // Keep the originating shard on each attempt. The merged report
    // itself can span several shards and has no single current index.
    shard: Option<u64>,
    ended: bool,
}

struct Attempt {
    row: Value,
    steps: BTreeMap<String, usize>,
}

impl Attempt {
    fn begin(result: &Value) -> Result<Self> {
        Ok(Self {
            row: json!({"workerIndex":result["workerIndex"],"parallelIndex":result["parallelIndex"],
            "startTime":time(&result["startTime"])?,"retry":result["retry"].as_u64().unwrap_or(0),
            "steps":[],"stdout":[],"stderr":[],"attachments":[]}),
            steps: BTreeMap::new(),
        })
    }

    fn step(&mut self, step: &Value, begin: bool) -> Result<()> {
        let id = text(step, "id")?;
        let steps = self.row["steps"].as_array_mut().unwrap();
        if begin {
            // Foreign IDs are opaque and may be reused once a step
            // ends. Give each invocation a stable local report ID.
            let parent = step["parentStepId"]
                .as_str()
                .map(|key| {
                    self.steps
                        .get(key)
                        .copied()
                        .context("step with missing parent")
                })
                .transpose()?;
            let mut titles = parent
                .map(|i| steps[i]["titlePath"].as_array().unwrap().clone())
                .unwrap_or_default();
            ensure!(
                titles.len() < 64 && steps.len() < 100_000,
                "excessive step count or depth"
            );
            let title = text(step, "title")?;
            ensure!(
                title.len() <= 4096
                    && titles
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::len)
                        .sum::<usize>()
                        <= 8192,
                "step titles exceed report limits"
            );
            titles.push(json!(title));
            ensure!(
                self.steps.insert(id.to_owned(), steps.len()).is_none(),
                "duplicate step ID"
            );
            let mut row = json!({"id":steps.len().to_string(),"titlePath":titles,"title":title,"category":step["category"],
                "startTime":step["startTime"],"location":step["location"],"status":"interrupted"});
            if let Some(parent) = parent {
                row["parentStepId"] = json!(parent.to_string());
            }
            for field in ["params", "subtitle", "group"] {
                if let Some(value) = step.get(field) {
                    row[field] = value.clone();
                }
            }
            steps.push(row);
        } else {
            let i = self.steps.remove(id).context("unmatched test step")?;
            let row = &mut steps[i];
            row["duration"] = step["duration"].clone();
            row["annotations"] = step["annotations"].clone();
            row["attachments"] = step["attachments"].clone();
            if !step["error"].is_null() {
                row["error"] = step["error"].clone();
                row["status"] = json!("failed");
            } else {
                let skip = step["annotations"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|a| a["type"] == "skip"));
                row["status"] = json!(if skip { "skipped" } else { "passed" });
            }
        }
        Ok(())
    }

    fn end(mut self, test: &Value, result: &Value) -> Result<Value> {
        let status = text(result, "status")?;
        ensure!(
            matches!(
                status,
                "passed" | "failed" | "timedOut" | "skipped" | "interrupted"
            ),
            "unknown test status"
        );
        super::report::order_steps(self.row["steps"].as_array_mut().unwrap());
        self.row["status"] = json!(status);
        if test["retries"].is_u64() {
            self.row["retries"] = test["retries"].clone();
        }
        self.row["expectedStatus"] = json!(test["expectedStatus"].as_str().unwrap_or("passed"));
        self.row["duration"] = json!(time(&result["duration"])?);
        self.row["errors"] = json!(result["errors"].as_array().cloned().unwrap_or_default());
        for key in ["annotations", "snapshots", "snapshotReview", "attachments"] {
            if let Some(value) = result.get(key) {
                self.row[key] = value.clone();
            }
        }
        Ok(self.row)
    }
}

impl Shard {
    fn suite(&mut self, project: &str, suite: &Value, path: &mut Vec<String>) -> Result<()> {
        ensure!(path.len() < 48, "excessive suite nesting");
        let suite_title = text(suite, "title")?;
        ensure!(suite_title.len() <= 4096, "suite title exceeds 4 KiB");
        path.push(suite_title.to_owned());
        let children = |field: &str| suite[field].as_array().into_iter().flatten();
        for item in children("entries")
            .chain(children("suites"))
            .chain(children("tests"))
        {
            if item.get("testId").is_none() {
                self.suite(project, item, path)?;
                continue;
            }
            let key = text(item, "testId")?;
            let title = text(item, "title")?;
            ensure!(
                self.tests.len() < 100_000
                    && path.iter().map(String::len).sum::<usize>() + title.len() + project.len()
                        <= 16384,
                "test plan exceeds report limits"
            );
            let loc = &item["location"];
            let file = loc["file"].as_str().unwrap_or(&path[0]).replace('\\', "/");
            ensure!(
                self.index.insert(key.into(), self.tests.len()).is_none(),
                "duplicate test ID within one blob"
            );
            path.push(title.into());
            self.tests.push(json!({"testId":key,"title":title,"titlePath":path,"project":project,
                "file":file,"line":loc["line"].as_u64().unwrap_or(1),"column":loc["column"].as_u64().unwrap_or(1),
                "locks":item["locks"].as_array().cloned().unwrap_or_default(),
                "tags":item["tags"].as_array().cloned().unwrap_or_default(),"annotations":item["annotations"].as_array().cloned().unwrap_or_default(),
                "repeatEachIndex":item["repeatEachIndex"].as_u64().unwrap_or(0),
                "timeout":0,"retries":item["retries"].as_u64().unwrap_or(0),"results":[]}));
            path.pop();
        }
        path.pop();
        Ok(())
    }

    fn event(&mut self, merged: &mut Merged, event: Value) -> Result<()> {
        let method = text(&event, "method")?;
        let p = &event["params"];
        ensure!(
            !self.ended || method == "onExit",
            "unexpected event after report end"
        );
        ensure!(
            self.version != 0 || method == "onBlobReportMetadata",
            "missing blob metadata"
        );
        match method {
            "onBlobReportMetadata" => {
                ensure!(self.version == 0, "duplicate blob header");
                self.version = p["version"].as_u64().context("missing blob version")?;
                self.shard = p["shard"]["current"].as_u64().filter(|n| *n > 0);
                ensure!(
                    (1..=2).contains(&self.version),
                    "unsupported blob report version {}",
                    self.version
                );
            }
            "onConfigure" => {
                let config = &p["config"];
                self.shard = self
                    .shard
                    .or_else(|| config["shard"]["current"].as_u64().filter(|n| *n > 0));
                merged.workers = merged
                    .workers
                    .saturating_add(config["workers"].as_u64().unwrap_or(1) as usize);
                merged.flaky |= config["failOnFlakyTests"] == true;
                // Metadata travels with the run that produced the archive.
                // Never resolve a repository or follow paths from a shard.
                if let Some(metadata) = config["metadata"].as_object() {
                    for (name, value) in metadata {
                        let merged_value = if name == "actualWorkers" {
                            json!(
                                merged
                                    .metadata
                                    .get(name)
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0)
                                    .saturating_add(value.as_u64().unwrap_or(0))
                            )
                        } else {
                            value.clone()
                        };
                        merged.metadata.insert(name.clone(), merged_value);
                    }
                }
            }
            "onProject" => {
                let project = &p["project"];
                let name = text(project, "name")?;
                merged.projects.entry(name.to_owned()).or_insert_with(||json!({
                    "id":name,"name":name,"testDir":project["testDir"],"outputDir":project["outputDir"],
                    "timeout":project["timeout"],"repeatEach":project["repeatEach"],"retries":project["retries"],
                    "metadata":project["metadata"]}));
                for suite in project["suites"]
                    .as_array()
                    .context("missing project suites")?
                {
                    self.suite(name, suite, &mut vec![])?;
                }
            }
            "onBegin" | "onExit" => (),
            "onTestBegin" => {
                let key = text(p, "testId")?;
                ensure!(self.index.contains_key(key), "unknown test ID");
                let result = &p["result"];
                let id = text(result, "id")?;
                ensure!(
                    self.running
                        .insert((key.into(), id.into()), Attempt::begin(result)?)
                        .is_none(),
                    "duplicate test begin"
                );
            }
            "onTestEnd" => {
                let test = &p["test"];
                let result = &p["result"];
                let key = text(test, "testId")?;
                let id = text(result, "id")?;
                let attempt = self
                    .running
                    .remove(&(key.into(), id.into()))
                    .context("unmatched test end")?;
                let row = &mut self.tests[self.index[key]];
                row["timeout"] = test["timeout"].clone();
                if test["retries"].is_number() {
                    row["retries"] = test["retries"].clone();
                }
                let mut completed = attempt.end(test, result)?;
                if let Some(index) = result["shardIndex"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .or(self.shard)
                {
                    completed["shardIndex"] = json!(index);
                }
                row["results"].as_array_mut().unwrap().push(completed);
            }
            "onStdIO" if !p["testId"].is_string() || !p["resultId"].is_string() => (),
            "onAttach" | "onStepBegin" | "onStepEnd" | "onStdIO" => {
                let key = (
                    text(p, "testId")?.to_owned(),
                    text(p, "resultId")?.to_owned(),
                );
                let attempt = self
                    .running
                    .get_mut(&key)
                    .context("event for inactive attempt")?;
                match method {
                    "onAttach" => attempt.row["attachments"].as_array_mut().unwrap().extend(
                        p["attachments"]
                            .as_array()
                            .context("invalid attachment list")?
                            .iter()
                            .cloned(),
                    ),
                    "onStdIO" => {
                        let stream = text(p, "type")?;
                        ensure!(
                            matches!(stream, "stdout" | "stderr"),
                            "unknown output stream"
                        );
                        let data = text(p, "data")?;
                        attempt.row[stream].as_array_mut().unwrap().push(
                            if p["isBase64"] == true {
                                json!({"buffer":data})
                            } else {
                                json!({"text":data})
                            },
                        );
                    }
                    _ => attempt.step(&p["step"], method == "onStepBegin")?,
                }
            }
            "onError" => merged.errors.push(p["error"].clone()),
            "onEnd" => {
                let result = &p["result"];
                let start = time(&result["startTime"])?;
                merged.first = Some(merged.first.map_or(start, |v| v.min(start)));
                merged.last = merged.last.max(start + time(&result["duration"])?);
                let status = text(result, "status")?;
                merged.timed_out |= matches!(status, "timedout" | "timedOut");
                merged.failed |= status != "passed";
                self.ended = true;
            }
            _ => bail!("unsupported blob event {method}"),
        }
        Ok(())
    }
}

/// Binary resources are addressed strictly by ZIP member name. Generate
/// every output name here, including for inline attachment bodies.
struct Resources<'a> {
    archive: &'a mut ZipArchive<File>,
    names: BTreeMap<String, PathBuf>,
    options: &'a Options,
    base: &'a Path,
    total: &'a mut u64,
}

impl Resources<'_> {
    fn attach(&mut self, item: &mut Value) -> Result<()> {
        ensure!(item.is_object(), "invalid attachment");
        let bytes;
        let mut key = None;
        if let Some(name) = item["path"].as_str() {
            if let Some(file) = self.names.get(name) {
                item["path"] = json!(file);
                return Ok(());
            }
            ensure!(
                name.starts_with("resources/")
                    && !name.contains(['\\', ':', '\0'])
                    && name.split('/').all(|part| !matches!(part, "" | "." | "..")),
                "invalid resource member"
            );
            let mut member = self
                .archive
                .by_name(name)
                .context("missing blob attachment")?;
            let length = member.size();
            ensure!(
                member.is_file() && !member.is_symlink() && length <= blob::RESOURCE_LIMIT,
                "invalid blob attachment"
            );
            let mut body = Vec::new();
            (&mut member).take(length + 1).read_to_end(&mut body)?;
            ensure!(body.len() as u64 == length, "incomplete blob attachment");
            bytes = body;
            key = Some(name.to_owned());
        } else if let Some(data) = item["base64"].as_str() {
            bytes = STANDARD.decode(data)?;
            item.as_object_mut().unwrap().remove("base64");
        } else {
            return Ok(());
        }
        *self.total += bytes.len() as u64;
        ensure!(
            *self.total <= blob::TOTAL_LIMIT,
            "merged blob attachments exceed 1 GiB"
        );
        let suffix = match item["contentType"].as_str() {
            Some("application/zip") => "zip",
            Some("image/png") => "png",
            Some("image/jpeg") => "jpg",
            Some("application/json") => "json",
            Some("video/webm") => "webm",
            Some("text/plain") => "txt",
            _ => "bin",
        };
        let path = self
            .base
            .join("resources")
            .join(format!("{}.{suffix}", Uuid::new_v4().simple()));
        let dest = report::publish(&self.options.root, &path, &bytes)?;
        item["path"] = json!(dest);
        if let Some(key) = key {
            self.names.insert(key, dest);
        }
        Ok(())
    }

    fn restore(&mut self, row: &mut Value) -> Result<()> {
        for file in row["attachments"]
            .as_array_mut()
            .context("invalid result attachments")?
        {
            self.attach(file)?;
        }
        let mut steps = row["steps"].take();
        for step in steps.as_array_mut().unwrap() {
            let mut items = vec![];
            for index in step["attachments"].as_array().into_iter().flatten() {
                let i = index.as_u64().context("invalid step attachment index")? as usize;
                items.push(
                    row["attachments"]
                        .get(i)
                        .context("missing step attachment")?
                        .clone(),
                );
            }
            step["attachments"] = Value::Array(items);
        }
        row["steps"] = steps;
        Ok(())
    }
}

impl Merged {
    fn read(&mut self, options: &Options, base: &Path, path: &Path) -> Result<()> {
        let input = files::regular(path)?;
        ensure!(
            input.metadata()?.len() <= blob::TOTAL_LIMIT,
            "report exceeds 1 GiB"
        );
        let mut archive = ZipArchive::new(input)?;
        ensure!(archive.len() <= 16_385, "too many report members");
        let mut shard = Shard::default();
        {
            let mut events = archive
                .by_name("report.jsonl")
                .context("missing report.jsonl")?;
            let size = events.size();
            self.bytes += size.min(1 << 30);
            ensure!(
                size <= 64 << 20 && self.bytes <= 256 << 20,
                "blob event log exceeds size limit"
            );
            let mut content = String::new();
            (&mut events).take(size + 1).read_to_string(&mut content)?;
            ensure!(content.len() as u64 == size, "incomplete blob events");
            for (i, line) in content.lines().enumerate() {
                if !line.trim().is_empty() {
                    shard
                        .event(self, serde_json::from_str(line)?)
                        .with_context(|| format!("reading report.jsonl line {}", i + 1))?;
                }
            }
        }
        ensure!(
            shard.ended && shard.running.is_empty(),
            "incomplete blob report"
        );
        let mut resources = Resources {
            archive: &mut archive,
            names: BTreeMap::new(),
            options,
            base,
            total: &mut self.resources,
        };
        for mut test in shard.tests {
            let id = text(&test, "testId")?.to_owned();
            if !self.ids.insert(id.clone()) {
                // Setup projects can appear in every shard. Keep each
                // real execution distinct while preserving its source ID.
                let replacement = format!("{id}-{}", self.tests.len());
                ensure!(self.ids.insert(replacement.clone()), "conflicting test IDs");
                test["sourceTestId"] = json!(id);
                test["testId"] = json!(replacement);
            }
            let attempts = test["results"].as_array_mut().unwrap();
            for row in attempts.iter_mut() {
                resources.restore(row)?;
            }
            test["outcome"] = json!(worker::outcome(attempts));
            self.tests.push(test);
        }
        Ok(())
    }
}

impl Args {
    pub(in crate::cli) async fn execute(self, home: PathBuf, out: &mut Value) -> Result<()> {
        *out = json!({});
        let mut args = super::Args {
            config: self.config,
            output: self.output,
            reporter: self.reporter,
            quiet: self.quiet,
            ..Default::default()
        };
        if args.config.is_none() && args.reporter.is_empty() {
            args.reporter.push("list".into());
        }
        let mut options = Options::load_merge(&args, home).await?;
        let dir = self
            .directory
            .canonicalize()
            .context("missing blob report directory")?;
        let mut paths = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            {
                ensure!(
                    entry.file_type()?.is_file(),
                    "expected a regular report archive"
                );
                paths.push(path);
                ensure!(paths.len() <= 512, "too many report archives");
            }
        }
        ensure!(!paths.is_empty(), "no ZIP reports to merge");
        paths.sort();
        let base = options.output.join(Uuid::new_v4().simple().to_string());
        let mut results = Merged::default();
        for path in &paths {
            results
                .read(&options, &base, path)
                .with_context(|| format!("reading {}", path.display()))?;
        }
        let start = results.first.context("missing report start time")?;
        options.fail_flaky |= results.flaky;
        options.workers = results.workers;
        let metadata = options.config["metadata"]
            .as_object_mut()
            .context("expected a metadata object")?;
        for (name, value) in results.metadata {
            metadata.entry(name).or_insert(value);
        }
        let mut data = report::summary(
            &options,
            results.tests,
            results.errors,
            results.timed_out,
            Duration::from_millis(results.last - start),
            start,
        );
        data["merged"] = json!(paths.len());
        data["projects"] = Value::Array(results.projects.into_values().collect());
        if results.failed {
            data["status"] = json!("error");
            data["result"] = json!("failed");
        }
        let mut reporters = super::reporter::Reporters::new(&mut options).await?;
        report::terminal::replay(&options, data["tests"].as_array().unwrap());
        reporters.replay(&options, &data).await?;
        reporters.end(&mut data).await?;
        report::write_reports(&options, &base, &mut data)?;
        reporters.exit(&options.root, &mut data).await?;
        report::open_report(&options, &mut data).await;
        *out = data;
        Ok(())
    }
}
