//! Artifact paths come from the host. Reporters encode user text for
//! the destination format and never interpolate it into a script or URL.
use super::{
    config::{Options, PreserveOutput, relative},
    discover::{Case, Group},
};
use crate::{agent::files, config::FileAccess};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("invalid test output path")
}

fn parents(root: &Path, relative: &Path) -> Result<()> {
    files::browser_parents(root, FileAccess::Workspace, utf8(relative)?)
}

// Existing parents need the same checks as newly created ones. In
// particular an output directory can be a link outside the workspace.
pub(super) fn destination(root: &Path, path: &Path) -> Result<PathBuf> {
    parents(root, relative(path)?)?;
    let parent = path.parent().context("missing output parent")?;
    let directory = if parent.as_os_str().is_empty() {
        root.to_owned()
    } else {
        files::browser_directory(root, FileAccess::Workspace, utf8(parent)?)?
    };
    Ok(directory.join(path.file_name().context("missing output file")?))
}

pub(super) fn publish(root: &Path, path: &Path, data: &[u8]) -> Result<PathBuf> {
    let dest = destination(root, path)?;
    let mut file = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    file.write_all(data)?;
    file.persist_noclobber(&dest)?;
    Ok(dest)
}

fn slug(title: &str) -> String {
    title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .take(48)
        .collect()
}

fn components(value: &Value) -> Result<PathBuf> {
    let mut result = PathBuf::new();
    for part in value["parts"]
        .as_array()
        .context("expected path segments")?
    {
        result.push(relative(Path::new(
            part.as_str().context("expected a path segment")?,
        ))?);
    }
    Ok(result)
}

pub(super) struct Paths {
    pub automatic: String,
    pub output: PathBuf,
    pub temporary: Option<tempfile::TempDir>,
    pub snapshot: PathBuf,
    project: String,
    test_dir: PathBuf,
    snapshot_dir: PathBuf,
    file: String,
    templates: [String; 3],
}

impl Paths {
    pub fn new(
        options: &Options,
        base: &Path,
        group: &Group,
        case: &Case,
        retry: usize,
    ) -> Result<Self> {
        let project = &options.projects[group.project];
        let mut output = project
            .output
            .join(base.file_name().context("missing test run identifier")?)
            .join(format!(
                "{}-{}-{}",
                slug(case.title()),
                &case.key[..12],
                retry
            ));
        // Only directories exclusively created by the runner can
        // expire. Never clean a configured path or a previous run.
        let temporary = if options.preserve_output == PreserveOutput::Always {
            None
        } else {
            let dest = destination(&options.root, &output)?;
            let dir = tempfile::Builder::new()
                .prefix(dest.file_name().unwrap())
                .tempdir_in(dest.parent().unwrap())?;
            output.set_file_name(dir.path().file_name().unwrap());
            Some(dir)
        };
        let row = &project.settings;
        let test_dir = project.directory.strip_prefix(&options.root)?.to_owned();
        let snapshot_dir = if let Some(dir) = row["snapshotDir"].as_str() {
            relative(Path::new(dir))?.to_owned()
        } else {
            test_dir.clone()
        };
        let snapshot = snapshot_dir.join(format!("{}-snapshots", group.relative));
        // Per-matcher templates take precedence over the project-wide
        // template. The ARIA default shares trees across projects.
        let template = |key: &str, default: &str| -> Result<String> {
            let value = row["expect"][key]
                .get("pathTemplate")
                .or_else(|| row.get("snapshotPathTemplate"));
            let value = value.map_or(Ok(default), |v| {
                v.as_str().context("expected a snapshot path template")
            })?;
            ensure!(
                !value.is_empty() && value.len() <= 4096,
                "invalid snapshot path template"
            );
            Ok(value.to_owned())
        };
        let common = "{snapshotDir}/{testFileDir}/{testFileName}-snapshots/{arg}{-projectName}{-snapshotSuffix}{ext}";
        let aria =
            "{snapshotDir}/{testFileDir}/{testFileName}-snapshots/{arg}{-snapshotSuffix}{ext}";
        Ok(Self {
            automatic: slug(&case.path().join("-")),
            output,
            temporary,
            snapshot,
            project: slug(&group.name),
            test_dir,
            snapshot_dir,
            file: group.relative.clone(),
            templates: [
                template("toMatchSnapshot", common)?,
                template("toHaveScreenshot", common)?,
                template("toMatchAriaSnapshot", aria)?,
            ],
        })
    }

