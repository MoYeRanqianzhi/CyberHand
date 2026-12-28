//! Closed tool schemas for the dedicated test server. Page arguments
//! stay in the browser gateway and never select a project or output root.
use super::{Path, PathBuf, Result, Value, config, ensure, json, report, source};
use crate::browser::mcp as web;
use anyhow::Context;
use std::fmt::Write;

pub(super) fn browser_tool(action: &str) -> bool {
    !matches!(
        action,
        "open"
            | "attach"
            | "connect"
            | "sessions"
            | "bind"
            | "unbind"
            | "launch_server"
            | "annotate"
            | "debug_status"
            | "server_status"
            | "server_close"
    )
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn array(items: Value) -> Value {
    json!({"type":"array","items":items})
}

fn tests() -> Vec<Value> {
    let string = json!({"type":"string"});
    let (mut plan, test) = {
        let step = object(
            json!({"perform":string,"expect":array(string.clone())}),
            &["expect"],
        );
        let case = object(
            json!({"name":string,"file":string,"steps":array(step)}),
            &["name", "file", "steps"],
        );
        let suite = object(
            json!({"name":string,"seedFile":string,"tests":array(case)}),
            &["name", "seedFile", "tests"],
        );
        (
            object(
                json!({"overview":string,"suites":array(suite)}),
                &["overview", "suites"],
            ),
            object(json!({"title":string,"id":string}), &["title", "id"]),
        )
    };
    let mut tools = vec![];
    let mut add = |name: &str, description: &str, schema: Value, read: bool| {
        tools.push(
            json!({"name":name,"description":description,"inputSchema":schema,
            "annotations":{"readOnlyHint":read,"openWorldHint":!read}}),
        )
    };
    add(
        "test_list",
        "List tests, project names, stable testId values and titles.",
        object(json!({}), &[]),
        true,
    );
    add(
        "test_run",
        "Run the selected test locations and projects, including their setup and cleanup.",
        object(
            json!({
        "locations":array(string.clone()),"projects":array(string.clone())}),
            &[],
        ),
        false,
    );
    add(
        "test_debug",
        "Run one test by its testId and title. On failure inspect its open page, then use browser_resume.",
        object(json!({"test":test}), &["test"]),
        false,
    );
    add(
        "planner_setup_page",
        "Run one seed test and inspect its page before teardown. Omit seedFile to discover or create a seed.",
        object(json!({"project":string,"seedFile":string}), &[]),
        false,
    );
    add(
        "planner_submit_plan",
        "Submit the structured test plan without writing a file.",
        plan.clone(),
        true,
    );
    plan["properties"]["name"] = string.clone();
    plan["properties"]["fileName"] = json!({"type":"string","description":"A new .md file relative to the configuration directory."});
    plan["required"] = json!(["name", "fileName", "overview", "suites"]);
    add(
        "planner_save_plan",
        "Save a new Markdown test plan in the project.",
        plan,
        false,
    );
    add(
        "generator_setup_page",
        "Start a fresh seed and a generation log for the given steps. Use intent on page actions.",
        object(
            json!({
        "plan":string,"project":string,"seedFile":string}),
            &["plan"],
        ),
        false,
    );
    add(
        "generator_read_log",
        "Read the current plan, seed path and attempted steps, with portable locators where available.",
        object(json!({}), &[]),
        true,
    );
    add(
        "generator_write_test",
        "Write a new JS or TS test under the active project's testDir. Give a path relative to the configuration directory.",
        object(
            json!({"fileName":string,"code":string}),
            &["fileName", "code"],
        ),
        false,
    );
    tools
}

pub(in crate::cli) fn catalog() -> Value {
    let mut all = tests();
    for mut tool in web::catalog() {
        let action = tool["name"]
            .as_str()
            .unwrap()
            .strip_prefix("browser_")
            .unwrap();
        if !browser_tool(action) {
            continue;
        }
        if matches!(action, "close" | "resume") {
            tool["description"] =
                json!("Resume the inspected test, run fixture cleanup and release its browser.");
            tool["inputSchema"] = object(json!({}), &[]);
        } else {
            tool["inputSchema"]["properties"]["intent"] = json!({"type":"string",
                "description":"Describe the test step without including input values or private data."});
        }
        all.push(tool);
    }
    json!({"tools":all})
}

// All shapes above use just these three types. Validate before any
// filesystem effects, even for nested plan steps and arrays of projects.
pub(super) fn validate(name: &str, args: &Value) -> Result<()> {
    fn check(schema: &Value, value: &Value) -> Result<()> {
        match schema["type"].as_str() {
            Some("object") => {
                let row = value.as_object().context("expected an object")?;
                for key in schema["required"].as_array().unwrap() {
                    ensure!(row.contains_key(key.as_str().unwrap()), "missing {key}");
                }
                for (key, v) in row {
                    let child = schema["properties"]
                        .get(key)
                        .context("unexpected test tool argument")?;
                    check(child, v).with_context(|| format!("invalid {key}"))?;
                }
            }
            Some("array") => {
                for item in value.as_array().context("expected an array")? {
                    check(&schema["items"], item)?;
                }
            }
            _ => ensure!(value.is_string(), "expected a string"),
        }
        Ok(())
    }
    let tool = tests()
        .into_iter()
        .find(|t| t["name"] == name)
        .context("unknown test tool")?;
    check(&tool["inputSchema"], args)
}

// Model strings remain data even in Markdown. In particular, a role,
// title or expectation cannot inject an active link, HTML or extra step.
fn plain(text: &Value) -> String {
    let mut escaped = String::new();
    for c in text.as_str().unwrap().chars() {
        if c.is_control() {
            escaped.push(' ')
        } else {
            if r#"\`*_{}[]<>#!|~&"#.contains(c) {
                escaped.push('\\')
            }
            escaped.push(c)
        }
    }
    escaped
}

