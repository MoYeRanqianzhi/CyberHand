//! A renderer may wake a binding while its original evaluate call is
//! still waiting. Send the invocation independently, and tie each reply
//! to the run, world and one-use ticket recorded by the browser.
use super::{
    channel::{Channel, Command, Object, Scope, reference},
    serialized,
};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

impl Channel {
    pub(super) async fn bindings(&mut self) -> Result<()> {
        // Yield back to command processing even when a page keeps
        // submitting malformed invocations during rejection delivery.
        for _ in 0..64 {
            let Some(task) = self.browser.wire.state(|s| s.calls.take_channel(self.run)) else {
                break;
            };
            ensure!(
                self.objects.len() < 8192,
                "too many outstanding browser objects"
            );
            let result = if self.socket_rules.values().any(|r| task["handler"] == r.id) {
                self.socket_event_from_page(&task).await
            } else {
                self.publish_binding(&task)
            };
            if let Err(error) = result {
                // Navigation and disposal can overtake an invocation.
                // Malformed page values must not terminate the channel.
                let answer = json!({"_script":self.run.to_string(),"ticket":task["ticket"],"error":error.to_string()});
                let _ = self.browser.answer_binding(&answer).await;
            }
        }
        Ok(())
    }

    // A popup's startup script can run before the normal page event.
    // Publish only targets already visible to this connection, and let
    // the eventual event reuse the same page object.
    pub(super) fn callback_source(&mut self, task: &Value) -> Result<(String, Scope)> {
        let tab = text(task, "tab")?;
        let page = match self.page(tab) {
            Ok(page) => page,
            Err(_) => {
                let target = self
                    .browser
                    .tabs()
                    .into_iter()
                    .find(|t| t.id == tab)
                    .context("callback page closed")?;
                self.publish_page(&target)?
            }
        };
        let scope = self.objects[&page].scope.clone();
        Ok((page, scope))
    }

    fn publish_binding(&mut self, task: &Value) -> Result<()> {
        let id = Uuid::parse_str(text(task, "handler")?)?;
        let (name, wide) = self
            .browser
            .wire
            .state(|s| {
                let registration = s.scripts.iter().find(|r| r.id == id)?;
                let binding = registration.binding.as_ref()?;
                (binding.run == self.run)
                    .then(|| (binding.name.clone(), registration.tab.is_none()))
            })
            .context("callback was removed")?;
        let (page, mut scope) = self.callback_source(task)?;
        let owner = if wide {
            self.context(&scope.context)?
        } else {
            page.clone()
        };
        let native = text(task, "frame")?;
        let page_view = self.browser.page(Some(&scope.tab))?;
        let frames = page_view.frames();
        let source = frames
            .iter()
            .find(|f| f.id == native)
            .context("callback frame detached")?;
        let frame = if source.parent_id.is_some() {
            let frame = self.publish_frame(
                &page,
                &scope,
                native,
                source.parent_id.as_deref(),
                &source.url,
                &source.name,
            )?;
            scope.frame = Some(native.to_owned());
            frame
        } else {
            self.frame(&scope)?
        };
        let args = task["args"]
            .as_array()
            .context("invalid callback arguments")?
            .iter()
            .map(serialized::encode)
            .collect::<Result<Vec<_>>>()?;
        let init = json!({"name":name,"frame":reference(&frame),"args":args});
        let call = self.create(
            &frame,
            "BindingCall",
            &scope,
            init,
            json!({"ticket":task["ticket"]}),
        );
        self.emit(&owner, "bindingCall", json!({"binding":reference(&call)}));
        Ok(())
    }

    pub(super) fn answer_binding(&self, call: &Object, method: &str, p: &Value) -> Result<Command> {
        let mut answer = json!({"_script":self.run.to_string(),"ticket":call.data["ticket"]});
        match method {
            "resolve" => {
                let value = &p["result"];
                let parsed = (|| -> Result<Value> {
                    ensure!(
                        value["handles"].as_array().is_none_or(Vec::is_empty),
                        "expected a value from the binding"
                    );
                    serialized::decode(&value["value"], 0)
                })();
                match parsed {
                    Ok(arg) => answer["arg"] = arg,
                    Err(e) => answer["error"] = json!(e.to_string()),
                }
            }
            "reject" => {
                let message = p["error"]["error"]["message"]
                    .as_str()
                    .or_else(|| p["error"]["value"]["s"].as_str())
                    .unwrap_or("Browser binding rejected");
                answer["error"] = json!(message);
            }
            _ => bail!("unsupported binding method {method}"),
        }
        let browser = self.browser.view();
        Ok(Command::operation(Box::pin(async move {
            browser.answer_binding(&answer).await
        })))
    }
}