    /// Expand exactly once. A name containing literal braces must not
    /// inject a second template. Optional separators belong to a token
    /// only when its value is present. Validate the final path as well
    /// as the argument so neither can escape the configuration root.
    pub fn snapshot_path(&self, name: &Path, p: &Value) -> Result<PathBuf> {
        let kind = match p["kind"].as_str().unwrap_or("snapshot") {
            "snapshot" | "text" | "bytes" => 0,
            "screenshot" => 1,
            "aria" => 2,
            _ => anyhow::bail!("unknown snapshot kind"),
        };
        let name = utf8(relative(name)?)?;
        let path = Path::new(name);
        ensure!(path.file_name().is_some(), "expected a snapshot name");
        let extension = if name.ends_with(".aria.yml") {
            ".aria.yml".to_owned()
        } else {
            path.extension()
                .map_or(String::new(), |ext| format!(".{}", ext.to_string_lossy()))
        };
        let arg = &name[..name.len() - extension.len()];
        let file = Path::new(&self.file);
        let suffix = slug(p["suffix"].as_str().unwrap_or(""));
        let platform = match std::env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            other => other,
        };
        let directory = |dir: &Path| {
            if dir.as_os_str().is_empty() {
                ".".to_owned()
            } else {
                dir.to_string_lossy().into_owned()
            }
        };
        let test_dir = directory(&self.test_dir);
        let snapshot_dir = directory(&self.snapshot_dir);
        let file_dir = file.parent().and_then(Path::to_str).unwrap_or("");
        let file_name = file
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid test file")?;
        let file_base = file
            .file_stem()
            .and_then(|s| s.to_str())
            .context("invalid test file")?;
        static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\{(.?)(testDir|snapshotDir|snapshotSuffix|testFileDir|platform|projectName|testName|testFileBaseName|testFileName|testFilePath|arg|ext)\}").unwrap()
        });
        let template = &self.templates[kind];
        let mut path = String::new();
        let mut offset = 0;
        for token in TOKEN.captures_iter(template) {
            let span = token.get(0).unwrap();
            path.push_str(&template[offset..span.start()]);
            let value: &str = match &token[2] {
                "testDir" => &test_dir,
                "snapshotDir" => &snapshot_dir,
                "snapshotSuffix" => &suffix,
                "testFileDir" => file_dir,
                "platform" => platform,
                "projectName" => &self.project,
                "testName" => &self.automatic,
                "testFileBaseName" => file_base,
                "testFileName" => file_name,
                "testFilePath" => &self.file,
                "arg" => arg,
                "ext" => &extension,
                _ => unreachable!(),
            };
            if !value.is_empty() {
                path.push_str(&token[1]);
                path.push_str(value);
            }
            ensure!(path.len() <= 32768, "snapshot path too long");
            offset = span.end();
        }
        path.push_str(&template[offset..]);
        let path = relative(Path::new(&path))?;
        ensure!(path.file_name().is_some(), "missing snapshot file name");
        Ok(path
            .components()
            .filter(|p| *p != std::path::Component::CurDir)
            .collect())
    }
    /// Keep failure context as ordinary artifact data. Markdown readers
    /// must not interpret page content, stack text or test names as HTML,
    /// links or new headings. Indented blocks also tolerate code fences.
    pub fn error_context(
        &self,
        root: &Path,
        group: &Group,
        case: &Case,
        errors: &[Value],
        page: Option<&str>,
    ) -> Result<Value> {
        use std::fmt::Write as _;
        fn block(doc: &mut String, text: &str) {
            for line in text.split(['\r', '\n']) {
                doc.push_str("    ");
                doc.extend(line.chars().filter(|c| !c.is_control() || *c == '\t'));
                doc.push('\n');
            }
            doc.push('\n');
        }
        let mut doc = String::from("# Test info\n\n");
        let test = group.describe(case);
        block(
            &mut doc,
            &format!(
                "{}\n{}:{}:{}",
                case.path().join(" > "),
                group.relative,
                test["line"],
                test["column"]
            ),
        );
        doc.push_str("# Error details\n\n");
        for error in errors {
            let mut issue = error;
            while let Some(message) = issue["message"].as_str() {
                block(&mut doc, message);
                if let Some(snapshot) = issue["errorContext"].as_str() {
                    block(&mut doc, snapshot)
                }
                let Some(cause) = issue.get("cause") else {
                    break;
                };
                issue = cause;
            }
        }
        if let Some(page) = page.filter(|s| !s.is_empty()) {
            doc.push_str("# Page snapshot\n\n");
            block(&mut doc, page);
        }
        // Stack frames are user-controlled. Resolve only into the exact
        // bytes linked for this worker, never a filename from an error.
        if let Some((source, line)) = errors.iter().rev().find_map(|error| {
            let loc = &error["location"];
            let file = loc["file"].as_str()?;
            let source = group.code.sources.iter().find(|s| s.file == file)?;
            let line = usize::try_from(loc["line"].as_u64()?).ok()?;
            (line > 0 && line <= source.text.lines().count()).then_some((source, line))
        }) {
            doc.push_str("# Test source\n\n");
            let name = Path::new(&source.file).strip_prefix(root)?;
            block(&mut doc, &format!("{}:{line}", name.display()));
            let mut excerpt = String::new();
            for (i, row) in source
                .text
                .lines()
                .enumerate()
                .skip(line.saturating_sub(5))
                .take(9)
            {
                let marker = if i + 1 == line { ">" } else { " " };
                let text = &row[..row.floor_char_boundary(1024.min(row.len()))];
                writeln!(excerpt, "{marker} {:4} | {text}", i + 1)?;
            }
            block(&mut doc, &excerpt);
        }
        let path = publish(root, &self.output.join("error-context.md"), doc.as_bytes())?;
        Ok(json!({"name":"error-context","contentType":"text/markdown","path":path}))
    }

    pub fn handle(&self, root: &Path, p: &Value) -> Result<Value> {
        if p["event"] == "snapshotPath" {
            return Ok(json!(root.join(self.snapshot_path(&components(p)?, p)?)));
        }
        if p["event"] == "outputPath" {
            let path = self.output.join(components(p)?);
            if path == self.output {
                parents(root, &path.join("artifact"))?
            } else {
                parents(root, &path)?
            }
            return Ok(json!(root.join(path)));
        }
        let name = p["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .context("expected an attachment name")?;
        let mut mime = "application/octet-stream";
        let bytes = if let Some(path) = p["path"].as_str() {
            ensure!(
                p.get("text").is_none() && p.get("base64").is_none(),
                "choose an attachment path or body"
            );
            let (_, file) = files::browser_input(root, FileAccess::Workspace, path)?;
            let mut bytes = vec![];
            file.take((32 << 20) + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 32 << 20, "attachment exceeds 32 MiB");
            mime = cyberhand_computer_use::browser::file_content_type(Path::new(path));
            bytes
        } else if let Some(text) = p["text"].as_str() {
            mime = "text/plain";
            text.as_bytes().to_owned()
        } else {
            STANDARD.decode(
                p["base64"]
                    .as_str()
                    .context("expected an attachment path or body")?,
            )?
        };
        let mime = p["contentType"].as_str().unwrap_or(mime);
        let dest = self.output.join("attachments").join(format!(
            "{}-{}",
            slug(name),
            uuid::Uuid::new_v4().simple()
        ));
        let file = publish(root, &dest, &bytes)?;
        Ok(json!({"name":name,"contentType":mime,"path":file}))
    }
}

