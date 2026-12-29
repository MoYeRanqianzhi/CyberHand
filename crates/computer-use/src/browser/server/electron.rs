//! The local SDK's Electron application owns its default renderer
//! context. Main-process handles have no tab, frame or worker and are
//! never resolved by the page's handle store.
use super::{
    channel::{Channel, Command, Object, Scope, reference},
    operations,
};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

impl Channel {
    pub(super) fn publish_electron(&mut self, parent: &str, options: Value) -> Result<Value> {
        let context = self.publish_context(parent, "", options);
        let app = self.create(
            parent,
            "ElectronApplication",
            &Scope::default(),
            json!({"context":reference(&context)}),
            Value::Null,
        );
        self.adopt(&app, &context);
        for tab in self.browser.tabs() {
            self.publish_page(&tab)?;
        }
        for worker in self.browser.service_workers(Some(""))? {
            self.publish_service_worker(&worker.id, &worker.context, &worker.url);
        }
        Ok(json!({"electronApplication":reference(&app)}))
    }

    pub(super) fn electron_console(
        &mut self,
        guid: &str,
        after: u64,
        enabled: bool,
    ) -> Result<u64> {
        let (cursor, messages) = self
            .browser
            .electron
            .as_mut()
            .context("application closed")?
            .console(Some(after), enabled)?;
        for mut msg in messages {
            for arg in msg["args"].as_array_mut().unwrap() {
                *arg = self.handle(&Scope::default(), arg)?;
            }
            self.emit(guid, "console", msg);
        }
        Ok(cursor)
    }

    pub(super) fn electron_request(
        &self,
        object: &Object,
        method: &str,
        p: &Value,
    ) -> Result<Command> {
        let mut args = json!({});
        if object.kind == "JSHandle" {
            args["handle"] = object.data["id"].clone()
        }
        let op = match method {
            "browserWindow" if object.kind == "ElectronApplication" => {
                let page = self
                    .objects
                    .get(text(&p["page"], "guid")?)
                    .context("window closed")?;
                ensure!(
                    page.kind == "Page" && page.scope.context.is_empty(),
                    "unknown application window"
                );
                args["tab"] = json!(page.scope.tab);
                "electron-window"
            }
            "evaluateExpression" | "evaluateExpressionHandle" => {
                operations::argument(self, object, &p["arg"], &mut args)?;
                args["code"] = json!(text(p, "expression")?);
                args["expression"] = json!(p["isFunction"] == false);
                args["remote"] = json!(method == "evaluateExpressionHandle");
                "electron-handle-eval"
            }
            "getProperty" => {
                args["name"] = json!(text(p, "name")?);
                "electron-handle-property"
            }
            "getPropertyList" => "electron-handle-properties",
            "jsonValue" => "electron-handle-json",
            "dispose" => "electron-handle-dispose",
            _ => bail!("unsupported Electron application method {method}"),
        };
        // A promise in the main process can wait for a renderer event or
        // a second evaluation. Never wait while holding the channel loop.
        let mut browser = self.browser.view();
        browser.electron = self.browser.electron.clone();
        Ok(Command::operation(Box::pin(async move {
            Box::pin(browser.electron_command(op, &args)).await
        })))
    }
}
