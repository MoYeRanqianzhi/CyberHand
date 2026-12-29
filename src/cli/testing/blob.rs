//! Playwright blob v2 is a stream of JSON events in a ZIP, with separate
//! binary resources. Test cases are declared before they begin. Result
//! and step identifiers distinguish interleaved attempts across workers.
use super::{config::Options, report};
use crate::{agent::files, config::FileAccess};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zip::{ZipWriter, write::SimpleFileOptions};

const LOG_LIMIT: usize = 64 << 20;
pub(super) const RESOURCE_LIMIT: u64 = 128 << 20;
pub(super) const TOTAL_LIMIT: u64 = 1 << 30;

pub(super) fn location(root: &Path, value: &Value) -> Value {
    let file = Path::new(value["file"].as_str().unwrap_or_default());
    let file = file
        .strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/");
    json!({"file":file,"line":value["line"].as_u64().unwrap_or(1),"column":value["column"].as_u64().unwrap_or(1)})
}

pub(super) fn add_test(root: &Path, suites: &mut Vec<Value>, test: &Value) {
    let titles = test["titlePath"].as_array().unwrap();
    let loc = location(root, test);
    let mut entries = suites;
    for title in &titles[..titles.len() - 1] {
        let index = entries
            .iter()
            .position(|s| s["title"] == *title && s["entries"].is_array())
            .unwrap_or_else(|| {
                entries.push(json!({"title":title,"location":loc,"entries":[]}));
                entries.len() - 1
            });
        entries = entries[index]["entries"].as_array_mut().unwrap();
    }
    entries.push(json!({"testId":test["testId"],"title":test["title"],"location":loc,"tags":test["tags"],"locks":test["locks"],
        "repeatEachIndex":test["repeatEachIndex"],"retries":test["retries"],"annotations":test["annotations"]}));
}

// Live and archived reports use the same root-relative source locations
// and project hierarchy. Keep private launch options out of both.
pub(super) fn configuration(options: &Options) -> Value {
    let mut config = report::public_config(options);
    let settings = config.as_object_mut().unwrap();
    settings.remove("projects");
    if let Some(path) = settings["configFile"].as_str() {
        config["configFile"] = json!(Path::new(path).file_name());
    }
    config
}

pub(super) fn project(options: &Options, name: &str, suites: Vec<Value>) -> Value {
    let p = options.projects.iter().find(|p| p.name == name);
    let settings = p.map(|p| &p.settings).unwrap_or(&Value::Null);
    let test_dir = p
        .and_then(|p| p.directory.strip_prefix(&options.root).ok())
        .unwrap_or(Path::new(""));
    let mut project = json!({"name":name,"testDir":test_dir.to_string_lossy().replace('\\',"/"),
                "outputDir":p.map_or(&options.output,|p|&p.output).to_string_lossy().replace('\\',"/"),
                "snapshotDir":settings["snapshotDir"].as_str().unwrap_or_default(),
                "suites":suites,"testIgnore":[],"testMatch":[],"grep":[],"grepInvert":[],"use":{},
                "dependencies":settings["dependencies"].as_array().cloned().unwrap_or_default(),
                "metadata":settings["metadata"].as_object().cloned().unwrap_or_default(),
                "timeout":p.map_or(30000,|p|p.timeout),"repeatEach":p.map_or(1,|p|p.repeat),
                "retries":p.map_or(0,|p|p.retries.max)});
    for key in ["teardown", "workers"] {
        if let Some(value) = settings.get(key) {
            project[key] = value.clone();
        }
    }
    project
}

#[derive(Default)]
struct Log {
    events: Vec<u8>,
    // An attachment can be mentioned by a step, a test and a retry.
    // Store a single immutable entry for each published source.
    resources: BTreeMap<PathBuf, String>,
}

