//! The document owns the WebSocket, including its origin, TLS checks
//! and negotiated protocols. Only typed messages cross the channel.
//! A page-generated socket number has meaning in exactly one registration
//! and one execution world. It can never select another tab or renderer.
use super::{
    channel::{Channel, Object, reference},
    route::filter,
};
use crate::browser::{actions::text, route::url_pattern};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};

pub(super) struct Rule {
    pub id: String,
    pattern: Regex,
}

// This function is constant. Both the socket ID and action are data
// parameters even when a message contains quotes or JavaScript text.
const APPLY: &str = "function(owner,id,action){globalThis[Symbol.for('CyberHand.WebSocket')]?.apply(owner,id,action)}";

fn close_params(data: &Value) -> Result<Value> {
    let mut params = json!({"wasClean":data["wasClean"]!=false});
    if let Some(code) = data.get("code") {
        let n = code.as_u64().context("expected WebSocket close code")?;
        ensure!(n <= u16::MAX as u64, "invalid WebSocket close code");
        params["code"] = json!(n)
    }
    if let Some(reason) = data.get("reason") {
        let value = reason.as_str().context("expected a close reason")?;
        ensure!(value.len() <= 123, "WebSocket close reason too long");
        params["reason"] = json!(value);
    }
    Ok(params)
}

impl Channel {
    pub(super) async fn socket_interception(
        &mut self,
        owner: &str,
        object: &Object,
        p: &Value,
    ) -> Result<Value> {
        let patterns = p["patterns"]
            .as_array()
            .context("expected WebSocket interception patterns")?;
        let scope = &object.scope;
        let mut args = json!({"context":scope.context,"contextWide":object.kind=="BrowserContext","_script":self.run.to_string()});
        if patterns.is_empty() {
            if let Some(rule) = self.socket_rules.get(owner) {
                args["action"] = json!("remove-init-script");
                args["identifier"] = json!(rule.id);
                self.browser.init_script(&scope.tab, &args).await?;
                let retiring = self
                    .objects
                    .iter()
                    .filter(|(_, o)| {
                        o.kind == "WebSocketRoute" && o.data["registration"] == rule.id
                    })
                    .map(|(k, _)| k.clone())
                    .collect::<Vec<_>>();
                for id in retiring {
                    self.dispose(&id);
                }
                self.socket_rules.remove(owner);
            }
            return Ok(Value::Null);
        }
        let ctx = self.context(&scope.context)?;
        let pattern = url_pattern(&filter(
            patterns,
            self.objects[&ctx].data["baseURL"].is_string(),
        )?)?;
        if let Some(rule) = self.socket_rules.get_mut(owner) {
            // Changing the filter must not close established sockets.
            rule.pattern = pattern;
        } else {
            args["action"] = json!("route-websocket");
            let result = self.browser.init_script(&scope.tab, &args).await?;
            let id = text(&result, "identifier")?.to_owned();
            self.socket_rules.insert(owner.into(), Rule { id, pattern });
        }
        Ok(Value::Null)
    }

    async fn socket_reply(&self, ticket: &Value, data: Value) -> Result<()> {
        let reply = self
            .browser
            .binding_reply(&json!({"_script":self.run.to_string(),"ticket":ticket,"arg":data}))?;
        self.browser.wire.post(reply).await
    }

    pub(super) async fn socket_event_from_page(&mut self, task: &Value) -> Result<()> {
        let event = &task["args"];
        let kind = text(event, "kind")?;
        let id = text(event, "id")?;
        ensure!(!id.is_empty() && id.len() <= 80, "invalid WebSocket id");
        let current = self.find("WebSocketRoute", |o| {
            o.data["registration"] == task["handler"]
                && o.data["session"] == task["session"]
                && o.data["world"] == task["world"]
                && o.data["id"] == id
        });
        if kind == "open" {
            let url = text(event, "url")?;
            let parsed = url::Url::parse(url)?;
            ensure!(
                matches!(parsed.scheme(), "ws" | "wss") && parsed.has_host(),
                "invalid WebSocket URL"
            );
            let (owner, rule) = self
                .socket_rules
                .iter()
                .find(|(_, r)| task["handler"] == r.id)
                .context("WebSocket rule removed")?;
            if !rule.pattern.is_match(url) {
                return self.socket_reply(&task["ticket"], Value::Null).await;
            }
            let owner = owner.clone();
            ensure!(
                current.is_none()
                    && self
                        .objects
                        .values()
                        .filter(|o| o.kind == "WebSocketRoute")
                        .count()
                        < 512,
                "duplicate or excessive WebSocket routes"
            );
            let protocols = event["protocols"]
                .as_array()
                .context("expected WebSocket protocols")?;
            ensure!(
                protocols.iter().all(Value::is_string),
                "invalid WebSocket protocols"
            );
            let (page, scope) = self.callback_source(task)?;
            let data = json!({"registration":task["handler"],"session":task["session"],"world":task["world"],
                "id":id,"frame":task["frame"],"ticket":task["ticket"],"pending":[],"bytes":0});
            let guid = self.create(
                &page,
                "WebSocketRoute",
                &scope,
                json!({"url":url,"protocols":protocols}),
                data,
            );
            self.emit(
                &owner,
                "webSocketRoute",
                json!({"webSocketRoute":reference(&guid)}),
            );
            // Hold the one-use opening ticket until connect or
            // ensureOpened. The original evaluation remains suspended.
            return Ok(());
        }
        let guid = current.context("unknown WebSocket in this document")?;
        if kind == "ended" {
            self.dispose(&guid);
        } else {
            let page = match text(event, "side")? {
                "page" => true,
                "server" => false,
                _ => bail!("invalid WebSocket direction"),
            };
            match kind {
                "message" => {
                    let payload = &event["message"];
                    let (data, binary) = if let Some(s) = payload.as_str() {
                        (s, false)
                    } else {
                        let s = text(payload, "base64")?;
                        STANDARD.decode(s)?;
                        (s, true)
                    };
                    self.emit(
                        &guid,
                        if page {
                            "messageFromPage"
                        } else {
                            "messageFromServer"
                        },
                        json!({"message":data,"isBase64":binary}),
                    );
                }
                "close" => self.emit(
                    &guid,
                    if page { "closePage" } else { "closeServer" },
                    close_params(event)?,
                ),
                _ => bail!("invalid WebSocket event"),
            }
        }
        self.socket_reply(&task["ticket"], decision(false, json!([])))
            .await
    }

