//! Native interception owns the paused transfer. A channel sees a
//! single-use Route and the same Request as its event subscriptions.
//! Client code decides the final match and runs page then context handlers.
use super::{
    channel::{Channel, Command, Object, reference},
    operations::copy,
};
use crate::browser::{actions::text, pattern};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

// This filter is only a preselection. Glob resolution against a base URL,
// URLPattern and JavaScript-specific regexp constructs require the client
// matcher. In those cases send a superset and honor its fallback.
pub(super) fn filter(items: &[Value], base: bool) -> Result<Value> {
    ensure!(
        items.len() <= 256
            && items
                .iter()
                .map(|item| item.to_string().len())
                .sum::<usize>()
                <= 128 << 10,
        "too many interception patterns"
    );
    let mut parts = Vec::new();
    for item in items {
        if let Some(glob) = item["glob"].as_str() {
            if glob == "**/*"
                || glob.is_empty()
                || glob.contains(['\\', '{', '}'])
                || (base && !glob.starts_with('*') && !glob.contains("://"))
            {
                return Ok(json!("**/*"));
            }
            parts.push(format!("(?:{})", pattern(glob)?.as_str()));
        } else if let Some(expr) = item["regexSource"].as_str() {
            let flags = item["regexFlags"].as_str().unwrap_or_default();
            if !flags.bytes().all(|b| b"imsu".contains(&b)) || expr.contains(['\\', '[']) {
                return Ok(json!("**/*"));
            }
            parts.push(format!("(?{flags}:{expr})"));
        } else {
            ensure!(
                item["urlPattern"].is_object(),
                "invalid interception pattern"
            );
            return Ok(json!("**/*"));
        }
    }
    let expr = parts.join("|");
    if regex::RegexBuilder::new(&expr)
        .size_limit(1 << 20)
        .build()
        .is_err()
    {
        return Ok(json!("**/*"));
    }
    Ok(json!({"regex":expr}))
}

impl Channel {
    pub(super) async fn interception(&self, object: &Object, params: &Value) -> Result<Value> {
        let scope = &object.scope;
        let patterns = params["patterns"]
            .as_array()
            .context("expected interception patterns")?;
        let context = self.context(&scope.context)?;
        let mut opts = json!({"action":"channel-routes","_script":self.run.to_string(),
            "context":scope.context,"contextWide":object.kind=="BrowserContext","handler":true});
        if !patterns.is_empty() {
            opts["pattern"] = filter(patterns, self.objects[&context].data["baseURL"].is_string())?;
        }
        self.browser
            .routing(&scope.tab, "channel-routes", &opts)
            .await?;
        Ok(Value::Null)
    }

    pub(super) async fn routes(&mut self) -> Result<()> {
        for _ in 0..64 {
            let task = self.browser.wire.state(|s| {
                let index = s.targets.iter().position(|t| t.routes.waiting(self.run))?;
                let tab = s.page_owner(&s.targets[index].session).unwrap_or_default();
                let t = &mut s.targets[index];
                let mut task = t
                    .routes
                    .take_channel(self.run, &tab, &t.session, &mut s.traffic)?;
                if t.info.kind == "service_worker" {
                    task["serviceWorker"] = json!(t.info);
                }
                Some(task)
            });
            let Some(task) = task else { break };
            ensure!(
                self.objects.len() < 8192,
                "too many outstanding browser objects"
            );
            if self.publish_route(&task).is_err() {
                // The page may have closed or left this peer's grant.
                // Release only this ticket, allowing another owner to act.
                let answer = json!({"_script":self.run.to_string(),"ticket":task["ticket"],"decision":"fallback","options":{}});
                let _ = self.browser.routing("", "route-answer", &answer).await;
            }
        }
        Ok(())
    }

    fn publish_route(&mut self, task: &Value) -> Result<()> {
        let (parent, scope) = if let Some(worker) = task.get("serviceWorker") {
            ensure!(
                task["wide"] == true,
                "worker requests require a context route"
            );
            // An initial fetch can pause between the journal pass and
            // the route pass. Publish only within this peer's context.
            let guid = self
                .publish_service_worker(
                    text(worker, "id")?,
                    text(worker, "context")?,
                    text(worker, "url")?,
                )
                .context("worker context closed")?;
            let scope = self.objects[&guid].scope.clone();
            (guid, scope)
        } else {
            self.callback_source(task)?
        };
        let owner = if task["wide"] == true {
            self.context(&scope.context)?
        } else {
            parent.clone()
        };
        let request = self.publish_request(&scope, &task["request"])?;
        let route=self.create(&parent,"Route",&scope,json!({"request":reference(&request)}),
            json!({"ticket":task["ticket"],"request":request,"headers":task["request"]["requestHeaders"],
                "navigation":task["request"]["resourceType"]=="Document"}));
        self.emit(&owner, "route", json!({"route":reference(&route)}));
        Ok(())
    }

    pub(super) fn answer_route(&self, object: &Object, method: &str, p: &Value) -> Result<Command> {
        let mut opts = json!({});
        let decision = match method {
            "abort" => {
                copy(p, &mut opts, "errorCode");
                "abort"
            }
            "continue" => {
                copy(p, &mut opts, "url method headers");
                if let Some(bytes) = p.get("postData") {
                    opts["postDataBase64"] = bytes.clone();
                }
                if p["isFallback"] == true {
                    "fallback"
                } else {
                    "continue"
                }
            }
            "fulfill" => {
                copy(p, &mut opts, "status headers");
                if let Some(content) = p.get("body") {
                    let key = if p["isBase64"] == true {
                        "bodyBase64"
                    } else {
                        "body"
                    };
                    opts[key] = json!(content.as_str().context("expected a response body")?);
                } else if let Some(uid) = p.get("fetchResponseUid") {
                    opts["bodyBase64"] = self
                        .requests
                        .body(uid.as_str().context("invalid API response id")?)?;
                }
                "fulfill"
            }
            "redirectNavigationRequest" => {
                ensure!(
                    object.data["navigation"] == true,
                    "expected a navigation request"
                );
                opts["url"] = json!(text(p, "url")?);
                "redirect-navigation"
            }
            _ => bail!("unsupported route method {method}"),
        };
        let answer = json!({"_script":self.run.to_string(),"ticket":object.data["ticket"],"decision":decision,"options":opts});
        let browser = self.browser.view();
        Ok(Command::operation(Box::pin(async move {
            browser.routing("", "route-answer", &answer).await
        })))
    }
}
