//! Render successful MCP operations as source for the selected binding.
//! Page values are data, never method names or unquoted expressions.
//! The renderer does not execute generated code or import a client SDK.
use super::{Controller, Gateway, Settings};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Language {
    Typescript,
    Python,
    Java,
    Csharp,
    None,
}

use Language::{Csharp, Java, Python, Typescript};

impl Language {
    pub(super) fn configured(explicit: Option<Self>) -> Self {
        explicit.unwrap_or_else(|| match std::env::var("PW_LANG_NAME").as_deref() {
            Ok("python") => Python,
            Ok("java") => Java,
            Ok("csharp") => Csharp,
            _ => Typescript,
        })
    }
}

pub(super) struct Snippet {
    language: Language,
    code: String,
}

impl Snippet {
    pub(super) fn attach(self, row: &mut Value) {
        row["codeLanguage"] = json!(self.language.to_possible_value().unwrap().get_name());
        row["code"] = Value::String(self.code);
    }
}

// Only names selected in this module and checked ASCII enum members
// reach the identifier formatters. All other strings use quote().
fn upper_first(name: &str) -> String {
    let mut name = name.to_owned();
    name[..1].make_ascii_uppercase();
    name
}

fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('_')
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

struct Renderer<'a> {
    language: Language,
    settings: &'a Settings,
}

