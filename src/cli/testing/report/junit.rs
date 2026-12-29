//! JUnit keeps one testcase per logical test. The optional Surefire
//! retry elements carry their own duration and streams, so retry output
//! is never attributed to the attempt counted by the test runner.
use super::{Options, escape, stream, strip_ansi, timestamp};
use anyhow::Result;
use serde_json::Value;
use std::{fmt::Write, path::Path, sync::LazyLock};

/// These paths are labels only. A merged test can have been collected on
/// another machine and may refer to a source tree that does not exist here.
fn relative_name(root: &Path, base: &Path, file: &str) -> String {
    let from = root.join(base);
    let to = root.join(file);
    let common = from
        .components()
        .zip(to.components())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return file.replace('\\', "/");
    }
    let mut result = "../".repeat(from.components().count() - common);
    result.push_str(
        &to.components()
            .skip(common)
            .collect::<std::path::PathBuf>()
            .to_string_lossy()
            .replace('\\', "/"),
    );
    result
}

struct Problem {
    element: &'static str,
    kind: String,
    message: String,
}

impl Problem {
    fn from_error(error: &Value) -> Self {
        // Foreign blob reports may only have the rendered matcher hint.
        // Native matchers also carry the name for custom failure messages.
        static HINT: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"\bexpect(?:\(.*?\))?\.((?:not\.)?\w+)").unwrap());
        let message = strip_ansi(
            error["message"]
                .as_str()
                .or_else(|| error["value"].as_str())
                .unwrap_or("unexpected result"),
        );
        let (name, body) = message
            .split_once(": ")
            .filter(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
            .unwrap_or(("Error", &message));
        let matcher = HINT
            .captures(&message)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .or_else(|| error["matcherName"].as_str());
        let (element, kind) = if let Some(matcher) = matcher {
            ("failure", format!("expect.{matcher}"))
        } else if error.is_null() {
            // An unexpected pass has no thrown exception.
            ("failure", String::from("FAILURE"))
        } else {
            ("error", name.to_owned())
        };
        Self {
            element,
            kind: escape(&kind),
            message: escape(body.lines().next().unwrap_or("").trim()),
        }
    }

    fn write(&self, text: &mut String, details: &str) -> std::fmt::Result {
        write!(
            text,
            "<{0} message=\"{1}\" type=\"{2}\">{3}</{0}>",
            self.element,
            self.message,
            self.kind,
            escape(&strip_ansi(details))
        )
    }
}

fn diagnostics(error: &Value) -> String {
    let mut content = String::new();
    let mut row = Some(error);
    while let Some(issue) = row {
        let message = issue["message"]
            .as_str()
            .or_else(|| issue["value"].as_str())
            .unwrap_or_default();
        let stack = issue["stack"].as_str().unwrap_or_default();
        if !message.is_empty() && !stack.contains(message) {
            content.push_str(message);
            content.push('\n');
        }
        content.push_str(stack);
        if let Some(snippet) = issue["snippet"].as_str() {
            content.push('\n');
            content.push_str(snippet);
        }
        row = issue.get("cause");
        if row.is_some() {
            content.push_str("\nCaused by: ");
        }
    }
    content
}

struct Writer<'a> {
    options: &'a Options,
    settings: &'a Value,
    dir: &'a Path,
    text: String,
    failures: usize,
    errors: usize,
}

