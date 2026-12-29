//! The CLI reserves stdout for its machine-readable receipt. Render live
//! attempts and imported attempts via the same stderr format. All user
//! text must be line-safe, including project names and failure messages.
use super::super::{config::Reporter, reporter::print_log, worker::unexpected as failed};
use super::{Options, diagnostics as message, strip_ansi};
use serde_json::Value;

pub(in crate::cli::testing) fn enabled(options: &Options) -> bool {
    !options.quiet
        && options
            .reporters
            .iter()
            .any(|r| matches!(r.name.as_str(), "dot" | "line" | "list" | "failures"))
}

fn title(options: &Options, settings: &Value, test: &Value) -> String {
    let parts = test["titlePath"].as_array().unwrap();
    let file = parts[0].as_str().unwrap_or_default();
    let path = parts[1..]
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" › ");
    let mut title = format!("{file}:{}:{} › {path}", test["line"], test["column"]);
    if let Some(name) = test["project"].as_str().filter(|s| !s.is_empty()) {
        title = format!("[{name}] › {title}");
    }
    if settings["omitTags"] != true {
        let global = options.config["tags"].as_array();
        for tag in test["tags"].as_array().into_iter().flatten() {
            if let Some(s) = tag.as_str()
                && !title.contains(s)
                && !global.is_some_and(|tags| tags.contains(tag))
            {
                title.push(' ');
                title.push_str(s);
            }
        }
    }
    title
}

fn details(title: &str, row: &Value) {
    let retry = row["retry"].as_u64().unwrap_or_default();
    let suffix = if retry == 0 {
        String::new()
    } else {
        format!(" (retry #{retry})")
    };
    print_log("unexpected", &format!("{title}{suffix}"));
    if let Some(errors) = row["errors"].as_array().filter(|list| !list.is_empty()) {
        for issue in errors {
            print_log("error", &message(issue));
        }
    } else {
        print_log(
            "error",
            &format!(
                "Expected {}, received {}",
                row["expectedStatus"], row["status"]
            ),
        );
    }
    for file in row["attachments"].as_array().into_iter().flatten() {
        if let Some(path) = file["path"].as_str() {
            print_log("attachment", path);
        }
    }
}

/// Called at the end of an attempt, including before a deferred retry.
pub(in crate::cli::testing) fn attempt(options: &Options, test: &Value, row: &Value) {
    let retry = row["retry"].as_u64().unwrap_or_default();
    let duration = row["duration"].as_u64().unwrap_or_default();
    let status = row["status"]
        .as_str()
        .filter(|s| {
            matches!(
                *s,
                "passed" | "failed" | "timedOut" | "skipped" | "interrupted"
            )
        })
        .unwrap_or("unknown");
    for reporter in &options.reporters {
        let name = reporter.name.as_str();
        if !matches!(name, "list" | "failures" | "line") {
            continue;
        }
        let settings = &reporter.settings;
        let title = title(options, settings, test);
        if name == "list" && settings["printSteps"] == true {
            for step in row["steps"].as_array().into_iter().flatten() {
                let path = step["titlePath"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" › ");
                let elapsed = step["duration"].as_f64().unwrap_or_default();
                print_log("step", &format!("{title} › {path} ({elapsed:.0} ms)"));
            }
        }
        if name != "failures" {
            let suffix = if retry == 0 {
                String::new()
            } else {
                format!(" (retry #{retry})")
            };
            print_log(status, &format!("{title}{suffix} ({duration} ms)"));
        } else if retry != 0 && status == "passed" && !failed(row) {
            print_log(
                "recovered",
                &format!("{title} · Passed on retry #{retry} ({duration} ms)."),
            );
        }
        if failed(row) && (name != "list" || settings["printFailuresInline"] == true) {
            details(&title, row);
        }
    }
}

/// A retry marker depends on whether a later attempt really ran. Only
/// the scheduler's completed history knows that after a global stop.
pub(in crate::cli::testing) fn dots(options: &Options, tests: &[Value]) {
    if options.quiet || !options.reporters.iter().any(|r| r.name == "dot") {
        return;
    }
    for test in tests {
        let rows = test["results"].as_array().unwrap();
        for (index, row) in rows.iter().enumerate() {
            let mark = if row["status"] == "skipped" {
                '°'
            } else if index + 1 < rows.len() && failed(row) {
                '×'
            } else if failed(row) {
                if row["status"] == "timedOut" {
                    'T'
                } else {
                    'F'
                }
            } else if index + 1 == rows.len() && test["outcome"] == "flaky" {
                '±'
            } else {
                '·'
            };
            eprint!("{mark}");
        }
    }
}

