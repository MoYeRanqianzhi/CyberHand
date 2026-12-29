//! Public, portable replay settings are separate from the running
//! browser's profile. Deserialize the allowed data even for channel
//! callers, so paths, environment variables, headers and authentication
//! cannot accidentally become part of a copied program.
use super::Language;
use crate::browser::{Engine, Viewport, devices};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Launch settings emitted in a recording. These never launch a process.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecorderLaunchOptions {
    pub headless: Option<bool>,
    pub channel: Option<Engine>,
    pub slow_mo: Option<u64>,
}

/// Location explicitly requested for replay, in degrees.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecorderLocation {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<f64>,
}

/// Per-page emulation for generated source. Explicit values override
/// the named device. Keep private launch and storage options out of this
/// type even when a remote SDK supplies its entire context dictionary.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecorderContextOptions {
    pub viewport: Option<Viewport>,
    pub screen: Option<Viewport>,
    pub device_scale_factor: Option<f64>,
    pub is_mobile: Option<bool>,
    pub has_touch: Option<bool>,
    pub user_agent: Option<String>,
    pub locale: Option<String>,
    pub timezone_id: Option<String>,
    pub color_scheme: Option<String>,
    pub service_workers: Option<String>,
    pub geolocation: Option<RecorderLocation>,
    pub permissions: Option<Vec<String>>,
    pub offline: Option<bool>,
    pub java_script_enabled: Option<bool>,
    pub accept_downloads: Option<bool>,
}

fn fields(options: impl Serialize) -> Value {
    let mut value = json!(options);
    value.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    value
}

// Rebuild the dictionaries before forwarding them. Even an extra key
// inside a viewport or location must not escape into another process.
pub(in crate::browser) fn replay_options(p: &Value) -> Result<(Value, Value)> {
    let launch: Option<RecorderLaunchOptions> = serde_json::from_value(p["launchOptions"].clone())?;
    let launch = launch.unwrap_or_default();
    ensure!(
        launch.channel.is_none_or(|c| c.family() == "chromium"),
        "invalid recorder channel"
    );
    let context: Option<RecorderContextOptions> =
        serde_json::from_value(p["contextOptions"].clone())?;
    let context = context.unwrap_or_default();
    if let Some(device) = p.get("device").filter(|v| !v.is_null()) {
        ensure!(
            device.as_str().is_some_and(|d| devices().contains_key(d)),
            "unknown recorder device"
        );
    }
    ensure!(
        matches!(
            context.color_scheme.as_deref(),
            None | Some("light" | "dark" | "no-preference")
        ),
        "invalid recorder colorScheme"
    );
    ensure!(
        matches!(
            context.service_workers.as_deref(),
            None | Some("block" | "allow")
        ),
        "invalid recorder serviceWorkers"
    );
    if let Some(loc) = &context.geolocation {
        ensure!(
            (-90.0..=90.0).contains(&loc.latitude)
                && (-180.0..=180.0).contains(&loc.longitude)
                && loc.accuracy.is_none_or(|a| a >= 0.),
            "invalid recorder location"
        );
    }
    for size in [context.viewport, context.screen].into_iter().flatten() {
        ensure!(
            (1..=16384).contains(&size.width) && (1..=16384).contains(&size.height),
            "invalid recorder dimensions"
        );
    }
    ensure!(
        context
            .device_scale_factor
            .is_none_or(|scale| scale > 0. && scale <= 100.),
        "invalid recorder deviceScaleFactor"
    );
    let context = fields(context);
    ensure!(
        context.to_string().len() <= 32 << 10,
        "recorder settings are too large"
    );
    Ok((fields(launch), context))
}

pub(super) struct Program {
    engine: &'static str,
    target: String,
    attribute: String,
    launch: Value,
    context: Value,
}

impl Program {
    pub fn new(engine: Engine, attribute: &str, p: &Value) -> Result<Self> {
        let (launch, overrides) = replay_options(p)?;
        let mut context = if let Some(name) = p["device"].as_str() {
            // Expand the compiled-in catalog once. Replay also works with
            // an older binding that has no descriptor under this name.
            let mut entry = json!(devices().get(name).context("unknown recorder device")?);
            entry.as_object_mut().unwrap().remove("defaultBrowserType");
            entry
        } else {
            json!({})
        };
        context
            .as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        Ok(Self {
            engine: engine.family(),
            target: p["language"].as_str().unwrap_or("javascript").to_owned(),
            attribute: json!(attribute).to_string(),
            launch,
            context,
        })
    }
}

fn indent(actions: &VecDeque<String>, spaces: usize) -> String {
    let padding = " ".repeat(spaces);
    actions
        .iter()
        .flat_map(|s| s.lines())
        .map(|line| format!("{padding}{line}\n"))
        .collect()
}