pub(super) struct Results {
    pub tests: Vec<Value>,
    pub base: PathBuf,
    pub temporary: Vec<tempfile::TempDir>,
    pub timed_out: bool,
    pub errors: Vec<Value>,
    pub revisions: super::inline::Revisions,
}

pub(super) fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\t' | '\r' | '\n'))
                && !matches!(c, '\u{fffe}' | '\u{ffff}')
        })
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

mod junit;

fn strip_ansi(text: &str) -> std::borrow::Cow<'_, str> {
    // Strip complete terminal sequences before removing individual XML
    // control characters. Otherwise colour codes remain visible as [31m.
    static ANSI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?:\x1b\[|\x{9b})[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]",
        )
        .unwrap()
    });
    ANSI.replace_all(text, "")
}

/// A blob can split one UTF-8 character across several binary writes.
/// Reassemble the stream before decoding it for text-based reports.
fn stream(rows: &[Value], name: &str) -> String {
    let mut bytes = Vec::new();
    for chunk in rows
        .iter()
        .flat_map(|row| row[name].as_array().into_iter().flatten())
    {
        if let Some(value) = chunk["text"].as_str().or_else(|| chunk.as_str()) {
            bytes.extend_from_slice(value.as_bytes());
        } else if let Some(value) = chunk["buffer"].as_str()
            && let Ok(data) = STANDARD.decode(value)
        {
            bytes.extend(data);
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A report may exclude passing cases while a second reporter needs all
/// of them. Keep run status, timing, global errors and shard metadata from
/// the complete run. Only test-dependent totals belong to the selection.
fn failures(options: &Options, out: &Value) -> Value {
    let mut report = Value::Object(
        out.as_object()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.as_str() != "tests")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    );
    let tests: Vec<_> = out["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|test| {
            matches!(test["outcome"].as_str(), Some("unexpected" | "flaky"))
                || test["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| r["status"] == "interrupted")
        })
        .cloned()
        .collect();
    for name in ["expected", "unexpected", "flaky", "skipped"] {
        report[name] = json!(tests.iter().filter(|row| row["outcome"] == name).count());
    }
    report["total"] = json!(tests.len());
    report["slowTestFiles"] = Value::Array(slow_files(&options.config["reportSlowTests"], &tests));
    report["tests"] = Value::Array(tests);
    report
}

fn html(out: &Value, settings: &Value) -> String {
    let mut text = String::from(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width, initial-scale=1\"><title>CyberHand tests</title><style>body{max-width:70rem;margin:3rem auto;padding:0 1rem;font:1rem system-ui;color:#192a3d}details{border-top:1px solid #cad5df;padding:1em 0}summary{cursor:pointer}pre{white-space:pre-wrap;overflow-wrap:anywhere}b{display:inline-block;min-width:7em}.unexpected{color:#aa2211}.expected{color:#146649}</style><h1>CyberHand tests</h1>",
    );
    let title = escape(settings["title"].as_str().unwrap_or("CyberHand tests"));
    text = text.replace("CyberHand tests", &title);
    text.push_str(&format!(
        "<p>{} tests · {} expected · {} failed · {} flaky · {} skipped · {} ms</p>",
        out["total"],
        out["expected"],
        out["unexpected"],
        out["flaky"],
        out["skipped"],
        out["duration"]
    ));
    if let Some(rows) = out["slowTestFiles"]
        .as_array()
        .filter(|rows| !rows.is_empty())
    {
        text.push_str("<h2>Slow test files</h2><ul>");
        for row in rows {
            text.push_str(&format!(
                "<li>[{}] {} ({} ms)</li>",
                escape(row["project"].as_str().unwrap()),
                escape(row["file"].as_str().unwrap()),
                row["duration"]
            ));
        }
        text.push_str("</ul>");
    }
    for error in out["errors"].as_array().unwrap() {
        let message = escape(&error.to_string());
        text.push_str(&format!("<pre class=\"unexpected\">{message}</pre>"));
    }
    for test in out["tests"].as_array().unwrap() {
        let status = test["outcome"].as_str().unwrap();
        let title = escape(
            &test["titlePath"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" › "),
        );
        let project = escape(test["project"].as_str().unwrap());
        let attempts = test["results"].as_array().unwrap();
        let seconds = attempts
            .iter()
            .filter_map(|v| v["duration"].as_f64())
            .sum::<f64>()
            / 1000.;
        text.push_str(&format!("<details><summary><b class=\"{status}\">{status}</b> [{project}] {title} ({seconds:.3}s)</summary><pre>{}</pre></details>",escape(&serde_json::to_string_pretty(attempts).unwrap())))
    }
    text.push_str("</html>");
    text
}

/// Wall time is needed for correlating traces from different shards.
/// Durations and timeout decisions always use the monotonic clock.
pub(super) fn start_time(elapsed: Duration) -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(elapsed)
        .as_millis() as u64
}

pub(super) fn timestamp(millis: &Value) -> Result<String> {
    let nanos = i128::from(millis.as_u64().context("missing test timestamp")?) * 1_000_000;
    Ok(time::OffsetDateTime::from_unix_timestamp_nanos(nanos)?
        .format(&time::format_description::well_known::Rfc3339)?)
}

// Reports may leave the working directory. Export only scheduling and
// identity fields, never launch arguments, request headers or login data.
pub(super) fn public_config(options: &Options) -> Value {
    let config = &options.config;
    json!({"rootDir":options.root,"configFile":config["configFile"],"workers":options.workers,"tags":config["tags"],
        "preserveOutput":config["preserveOutput"],"reportSlowTests":config["reportSlowTests"],
        "version":env!("CARGO_PKG_VERSION"),"metadata":config["metadata"].as_object().cloned().unwrap_or_default(),
        "failOnFlakyTests":options.fail_flaky,"forbidOnly":options.forbid_only,"maxFailures":options.max_failures,
        "globalTimeout":options.global_timeout,"quiet":options.quiet,"shard":options.shard.map(|(n,total)|json!({"current":n,"total":total})),
        "projects":options.projects.iter().map(|p|json!({"id":p.name,"name":p.name,"testDir":p.directory,
            "outputDir":options.root.join(&p.output),"repeatEach":p.repeat,"retries":p.retries.max,
            "timeout":p.timeout,"metadata":p.settings["metadata"].as_object().cloned().unwrap_or_default()})).collect::<Vec<_>>()})
}

/// JSON consumers commonly group the same spec across projects and
/// repetitions. Also retain the flat receipts used by CLI consumers.
fn json_report(options: &Options, out: &Value) -> Result<Vec<u8>> {
    let mut data = out.clone();
    data["config"] = public_config(options);
    if let Some(projects) = out.get("projects") {
        data["config"]["projects"] = projects.clone();
    }
    data["stats"] = json!({"startTime":timestamp(&out["startTime"])?,"duration":out["duration"],
        "expected":out["expected"],"unexpected":out["unexpected"],"skipped":out["skipped"],"flaky":out["flaky"]});
    let mut suites = Vec::<Value>::new();
    for test in out["tests"].as_array().unwrap() {
        let path = test["titlePath"].as_array().unwrap();
        let file = &path[0];
        let mut level = &mut suites;
        for (depth, title) in path[..path.len() - 1].iter().enumerate() {
            let index=level.iter().position(|s|s["title"]==*title).unwrap_or_else(||{
                level.push(json!({"file":file,"title":title,"line":if depth==0{0}else{test["line"].as_u64().unwrap_or(0)},
                    "column":0,"specs":[],"suites":[]}));
                level.len()-1
            });
            let suite = &mut level[index];
            if depth + 2 < path.len() {
                level = suite["suites"].as_array_mut().unwrap();
                continue;
            }
            let specs = suite["specs"].as_array_mut().unwrap();
            let pos=specs.iter().position(|s|s["title"]==test["title"] && s["line"]==test["line"] && s["column"]==test["column"])
                .unwrap_or_else(||{
                    specs.push(json!({"title":test["title"],"id":test["testId"],"file":file,
                        "line":test["line"],"column":test["column"],"ok":true,"tags":test["tags"],"tests":[]}));
                    specs.len()-1
                });
            let spec = &mut specs[pos];
            if test["outcome"] == "unexpected" {
                spec["ok"] = json!(false)
            }
            let mut attempts = test["results"].as_array().unwrap().clone();
            for row in &mut attempts {
                row["startTime"] = json!(timestamp(
                    row.get("startTime").unwrap_or(&out["startTime"])
                )?);
                row["error"] = row["errors"][0].clone();
                // Use the mapped error site, which can be in a fixture or
                // imported file rather than at the test declaration.
                if row["error"]["location"].is_object() {
                    row["errorLocation"] = row["error"]["location"].clone();
                }
                if let Some((current, _)) = options.shard {
                    row["shardIndex"] = json!(current);
                }
                for name in ["stdout", "stderr", "errors", "attachments", "steps"] {
                    if !row[name].is_array() {
                        row[name] = json!([])
                    }
                }
            }
            let expected = attempts
                .last()
                .and_then(|r| r["expectedStatus"].as_str())
                .unwrap_or("passed");
            spec["tests"].as_array_mut().unwrap().push(json!({"timeout":test["timeout"],"annotations":test["annotations"],
                "expectedStatus":expected,"projectName":test["project"],"projectId":test["project"],"status":test["outcome"],"results":attempts}));
            break;
        }
    }
    data["suites"] = Value::Array(suites);
    Ok(serde_json::to_vec_pretty(&data)?)
}

fn github(out: &Value) {
    // A newline or a percent escape in an error must not be interpreted
    // by the runner as a second workflow command.
    let escape = |v: &str| {
        v.replace('%', "%25")
            .replace('\r', "%0D")
            .replace('\n', "%0A")
    };
    for error in out["errors"].as_array().unwrap() {
        eprintln!("::error::{}", escape(&error.to_string()));
    }
    for test in out["tests"].as_array().unwrap() {
        let level = match test["outcome"].as_str() {
            Some("unexpected") => "error",
            Some("flaky") => "warning",
            _ => continue,
        };
        let file = escape(test["file"].as_str().unwrap_or_default())
            .replace(':', "%3A")
            .replace(',', "%2C");
        let message = test["results"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find_map(|row| row["errors"][0]["message"].as_str())
            .unwrap_or("unexpected test result");
        eprintln!(
            "::{level} file={file},line={},col={}::{}",
            test["line"].as_u64().unwrap_or(1),
            test["column"].as_u64().unwrap_or(1),
            escape(message)
        );
    }
}

pub(super) fn write_reports(options: &Options, base: &Path, out: &mut Value) -> Result<()> {
    if !options.quiet
        && options
            .reporters
            .iter()
            .any(|r| matches!(r.name.as_str(), "line" | "list" | "dot" | "failures"))
    {
        for item in out["slowTestFiles"].as_array().into_iter().flatten() {
            eprintln!(
                "Slow test file [{}] {} ({} ms)",
                item["project"], item["file"], item["duration"]
            );
        }
    }
    for (index, reporter) in options.reporters.iter().enumerate() {
        let name = reporter.name.as_str();
        let settings = &reporter.settings;
        let key = if out["reports"].get(name).is_none() {
            name.to_owned()
        } else {
            format!("{name}-{}", index + 1)
        };
        let default_blob = options.shard.map_or_else(
            || String::from("report.zip"),
            |(index, total)| {
                format!(
                    "report-{index:0width$}.zip",
                    width = total.to_string().len()
                )
            },
        );
        let file = match name {
            "blob" => default_blob.as_str(),
            "perfetto" => "perfetto.json",
            "coverage" => {
                if let Some(path) = super::coverage::write(options, out, settings)? {
                    out["reports"][key] = json!(path);
                }
                continue;
            }
            "html" => "index.html",
            "junit" => "junit.xml",
            "json" => "report.json",
            "github" => {
                github(out);
                continue;
            }
            _ => continue,
        };
        let dir = settings["outputFolder"]
            .as_str()
            .or_else(|| settings["outputDir"].as_str())
            .map(Path::new)
            .unwrap_or_else(|| {
                if name == "blob" {
                    Path::new("blob-report")
                } else {
                    base
                }
            });
        let dest = settings["outputFile"]
            .as_str()
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join(settings["fileName"].as_str().unwrap_or(file)));
        let path = if name == "blob" {
            super::blob::write(options, out, &dest)?
        } else {
            let filtered = (matches!(name, "html" | "junit" | "json")
                && settings["onlyFailures"] == true)
                .then(|| failures(options, out));
            let data = filtered.as_ref().unwrap_or(out);
            let bytes = match name {
                "html" => html(data, settings).into_bytes(),
                "junit" => junit::render(options, data, settings, &dest)?,
                "json" => json_report(options, data)?,
                "perfetto" => super::perfetto::render(data)?,
                _ => unreachable!(),
            };
            publish(&options.root, &dest, &bytes)?
        };
        if name == "html" {
            // An index is a convenience for show-report. A read-only
            // home must not invalidate a report already published.
            if let Err(e) = crate::cli::show_report::remember(&options.home, &path) {
                out["reportWarning"] = json!(e.to_string());
            }
        }
        out["reports"][key] = json!(path);
    }
    Ok(())
}

fn save_index(options: &Options, failed: &[&Value], status: &str) -> Result<()> {
    let name = &options.last_run;
    let dest = destination(&options.root, name)?;
    let state = json!({"status":status,"failedTests":failed,"runner":"cyberhand"});
    // Never replace an unrelated file selected through a config or a
    // stale link. A private staging file keeps concurrent readers safe.
    let existing = dest.try_exists()?;
    if existing {
        let (_, file) = files::browser_input(&options.root, FileAccess::Workspace, utf8(name)?)?;
        let old: Value = serde_json::from_reader(file.take(1 << 20))?;
        ensure!(
            old["runner"] == "cyberhand" && old["failedTests"].is_array(),
            "last-run destination is not a CyberHand index"
        );
    }
    let mut file = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    serde_json::to_writer(&mut file, &state)?;
    file.flush()?;
    if existing {
        file.persist(&dest)?;
    } else {
        file.persist_noclobber(&dest)?;
    }
    Ok(())
}

// Sum attempts only when their file ran on one worker. Summing
// parallel workers would turn simultaneous work into elapsed time.
fn slow_files(settings: &Value, tests: &[Value]) -> Vec<Value> {
    let Some(threshold) = settings["threshold"].as_f64() else {
        return vec![];
    };
    let mut totals = std::collections::BTreeMap::new();
    for test in tests {
        let key = (
            test["project"].as_str().unwrap_or_default(),
            test["titlePath"][0].as_str().unwrap_or_default(),
        );
        for row in test["results"].as_array().into_iter().flatten() {
            let Some(worker) = row["workerIndex"].as_u64() else {
                continue;
            };
            let (owner, ms) = totals.entry(key).or_insert((Some(worker), 0u64));
            if *owner != Some(worker) {
                *owner = None
            }
            *ms = ms.saturating_add(row["duration"].as_u64().unwrap_or_default());
        }
    }
    let mut files = totals
        .into_iter()
        .filter_map(|(key, (owner, ms))| {
            (owner.is_some() && ms as f64 > threshold).then_some((key, ms))
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|(_, ms)| std::cmp::Reverse(*ms));
    if let Some(limit) = settings["max"].as_u64().filter(|n| *n != 0) {
        files.truncate(limit as usize);
    }
    files
        .into_iter()
        .map(|((project, file), ms)| json!({"project":project,"file":file,"duration":ms}))
        .collect()
}

pub(super) fn summary(
    options: &Options,
    tests: Vec<Value>,
    errors: Vec<Value>,
    timed_out: bool,
    elapsed: Duration,
    start: u64,
) -> Value {
    let count = |name: &str| tests.iter().filter(|row| row["outcome"] == name).count();
    let (expected, unexpected, flaky, skipped) = (
        count("expected"),
        count("unexpected"),
        count("flaky"),
        count("skipped"),
    );
    let ok =
        errors.is_empty() && unexpected == 0 && (!options.fail_flaky || flaky == 0) && !timed_out;

    json!({"status":if ok{"ok"}else{"error"},"result":if ok{"passed"}else{"failed"},"total":tests.len(),"expected":expected,
        "unexpected":unexpected,"skipped":skipped,"flaky":flaky,"timedOut":timed_out,"errors":errors,"duration":elapsed.as_millis(),
        "startTime":start,"workers":options.workers,"seed":options.seed,"slowTestFiles":slow_files(&options.config["reportSlowTests"],&tests),"tests":tests,"reports":{}})
}

pub(super) async fn finish(
    options: &Options,
    results: Results,
    elapsed: Duration,
    reporters: &mut super::reporter::Reporters,
) -> Result<Value> {
    let revisions = results.revisions.publish(options, &results.base)?;
    let mut out = summary(
        options,
        results.tests,
        results.errors,
        results.timed_out,
        elapsed,
        start_time(elapsed),
    );
    reporters.end(&mut out).await?;
    let failed = out["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["outcome"] == "unexpected" || options.fail_flaky && row["outcome"] == "flaky"
        })
        .map(|row| &row["testId"])
        .collect::<Vec<_>>();
    // Exploratory seeds and independent conversations must not alter
    // the project owner's next --last-failed selection.
    if options.mcp.is_none() && options.server.is_none() {
        save_index(options, &failed, out["result"].as_str().unwrap())?;
    }
    if !revisions.is_null() {
        out["sourceUpdates"] = revisions
    }
    write_reports(options, &results.base, &mut out)?;
    reporters.exit(&options.root, &mut out).await?;
    // Blob and coverage reporters require the original files. Release
    // only this run's temporary attempts after all consumers finish.
    for directory in results.temporary {
        directory
            .close()
            .context("releasing temporary test output")?;
    }
    Ok(out)
}
