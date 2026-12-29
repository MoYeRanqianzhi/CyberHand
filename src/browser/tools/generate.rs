//! Wrap the recorder's quoted statements for the selected binding.
//! Only known templates, browser names and validated attribute names
//! enter the preamble. Never serialize a launch preset into a program.
use super::{Engine, command};
use anyhow::Result;
use clap::Args;
use cyberhand_computer_use::browser::{RecorderMode, RecorderOptions};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct Export {
    /// Save a new source file. Without -o the JSON result includes the code.
    #[arg(short, long)]
    pub(super) output: Option<PathBuf>,
    #[arg(long, default_value="playwright-test",value_parser=[
        "cyberhand","javascript","playwright-test","python","python-async","python-pytest",
        "java","java-junit","csharp","csharp-mstest","csharp-nunit","csharp-xunit"
    ])]
    target: String,
    #[arg(long, default_value = "data-testid")]
    test_id_attribute: String,
}

fn indent(actions: &[String], spaces: usize) -> String {
    let padding = " ".repeat(spaces);
    actions
        .iter()
        .flat_map(|s| s.lines())
        .map(|line| format!("{padding}{line}\n"))
        .collect()
}

impl Export {
    pub(super) fn options(&self) -> RecorderOptions {
        RecorderOptions {
            mode: RecorderMode::Recording,
            language: Some(self.target.clone()),
            test_id_attribute_name: Some(self.test_id_attribute.clone()),
            ..Default::default()
        }
    }

    pub(super) fn publish(
        &self,
        engine: Engine,
        actions: &[String],
        out: &mut Value,
    ) -> Result<()> {
        let code = self.render(engine.family(), actions);
        if let Some(path) = &self.output {
            let mut artifact = json!({"result":code});
            command::deliver(&mut artifact, Some(path), "codegen", false)?;
            out["result"] = artifact["result"].take();
        } else {
            out["result"] = json!({"code":code});
        }
        out["result"]["target"] = json!(self.target);
        out["result"]["actions"] = json!(actions.len());
        Ok(())
    }

    fn render(&self, engine: &str, actions: &[String]) -> String {
        let attr = json!(self.test_id_attribute).to_string();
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
        match target {
            "cyberhand" => format!(
                "const inputs = args ?? {{}};\nselectors.setTestIdAttribute({attr});\nconst instance = await {engine}.launch(inputs.preset ? {{ preset: inputs.preset }} : {{}});\ntry {{\n  const page = await instance.newPage();\n{}  return await page.title();\n}} finally {{\n  await instance.close();\n}}\n",
                indent(actions, 2)
            ),
            "javascript" => format!(
                "const {{ {engine}, selectors }} = require('playwright');\n{js_inputs}\n(async () => {{\n  selectors.setTestIdAttribute({attr});\n  const browser = await {engine}.launch({{ headless: false }});\n  try {{\n    const page = await browser.newPage();\n{}  }} finally {{\n    await browser.close();\n  }}\n}})();\n",
                indent(actions, 4)
            ),
            "playwright-test" => format!(
                "import {{ test }} from '@playwright/test';\n{js_inputs}test.use({{ browserName: '{engine}', testIdAttribute: {attr} }});\n\ntest('recorded flow', async ({{ page }}) => {{\n{}}});\n",
                indent(actions, 2)
            ),
            "python" | "python-async" | "python-pytest" => {
                let inputs = "import os\nfrom types import SimpleNamespace\n\ninputs = SimpleNamespace(secret=os.getenv('TEST_SECRET'), files=os.getenv('TEST_FILE'))";
                if target == "python-pytest" {
                    return format!(
                        "{inputs}\n\ndef test_recorded_flow(page, playwright):\n    playwright.selectors.set_test_id_attribute({attr})\n{}",
                        indent(actions, 4)
                    );
                }
                let (imports, main, wait, run) = if target == "python-async" {
                    (
                        "import asyncio\nfrom playwright.async_api import async_playwright",
                        "async def main():\n    async with async_playwright() as pw:",
                        "await ",
                        "asyncio.run(main())",
                    )
                } else {
                    (
                        "from playwright.sync_api import sync_playwright",
                        "def main():\n    with sync_playwright() as pw:",
                        "",
                        "main()",
                    )
                };
                format!(
                    "{imports}\n{inputs}\n\n{main}\n        pw.selectors.set_test_id_attribute({attr})\n        browser = {wait}pw.{engine}.launch(headless=False)\n        page = {wait}browser.new_page()\n{}        {wait}browser.close()\n\n{run}\n",
                    indent(actions, 8)
                )
            }
            "java" | "java-junit" => {
                let start = if target == "java" {
                    "public static void main(String[] args)"
                } else {
                    "@org.junit.jupiter.api.Test\n  void recordedFlow()"
                };
                format!(
                    "import com.microsoft.playwright.*;\nimport com.microsoft.playwright.options.*;\nimport java.nio.file.Path;\n\nclass RecordedFlow {{\n  static class Inputs {{\n    String secret = System.getenv(\"TEST_SECRET\");\n    Path files = System.getenv(\"TEST_FILE\") == null ? null : Path.of(System.getenv(\"TEST_FILE\"));\n  }}\n  {start} {{\n    Inputs inputs = new Inputs();\n    try (Playwright pw = Playwright.create()) {{\n      pw.selectors().setTestIdAttribute({attr});\n      Browser browser = pw.{engine}().launch(new BrowserType.LaunchOptions().setHeadless(false));\n      Page page = browser.newPage();\n{}      browser.close();\n    }}\n  }}\n}}\n",
                    indent(actions, 6)
                )
            }
            _ => {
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
                            "{imports}\n\n{inputs}\nusing var pw = await Playwright.CreateAsync();\npw.Selectors.SetTestIdAttribute({attr});\nawait using var browser = await pw.{browser}.LaunchAsync(new() {{ Headless = false }});\nvar page = await browser.NewPageAsync();\n{}",
                            indent(actions, 0)
                        );
                    }
                };
                format!(
                    "{imports}\nusing Microsoft.Playwright.{binding};\nusing {framework};\n\n{class}public class RecordedFlow : PageTest\n{{\n    [{tag}]\n    public async Task RecordedFlowTest()\n    {{\n        {inputs}\n        Playwright.Selectors.SetTestIdAttribute({attr});\n        var page = Page;\n{}    }}\n}}\n",
                    indent(actions, 8)
                )
            }
        }
    }
}