fn destination(root: &Path, name: &Value) -> Result<PathBuf> {
    let name = name.as_str().unwrap();
    config::relative(Path::new(name))?;
    let dest = source::local(root, root, name)?;
    let relative = dest.strip_prefix(root)?;
    ensure!(
        relative
            .iter()
            .all(|part| !part.to_string_lossy().starts_with('.')),
        "use a regular project directory and file name"
    );
    ensure!(
        source::existing(root, &dest)?.is_none(),
        "destination already exists"
    );
    Ok(relative.to_owned())
}

pub(super) fn plan(name: &str, root: &Path, p: &Value) -> Result<Value> {
    if name == "planner_submit_plan" {
        return Ok(p.clone());
    }
    let dest = destination(root, &p["fileName"])?;
    ensure!(
        dest.extension().is_some_and(|v| v == "md"),
        "expected a new Markdown plan (.md)"
    );
    let mut md = format!("# {}\n\n{}\n", plain(&p["name"]), plain(&p["overview"]));
    for suite in p["suites"].as_array().unwrap() {
        writeln!(
            md,
            "\n## {}\n\nSeed file {}",
            plain(&suite["name"]),
            plain(&suite["seedFile"])
        )?;
        for case in suite["tests"].as_array().unwrap() {
            writeln!(
                md,
                "\n### {}\n\nTest file {}\n",
                plain(&case["name"]),
                plain(&case["file"])
            )?;
            for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let action = step
                    .get("perform")
                    .map(plain)
                    .unwrap_or_else(|| "Check the result".into());
                writeln!(md, "{}. {action}", i + 1)?;
                for expected in step["expect"].as_array().unwrap() {
                    writeln!(md, "   - {}", plain(expected))?;
                }
            }
        }
    }
    report::publish(root, &dest, md.as_bytes())?;
    Ok(json!({"fileName":p["fileName"],"written":true}))
}

pub(super) struct Journal {
    root: PathBuf,
    directory: PathBuf,
    rules: super::discover::TestFiles,
    plan: Value,
    seed: PathBuf,
    steps: Vec<Value>,
    size: usize,
    truncated: bool,
}
impl Journal {
    pub fn new(root: &Path, project: &config::Project, path: &Path, plan: &Value) -> Result<Self> {
        Ok(Self {
            root: root.into(),
            directory: project.directory.clone(),
            rules: super::discover::TestFiles::new(project)?,
            plan: plan.clone(),
            seed: path.strip_prefix(root)?.into(),
            steps: vec![],
            size: 0,
            truncated: false,
        })
    }
    pub fn record(
        &mut self,
        action: &str,
        intent: Option<Value>,
        locator: Option<Value>,
        ok: bool,
    ) {
        // Do not retain form values, headers, source, response bodies,
        // screenshots or page snapshots in a second long-lived buffer.
        let row =
            json!({"tool":format!("browser_{action}"),"intent":intent,"locator":locator,"ok":ok});
        let len = row.to_string().len();
        if self.truncated || self.steps.len() >= 1000 || self.size + len > 512 << 10 {
            self.truncated = true;
            return;
        }
        self.size += len;
        self.steps.push(row);
    }
    pub fn output(&self, name: &str, p: &Value) -> Result<Value> {
        if name == "generator_read_log" {
            return Ok(
                json!({"plan":self.plan,"seedFile":self.seed,"steps":self.steps,"truncated":self.truncated}),
            );
        }
        let file = destination(&self.root, &p["fileName"])?;
        ensure!(
            self.root.join(&file).starts_with(&self.directory),
            "expected a file under the selected project's testDir"
        );
        ensure!(
            matches!(
                file.extension().and_then(|s| s.to_str()),
                Some("ts" | "js" | "mts" | "mjs" | "cts" | "cjs")
            ),
            "expected a JavaScript or TypeScript test"
        );
        ensure!(
            self.rules.accepts(&self.root.join(&file)),
            "file name does not match this project's testMatch or testIgnore rules"
        );
        let code = p["code"].as_str().unwrap();
        ensure!(
            !code.trim().is_empty() && code.len() <= crate::script::SOURCE_BYTES,
            "expected nonempty test code up to 128 KiB"
        );
        report::publish(&self.root, &file, code.as_bytes())?;
        Ok(json!({"fileName":p["fileName"],"written":true}))
    }
}
