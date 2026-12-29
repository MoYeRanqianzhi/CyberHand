//! Reports work as static HTML even without JavaScript. The browser
//! enhances existing text and elements. Project data is never embedded
//! in executable source or used to select an asset's local filename.
use super::super::blob::{RESOURCE_LIMIT, TOTAL_LIMIT};
use super::{Options, destination, escape, files, publish, stream, strip_ansi, timestamp, utf8};
use crate::config::FileAccess;
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io::Read,
    path::Path,
};

const STYLE: &str = concat!(
    include_str!("html.css"),
    "\n",
    include_str!("../../comparison.css")
);
const SCRIPT: &str = concat!(
    include_str!("html.js"),
    "\n",
    include_str!("../../comparison.js")
);

/// Absolute attachment links must be HTTP(S). Resolve relative links
/// against a neutral origin to reject schemes, network paths, and
/// backslashes before they reach a browser's URL parser.
pub(in crate::cli::testing) fn base_url(settings: &Value) -> Result<&str> {
    let Some(value) = settings.get("attachmentsBaseURL") else {
        return Ok("data/");
    };
    let value = value.as_str().context("expected an attachment base URL")?;
    let base = Url::parse("https://report.invalid/")?;
    let url = base.join(value)?;
    ensure!(
        value.trim() == value
            && !value.starts_with("//")
            && !value.contains(['\\', '#', '?'])
            && !value.chars().any(char::is_control)
            && matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "invalid attachment base URL"
    );
    Ok(value)
}

fn clean(text: &str) -> String {
    escape(&strip_ansi(text))
}

fn label(value: &Value) -> String {
    clean(value.as_str().unwrap_or_default())
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn seconds(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1000.)
    }
}

struct Report<'a> {
    root: &'a Path,
    folder: &'a Path,
    settings: &'a Value,
    base: &'a str,
    remaining: u64,
    published: BTreeSet<String>,
    text: String,
}

