//! A protocol connection borrows only its published contexts. Keep CDP
//! addresses on this side of the boundary and multiplex notifications
//! alongside normal page events, even when a command has not replied.
use super::channel::{Channel, Command, Object, Outcome, Scope, reference};
use crate::browser::actions::text;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

impl Channel {
    // DevTools tracing uses a browser-wide recorder even when a page
    // supplies its attachment. Only the native owner can verify that
    // no unrelated controller was present during the recording.
    pub(super) fn chromium_tracing(&self, method: &str, p: &Value) -> Result<Command> {
        let run = self.run;
        let browser = self.browser.view();
        if method == "stopTracing" {
            return Ok(Command::Work(Box::pin(async move {
                browser.stop_script_trace(run).await.map(Outcome::Archive)
            })));
        }
        let tab = p
            .get("page")
            .map(|page| -> Result<_> {
                Ok(self
                    .objects
                    .get(text(page, "guid")?)
                    .filter(|o| o.kind == "Page")
                    .context("expected a page from this browser")?
                    .scope
                    .tab
                    .clone())
            })
            .transpose()?;
        let options = serde_json::from_value(p.clone())?;
        Ok(Command::operation(Box::pin(async move {
            let page = tab
                .as_deref()
                .map(|id| browser.page(Some(id)))
                .transpose()?;
            browser
                .start_script_trace(page.as_ref(), options, run)
                .await?;
            Ok(Value::Null)
        })))
    }

    pub(super) async fn new_cdp(
        &mut self,
        parent: &str,
        object: &Object,
        p: &Value,
    ) -> Result<Value> {
        let mut args = json!({"_script":self.run.to_string()});
        let scope = if object.kind == "Browser" {
            args["browserWide"] = json!(true);
            Scope::default()
        } else {
            ensure!(
                p.get("page").is_some() != p.get("frame").is_some(),
                "expected a page or a frame"
            );
            let (key, kind) = if p.get("page").is_some() {
                ("page", "Page")
            } else {
                ("frame", "Frame")
            };
            let target = self
                .objects
                .get(text(&p[key], "guid")?)
                .filter(|t| t.kind == kind && t.scope.context == object.scope.context)
                .context("target does not belong to this browser context")?;
            args["context"] = json!(target.scope.context);
            args["frameId"] = json!(target.scope.frame);
            target.scope.clone()
        };
        // Attachment needs only browser-level acknowledgements. Domain
        // methods, by contrast, may depend on a second client command.
        let id = self
            .browser
            .cdp_command(&scope.tab, "cdp-new", &args)
            .await?;
        let guid = self.create(parent, "CDPSession", &scope, json!({}), id);
        Ok(json!({"session":reference(&guid)}))
    }

    pub(super) fn cdp_request(&self, object: &Object, method: &str, p: &Value) -> Result<Command> {
        let browser = self.browser.view();
        let mut args =
            json!({"_script":self.run.to_string(),"identifier":object.data,"timeout":p["timeout"]});
        let action = if method == "send" {
            args["method"] = json!(text(p, "method")?);
            if let Some(params) = p.get("params") {
                args["arguments"] = params.clone();
            }
            "cdp-send"
        } else {
            ensure!(method == "detach", "unsupported CDP session operation");
            "cdp-detach"
        };
        Ok(Command::operation(Box::pin(async move {
            browser.cdp_command("", action, &args).await
        })))
    }

    pub(super) fn close_cdp(&mut self, guid: &str) {
        if let Some(object) = self.objects.get(guid)
            && object.kind == "CDPSession"
        {
            if let Some(id) = object.data.as_str().and_then(|v| Uuid::parse_str(v).ok()) {
                self.browser.release_cdp(self.run, id);
            }
            self.emit(guid, "close", json!({}));
            self.dispose(guid);
        }
    }

    // A reused context can keep its renderer alive after the channel
    // objects disappear. The old client must lose its debugger attachment
    // before resetting any storage or allowing the next checkout.
    pub(super) fn retire_cdp(&mut self, guid: &str) {
        let Some(old) = self.objects.get(guid) else {
            return;
        };
        if !matches!(old.kind, "BrowserContext" | "Page" | "Frame") {
            return;
        }
        let ids = self
            .objects
            .iter()
            .filter(|(_, o)| {
                o.kind == "CDPSession"
                    && !o.scope.tab.is_empty()
                    && old.scope.context == o.scope.context
                    && (old.kind == "BrowserContext"
                        || (old.scope.tab == o.scope.tab
                            && (old.kind == "Page" || old.scope.frame == o.scope.frame)))
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            self.close_cdp(&id)
        }
    }

    pub(super) fn cdp_events(&mut self) -> Result<()> {
        for row in self.browser.cdp_events(self.run).rows {
            let Some(session) = self.find("CDPSession", |o| o.data == row.id) else {
                continue;
            };
            // There is no gap marker on the Playwright CDP channel.
            // Retire just the affected client instead of delivering a
            // partial protocol sequence as though it were complete.
            if !row.lost {
                for event in row.events {
                    self.emit(&session, "event", serde_json::to_value(event)?);
                }
            }
            if row.closed || row.lost {
                self.close_cdp(&session)
            }
        }
        Ok(())
    }
}
