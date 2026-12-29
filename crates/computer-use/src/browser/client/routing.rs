//! Resolve request rules in Rust, including during a blocked navigation.
//! Page rules take priority over context rules. Both use the same matcher,
//! counters, HAR index, fallback edits and validation as native sessions.
use super::{PlaywrightBrowser, commands::fields, network::headers, state::State};
use crate::browser::{actions::text, callbacks::run_id, events::Effect, route::Routes};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

fn subscription(enabled: bool) -> Value {
    // Filtering locally also covers predicates, changed URLs and inherited
    // handlers. A miss falls through to other controllers on the server.
    json!({"patterns":if enabled {json!([{"glob":"**/*"}])} else {json!([])}})
}

impl State {
    // Keep context policies even before there is a first page. Pages
    // created later inherit these rules on their first intercepted request.
    fn policy(&mut self, target: &str) -> &mut Routes {
        if !self.routes.contains_key(target) {
            let mut rules = Routes::default();
            if let Some(ctx) = self.routes.get(&self.objects[target].parent) {
                rules.inherit(ctx);
            }
            self.routes.insert(target.into(), rules);
        }
        self.routes.get_mut(target).unwrap()
    }

    fn inherit_policy(&mut self, context: &str) {
        if let Some(policy) = self.routes.remove(context) {
            for (page, rules) in &mut self.routes {
                if self.objects[page].parent == context {
                    rules.inherit(&policy)
                }
            }
            self.routes.insert(context.to_owned(), policy);
        }
    }

    // Convert one final decision to an RPC. Resolve the local route ID at
    // the point of use, so a late answer cannot address a reused GUID.
    fn route_reply(&self, (_, method, p): Effect) -> Result<Effect> {
        let route = self.guid(text(&p, "requestId")?, "Route")?.to_owned();
        let (method, args) = match method {
            "redirectNavigationRequest" => (method, json!({"url":text(&p,"url")?})),
            "Fetch.failRequest" => (
                "abort",
                json!({"errorCode":text(&p,"errorReason")?.to_ascii_lowercase()}),
            ),
            "Fetch.fulfillRequest" => (
                "fulfill",
                json!({"status":p["responseCode"],"headers":p["responseHeaders"],
                "body":p["body"],"isBase64":true}),
            ),
            _ => {
                let mut args = fields(&p, "url method headers postData");
                args["isFallback"] = json!(p["isFallback"] == true);
                ("continue", args)
            }
        };
        Ok((route, method, args))
    }

    pub(super) fn intercept(&mut self, source: &str, p: &Value) -> Result<()> {
        let route = self.target(p, "route", "Route")?;
        let req = self.target(&route.init, "request", "Request")?;
        // A service worker has no frame. Only its own context may
        // intercept it, even if a controlled page is also subscribed.
        let target = if let Ok(worker) = self.target(&req.init, "serviceWorker", "Worker") {
            self.object(source, "BrowserContext")?;
            ensure!(
                worker.parent == source && req.parent == source,
                "foreign worker route"
            );
            text(&req.init["serviceWorker"], "guid")?.to_owned()
        } else if let Ok(frame) = self.target(&req.init, "frame", "Frame") {
            let page = &frame.parent;
            let context = &self.object(page, "Page")?.parent;
            ensure!(source == page || source == context, "foreign route source");
            page.clone()
        } else {
            // A request can outlive its frame. Never infer a page from
            // global selection or an unrelated context.
            let guid = self.guid(&route.id, "Route")?.to_owned();
            self.effects
                .push((guid, "continue", json!({"isFallback":true})));
            return Ok(());
        };
        let data = &req.init;
        let mut request = json!({"url":text(data,"url")?,"method":text(data,"method")?,"headers":headers(&data["headers"])});
        if let Some(post) = data["postData"].as_str() {
            let bytes = STANDARD.decode(post)?;
            request["postDataBase64"] = json!(post);
            request["postData"] = json!(String::from_utf8_lossy(&bytes));
        }
        let input = json!({"requestId":route.id,"networkId":req.id,"isFallback":true,
            "restartNavigation":data["isNavigationRequest"]==true,
            "resourceType":if data["isNavigationRequest"]==true{json!("Document")}else{data["resourceType"].clone()},
            "request":request});
        let rules = self.policy(&target);
        let effect = rules.handle("", "Fetch.requestPaused", &input);
        let hits = rules.take_hits();
        let records = self.har_hits(hits)?;
        self.effects.extend(records);
        if let Some(effect) = effect {
            self.effects.push(self.route_reply(effect)?);
        }
        Ok(())
    }