pub(in crate::cli::testing) fn replay(options: &Options, tests: &[Value]) {
    if !enabled(options) {
        return;
    }
    for test in tests {
        for row in test["results"].as_array().unwrap() {
            attempt(options, test, row);
        }
    }
    dots(options, tests);
}

fn summary(out: &Value) -> String {
    format!(
        "{} expected, {} unexpected, {} flaky, {} skipped ({} ms)",
        out["expected"], out["unexpected"], out["flaky"], out["skipped"], out["duration"]
    )
}

pub(super) fn finish(options: &Options, out: &Value) {
    if !enabled(options) {
        return;
    }
    let listing = out["listed"] == true;
    for reporter in &options.reporters {
        let name = reporter.name.as_str();
        if !matches!(name, "dot" | "failures" | "line" | "list") {
            continue;
        }
        if listing {
            for test in out["tests"].as_array().unwrap() {
                print_log("test", &title(options, &reporter.settings, test));
            }
            continue;
        }
        if name == "dot" {
            eprintln!();
        }
        if name == "dot" || name == "list" && reporter.settings["printFailuresInline"] != true {
            for test in out["tests"].as_array().unwrap() {
                for row in test["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| failed(r))
                {
                    details(&title(options, &reporter.settings, test), row);
                }
            }
        }
    }
    if listing {
        return;
    }
    for issue in out["errors"].as_array().unwrap() {
        print_log("error", &message(issue));
    }
    for item in out["slowTestFiles"].as_array().into_iter().flatten() {
        print_log(
            "slow",
            &format!(
                "Slow test file [{}] {} ({} ms)",
                item["project"], item["file"], item["duration"]
            ),
        );
    }
    print_log("summary", &summary(out));
}

// Workflow command properties have additional separators compared with
// command data. Escape percent first so a literal %0A cannot inject a line.
fn data(text: &str) -> String {
    strip_ansi(text)
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}
fn property(text: &str) -> String {
    data(text).replace(':', "%3A").replace(',', "%2C")
}
fn source(options: &Options, file: &str) -> String {
    let workspace = std::env::var_os("GITHUB_WORKSPACE")
        .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());
    let base = workspace.as_deref().unwrap_or(&options.root);
    let path = options.root.join(file);
    property(
        &path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/"),
    )
}

pub(super) fn github(options: &Options, reporter: &Reporter, out: &Value) {
    for error in out["errors"].as_array().unwrap() {
        eprintln!("::error::{}", data(&message(error)));
    }
    for test in out["tests"].as_array().unwrap() {
        let heading = property(&title(options, &reporter.settings, test));
        for row in test["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| failed(r))
        {
            let retry = row["retry"].as_u64().unwrap_or(0);
            let prefix = if retry == 0 {
                String::new()
            } else {
                format!("Retry #{retry}%0A")
            };
            let fallback = serde_json::json!({"message":format!("Expected {}, received {}",row["expectedStatus"],row["status"])});
            let errors = row["errors"]
                .as_array()
                .filter(|list| !list.is_empty())
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(&fallback));
            for error in errors {
                let loc = &error["location"];
                let file = source(
                    options,
                    loc["file"]
                        .as_str()
                        .or_else(|| test["file"].as_str())
                        .unwrap_or_default(),
                );
                let number = |k: &str| loc[k].as_u64().or_else(|| test[k].as_u64()).unwrap_or(1);
                eprintln!(
                    "::error file={file},line={},col={},title={heading}::{prefix}{}",
                    number("line"),
                    number("column"),
                    data(&message(error))
                );
            }
        }
    }
    for slow in out["slowTestFiles"].as_array().into_iter().flatten() {
        let file = slow["file"].as_str().unwrap_or_default();
        eprintln!(
            "::warning file={},title=Slow Test::{} took {} ms",
            source(options, file),
            data(file),
            slow["duration"]
        );
    }
    eprintln!(
        "::notice title=CyberHand Run Summary::{}",
        data(&summary(out))
    );
}