impl Writer<'_> {
    fn logs(&mut self, rows: &[Value]) -> std::fmt::Result {
        let mut stdout = stream(rows, "stdout");
        for attachment in rows
            .iter()
            .flat_map(|row| row["attachments"].as_array().into_iter().flatten())
        {
            if let Some(file) = attachment["path"].as_str() {
                let path = relative_name(&self.options.root, self.dir, file);
                writeln!(stdout, "\n[[ATTACHMENT|{path}]]")?;
            }
        }
        for (element, data) in [
            ("system-out", stdout),
            ("system-err", stream(rows, "stderr")),
        ] {
            if !data.is_empty() {
                let data = if self.settings["stripANSIControlSequences"] == true {
                    strip_ansi(&data)
                } else {
                    std::borrow::Cow::Borrowed(data.as_str())
                };
                write!(self.text, "<{element}>{}</{element}>", escape(&data))?;
            }
        }
        Ok(())
    }

    fn retry(&mut self, row: &Value, failed: bool) -> std::fmt::Result {
        if matches!(row["status"].as_str(), Some("passed" | "skipped")) {
            return Ok(());
        }
        let error = &row["errors"][0];
        let problem = Problem::from_error(error);
        let element = match (failed, problem.element) {
            (true, "error") => "rerunError",
            (false, "error") => "flakyError",
            (true, _) => "rerunFailure",
            (false, _) => "flakyFailure",
        };
        let seconds = row["duration"].as_f64().unwrap_or_default() / 1000.;
        write!(
            self.text,
            "<{element} message=\"{}\" type=\"{}\" time=\"{seconds:.3}\"><stackTrace>{}</stackTrace>",
            problem.message,
            problem.kind,
            escape(&strip_ansi(&diagnostics(error)))
        )?;
        self.logs(std::slice::from_ref(row))?;
        write!(self.text, "</{element}>")
    }

    fn case(&mut self, test: &Value) -> std::fmt::Result {
        let settings = self.settings;
        let attempts = test["results"].as_array().unwrap();
        let skipped = test["outcome"] == "skipped";
        let failed = test["outcome"] == "unexpected";
        let split = (settings["includeRetries"] == true || settings["onlyFailures"] == true)
            && !attempts.is_empty();
        let (main, retries) = if !split {
            (attempts.as_slice(), &[][..])
        } else if failed {
            attempts.split_at(1)
        } else {
            let (retries, last) = attempts.split_at(attempts.len() - 1);
            (last, retries)
        };
        let path = test["titlePath"].as_array().unwrap();
        let file = path[0].as_str().unwrap_or_default();
        let mut title = path
            .iter()
            .skip(1)
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" › ");
        if settings["includeProjectInTestName"] == true
            && let Some(project) = test["project"].as_str().filter(|s| !s.is_empty())
        {
            title = format!("[{project}] {title}");
        }
        let seconds = main
            .iter()
            .filter_map(|r| r["duration"].as_f64())
            .sum::<f64>()
            / 1000.;
        write!(
            self.text,
            "<testcase classname=\"{}\" name=\"{}\" time=\"{seconds:.3}\"",
            escape(file),
            escape(&title)
        )?;
        if settings["addFileAttribute"] == true {
            let base = Path::new(settings["fileRoot"].as_str().unwrap_or(""));
            let name = relative_name(
                &self.options.root,
                base,
                test["file"].as_str().unwrap_or(file),
            );
            write!(self.text, " file=\"{}\"", escape(&name))?;
        }
        self.text.push('>');
        if let Some(annotations) = attempts
            .last()
            .and_then(|r| r["annotations"].as_array())
            .or_else(|| test["annotations"].as_array())
            .filter(|list| !list.is_empty())
        {
            self.text.push_str("<properties>");
            for annotation in annotations {
                write!(
                    self.text,
                    "<property name=\"{}\" value=\"{}\"/>",
                    escape(annotation["type"].as_str().unwrap_or("")),
                    escape(annotation["description"].as_str().unwrap_or(""))
                )?;
            }
            self.text.push_str("</properties>");
        }
        if skipped {
            self.text.push_str("<skipped/>");
        } else {
            self.logs(main)?;
            for row in retries {
                self.retry(row, failed)?;
            }
            if failed {
                let error = main
                    .iter()
                    .find_map(|row| row["errors"].get(0))
                    .unwrap_or(&Value::Null);
                let problem = Problem::from_error(error);
                if problem.element == "error" {
                    self.errors += 1;
                } else {
                    self.failures += 1;
                }
                let mut details = format!("{file}:{}:{} › {title}", test["line"], test["column"]);
                if settings["omitTags"] != true {
                    for tag in test["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if !title.contains(tag) {
                            write!(details, " {tag}")?;
                        }
                    }
                }
                for row in main {
                    for issue in row["errors"].as_array().into_iter().flatten() {
                        write!(details, "\n{}", diagnostics(issue))?;
                    }
                }
                problem.write(&mut self.text, &details)?;
            }
        }
        self.text.push_str("</testcase>\n");
        Ok(())
    }
}

pub(super) fn render(
    options: &Options,
    out: &Value,
    settings: &Value,
    dest: &Path,
) -> Result<Vec<u8>> {
    let tests = out["tests"].as_array().unwrap();
    let global = out["errors"].as_array().unwrap();
    let mut writer = Writer {
        options,
        settings,
        dir: dest.parent().unwrap_or(Path::new("")),
        text: String::new(),
        failures: 0,
        errors: global.len(),
    };
    for error in global {
        write!(
            writer.text,
            "<testcase classname=\"global\" name=\"{}\" time=\"0\">",
            escape(error["stage"].as_str().unwrap_or("hook"))
        )?;
        let mut problem = Problem::from_error(error);
        problem.element = "error";
        problem.write(&mut writer.text, &error.to_string())?;
        writer.text.push_str("</testcase>\n");
    }
    for test in tests {
        writer.case(test)?;
    }
    let suite = escape(settings["suiteName"].as_str().unwrap_or("CyberHand"));
    let id = settings["suiteId"]
        .as_str()
        .map(|v| format!(" id=\"{}\"", escape(v)))
        .unwrap_or_default();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuite name=\"{suite}\"{id} timestamp=\"{}\" tests=\"{}\" errors=\"{}\" failures=\"{}\" skipped=\"{}\" time=\"{:.3}\">\n",
        timestamp(&out["startTime"])?,
        tests.len() + global.len(),
        writer.errors,
        writer.failures,
        out["skipped"],
        out["duration"].as_f64().unwrap_or_default() / 1000.
    );
    xml.push_str(&writer.text);
    xml.push_str("</testsuite>\n");
    Ok(xml.into_bytes())
}
