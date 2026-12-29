//! The host alone chooses the file destination. Programs and inspector
//! previews use the same portable settings and language templates.
use super::{Interactive, command};
use anyhow::Result;
use clap::Args;
use cyberhand_computer_use::browser::{RecorderLaunchOptions, RecorderMode, RecorderOptions};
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

impl Export {
    pub(super) fn options(&self, page: &Interactive) -> Result<RecorderOptions> {
        let mut context = json!({});
        page.settings.emulation(&mut context)?;
        Ok(RecorderOptions {
            device: page.settings.device.clone(),
            launch_options: Some(RecorderLaunchOptions {
                channel: page
                    .settings
                    .channel
                    .as_ref()
                    .map(|s| serde_json::from_value(json!(s)))
                    .transpose()?,
                headless: page.headless.then_some(true),
                ..Default::default()
            }),
            context_options: Some(serde_json::from_value(context)?),
            mode: RecorderMode::Recording,
            language: Some(self.target.clone()),
            test_id_attribute_name: Some(self.test_id_attribute.clone()),
            ..Default::default()
        })
    }

    pub(super) fn publish(&self, code: String, actions: usize, out: &mut Value) -> Result<()> {
        if let Some(path) = &self.output {
            let mut artifact = json!({"result":code});
            command::deliver(&mut artifact, Some(path), "codegen", false)?;
            out["result"] = artifact["result"].take();
        } else {
            out["result"] = json!({"code":code});
        }
        out["result"]["target"] = json!(self.target);
        out["result"]["actions"] = json!(actions);
        Ok(())
    }
}
