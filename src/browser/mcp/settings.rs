//! Defaults chosen by the MCP host. They apply to each transport peer
//! without changing the page or widening its filesystem permissions.
use anyhow::{Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use std::borrow::Cow;

#[derive(Clone, Copy, Default, clap::ValueEnum, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Snapshots {
    #[default]
    Full,
    None,
}

#[derive(Clone, Copy, Default, clap::ValueEnum, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Images {
    #[default]
    Allow,
    Omit,
    Only,
}

// The session owns only the options that affect command dispatch.
// Report filters, secrets and runtime permissions stay on the MCP host.
#[derive(Clone, Default, clap::Args)]
pub(in crate::browser) struct CommandDefaults {
    /// Include CSS-pixel bounds in browser snapshots unless the call opts out.
    #[arg(long, requires = "browser")]
    snapshot_boxes: bool,
    /// Minimum severity for the browser console tool.
    #[arg(long, requires="browser", value_parser=["debug","info","warning","error"])]
    console_level: Option<String>,
    /// Default attribute for getByTestId and generated browser locators.
    #[arg(long, requires="browser", value_parser=attribute)]
    pub(super) test_id_attribute: Option<String>,
    /// Default browser action timeout in milliseconds.
    #[arg(long,requires="browser",value_parser=clap::value_parser!(u64).range(1..=300000))]
    timeout_action: Option<u64>,
    /// Default browser navigation timeout in milliseconds.
    #[arg(long,requires="browser",value_parser=clap::value_parser!(u64).range(1..=300000))]
    timeout_navigation: Option<u64>,
}

#[derive(Default, clap::Args)]
pub(super) struct Settings {
    /// Include accessibility snapshots after actions. Explicit snapshots remain available.
    #[arg(long, requires = "browser", value_enum)]
    snapshot_mode: Option<Snapshots>,
    #[command(flatten)]
    pub(super) commands: CommandDefaults,
    /// Send browser captures with metadata, without pixels, or as images alone.
    #[arg(long, requires = "browser", value_enum)]
    image_responses: Option<Images>,
    /// Shared deadline for a browser verification, including all frames.
    #[arg(long,requires="browser",value_parser=clap::value_parser!(u64).range(0..=300000))]
    pub(super) timeout_expect: Option<u64>,
    /// Wait this many milliseconds before observing the effects of an action.
    #[arg(long,requires="browser",value_parser=clap::value_parser!(u64).range(0..=300000))]
    pub(super) timeout_settle: Option<u64>,
    /// Comma-separated query and fragment names to mask in text responses and observation files.
    #[arg(long, requires="browser", value_name="NAMES",value_parser=redaction)]
    redact_url_params: Option<Regex>,
    /// Include sensitive headers in explicit network observations. Session logs remain masked.
    #[arg(long, requires = "browser")]
    show_sensitive_headers: bool,
    #[arg(skip)]
    pub(super) inputs: super::inputs::Inputs,
}

fn attribute(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty()
            && name.len() <= 256
            && !name
                .contains(|c: char| c.is_whitespace() || c.is_control() || "\"'<>/=,".contains(c)),
        "expected a single HTML test ID attribute"
    );
    Ok(name.to_owned())
}

fn redaction(list: &str) -> Result<Regex> {
    ensure!(list.len() <= 4096, "too many URL parameter names");
    let names = list
        .split(',')
        .map(|item| {
            let name = item.trim();
            ensure!(
                !name.is_empty()
                    && !name.contains(|c: char| c.is_whitespace()
                        || c.is_control()
                        || "?&#=".contains(c)),
                "expected comma-separated URL parameter names"
            );
            Ok(regex::escape(name))
        })
        .collect::<Result<Vec<_>>>()?;
    // Keep the delimiter and the name. A match may be embedded in a
    // diagnostic or in a fragment with its own query, not just a URL.
    Ok(Regex::new(&format!(
        r#"(?i)([?&#](?:{})=)[^&#\s"'<>()\[\]`\\]+"#,
        names.join("|")
    ))?)
}

impl CommandDefaults {
    // A resident browser must not read the service's environment.
    // Receive overrides with the open request and retain only typed values.
    pub(in crate::browser) fn direct(file: &Value, p: &Value) -> Result<Self> {
        use super::startup::setting;
        let mut options = Self {
            timeout_action: setting(p, "/timeoutAction")?,
            timeout_navigation: setting(p, "/timeoutNavigation")?,
            console_level: setting(p, "/consoleLevel")?,
            test_id_attribute: setting(p, "/testIdAttribute")?,
            ..Default::default()
        };
        options.configure(file)?;
        if let Some(boxes) = setting(p, "/snapshotBoxes")? {
            options.snapshot_boxes = boxes;
        }
        Ok(options)
    }

