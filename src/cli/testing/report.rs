//! Artifact paths come from the host. Reporters encode user text for
//! the destination format and never interpolate it into a script or URL.
use super::{
    config::{Options, relative},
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
fn destination(root: &Path, path: &Path) -> Result<PathBuf> {
    parents(root, relative(path)?)?;
    let parent = path.parent().context("missing output parent")?;
    let directory = if parent.as_os_str().is_empty() {
        root.to_owned()
    } else {
        files::browser_directory(root, FileAccess::Workspace, utf8(parent)?)?
    };
    Ok(directory.join(path.file_name().context("missing output file")?))
}

fn publish(root: &Path, path: &Path, data: &[u8]) -> Result<PathBuf> {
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
    pub snapshot: PathBuf,
    pub project: String,
}

impl Paths {
    pub fn new(
        options: &Options,
        base: &Path,
        group: &Group,
        case: &Case,
        retry: usize,
    ) -> Result<Self> {
        let output = base.join(format!(
            "{}-{}-{}",
            slug(case.title()),
            &case.key[..12],
            retry
        ));
        let project = &options.projects[group.project];
        let snapshot = if let Some(dir) = project.settings["snapshotDir"].as_str() {
            relative(Path::new(dir))?.join(format!("{}-snapshots", group.relative))
        } else {
            PathBuf::from(format!(
                "{}-snapshots",
                utf8(group.file.strip_prefix(&options.root)?)?
            ))
        };
        Ok(Self {
            automatic: slug(&case.path().join("-")),
            output,
            snapshot,
            project: slug(&group.name),
        })
    }
    pub fn snapshot_path(&self, name: &Path, suffix: &str) -> Result<PathBuf> {
        let mut name = relative(name)?.to_owned();
        let file = name
            .file_name()
            .context("expected a snapshot name")?
            .to_string_lossy();
        // Keep compound ARIA extensions intact. The validator and
        // external editors use .aria.yml to distinguish tree snapshots.
        let (mut title, ext) = if let Some(stem) = file.strip_suffix(".aria.yml") {
            (stem.to_owned(), ".aria.yml".to_owned())
        } else {
            (
                name.file_stem().unwrap().to_string_lossy().into_owned(),
                name.extension()
                    .map_or(String::new(), |v| format!(".{}", v.to_string_lossy())),
            )
        };
        for label in [&self.project, &slug(suffix)] {
            if !label.is_empty() {
                title.push('-');
                title.push_str(label)
            }
        }
        name.set_file_name(format!("{title}{ext}"));
        Ok(self.snapshot.join(name))
    }
    pub fn handle(&self, root: &Path, p: &Value) -> Result<Value> {
        if p["event"] == "snapshotPath" {
            return Ok(json!(root.join(self.snapshot_path(
                &components(p)?,
                p["suffix"].as_str().unwrap_or("")
            )?)));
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
    pub timed_out: bool,
    pub errors: Vec<Value>,
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\r' | '\n'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn markup(out: &Value, html: bool) -> String {
    let mut text = if html {
        String::from(
            "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width, initial-scale=1\"><title>CyberHand tests</title><style>body{max-width:70rem;margin:3rem auto;padding:0 1rem;font:1rem system-ui;color:#192a3d}details{border-top:1px solid #cad5df;padding:1em 0}summary{cursor:pointer}pre{white-space:pre-wrap;overflow-wrap:anywhere}b{display:inline-block;min-width:7em}.unexpected{color:#aa2211}.expected{color:#146649}</style><h1>CyberHand tests</h1>",
        )
    } else {
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")
    };
    if html {
        text.push_str(&format!(
            "<p>{} tests · {} expected · {} failed · {} flaky · {} skipped · {} ms</p>",
            out["total"],
            out["expected"],
            out["unexpected"],
            out["flaky"],
            out["skipped"],
            out["duration"]
        ))
    } else {
        text.push_str(&format!("<testsuite name=\"CyberHand\" tests=\"{}\" errors=\"{}\" failures=\"{}\" skipped=\"{}\" time=\"{}\">\n",out["tests"].as_array().unwrap().len()+out["errors"].as_array().unwrap().len(),out["errors"].as_array().unwrap().len(),out["unexpected"],out["skipped"],out["duration"].as_f64().unwrap_or(0.)/1000.))
    }
    for error in out["errors"].as_array().unwrap() {
        let message = escape(&error.to_string());
        if html {
            text.push_str(&format!("<pre class=\"unexpected\">{message}</pre>"));
        } else {
            text.push_str(&format!(
                "<testcase classname=\"global\" name=\"{}\"><error>{message}</error></testcase>\n",
                escape(error["stage"].as_str().unwrap_or("hook"))
            ));
        }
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
        if html {
            text.push_str(&format!("<details><summary><b class=\"{status}\">{status}</b> [{project}] {title} ({seconds:.3}s)</summary><pre>{}</pre></details>",escape(&serde_json::to_string_pretty(attempts).unwrap())))
        } else {
            text.push_str(&format!(
                "<testcase classname=\"{project}\" name=\"{title}\" time=\"{seconds:.3}\">"
            ));
            if status == "unexpected" {
                let message = attempts
                    .last()
                    .and_then(|v| v["errors"][0]["message"].as_str())
                    .unwrap_or("unexpected result");
                text.push_str(&format!(
                    "<failure message=\"{}\">{}</failure>",
                    escape(message),
                    escape(&test["results"].to_string())
                ))
            } else if status == "skipped" {
                text.push_str("<skipped/>")
            }
            text.push_str("</testcase>\n");
        }
    }
    text.push_str(if html { "</html>" } else { "</testsuite>\n" });
    text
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

pub(super) fn finish(options: &Options, results: Results, elapsed: Duration) -> Result<Value> {
    let tests = results.tests;
    let count = |name: &str| tests.iter().filter(|row| row["outcome"] == name).count();
    let (expected, unexpected, flaky, skipped) = (
        count("expected"),
        count("unexpected"),
        count("flaky"),
        count("skipped"),
    );
    let ok = results.errors.is_empty()
        && unexpected == 0
        && (!options.fail_flaky || flaky == 0)
        && !results.timed_out;
    let failed = tests
        .iter()
        .filter(|row| {
            row["outcome"] == "unexpected" || options.fail_flaky && row["outcome"] == "flaky"
        })
        .map(|row| &row["testId"])
        .collect::<Vec<_>>();
    let status = if ok { "passed" } else { "failed" };
    save_index(options, &failed, status)?;
    let mut out = json!({"status":if ok{"ok"}else{"error"},"result":status,"total":tests.len(),"expected":expected,
        "unexpected":unexpected,"skipped":skipped,"flaky":flaky,"timedOut":results.timed_out,"errors":results.errors,"duration":elapsed.as_millis(),
        "workers":options.workers,"seed":options.seed,"tests":tests,"reports":{}});
    for reporter in &options.reporters {
        let (name, bytes) = match reporter.as_str() {
            "html" => ("index.html", markup(&out, true).into_bytes()),
            "junit" => ("junit.xml", markup(&out, false).into_bytes()),
            "json" => ("report.json", serde_json::to_vec_pretty(&out)?),
            _ => continue,
        };
        out["reports"][reporter] = json!(publish(&options.root, &results.base.join(name), &bytes)?);
    }
    Ok(out)
}