impl Renderer<'_> {
    // Escape after filtering URL parameters. Redacting an already
    // quoted literal could also remove the closing quote and arguments.
    fn quote(&self, text: &str) -> String {
        let q = json!(self.settings.text(text))
            .to_string()
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
            .replace('\u{85}', "\\u0085");
        if self.language == Typescript {
            format!(
                "'{}'",
                q[1..q.len() - 1].replace("\\\"", "\"").replace('\'', "\\'")
            )
        } else {
            q
        }
    }
    fn name(&self, method: &str) -> String {
        match self.language {
            Python => snake(method),
            Csharp => upper_first(method),
            _ => method.into(),
        }
    }
    fn boolean(&self, b: bool) -> String {
        if self.language == Python {
            if b { "True" } else { "False" }.into()
        } else {
            b.to_string()
        }
    }
    fn environment(&self, key: &str) -> String {
        let q = self.quote(key);
        match self.language {
            Python => format!("os.environ[{q}]"),
            Java => format!("System.getenv({q})"),
            Csharp => format!("Environment.GetEnvironmentVariable({q})"),
            _ => format!("process.env[{q}]"),
        }
    }
    fn member(&self, group: &str, value: &str) -> Option<String> {
        if value.is_empty() || value.len() > 64 || !value.bytes().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        Some(match self.language {
            Java => format!("{group}.{}", value.to_ascii_uppercase()),
            Csharp => format!("{group}.{}", upper_first(value)),
            _ => self.quote(value),
        })
    }
    fn list(&self, values: Vec<String>, kind: &str) -> String {
        let values = values.join(", ");
        match self.language {
            Java if kind == "KeyboardModifier" => format!("java.util.Arrays.asList({values})"),
            Java | Csharp => format!("new {kind}[] {{ {values} }}"),
            _ => format!("[{values}]"),
        }
    }
    fn strings(&self, items: &Value) -> Option<String> {
        let values = items
            .as_array()?
            .iter()
            .map(|s| Some(self.quote(s.as_str()?)))
            .collect::<Option<Vec<_>>>()?;
        Some(self.list(
            values,
            if self.language == Java {
                "String"
            } else {
                "string"
            },
        ))
    }

    // Java option classes belong to the receiver, even when the same
    // locator method is also present on Page, FrameLocator and Locator.
    fn arguments(
        &self,
        owner: &str,
        method: &str,
        mut first: String,
        options: &[(&str, String)],
    ) -> String {
        if options.is_empty() {
            return first;
        }
        if !first.is_empty() {
            first.push_str(", ")
        }
        let fields = options
            .iter()
            .map(|(key, value)| match self.language {
                Java => format!(".set{}({value})", upper_first(key)),
                Csharp => format!("{} = {value}", upper_first(key)),
                Python => format!("{}={value}", snake(key)),
                _ => format!("{key}: {value}"),
            })
            .collect::<Vec<_>>();
        let opts = match self.language {
            Java => format!(
                "new {owner}.{}Options(){}",
                upper_first(method),
                fields.join("")
            ),
            Csharp => format!("new() {{ {} }}", fields.join(", ")),
            Python => fields.join(", "),
            _ => format!("{{ {} }}", fields.join(", ")),
        };
        first.push_str(&opts);
        first
    }

    fn invoke(&self, receiver: &str, method: &str, args: &str) -> String {
        let name = self.name(method);
        match self.language {
            Java => format!("{receiver}.{name}({args});"),
            Csharp => format!("await {receiver}.{name}Async({args});"),
            Python => format!("{receiver}.{name}({args})"),
            _ => format!("await {receiver}.{name}({args});"),
        }
    }

    fn assertion(&self, target: &str, method: &str, negative: bool, args: &str) -> String {
        let expect = match self.language {
            Java => "assertThat",
            Csharp => "Expect",
            _ => "expect",
        };
        let not = if negative {
            match self.language {
                Java => ".not()",
                Csharp => ".Not",
                Python => "",
                _ => ".not",
            }
        } else {
            ""
        };
        let method = if self.language == Java {
            match method {
                "toBeVisible" => "isVisible",
                "toBeChecked" => "isChecked",
                "toHaveValue" => "hasValue",

                _ => unreachable!(),
            }
        } else {
            method
        };
        let method = if self.language == Python && negative {
            format!("not_{method}")
        } else {
            method.into()
        };
        self.invoke(&format!("{expect}({target}){not}"), &method, args)
    }

    fn locator(&self, location: &Value) -> Option<String> {
        let mut receiver = String::from("page");
        let mut owner = "Page";
        let frames = location["frames"].as_array()?;
        for (i, path) in frames.iter().chain([&location["target"]]).enumerate() {
            let steps = path.as_array()?;
            if steps.is_empty() {
                return None;
            }
            for step in steps {
                let v = &step["value"];
                let options = &step["options"];
                let mut opts = vec![];
                let (method, arg) = match step["by"].as_str()? {
                    "role" if options["match"].is_object() => {
                        ("locator", self.quote(step["display"].as_str()?))
                    }
                    "role" => {
                        if let Some(name) = options["name"].as_str() {
                            opts.push(("name", self.quote(name)))
                        }
                        ("getByRole", self.member("AriaRole", v.as_str()?)?)
                    }
                    "css" => ("locator", self.quote(v.as_str()?)),
                    "xpath" => ("locator", self.quote(&format!("xpath={}", v.as_str()?))),
                    "nth" => ("nth", v.as_i64()?.to_string()),
                    "testId" => ("getByTestId", self.quote(v.as_str()?)),
                    "label" => ("getByLabel", self.quote(v.as_str()?)),
                    "placeholder" => ("getByPlaceholder", self.quote(v.as_str()?)),
                    "altText" => ("getByAltText", self.quote(v.as_str()?)),
                    "title" => ("getByTitle", self.quote(v.as_str()?)),
                    "text" => ("getByText", self.quote(v.as_str()?)),
                    _ => return None,
                };
                if options["exact"] == true && !matches!(method, "getByTestId" | "nth" | "locator")
                {
                    opts.push(("exact", self.boolean(true)));
                }
                let args = self.arguments(owner, method, arg, &opts);
                receiver.push_str(&format!(".{}({args})", self.name(method)));
                if receiver.len() > 64 << 10 {
                    return None;
                }
                owner = "Locator";
            }
            if i < frames.len() {
                receiver.push_str(match self.language {
                    Python => ".content_frame",
                    Csharp => ".ContentFrame",
                    _ => ".contentFrame()",
                });
                owner = "FrameLocator";
            }
        }
        Some(receiver)
    }

    fn form_value(&self, loc: &Value, value: &Value, index: usize) -> Option<String> {
        if let Some(key) = value
            .as_str()
            .filter(|key| self.settings.inputs.contains(key))
        {
            return Some(self.environment(key));
        }
        self.text_value(loc, value, index)
    }

    fn text_value(&self, loc: &Value, value: &Value, index: usize) -> Option<String> {
        if loc["sensitive"] != false {
            Some(self.environment(&format!("CYBERHAND_INPUT_{index}")))
        } else {
            Some(self.quote(value.as_str()?))
        }
    }

    fn statement(&self, name: &str, p: &Value, targets: &[Value]) -> Option<String> {
        let target = || self.locator(targets.first()?);
        let number = |key: &str| Some(p[key].as_number()?.to_string());
        let point = |x: &str, y: &str| Some(format!("{}, {}", number(x)?, number(y)?));
        let mouse = match self.language {
            Java => "page.mouse()",
            Csharp => "page.Mouse",
            _ => "page.mouse",
        };
        let code = match name {
            "navigate" | "open" => {
                let raw = p["url"].as_str()?;
                let url = reqwest::Url::parse(raw).ok()?;
                let arg = if !url.username().is_empty()
                    || url.password().is_some()
                    || !matches!(url.scheme(), "http" | "https" | "about")
                    || url.query_pairs().any(|(k, _)| {
                        matches!(
                            k.to_ascii_lowercase().as_str(),
                            "password" | "access_token" | "token" | "key" | "api_key" | "signature"
                        )
                    }) {
                    self.environment("CYBERHAND_URL")
                } else {
                    self.quote(raw)
                };
                let method = if self.language == Java {
                    "navigate"
                } else {
                    "goto"
                };
                let mut opts = vec![];
                if let Some(wait) = p["waitUntil"].as_str() {
                    opts.push(("waitUntil", self.member("WaitUntilState", wait)?));
                }
                self.invoke("page", method, &self.arguments("Page", method, arg, &opts))
            }
            "navigate_back" => self.invoke("page", "goBack", ""),
            "navigate_forward" => self.invoke("page", "goForward", ""),
            "reload" => self.invoke("page", "reload", ""),
            "resize" => {
                let args = match self.language {
                    Java | Csharp => point("width", "height")?,
                    Python => format!(
                        "{{\"width\": {}, \"height\": {}}}",
                        number("width")?,
                        number("height")?
                    ),
                    _ => format!(
                        "{{ width: {}, height: {} }}",
                        number("width")?,
                        number("height")?
                    ),
                };
                self.invoke("page", "setViewportSize", &args)
            }
            "click" | "hover" | "drag" | "mouse_click_xy" | "mouse_down" | "mouse_up" => {
                let (receiver, owner, method, args) = match name {
                    "hover" => (target()?, "Locator", "hover", String::new()),
                    "drag" => (
                        target()?,
                        "Locator",
                        "dragTo",
                        self.locator(targets.get(1)?)?,
                    ),
                    "mouse_click_xy" => (mouse.into(), "Mouse", "click", point("x", "y")?),
                    "mouse_down" => (mouse.into(), "Mouse", "down", String::new()),
                    "mouse_up" => (mouse.into(), "Mouse", "up", String::new()),
                    _ => {
                        let method = if p["doubleClick"] != true {
                            "click"
                        } else if self.language == Csharp {
                            "dblClick"
                        } else {
                            "dblclick"
                        };
                        (target()?, "Locator", method, String::new())
                    }
                };
                let mut opts = vec![];
                if let Some(button) = p["button"].as_str().filter(|s| *s != "left") {
                    opts.push(("button", self.member("MouseButton", button)?))
                }
                // An explicit empty list temporarily releases held
                // modifiers. Preserve it in the generated program.
                if let Some(keys) = p["modifiers"].as_array() {
                    let names = keys
                        .iter()
                        .map(|v| {
                            let key = v.as_str()?;
                            self.member(
                                "KeyboardModifier",
                                if key == "Control" {
                                    "ControlOrMeta"
                                } else {
                                    key
                                },
                            )
                        })
                        .collect::<Option<Vec<_>>>()?;
                    opts.push(("modifiers", self.list(names, "KeyboardModifier")));
                }
                if let Some(mode) = p["scroll"].as_str() {
                    opts.push(("scroll", self.member("ScrollMode", mode)?));
                }
                if p["trial"] == true {
                    opts.push(("trial", self.boolean(true)));
                }
                for k in ["position", "sourcePosition", "targetPosition"] {
                    if let Some(pos) = p.get(k) {
                        let x = pos["x"].as_number()?;
                        let y = pos["y"].as_number()?;
                        let rendered = match self.language {
                            Java => format!("{x}, {y}"),
                            Csharp => format!("new() {{ X = {x}f, Y = {y}f }}"),
                            Python => format!(r#"{{"x": {x}, "y": {y}}}"#),
                            _ => format!("{{ x: {x}, y: {y} }}"),
                        };
                        opts.push((k, rendered));
                    }
                }
                for k in ["delay", "clickCount", "steps"] {
                    if p.get(k).is_some() {
                        opts.push((k, number(k)?))
                    }
                }
                self.invoke(
                    &receiver,
                    method,
                    &self.arguments(owner, method, args, &opts),
                )
            }
            "mouse_move_xy" => self.invoke(mouse, "move", &point("x", "y")?),
            "mouse_wheel" => self.invoke(mouse, "wheel", &point("dx", "dy")?),
            "mouse_drag_xy" => [
                self.invoke(mouse, "move", &point("x", "y")?),
                self.invoke(mouse, "down", ""),
                self.invoke(mouse, "move", &point("toX", "toY")?),
                self.invoke(mouse, "up", ""),
            ]
            .join("\n"),
            "press_key" => {
                let keyboard = match self.language {
                    Java => "page.keyboard()",
                    Csharp => "page.Keyboard",
                    _ => "page.keyboard",
                };
                self.invoke(keyboard, "press", &self.quote(p["key"].as_str()?))
            }
            "scroll_into_view" => self.invoke(&target()?, "scrollIntoViewIfNeeded", ""),
            "select_option" => {
                self.invoke(&target()?, "selectOption", &self.strings(&p["values"])?)
            }
            "type" => {
                let receiver = target()?;
                let mut value = self.form_value(targets.first()?, &p["text"], 1)?;
                let method = if p["slowly"] == true {
                    value = self.arguments(
                        "Locator",
                        "pressSequentially",
                        value,
                        &[("delay", number("delay")?)],
                    );
                    "pressSequentially"
                } else {
                    "fill"
                };
                let mut result = self.invoke(&receiver, method, &value);
                if p["submit"] == true {
                    result.push('\n');
                    result.push_str(&self.invoke(&receiver, "press", &self.quote("Enter")));
                }
                result
            }
            "fill_form" => {
                let mut lines = vec![];
                for (index, field) in p["fields"].as_array()?.iter().enumerate() {
                    let loc = targets.get(index)?;
                    let value = &field["value"];
                    let (method, arg) = match field["type"].as_str()? {
                        "checkbox" | "radio" => (
                            if value == false || value == "false" {
                                "uncheck"
                            } else {
                                "check"
                            },
                            String::new(),
                        ),
                        "combobox" | "select" => ("selectOption", self.quote(value.as_str()?)),
                        "textbox" | "text" | "slider" => {
                            ("fill", self.form_value(loc, value, index + 1)?)
                        }
                        _ => return None,
                    };
                    lines.push(self.invoke(&self.locator(loc)?, method, &arg))
                }
                lines.join("\n")
            }
            "verify_value" => {
                if matches!(p["type"].as_str(), Some("checkbox" | "radio")) {
                    self.assertion(&target()?, "toBeChecked", p["value"] == "false", "")
                } else {
                    self.assertion(
                        &target()?,
                        "toHaveValue",
                        false,
                        &self.text_value(targets.first()?, &p["value"], 1)?,
                    )
                }
            }
            "verify_element_visible" | "verify_text_visible" => {
                self.assertion(&target()?, "toBeVisible", false, "")
            }
            "verify_list_visible" => {
                let receiver = target()?;
                let mut code = self.assertion(&receiver, "toBeVisible", false, "");
                let filter = self.arguments(
                    "Locator",
                    "filter",
                    String::new(),
                    &[("visible", self.boolean(true))],
                );
                let first = match self.language {
                    Python => ".first",
                    Csharp => ".First",
                    _ => ".first()",
                };
                for item in p["items"].as_array()? {
                    let loc = format!(
                        "{receiver}.{}({}).{}({filter}){first}",
                        self.name("getByText"),
                        self.quote(item.as_str()?),
                        self.name("filter")
                    );
                    // A long frame path repeats for every item, so enforce
                    // the output budget before building the next line.
                    code.push('\n');
                    code.push_str(&self.assertion(&loc, "toBeVisible", false, ""));
                    if code.len() > 128 << 10 {
                        return None;
                    }
                }
                code
            }
            "wait_for" => {
                let mut lines = vec![];
                if p.get("ms").is_some() {
                    lines.push(self.invoke("page", "waitForTimeout", &number("ms")?))
                }
                for key in ["textGone", "text"] {
                    if let Some(text) = p[key].as_str() {
                        let receiver =
                            format!("page.{}({})", self.name("getByText"), self.quote(text));
                        let args = if key == "textGone" {
                            self.arguments(
                                "Locator",
                                "waitFor",
                                String::new(),
                                &[("state", self.member("WaitForSelectorState", "hidden")?)],
                            )
                        } else {
                            String::new()
                        };
                        lines.push(self.invoke(&receiver, "waitFor", &args));
                    }
                }
                lines.join("\n")
            }
            "take_screenshot" => {
                if ["clip", "mask", "style", "maskColor", "caret", "animations"]
                    .iter()
                    .any(|k| p.get(*k).is_some())
                {
                    return None;
                }
                let (receiver, owner) = if p.get("target").is_some() {
                    (target()?, "Locator")
                } else {
                    ("page".into(), "Page")
                };
                let mut opts = vec![];
                for key in ["omitBackground", "fullPage"] {
                    if p[key] == true {
                        opts.push((key, self.boolean(true)))
                    }
                }
                if let Some(kind) = p["type"].as_str() {
                    if kind == "webp" {
                        return None;
                    }
                    opts.push(("type", self.member("ScreenshotType", kind)?))
                }
                if p.get("quality").is_some() {
                    opts.push(("quality", number("quality")?))
                }
                if let Some(scale) = p["scale"].as_str() {
                    opts.push(("scale", self.member("ScreenshotScale", scale)?))
                }
                self.invoke(
                    &receiver,
                    "screenshot",
                    &self.arguments(owner, "screenshot", String::new(), &opts),
                )
            }
            // A function supplied for evaluation is page code. Quoting
            // the expression keeps it inside the browser even if it
            // contains newlines, backticks or a trailing line comment.
            "evaluate" if p.get("target").is_none() => {
                let source = format!("({}\n)()", p["code"].as_str()?);
                self.invoke("page", "evaluate", &self.quote(&source))
            }
            _ => return None,
        };
        (!code.is_empty() && code.len() <= 128 << 10).then_some(code)
    }
}