    fn configure(&mut self, file: &Value) -> Result<()> {
        use super::startup::setting;
        self.snapshot_boxes |= setting::<bool>(file, "/snapshot/boxes")?.unwrap_or_default();
        if self.console_level.is_none() {
            self.console_level = setting(file, "/console/level")?;
        }
        ensure!(
            matches!(
                self.console_level.as_deref(),
                None | Some("debug" | "info" | "warning" | "error")
            ),
            "invalid console level"
        );
        if self.test_id_attribute.is_none() {
            self.test_id_attribute = setting(file, "/testIdAttribute")?;
        }
        if let Some(name) = &self.test_id_attribute {
            attribute(name)?;
        }
        for (limit, key) in [
            (&mut self.timeout_action, "/timeouts/action"),
            (&mut self.timeout_navigation, "/timeouts/navigation"),
        ] {
            if limit.is_none() {
                *limit = setting(file, key)?;
            }
            ensure!(
                limit.is_none_or(|n| (1..=300000).contains(&n)),
                "invalid time limit for {key}"
            );
        }
        Ok(())
    }

    pub(in crate::browser) fn describe(&self) -> Value {
        let mut result = json!({"timeouts":{}, "snapshot":{"boxes":self.snapshot_boxes}});
        if let Some(limit) = self.timeout_action {
            result["timeouts"]["action"] = json!(limit);
        }
        if let Some(limit) = self.timeout_navigation.or(self.timeout_action) {
            result["timeouts"]["navigation"] = json!(limit);
        }
        if let Some(level) = &self.console_level {
            result["console"]["level"] = json!(level);
        }
        if let Some(attribute) = &self.test_id_attribute {
            result["testIdAttribute"] = json!(attribute);
        }
        result
    }

    pub(in crate::browser) fn command(&self, action: &str, p: &mut Value) {
        if p.get("timeout").is_none() {
            let limit = match action {
                "open"
                | "goto"
                | "tab-new"
                | "reload"
                | "go-back"
                | "go-forward"
                | "wait-for-url"
                | "set-content"
                | "wait-for-load-state"
                | "wait-for-network-idle" => self.timeout_navigation.or(self.timeout_action),
                "wait-for-timeout" | "resume-operation" | "abandon-operation" => None,
                _ if action.starts_with("api-") => None,
                _ => self.timeout_action,
            };
            if let Some(limit) = limit {
                p["timeout"] = json!(limit);
            }
        }
        if self.snapshot_boxes
            && matches!(
                action,
                "snapshot" | "find" | "aria-snapshot" | "aria-snapshot-json"
            )
            && p.get("boxes").is_none()
        {
            p["boxes"] = json!(true);
        }
        if action == "console"
            && p.get("level").is_none()
            && let Some(level) = &self.console_level
        {
            p["level"] = json!(level);
        }
        if let Some(attribute) = &self.test_id_attribute {
            if matches!(
                action,
                "generate-locator"
                    | "normalize-locator"
                    | "recording-start"
                    | "pick-locator"
                    | "expose-console-api"
            ) && p.get("attribute").is_none()
            {
                p["attribute"] = json!(attribute);
            }
            // A structured script locator has already captured its
            // attribute at creation. Only interpret short tool selectors.
            let rewrite = |target: &mut Value| {
                if let Some(value) = target.as_str().and_then(|s| s.strip_prefix("data-testid=")) {
                    *target =
                        json!([{"by":"testId","value":value,"options":{"attribute":attribute}}]);
                }
            };
            for key in ["target", "to"] {
                if let Some(target) = p.get_mut(key) {
                    rewrite(target)
                }
            }
            if action == "fill-form"
                && let Some(fields) = p["fields"].as_array_mut()
            {
                for target in fields
                    .iter_mut()
                    .filter_map(|field| field.get_mut("target"))
                {
                    rewrite(target)
                }
            }
        }
    }
}