impl Report<'_> {
    /// Shared assets can already exist when several reports target one
    /// directory. Reuse them only after verifying their contents through
    /// the same workspace file checks as the original attachment.
    fn asset(&mut self, dir: &str, ext: &str, bytes: &[u8]) -> Result<String> {
        let digest = Sha256::digest(bytes);
        let name = format!("{digest:x}.{ext}");
        let relative = format!("{dir}/{name}");
        if self.published.insert(relative.clone()) {
            let path = self.folder.join(&relative);
            if self.root.join(&path).try_exists()? {
                let (_, file) =
                    files::browser_input(self.root, FileAccess::Workspace, utf8(&path)?)?;
                let mut hash = Sha256::new();
                let size = std::io::copy(&mut file.take(bytes.len() as u64 + 1), &mut hash)?;
                ensure!(
                    size == bytes.len() as u64 && hash.finalize() == digest,
                    "report asset already exists with different content"
                );
            } else {
                publish(self.root, &path, bytes)?;
            }
        }
        Ok(if dir == "data" { name } else { relative })
    }

    fn attachment(&mut self, file: &Value) -> Result<()> {
        let name = label(&file["name"]);
        let Some(source) = file["path"].as_str() else {
            write!(self.text, "<li>{name} (unavailable)</li>")?;
            return Ok(());
        };
        let (_, input) = files::browser_input(self.root, FileAccess::Workspace, source)?;
        let length = input.metadata()?.len();
        ensure!(
            length <= RESOURCE_LIMIT && length <= self.remaining,
            "HTML report attachment exceeds size limit"
        );
        self.remaining -= length;
        let mut bytes = Vec::with_capacity(length as usize);
        input.take(length + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == length,
            "attachment changed during publication"
        );
        let mime = file["contentType"]
            .as_str()
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default();
        // No active file types. In particular, serving an attached HTML
        // page or SVG as a document could grant it the report origin.
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "video/webm" => "webm",
            "video/mp4" => "mp4",
            "audio/wav" => "wav",
            "audio/mpeg" => "mp3",
            "application/zip" => "zip",
            "application/json" => "json",
            "text/markdown" => "md",
            "text/plain" => "txt",
            _ => "bin",
        };
        let filename = self.asset("data", ext, &bytes)?;
        let href = escape(&format!("{}{filename}", self.base));
        write!(
            self.text,
            "<li><a download rel=\"noreferrer noopener\" href=\"{href}\">{name}</a> <small>{} · {length} B</small>",
            escape(mime)
        )?;
        match ext {
            "zip" if file["name"] == "trace" => write!(
                self.text,
                " <a class=trace hidden href=\"trace/{filename}/\" target=\"_blank\" rel=\"noreferrer noopener\">Open trace</a>"
            )?,
            "png" | "jpg" | "gif" | "webp" => write!(
                self.text,
                "<a href=\"{href}\" target=\"_blank\" rel=\"noreferrer noopener\"><img loading=\"lazy\" referrerpolicy=\"no-referrer\" data-type=\"{}\" alt=\"{name}\" src=\"{href}\"></a>",
                escape(mime)
            )?,
            "webm" | "mp4" => write!(
                self.text,
                "<video controls preload=\"none\" src=\"{href}\"></video>"
            )?,
            "wav" | "mp3" => write!(
                self.text,
                "<audio controls preload=\"none\" src=\"{href}\"></audio>"
            )?,
            "txt" | "md" | "json"
                if !bytes.is_empty()
                    && !(self.settings["noSnippets"] == true
                        && file["name"] == "error-context") =>
            {
                let limit = bytes.len().min(16384);
                let preview = clean(&String::from_utf8_lossy(&bytes[..limit]));
                let suffix = if limit < bytes.len() { "…" } else { "" };
                write!(
                    self.text,
                    "<details class=preview><summary>Preview</summary><pre>{preview}{suffix}</pre></details>"
                )?;
            }
            _ => (),
        }
        self.text.push_str("</li>");
        Ok(())
    }

    fn error(&mut self, issue: &Value) -> std::fmt::Result {
        self.text.push_str("<section class=problem>");
        let mut current = Some(issue);
        while let Some(error) = current {
            let message = error["message"]
                .as_str()
                .or_else(|| error["value"].as_str())
                .or_else(|| error.as_str());
            let stack = error["stack"].as_str().unwrap_or_default();
            let summary = message
                .map(clean)
                .unwrap_or_else(|| clean(&error.to_string()));
            write!(self.text, "<pre>{summary}</pre>")?;
            if self.settings["noSnippets"] != true && error["snippet"].is_string() {
                write!(
                    self.text,
                    "<pre class=snippet>{}</pre>",
                    label(&error["snippet"])
                )?;
            }
            if !stack.is_empty() && Some(stack) != message {
                write!(
                    self.text,
                    "<details><summary>Stack trace</summary><pre>{}</pre></details>",
                    clean(stack)
                )?;
            }
            if error["errorContext"].is_string() {
                write!(
                    self.text,
                    "<details><summary>Page snapshot</summary><pre>{}</pre></details>",
                    label(&error["errorContext"])
                )?;
            }
            current = error.get("cause");
            if current.is_some() {
                self.text.push_str("<b>Caused by</b>");
            }
        }
        self.text.push_str("</section>");
        Ok(())
    }

    fn steps(&mut self, steps: &[Value]) -> std::fmt::Result {
        if steps.is_empty() {
            return Ok(());
        }
        write!(
            self.text,
            "<details class=steps><summary>Steps ({})</summary><ol>",
            steps.len()
        )?;
        // A boxed fixture folds its setup work into a single summary.
        // The flat report still retains nested steps and failures, so
        // opening the group reveals every individual action.
        let mut folded = Vec::new();
        for step in steps {
            let mut title = label(&step["title"]);
            if let Some(subtitle) = step["subtitle"].as_str() {
                title.push_str(" · ");
                title.push_str(&clean(subtitle));
            }
            let depth = items(&step["titlePath"]).len().saturating_sub(1);
            while folded.last().is_some_and(|parent| *parent >= depth) {
                self.text.push_str("</ol></details></li>");
                folded.pop();
            }
            if step["group"] == "configuration" {
                let open = if step["status"] == "failed" {
                    " open"
                } else {
                    ""
                };
                write!(
                    self.text,
                    "<li><details{open}><summary>{title}</summary><ol>"
                )?;
                folded.push(depth);
            }
            let time = seconds(step["duration"].as_u64().unwrap_or_default());
            let status = match step["status"].as_str() {
                Some("failed") => "failed",
                Some("skipped") => "skipped",
                _ => "passed",
            };
            write!(
                self.text,
                "<li><div class=step><span class=\"{status}\">{status}</span><span>{}{title}</span><small>{time}</small></div>",
                "› ".repeat(depth.min(24))
            )?;
            let loc = &step["location"];
            if let Some(file) = loc["file"].as_str() {
                write!(
                    self.text,
                    "<small>{}:{}:{}</small>",
                    clean(file),
                    loc["line"].as_u64().unwrap_or(1),
                    loc["column"].as_u64().unwrap_or(1)
                )?;
            }
            if self.settings["noSnippets"] != true && step["snippet"].is_string() {
                write!(
                    self.text,
                    "<pre class=snippet>{}</pre>",
                    label(&step["snippet"])
                )?;
            }
            if !step["error"].is_null() {
                self.error(&step["error"])?;
            }
            self.text.push_str("</li>");
        }
        for _ in folded {
            self.text.push_str("</ol></details></li>");
        }
        self.text.push_str("</ol></details>");
        Ok(())
    }

    fn attempt(&mut self, row: &Value, index: usize) -> Result<()> {
        let retry = row["retry"].as_u64().unwrap_or(index as u64);
        let title = if retry == 0 {
            String::from("First run")
        } else {
            format!("Retry {retry}")
        };
        let status = label(&row["status"]);
        let time = seconds(row["duration"].as_u64().unwrap_or_default());
        let open = if !items(&row["errors"]).is_empty() || index == 0 {
            " open"
        } else {
            ""
        };
        write!(
            self.text,
            "<details class=attempt{open}><summary>{title} · {status} <small>{time}</small></summary>"
        )?;
        if let Some(worker) = row["workerIndex"].as_i64() {
            write!(self.text, "<small>Worker {worker}")?;
            if let Some(shard) = row["shardIndex"].as_u64() {
                write!(self.text, " · Shard {shard}")?;
            }
            self.text.push_str("</small>");
        }
        let errors = items(&row["errors"]);
        if !errors.is_empty() && self.settings["noCopyPrompt"] != true {
            self.text
                .push_str("<button class=copy type=button>Copy prompt</button>");
        }
        for issue in errors {
            self.error(issue)?;
        }
        self.steps(items(&row["steps"]))?;
        for (key, title) in [("stdout", "Standard output"), ("stderr", "Standard error")] {
            let data = stream(std::slice::from_ref(row), key);
            if !data.is_empty() {
                write!(
                    self.text,
                    "<details class=log><summary>{title}</summary><pre>{}</pre></details>",
                    clean(&data)
                )?;
            }
        }
        let attachments = items(&row["attachments"]);
        if !attachments.is_empty() {
            self.text
                .push_str("<h4>Attachments</h4><ul class=attachments>");
            for file in attachments {
                self.attachment(file)?;
            }
            self.text.push_str("</ul>");
        }
        self.text.push_str("</details>");
        Ok(())
    }

    fn case(&mut self, test: &Value) -> Result<()> {
        let status = match test["outcome"].as_str() {
            Some("unexpected") => "failed",
            Some("skipped") => "skipped",
            Some("flaky") => "flaky",
            _ => "passed",
        };
        let path = items(&test["titlePath"]);
        let file = label(&path[0]);
        let project = label(&test["project"]);
        let title = path
            .iter()
            .skip(1)
            .map(label)
            .collect::<Vec<_>>()
            .join(" › ");
        let rows = items(&test["results"]);
        let ms = rows.iter().fold(0u64, |ms, r| {
            ms.saturating_add(r["duration"].as_u64().unwrap_or_default())
        });
        let id = label(&test["testId"]);
        let line = test["line"].as_u64().unwrap_or(1);
        let column = test["column"].as_u64().unwrap_or(1);
        write!(
            self.text,
            "<details class=case data-id=\"{id}\" data-status={status} data-project=\"{project}\" data-file=\"{file}\" data-ms={ms}><summary><span class=\"badge {status}\">{status}</span><span class=title>{title}</span><small class=time>{}</small><span class=source>{file}:{line}:{column}</span>",
            seconds(ms)
        )?;
        if !project.is_empty() {
            write!(self.text, "<span class=project>{project}</span>")?;
        }
        for tag in items(&test["tags"]) {
            write!(self.text, "<span class=tag>{}</span>", label(tag))?;
        }
        self.text.push_str("</summary><div class=body>");
        let annotations = rows
            .last()
            .and_then(|row| row["annotations"].as_array())
            .map_or_else(|| items(&test["annotations"]), Vec::as_slice);
        for annotation in annotations {
            write!(
                self.text,
                "<p class=annotation><b>{}</b> {}</p>",
                label(&annotation["type"]),
                label(&annotation["description"])
            )?;
        }
        for (index, row) in rows.iter().enumerate() {
            self.attempt(row, index)?;
        }
        self.text.push_str("</div></details>\n");
        Ok(())
    }

    fn build(&mut self, out: &Value) -> Result<()> {
        let title = clean(self.settings["title"].as_str().unwrap_or("CyberHand tests"));
        self.text.push_str("<!doctype html><html lang=en><head><meta charset=utf-8><meta name=viewport content=\"width=device-width, initial-scale=1\"><meta name=referrer content=no-referrer>");
        write!(self.text, "<title>{title}</title>")?;
        let external = self.settings["doNotInlineAssets"] == true;
        if external {
            let css = self.asset("assets", "css", STYLE.as_bytes())?;
            let js = self.asset("assets", "js", SCRIPT.as_bytes())?;
            write!(
                self.text,
                "<link rel=stylesheet href=\"{css}\"><script defer src=\"{js}\"></script>"
            )?;
        } else {
            write!(self.text, "<style>{STYLE}</style>")?;
        }
        write!(
            self.text,
            "</head><body><main><header><div><small>CYBERHAND / TEST REPORT</small><h1>{title}</h1></div><div class=meta><time>{}</time><strong>{}</strong></div></header>",
            timestamp(&out["startTime"])?,
            seconds(out["duration"].as_u64().unwrap_or_default())
        )?;
        self.text.push_str("<nav aria-label=\"Test outcomes\">");
        for (key, filter, title) in [
            ("total", "all", "All"),
            ("expected", "passed", "Passed"),
            ("unexpected", "failed", "Failed"),
            ("flaky", "flaky", "Flaky"),
            ("skipped", "skipped", "Skipped"),
        ] {
            write!(
                self.text,
                "<button type=button data-filter={filter} aria-pressed={}>{title} <b>{}</b></button>",
                filter == "all",
                out[key].as_u64().unwrap_or_default()
            )?;
        }
        self.text.push_str("</nav><div class=tools><input type=search id=search aria-label=\"Search tests\" placeholder=\"Search tests, p:project, s:failed, @tag, annot:type\"><select id=sort aria-label=\"Group tests\"><option value=file>Group by file</option><option value=project>Group by project</option><option value=all>All files</option><option value=time>Slowest first</option></select><button id=expand type=button>Expand all</button></div><output id=matches aria-live=polite></output>");
        if !items(&out["errors"]).is_empty() {
            self.text.push_str("<h2>Global errors</h2>");
            for error in items(&out["errors"]) {
                self.error(error)?;
            }
        }
        if !items(&out["slowTestFiles"]).is_empty() {
            self.text
                .push_str("<details class=slow><summary>Slow test files</summary><ul>");
            for file in items(&out["slowTestFiles"]) {
                write!(
                    self.text,
                    "<li>[{}] {} · {}</li>",
                    label(&file["project"]),
                    label(&file["file"]),
                    seconds(file["duration"].as_u64().unwrap_or_default())
                )?;
            }
            self.text.push_str("</ul></details>");
        }
        let merge = self.settings["mergeFiles"] == true;
        let mut groups = BTreeMap::<&str, Vec<&Value>>::new();
        for test in items(&out["tests"]) {
            let file = if merge {
                ""
            } else {
                test["titlePath"][0].as_str().unwrap_or("")
            };
            groups.entry(file).or_default().push(test);
        }
        write!(self.text, "<div id=cases data-merge={merge}>")?;
        for (file, tests) in groups {
            self.text.push_str("<section class=group>");
            if !file.is_empty() {
                write!(self.text, "<h2>{}</h2>", clean(file))?;
            }
            for test in tests {
                self.case(test)?;
            }
            self.text.push_str("</section>");
        }
        self.text.push_str("</div></main>");
        if !external {
            write!(
                self.text,
                "<script type=\"text/javascript\">{SCRIPT}</script>"
            )?;
        }
        self.text.push_str("</body></html>");
        Ok(())
    }
}

pub(super) fn render(
    options: &Options,
    out: &Value,
    settings: &Value,
    dest: &Path,
) -> Result<Vec<u8>> {
    // Validate the destination before publishing any supporting files.
    ensure!(
        !destination(&options.root, dest)?.try_exists()?,
        "HTML report already exists"
    );
    let mut report = Report {
        root: &options.root,
        folder: dest.parent().context("missing report directory")?,
        settings,
        base: base_url(settings)?,
        remaining: TOTAL_LIMIT,
        published: BTreeSet::new(),
        text: String::new(),
    };
    report.build(out)?;
    Ok(report.text.into_bytes())
}