    pub(super) async fn socket_command(
        &mut self,
        guid: &str,
        object: &Object,
        method: &str,
        p: &Value,
    ) -> Result<Value> {
        let data = &object.data;
        let opening = data["ticket"].is_string();
        if matches!(method, "connect" | "ensureOpened") {
            ensure!(opening, "WebSocket already opened");
            let live = &mut self.objects.get_mut(guid).unwrap().data;
            let ticket = live["ticket"].take();
            let actions = live["pending"].take();
            self.socket_reply(&ticket, decision(method == "connect", actions))
                .await?;
            return Ok(Value::Null);
        }
        let side = match method {
            "sendToPage" | "closePage" => "page",
            "sendToServer" | "closeServer" => "server",
            _ => bail!("unsupported WebSocket route method {method}"),
        };
        let mut action = if method.starts_with("close") {
            let mut action = close_params(p)?;
            action["close"] = json!(true);
            action
        } else {
            let content = text(p, "message")?;
            ensure!(content.len() <= 4 << 20, "WebSocket message too large");
            let payload = if p["isBase64"] == true {
                STANDARD.decode(content)?;
                json!({"base64":content})
            } else {
                json!(content)
            };
            json!({"message":payload})
        };
        action["side"] = json!(side);
        if opening {
            // Handlers commonly send a greeting before returning from
            // setup. Deliver those actions just after the open event.
            let state = &mut self.objects.get_mut(guid).unwrap().data;
            let total = state["bytes"].as_u64().unwrap_or(0) + action.to_string().len() as u64;
            let pending = state["pending"].as_array_mut().unwrap();
            ensure!(
                total <= 4 << 20 && pending.len() < 512,
                "too many queued socket actions"
            );
            pending.push(action);
            state["bytes"] = json!(total);
        } else {
            let sid = text(data, "session")?;
            let world = &data["world"];
            ensure!(
                self.browser.wire.state(|s| s
                    .find(sid)
                    .is_some_and(|t| t.worlds.values().any(|id| *id == *world))),
                "WebSocket document closed"
            );
            self.browser.wire.post((sid.into(),"Runtime.callFunctionOn",json!({"executionContextId":world,
                "functionDeclaration":APPLY,"returnByValue":true,"arguments":[{"value":data["registration"]},{"value":data["id"]},{"value":action}]}))).await?;
        }
        Ok(Value::Null)
    }

    pub(super) fn retire_sockets(&mut self, tab: &str, closed: bool, replaced: Option<&str>) {
        let stale = self.browser.wire.state(|s| {
            self.objects
                .iter()
                .filter(|(_, o)| {
                    o.kind == "WebSocketRoute"
                        && o.scope.tab == tab
                        // WebKit can deliver frameNavigated before the
                        // old execution context disappears. A committed
                        // document retires its frame's sockets immediately.
                        && (closed
                            || replaced.is_some_and(|id|o.data["frame"]==id)
                            || !o.data["session"]
                                .as_str()
                                .and_then(|sid| s.find(sid))
                                .is_some_and(|t| {
                                    t.worlds.values().any(|id| *id == o.data["world"])
                                }))
                })
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        });
        for id in stale {
            self.emit(&id, "closePage", json!({"wasClean":false}));
            self.dispose(&id);
        }
    }
}

fn decision(connect: bool, actions: Value) -> Value {
    // The client decides which directions to forward. Messages are
    // delivered independently from replies to other browser commands.
    json!({"connect":connect,"actions":actions,"handlers":{"page":true,"server":true,"pageClose":true,"serverClose":true}})
}