impl Gateway {
    // Observations must never start a browser, repeat an action, or
    // consume the action's full timeout when a target cannot be read.
    async fn code_targets(&self, owner: &Controller, name: &str, p: &Value) -> Option<Vec<Value>> {
        let mut requested = Vec::new();
        match name {
            "type" | "verify_value" => requested.push((&p["target"], true)),
            "click"
            | "hover"
            | "scroll_into_view"
            | "select_option"
            | "verify_list_visible"
            | "verify_element_visible"
            | "verify_text_visible" => requested.push((&p["target"], false)),
            "take_screenshot" if p.get("target").is_some() => requested.push((&p["target"], false)),
            "drag" => requested.extend([(&p["target"], false), (&p["to"], false)]),
            "fill_form" => {
                let fields = p["fields"].as_array()?;
                if fields.len() > 256 {
                    return None;
                }
                for field in fields {
                    requested.push((
                        &field["target"],
                        matches!(field["type"].as_str(), Some("text" | "textbox" | "slider")),
                    ));
                }
            }
            _ => return Some(vec![]),
        }
        let session = super::super::session_name(p).ok()?;
        if !self.pool.list(owner, false)["sessions"]
            .as_array()?
            .iter()
            .any(|s| s["session"] == session)
        {
            return None;
        }
        let mut result = Vec::new();
        for (target, input) in requested {
            let loc = self.describe(owner, p, target, input).await.ok()?;
            result.push(loc);
        }
        Some(result)
    }

    pub(super) async fn generate(
        &self,
        owner: &Controller,
        name: &str,
        p: &Value,
    ) -> Option<Snippet> {
        let language = self.language;
        if language == Language::None || self.fixture.is_some() {
            return None;
        }
        if name == "evaluate" && self.settings.redacts() {
            return None;
        }
        let budget = p["timeout"].as_u64().unwrap_or(750).clamp(1, 750);
        let targets = tokio::time::timeout(
            Duration::from_millis(budget),
            self.code_targets(owner, name, p),
        )
        .await
        .ok()??;
        let renderer = Renderer {
            language,
            settings: &self.settings,
        };
        let code = renderer.statement(name, p, &targets)?;
        Some(Snippet { language, code })
    }
}