    pub(super) fn next_route(&mut self, run: Uuid) -> Option<Value> {
        let key = self.routes.iter().find(|(_, r)| r.waiting(run))?.0.clone();
        let object = self.objects.get(&key)?;
        let worker = (object.kind == "Worker")
            .then(|| self.worker(&key))
            .transpose()
            .ok()?;
        let mut task = self.routes.get_mut(&key)?.take(run, &object.id)?;
        if let Some(worker) = worker {
            task["serviceWorker"] = json!(worker);
        }
        Some(task)
    }

    pub(super) fn release_routes(&mut self, run: Option<Uuid>) -> Vec<Effect> {
        let mut actions = Vec::new();
        let mut responses = Vec::new();
        for (target, routes) in &mut self.routes {
            let wide = self.objects[target].kind == "BrowserContext";
            let was = routes.subscribed(wide);
            responses.extend(routes.release("", run));
            if was && !routes.subscribed(wide) {
                actions.push((
                    target.clone(),
                    "setNetworkInterceptionPatterns",
                    subscription(false),
                ));
            }
        }
        actions.extend(
            responses
                .into_iter()
                .filter_map(|e| self.route_reply(e).ok()),
        );
        self.routes.retain(|_, r| r.active());
        actions
    }
}

impl PlaywrightBrowser {
    pub(super) async fn routing(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        if action == "route-answer" {
            let run = run_id(p)?;
            let ticket = Uuid::parse_str(text(p, "ticket")?)?;
            let (result, replies) = self.rpc.state(|s| -> Result<_> {
                let rules = s
                    .routes
                    .values_mut()
                    .find(|r| r.owns(ticket, run))
                    .context("request expired or belongs to another script")?;
                if p["decision"] == "claim" {
                    return Ok((rules.claim(ticket, run)?, vec![]));
                }
                let (_, effect) = rules.answer("", p)?;
                let hits = rules.take_hits();
                let mut effects = s.har_hits(hits)?;
                if let Some(e) = effect {
                    effects.push(s.route_reply(e)?)
                }
                Ok((Value::Null, effects))
            })?;
            for (guid, method, args) in replies {
                self.rpc.call(&guid, method, args, limit).await?;
            }
            return Ok(result);
        }
        let wide = p["contextWide"] == true;
        let (id, kind) = if wide {
            (self.scope(tab, p)?, "BrowserContext")
        } else {
            (tab, "Page")
        };
        let (guid, result, change) = self.rpc.state(|s| -> Result<_> {
            let guid = s.guid(id, kind)?.to_owned();
            let policy = s.policy(&guid);
            if action == "route-list" {
                return Ok((guid, policy.list(), None));
            }
            let before = policy.subscribed(wide);
            let result = policy.configure(action, p)?;
            let enabled = policy.subscribed(wide);
            if wide {
                s.inherit_policy(&guid)
            }
            Ok((guid, result, (before != enabled).then_some(enabled)))
        })?;
        if let Some(enabled) = change
            && let Err(error) = self
                .rpc
                .call(
                    &guid,
                    "setNetworkInterceptionPatterns",
                    subscription(enabled),
                    limit,
                )
                .await
        {
            // No handler is returned on failure. Never leave a registration
            // whose invocation could be delivered to an unwitting script.
            if enabled {
                self.rpc.state(|s| {
                    if let Some(policy) = s.routes.get_mut(&guid) {
                        let _ = policy
                            .configure("unroute", &json!({"id":result["id"],"contextWide":wide}));
                        if wide {
                            s.inherit_policy(&guid)
                        }
                    }
                });
            }
            return Err(error);
        }
        Ok(result)
    }
}