impl Log {
    fn emit(&mut self, method: &str, params: Value) -> Result<()> {
        let mut event = json!({"method":method});
        if !params.is_null() {
            event["params"] = params;
        }
        serde_json::to_writer(&mut self.events, &event)?;
        self.events.push(b'\n');
        ensure!(
            self.events.len() <= LOG_LIMIT,
            "blob event log exceeds 64 MiB"
        );
        Ok(())
    }

    fn configure(&mut self, options: &Options, out: &Value) -> Result<()> {
        let config = configuration(options);
        self.emit(
            "onBlobReportMetadata",
            json!({"version":2,"userAgent":concat!("CyberHand/",env!("CARGO_PKG_VERSION")),
            "shard":config["shard"],"pathSeparator":"/"}),
        )?;
        self.emit("onConfigure", json!({"config":config}))?;
        let mut projects = BTreeMap::new();
        for test in out["tests"].as_array().unwrap() {
            let project = test["project"].as_str().unwrap();
            add_test(&options.root, projects.entry(project).or_default(), test);
        }
        for (name, suites) in projects {
            let project = project(options, name, suites);
            self.emit("onProject", json!({"project":project}))?;
        }
        self.emit("onBegin", Value::Null)
    }

    fn attachments(&mut self, row: &Value) -> Result<Vec<Value>> {
        let mut result = Vec::new();
        for a in row["attachments"].as_array().into_iter().flatten() {
            let mut item = json!({"name":a["name"],"contentType":a["contentType"]});
            if let Some(path) = a["path"].as_str() {
                let key = self
                    .resources
                    .entry(PathBuf::from(path))
                    .or_insert_with(|| {
                        let ext = match a["contentType"].as_str() {
                            Some("application/zip") => "zip",
                            Some("application/json") => "json",
                            Some("image/png") => "png",
                            Some("image/jpeg") => "jpg",
                            Some("video/webm") => "webm",
                            Some("text/plain") => "txt",
                            Some("text/markdown") => "md",
                            _ => "dat",
                        };
                        format!("resources/{}.{ext}", Uuid::new_v4().simple())
                    });
                item["path"] = json!(key);
            } else if let Some(base64) = a["base64"].as_str() {
                item["base64"] = json!(base64)
            }
            result.push(item);
        }
        ensure!(self.resources.len() <= 16_384, "too many report resources");
        Ok(result)
    }