impl Settings {
    pub(super) fn configure(&mut self, file: &Value) -> Result<()> {
        use super::startup::setting;
        self.show_sensitive_headers |=
            setting::<bool>(file, "/showSensitiveHeaders")?.unwrap_or_default();
        self.snapshot_mode = self.snapshot_mode.or(setting(file, "/snapshot/mode")?);
        self.commands.configure(file)?;
        self.image_responses = self.image_responses.or(setting(file, "/imageResponses")?);
        if self.redact_url_params.is_none()
            && let Some(names) = setting::<Vec<String>>(file, "/redactUrlParams")?
            && !names.is_empty()
        {
            self.redact_url_params = Some(redaction(&names.join(","))?);
        }
        for (limit, key) in [
            (&mut self.timeout_expect, "/timeouts/expect"),
            (&mut self.timeout_settle, "/timeouts/settle"),
        ] {
            if limit.is_none() {
                *limit = setting(file, key)?;
            }
            ensure!(
                limit.is_none_or(|n| n <= 300000),
                "invalid time limit for {key}"
            );
        }
        Ok(())
    }
    pub(super) fn redacts(&self) -> bool {
        self.redact_url_params.is_some() || self.inputs.active()
    }
    pub(super) fn automatic(&self) -> bool {
        self.snapshot_mode.unwrap_or_default() == Snapshots::Full
    }
    pub(super) fn images(&self) -> Images {
        self.image_responses.unwrap_or_default()
    }

    pub(super) fn text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut filtered = self.inputs.mask(text);
        if let Some(pattern) = &self.redact_url_params
            && let Cow::Owned(masked) = pattern.replace_all(&filtered, "$1<redacted>")
        {
            filtered = Cow::Owned(masked);
        }
        filtered
    }

    // Browser diagnostics may include a textual call log with ANSI
    // styling. Keep its header names while hiding the associated values.
    pub(super) fn diagnostic(&self, text: &str) -> String {
        static HEADER: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r"(?im)^((?:\x1b\[[0-9;]*m)*[ \t]*(?:-[ \t]+)?(?:cookie|set-cookie|authorization|proxy-authorization):[ \t]*)[^\r\n]*").unwrap()
        });
        if self.show_sensitive_headers || !text.contains(':') {
            return self.text(text).into_owned();
        }
        self.text(&HEADER.replace_all(text, "$1<redacted>"))
            .into_owned()
    }

    // Network tools expose structured maps. Apply the policy to the
    // header sections only, including the single-part file exports.
    pub(super) fn filter_headers(&self, action: &str, data: &mut Value) {
        if self.show_sensitive_headers {
            return;
        }
        let mask = |object: &mut Value| {
            if let Some(fields) = object.as_object_mut() {
                for (name, value) in fields {
                    if matches!(
                        name.to_ascii_lowercase().as_str(),
                        "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
                    ) {
                        *value = json!("<redacted>");
                    }
                }
            }
        };
        match action {
            "request-headers" | "response-headers" => mask(data),
            "request" => {
                for key in ["requestHeaders", "responseHeaders"] {
                    if let Some(fields) = data.get_mut(key) {
                        mask(fields);
                    }
                }
            }
            _ => {}
        }
    }

    // Raw downloads, traces, HAR and storage exports must remain usable
    // as data. Textual browser observations get the same filtering as
    // the inline result before publication to an authorized workspace.
    pub(super) fn filter_file(&self, action: &str) -> bool {
        (!self.show_sensitive_headers
            && matches!(action, "request" | "request-headers" | "response-headers"))
            || self.redacts()
                && matches!(
                    action,
                    "snapshot"
                        | "aria-snapshot"
                        | "aria-snapshot-json"
                        | "find"
                        | "console"
                        | "requests"
                        | "request"
                        | "request-headers"
                        | "response-headers"
                        | "page-errors"
                        | "websockets"
                        | "recording-stop"
                )
    }

    pub(super) fn filter(&self, value: &mut Value) {
        if !self.redacts() {
            return;
        }
        match value {
            Value::String(text) => {
                if let Cow::Owned(filtered) = self.text(text) {
                    *text = filtered;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| self.filter(v)),
            Value::Object(object) => {
                // URL-indexed results can carry sensitive data in keys
                // too. Only rebuild a map if one of its keys changed.
                if object.keys().any(|k| matches!(self.text(k), Cow::Owned(_))) {
                    for (name, mut v) in std::mem::take(object) {
                        self.filter(&mut v);
                        object.insert(self.text(&name).into_owned(), v);
                    }
                } else {
                    object.values_mut().for_each(|v| self.filter(v));
                }
            }
            _ => {}
        }
    }
}