fn python(options: &Value) -> String {
    options
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| {
            let name = Language::Python(false).method(key);
            let literal = match value.as_bool() {
                Some(true) => "True".into(),
                Some(false) => "False".into(),
                None => value.to_string(),
            };
            format!("{name}={literal}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// Only typed keys and validated enum cases become identifiers. All
// page-controlled strings remain quoted data, including quotes and
// Unicode line separators inside device and field values.
fn clr_or_java(options: &Value, java: bool) -> String {
    let mut parts = Vec::new();
    for (key, v) in options.as_object().unwrap() {
        let name = match key.as_str() {
            "viewport" => "ViewportSize".into(),
            "screen" => "ScreenSize".into(),
            _ => Language::CSharp.method(key),
        };
        let value = match key.as_str() {
            "viewport" | "screen" if java => format!("{}, {}", v["width"], v["height"]),
            "viewport" | "screen" => format!(
                "new() {{ Width = {}, Height = {} }}",
                v["width"], v["height"]
            ),
            "permissions" => {
                let list = v
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                if java {
                    format!("java.util.List.of({list})")
                } else {
                    format!("new string[] {{ {list} }}")
                }
            }
            "geolocation" => {
                let (lat, lon) = (&v["latitude"], &v["longitude"]);
                if java {
                    if let Some(acc) = v.get("accuracy") {
                        format!("new Geolocation({lat}, {lon}).setAccuracy({acc})")
                    } else {
                        format!("{lat}, {lon}")
                    }
                } else {
                    let accuracy = v
                        .get("accuracy")
                        .map(|n| format!(", Accuracy = {n}f"))
                        .unwrap_or_default();
                    format!("new() {{ Latitude = {lat}f, Longitude = {lon}f{accuracy} }}")
                }
            }
            "colorScheme" | "serviceWorkers" => {
                let ty = if key == "colorScheme" {
                    "ColorScheme"
                } else {
                    "ServiceWorkerPolicy"
                };
                let case = v.as_str().unwrap();
                let variant = if java {
                    case.to_ascii_uppercase().replace('-', "_")
                } else {
                    case.split('-')
                        .map(|part| Language::CSharp.method(part))
                        .collect::<String>()
                };
                format!("{ty}.{variant}")
            }
            "deviceScaleFactor" | "slowMo" if !java => format!("{v}f"),
            _ => v.to_string(),
        };
        parts.push(if java {
            format!(".set{name}({value})")
        } else {
            format!("{name} = {value}")
        });
    }
    if java {
        parts.concat()
    } else {
        format!("new() {{ {} }}", parts.join(", "))
    }
}

impl Program {
    pub fn render(&self, actions: &VecDeque<String>) -> String {
        // JSON permits these inside a string. Other language grammars
        // can treat them as physical line endings even inside a literal.
        self.template(actions)
            .replace('\u{85}', "\\u0085")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    }

    fn template(&self, actions: &VecDeque<String>) -> String {
        let attr = &self.attribute;
        let engine = self.engine;
        let context = &self.context;
        let mut launch = self.launch.clone();
        if !matches!(
            self.target.as_str(),
            "cyberhand" | "playwright-test" | "python-pytest"
        ) && !self.target.starts_with("csharp-")
            && launch.get("headless").is_none()
        {
            launch["headless"] = json!(false);
        }
        // Recordings without private placeholders also work in an
        // interpreter that does not expose the host environment.
        let js_inputs = if actions
            .iter()
            .any(|action| action.contains("(inputs.secret)") || action.contains("(inputs.files)"))
        {
            "const inputs = { secret: process.env.TEST_SECRET, files: process.env.TEST_FILE };\n"
        } else {
            ""
        };
        let target = self.target.as_str();
        let assertions = actions.iter().any(|a| a.starts_with("await expect("));
        match target {
            "cyberhand" => format!(
                "const inputs = args ?? {{}};\nselectors.setTestIdAttribute({attr});\nconst instance = await {engine}.launch({{ ...{launch}, ...(inputs.preset ? {{ preset: inputs.preset }} : {{}}) }});\ntry {{\n  const context = await instance.newContext({context});\n  const page = await context.newPage();\n{}  return page.isClosed() ? undefined : await page.title();\n}} finally {{\n  await instance.close();\n}}\n",
                indent(actions, 2)
            ),

            "playwright-test" => format!(
                "import {{ test, expect }} from '@playwright/test';\n{js_inputs}test.use({{ browserName: '{engine}', testIdAttribute: {attr}, launchOptions: {launch}, contextOptions: {context} }});\n\ntest('recorded flow', async ({{ page }}) => {{\n{}}});\n",
                indent(actions, 2)
            ),
            "python" | "python-async" | "python-pytest" => {
                let inputs = "import os\nfrom types import SimpleNamespace\n\ninputs = SimpleNamespace(secret=os.getenv('TEST_SECRET'), files=os.getenv('TEST_FILE'))";
                let conf = python(context);
                let start = python(&launch);
                if target == "python-pytest" {
                    let mut fixtures = String::new();
                    for (fixture, args) in [
                        ("browser_type_launch_args", &start),
                        ("browser_context_args", &conf),
                    ] {
                        if !args.is_empty() {
                            fixtures.push_str(&format!("\n\n@pytest.fixture(scope=\"session\")\ndef {fixture}({fixture}):\n    return dict({fixture}, {args})\n"));
                        }
                    }
                    return format!(
                        "import pytest\nfrom playwright.sync_api import expect\n{inputs}\n{fixtures}\n\ndef test_recorded_flow(page, playwright):\n    playwright.selectors.set_test_id_attribute({attr})\n{}",
                        indent(actions, 4)
                    );
                }
                let (imports, main, wait, run) = if target == "python-async" {
                    (
                        "import asyncio\nfrom playwright.async_api import async_playwright, expect",
                        "async def main():\n    async with async_playwright() as pw:",
                        "await ",
                        "asyncio.run(main())",
                    )
                } else {
                    (
                        "from playwright.sync_api import sync_playwright, expect",
                        "def main():\n    with sync_playwright() as pw:",
                        "",
                        "main()",
                    )
                };
                format!(
                    "{imports}\n{inputs}\n\n{main}\n        pw.selectors.set_test_id_attribute({attr})\n        browser = {wait}pw.{engine}.launch({start})\n        context = {wait}browser.new_context({conf})\n        page = {wait}context.new_page()\n{}        {wait}browser.close()\n\n{run}\n",
                    indent(actions, 8)
                )
            }
            "java" | "java-junit" => {
                let settings = clr_or_java(&launch, true);
                let options = clr_or_java(context, true);
                let start = if target == "java" {
                    "public static void main(String[] args)"
                } else {
                    "@org.junit.jupiter.api.Test\n  void recordedFlow()"
                };
                format!(
                    "import com.microsoft.playwright.*;\nimport com.microsoft.playwright.options.*;\nimport java.nio.file.Path;\nimport static com.microsoft.playwright.assertions.PlaywrightAssertions.assertThat;\n\nclass RecordedFlow {{\n  static class Inputs {{\n    String secret = System.getenv(\"TEST_SECRET\");\n    Path files = System.getenv(\"TEST_FILE\") == null ? null : Path.of(System.getenv(\"TEST_FILE\"));\n  }}\n  {start} {{\n    Inputs inputs = new Inputs();\n    try (Playwright pw = Playwright.create()) {{\n      pw.selectors().setTestIdAttribute({attr});\n      Browser browser = pw.{engine}().launch(new BrowserType.LaunchOptions(){settings});\n      BrowserContext context = browser.newContext(new Browser.NewContextOptions(){options});\n      Page page = context.newPage();\n{}      browser.close();\n    }}\n  }}\n}}\n",
                    indent(actions, 6)
                )
            }
            "csharp" | "csharp-mstest" | "csharp-nunit" | "csharp-xunit" => {
                let options = clr_or_java(context, false);
                let settings = clr_or_java(&launch, false);
                let inputs = "var inputs = new { secret = Environment.GetEnvironmentVariable(\"TEST_SECRET\"), files = Environment.GetEnvironmentVariable(\"TEST_FILE\") };";
                let imports =
                    "using System;\nusing System.Threading.Tasks;\nusing Microsoft.Playwright;";
                let (binding, framework, class, tag) = match target {
                    "csharp-mstest" => (
                        "MSTest",
                        "Microsoft.VisualStudio.TestTools.UnitTesting",
                        "[TestClass]\n",
                        "TestMethod",
                    ),
                    "csharp-nunit" => ("NUnit", "NUnit.Framework", "", "Test"),
                    "csharp-xunit" => ("Xunit", "Xunit", "", "Fact"),
                    _ => {
                        let browser = match engine {
                            "chromium" => "Chromium",
                            "firefox" => "Firefox",
                            _ => "Webkit",
                        };
                        return format!(
                            "{imports}\nusing static Microsoft.Playwright.Assertions;\n\n{inputs}\nusing var pw = await Playwright.CreateAsync();\npw.Selectors.SetTestIdAttribute({attr});\nawait using var browser = await pw.{browser}.LaunchAsync({settings});\nvar context = await browser.NewContextAsync({options});\nvar page = await context.NewPageAsync();\n{}",
                            indent(actions, 0)
                        );
                    }
                };
                format!(
                    "{imports}\nusing Microsoft.Playwright.{binding};\nusing {framework};\n\n{class}public class RecordedFlow : PageTest\n{{\n    public override BrowserNewContextOptions ContextOptions() => {options};\n\n    [{tag}]\n    public async Task RecordedFlowTest()\n    {{\n        {inputs}\n        Playwright.Selectors.SetTestIdAttribute({attr});\n        var page = Page;\n{}    }}\n}}\n",
                    indent(actions, 8)
                )
            }
            _ => format!(
                "const {{ {engine}, selectors }} = require('playwright');\n{matcher}{js_inputs}\n(async () => {{\n  selectors.setTestIdAttribute({attr});\n  const browser = await {engine}.launch({launch});\n  try {{\n    const context = await browser.newContext({context});\n    const page = await context.newPage();\n{}  }} finally {{\n    await browser.close();\n  }}\n}})();\n",
                indent(actions, 4),
                matcher = if assertions {
                    "const { expect } = require('@playwright/test');\n"
                } else {
                    ""
                }
            ),
        }
    }
}