    fn attempt(
        &mut self,
        options: &Options,
        test: &Value,
        row: &Value,
        start: &Value,
    ) -> Result<()> {
        let id = Uuid::new_v4().simple().to_string();
        let key = &test["testId"];
        let start = row.get("startTime").unwrap_or(start);
        self.emit("onTestBegin",json!({"testId":key,"result":{"id":id,"workerIndex":row["workerIndex"].as_i64().unwrap_or(-1),
            "parallelIndex":row["parallelIndex"].as_i64().unwrap_or(-1),"retry":row["retry"],"startTime":start}}))?;
        for field in ["stdout", "stderr"] {
            for log in row[field].as_array().into_iter().flatten() {
                let content = log["text"]
                    .as_str()
                    .or_else(|| log["buffer"].as_str())
                    .or_else(|| log.as_str())
                    .unwrap_or_default();
                self.emit("onStdIO",json!({"testId":key,"resultId":id,"type":field,"isBase64":log["buffer"].is_string(),"data":content}))?;
            }
        }
        let attachments = self.attachments(row)?;
        if !attachments.is_empty() {
            self.emit(
                "onAttach",
                json!({"testId":key,"resultId":id,"attachments":attachments}),
            )?;
        }
        // Step rows are recorded in start order. Close previous siblings
        // and descendants before a new sibling starts.
        let mut ends: Vec<Value> = vec![];
        for (i, step) in row["steps"].as_array().into_iter().flatten().enumerate() {
            let depth = step["titlePath"].as_array().map_or(1, Vec::len).max(1);
            while ends.len() >= depth {
                self.emit("onStepEnd", ends.pop().unwrap())?;
            }
            let mut begin = json!({"id":i.to_string(),"title":step["title"],"category":step["category"].as_str().unwrap_or("test.step"),
                "startTime":step.get("startTime").unwrap_or(start)});
            for field in ["params", "subtitle", "group"] {
                if let Some(value) = step.get(field) {
                    begin[field] = value.clone();
                }
            }
            if let Some(parent) = ends.last() {
                begin["parentStepId"] = parent["step"]["id"].clone();
            }
            if step["location"].is_object() {
                begin["location"] = location(&options.root, &step["location"]);
            }
            self.emit(
                "onStepBegin",
                json!({"testId":key,"resultId":id,"step":begin}),
            )?;
            let indexes = step["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| row["attachments"].as_array()?.iter().position(|v| v == a))
                .collect::<Vec<_>>();
            let mut end = json!({"id":i.to_string(),"duration":step["duration"],"attachments":indexes,
                "annotations":step["annotations"].as_array().cloned().unwrap_or_default()});
            if step["error"].is_object() {
                end["error"] = step["error"].clone();
            }
            ends.push(json!({"testId":key,"resultId":id,"step":end}));
        }
        while let Some(end) = ends.pop() {
            self.emit("onStepEnd", end)?;
        }
        let mut result = json!({"id":id,"duration":row["duration"],"status":row["status"],
            "errors":row["errors"].as_array().cloned().unwrap_or_default(),
            "annotations":row["annotations"].as_array().cloned().unwrap_or_default()});
        // A re-export can contain attempts from several input shards.
        // Keep their indices alongside the extra comparison results.
        for field in ["snapshots", "snapshotReview", "shardIndex"] {
            if let Some(value) = row.get(field) {
                result[field] = value.clone();
            }
        }
        self.emit(
            "onTestEnd",
            json!({"test":{"testId":key,"expectedStatus":row["expectedStatus"],"annotations":[],
            "timeout":test["timeout"],"retries":row.get("retries").unwrap_or(&test["retries"])},"result":result}),
        )
    }
}

pub(super) fn write(options: &Options, out: &Value, path: &Path) -> Result<PathBuf> {
    ensure!(
        path.extension().is_some_and(|s| s == "zip"),
        "blob report file name must end in .zip"
    );
    let mut log = Log::default();
    log.configure(options, out)?;
    for test in out["tests"].as_array().unwrap() {
        for row in test["results"].as_array().unwrap() {
            log.attempt(options, test, row, &out["startTime"])?;
        }
    }
    for error in out["errors"].as_array().unwrap() {
        log.emit("onError", json!({"error":error}))?;
    }
    let status = if out["timedOut"] == true {
        "timedout"
    } else {
        out["result"].as_str().unwrap_or("failed")
    };
    log.emit(
        "onEnd",
        json!({"result":{"status":status,"duration":out["duration"],"startTime":out["startTime"]}}),
    )?;

    let dest = report::destination(&options.root, path)?;
    let mut staged = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    let mut output = ZipWriter::new(staged.as_file_mut());
    let member = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(1));
    output.start_file("report.jsonl", member)?;
    output.write_all(&log.events)?;
    let mut budget = TOTAL_LIMIT;
    for (file, name) in log.resources {
        let (_, input) = files::browser_input(
            &options.root,
            FileAccess::Workspace,
            file.to_str().context("invalid attachment name")?,
        )?;
        let length = input.metadata()?.len();
        ensure!(
            length <= RESOURCE_LIMIT && length <= budget,
            "blob resource exceeds size limit"
        );
        budget -= length;
        output.start_file(name, member)?;
        ensure!(
            std::io::copy(&mut input.take(length + 1), &mut output)? == length,
            "attachment changed during publication"
        );
    }
    output.finish()?;
    staged.persist_noclobber(&dest)?;
    Ok(dest)
}
