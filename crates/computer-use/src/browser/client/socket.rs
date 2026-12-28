//! WebSocketRoute belongs to its issuing channel. A context event may
//! carry no page or frame at all, so callbacks address a connection-local
//! socket and can only answer tickets issued to their own registration.
use super::{PlaywrightBrowser, commands::fields, state::State};
use crate::browser::{actions::text, callbacks::run_id, events::Effect};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone)]
struct Rule {
    id: Uuid,
    run: Uuid,
    target: String,
}

struct Event {
    data: Value,
    ticket: Uuid,
    delivered: bool,
    bytes: usize,
}

#[derive(Default)]
struct Socket {
    // Newest page registrations first, then the context's registrations.
    // After a match the remaining candidates are discarded.
    rules: VecDeque<Rule>,
    queue: VecDeque<Event>,
    connected: bool,
    handlers: Value,
    page_closed: bool,
    server_closed: bool,
}

#[derive(Default)]
pub(super) struct Sockets {
    rules: Vec<Rule>,
    live: HashMap<String, Socket>,
}

fn command(guid: &str, action: &Value) -> Result<Effect> {
    let side = text(action, "side")?;
    ensure!(
        matches!(side, "page" | "server"),
        "invalid socket direction"
    );
    let page = side == "page";
    let (method, params) = if action["close"] == true {
        let mut args = fields(action, "code reason");
        args["wasClean"] = json!(action["wasClean"] != false);
        ensure!(
            args.get("code")
                .is_none_or(|n| n.as_u64().is_some_and(|v| v <= 65535)),
            "invalid WebSocket close code"
        );
        ensure!(
            args.get("reason")
                .is_none_or(|r| r.as_str().is_some_and(|v| v.len() <= 123)),
            "invalid WebSocket close reason"
        );
        (if page { "closePage" } else { "closeServer" }, args)
    } else {
        let message = &action["message"];
        let binary = !message.is_string();
        let value = if binary {
            text(message, "base64")?
        } else {
            text(action, "message")?
        };
        ensure!(value.len() <= 4 << 20, "WebSocket message too large");
        if binary {
            STANDARD.decode(value)?;
        }
        (
            if page { "sendToPage" } else { "sendToServer" },
            json!({"message":value,"isBase64":binary}),
        )
    };
    Ok((guid.to_owned(), method, params))
}

fn set_patterns(target: &str, enable: bool) -> Effect {
    let patterns = if enable {
        json!([{"glob":"**/*"}])
    } else {
        json!([])
    };
    (
        target.to_owned(),
        "setWebSocketInterceptionPatterns",
        json!({"patterns":patterns}),
    )
}

impl Sockets {
    pub fn next(&mut self, run: Uuid) -> Option<Value> {
        self.live.values_mut().find_map(|socket| {
            let rule = socket.rules.front()?;
            let event = socket.queue.front_mut()?;
            if rule.run != run || event.delivered {
                return None;
            }
            event.delivered = true;
            Some(json!({
                "kind":"socket","handler":rule.id.to_string(),
                "ticket":event.ticket.to_string(),"socket":event.data
            }))
        })
    }

    pub fn disposed(&mut self, guid: &str, id: &str) {
        self.rules.retain(|r| r.target != guid);
        // A close event can immediately precede __dispose__. Its listener
        // still needs delivery, but a reply must not revive the channel.
        self.live.retain(|key, s| {
            if s.rules.front().is_some_and(|r| r.target == guid) {
                return false;
            }
            s.rules.retain(|r| r.target != guid);
            if key != id {
                return true;
            }
            if let Some(last) = s
                .queue
                .back_mut()
                .filter(|e| matches!(e.data["kind"].as_str(), Some("close" | "ended")))
            {
                last.data["last"] = json!(true);
                return !s.rules.is_empty();
            }
            false
        });
    }
    fn push(&mut self, id: &str, event: Value) -> Result<()> {
        let size = event.to_string().len();
        let mut slots = 0;
        let mut bytes = size;
        for socket in self.live.values() {
            slots += socket.queue.len();
            bytes += socket.queue.iter().map(|q| q.bytes).sum::<usize>();
        }
        ensure!(
            slots < 512 && bytes <= 8 << 20,
            "too many pending WebSocket messages"
        );
        let s = self.live.get_mut(id).context("WebSocket closed")?;
        s.queue.push_back(Event {
            ticket: Uuid::new_v4(),
            data: event,
            delivered: false,
            bytes: size,
        });
        Ok(())
    }
}

impl State {
    pub(super) fn socket_open(&mut self, source: &str, p: &Value) -> Result<()> {
        let o = self.target(p, "webSocketRoute", "WebSocketRoute")?;
        let id = o.id.clone();
        let route = self.guid(&id, "WebSocketRoute")?.to_owned();
        let sender = &self.objects[source];
        ensure!(
            o.parent == source
                || (sender.kind == "BrowserContext"
                    && self.object(&o.parent, "Page")?.parent == source),
            "foreign WebSocket source"
        );
        let url = text(&o.init, "url")?;
        let parsed = url::Url::parse(url)?;
        ensure!(
            matches!(parsed.scheme(), "ws" | "wss") && parsed.has_host(),
            "invalid WebSocket URL"
        );
        let protocols = o.init["protocols"]
            .as_array()
            .context("missing WebSocket protocols")?;
        ensure!(
            protocols.iter().all(Value::is_string),
            "invalid WebSocket protocol"
        );
        let event = json!({"kind":"open","id":id,"url":url,"protocols":protocols});
        let mut rules = VecDeque::new();
        for target in
            std::iter::once(source).chain((sender.kind == "Page").then_some(sender.parent.as_str()))
        {
            rules.extend(
                self.sockets
                    .rules
                    .iter()
                    .rev()
                    .filter(|r| r.target == target)
                    .cloned(),
            );
        }
        ensure!(
            self.sockets.live.len() < 512 && !self.sockets.live.contains_key(&id),
            "too many or duplicate WebSocket routes"
        );
        let passthrough = rules.is_empty();
        self.sockets.live.insert(
            id.clone(),
            Socket {
                rules,
                connected: passthrough,
                ..Default::default()
            },
        );
        if passthrough {
            self.effects.push((route, "connect", json!({})));
        } else {
            self.sockets.push(&id, event)?;
        }
        Ok(())
    }

    pub(super) fn socket_message(&mut self, guid: &str, method: &str, p: &Value) -> Result<()> {
        let id = self.objects[guid].id.clone();
        let Some(socket) = self.sockets.live.get_mut(&id) else {
            return Ok(());
        };
        let page = matches!(method, "messageFromPage" | "closePage");
        let close = method.starts_with("close");
        let side = if page { "page" } else { "server" };
        let mut event = json!({"id":id,"side":side});
        let key = if close {
            let closed = if page {
                &mut socket.page_closed
            } else {
                &mut socket.server_closed
            };
            if std::mem::replace(closed, true) {
                return Ok(());
            }
            event["kind"] = json!("close");
            for key in ["code", "reason", "wasClean"] {
                if let Some(value) = p.get(key) {
                    event[key] = value.clone()
                }
            }
            if page {
                // A page calling close() can be left in CLOSING until
                // the channel acknowledges the close, even on a mock
                // with no upstream. Acknowledge independently of any
                // listener and ignore a repeated notification from it.
                event["close"] = json!(true);
                self.effects.push(command(guid, &event)?);
                "pageClose"
            } else {
                "serverClose"
            }
        } else {
            let data = text(p, "message")?;
            event["kind"] = json!("message");
            event["message"] = if p["isBase64"] == true {
                json!({"base64":data})
            } else {
                json!(data)
            };
            side
        };
        let last = socket.page_closed && (socket.server_closed || !socket.connected);
        if socket.handlers[key] == true {
            event["last"] = json!(last);
            self.sockets.push(&id, event)?;
        } else {
            // Unhandled directions forward without waiting for a script
            // call. This includes live sockets on an otherwise idle tab.
            if socket.connected
                && !(if page {
                    socket.server_closed
                } else {
                    socket.page_closed
                })
            {
                event["side"] = json!(if page { "server" } else { "page" });
                event["close"] = json!(close);
                self.effects.push(command(guid, &event)?);
            }
            if last {
                if socket.rules.is_empty() {
                    self.sockets.live.remove(&id);
                } else {
                    self.sockets
                        .push(&id, json!({"kind":"ended","id":id,"last":true}))?;
                }
            }
        }
        Ok(())
    }

    // Resolve a reply only against the exact interpreter and registration
    // that received it. An open rejected by a predicate tries the next
    // candidate, and falls back to transparent forwarding after the last.
    fn socket_answer(&mut self, run: Uuid, rule: Uuid, p: &Value) -> Result<Vec<Effect>> {
        let ticket = Uuid::parse_str(text(p, "ticket")?)?;
        let (id, socket) = self
            .sockets
            .live
            .iter_mut()
            .find(|(_, s)| {
                s.rules
                    .front()
                    .is_some_and(|r| r.run == run && r.id == rule)
                    && s.queue
                        .front()
                        .is_some_and(|q| q.ticket == ticket && q.delivered)
            })
            .context("WebSocket ticket expired or belongs to another run")?;
        let id = id.clone();
        let event = socket.queue.front_mut().unwrap();
        let opening = event.data["kind"] == "open";
        let last = event.data["last"] == true;
        let decision = &p["decision"];
        let mut effects = vec![];
        if opening && decision.is_null() {
            socket.rules.pop_front();
            if !socket.rules.is_empty() {
                event.delivered = false;
                event.ticket = Uuid::new_v4();
                return Ok(effects);
            }
            socket.connected = true;
        } else if event.data["kind"] != "ended" {
            ensure!(decision["handlers"].is_object(), "invalid socket handlers");
            socket.handlers = decision["handlers"].clone();
            if opening {
                socket.connected = decision["connect"] == true;
                socket.rules.truncate(1);
            }
        }
        let connect = socket.connected;
        socket.queue.pop_front();
        if last {
            self.sockets.live.remove(&id);
        }
        let Ok(guid) = self.guid(&id, "WebSocketRoute") else {
            return Ok(effects);
        };
        if opening {
            effects.push((
                guid.to_owned(),
                if connect { "connect" } else { "ensureOpened" },
                json!({}),
            ));
        }
        if let Some(actions) = decision["actions"].as_array() {
            ensure!(actions.len() <= 512, "too many queued WebSocket commands");
            for action in actions {
                effects.push(command(guid, action)?);
            }
        }
        Ok(effects)
    }

    fn socket_action(&mut self, run: Uuid, rule: Uuid, p: &Value) -> Result<Vec<Effect>> {
        let id = text(p, "socket")?;
        let guid = self.guid(id, "WebSocketRoute")?.to_owned();
        let socket = self
            .sockets
            .live
            .get_mut(id)
            .filter(|s| {
                s.rules
                    .front()
                    .is_some_and(|r| r.run == run && r.id == rule)
            })
            .context("WebSocket closed or belongs to another script")?;
        let action = &p["command"];
        if let Some(key) = action["listen"].as_str() {
            ensure!(
                matches!(key, "page" | "server" | "pageClose" | "serverClose"),
                "invalid socket listener"
            );
            socket.handlers[key] = json!(true);
            return Ok(vec![]);
        }
        Ok(vec![command(&guid, action)?])
    }

    pub(super) fn release_sockets(&mut self, run: Option<Uuid>, only: Option<Uuid>) -> Vec<Effect> {
        let expired =
            |r: &Rule| run.is_none_or(|id| r.run == id) && only.is_none_or(|id| r.id == id);
        let mut affected = std::collections::HashSet::new();
        self.sockets.rules.retain(|r| {
            if !expired(r) {
                return true;
            }
            affected.insert(r.target.clone());
            false
        });
        let mut closed = Vec::new();
        self.sockets.live.retain(|id, s| {
            if s.rules.front().is_some_and(expired) {
                closed.push((id.clone(), s.connected));
                false
            } else {
                s.rules.retain(|r| !expired(r));
                true
            }
        });
        let mut actions = Vec::new();
        for (id, connected) in closed {
            if let Ok(guid) = self.guid(&id, "WebSocketRoute") {
                // The browser's native WebSocket.close accepts 1000 or
                // application codes only, even when tearing down a rule.
                let close = json!({"code":1000,"reason":"Route disposed","wasClean":true});
                if connected {
                    actions.push((guid.to_owned(), "closeServer", close.clone()))
                }
                actions.push((guid.to_owned(), "closePage", close));
            }
        }
        for target in affected {
            if !self.sockets.rules.iter().any(|r| r.target == target) {
                actions.push(set_patterns(&target, false));
            }
        }
        actions
    }
}

impl PlaywrightBrowser {
    pub(super) async fn socket_command(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let run = run_id(p)?;
        if action == "route-websocket" {
            let (id, kind) = if p["contextWide"] == true {
                (self.scope(tab, p)?, "BrowserContext")
            } else {
                (tab, "Page")
            };
            let rule = Uuid::new_v4();
            let (first, target) = self.rpc.state(|s| -> Result<_> {
                let target = s.guid(id, kind)?.to_owned();
                let rules = &mut s.sockets.rules;
                ensure!(rules.len() < 256, "too many WebSocket rules");
                let first = !rules.iter().any(|r| r.target == target);
                rules.push(Rule {
                    id: rule,
                    run,
                    target: target.clone(),
                });
                Ok((first, target))
            })?;
            if first {
                let (_, method, args) = set_patterns(&target, true);
                if let Err(error) = self.rpc.call(&target, method, args, limit).await {
                    self.rpc.state(|s| s.sockets.rules.retain(|r| r.id != rule));
                    return Err(error);
                }
            }
            return Ok(json!({"identifier":rule.to_string(),"channelSocket":true}));
        }
        let rule = Uuid::parse_str(text(p, "identifier")?)?;
        let target = if action == "unroute-websocket" {
            if p["contextWide"] == true {
                (self.scope(tab, p)?, "BrowserContext")
            } else {
                (tab, "Page")
            }
        } else {
            ("", "")
        };
        let effects = self.rpc.state(|s| -> Result<_> {
            match action {
                "socket-answer" => s.socket_answer(run, rule, p),
                "socket-action" => s.socket_action(run, rule, p),
                _ => {
                    let target = s.guid(target.0, target.1)?;
                    ensure!(
                        s.sockets
                            .rules
                            .iter()
                            .any(|r| r.run == run && r.id == rule && r.target == target),
                        "WebSocket rule expired or belongs to another target"
                    );
                    Ok(s.release_sockets(Some(run), Some(rule)))
                }
            }
        })?;
        for (guid, method, params) in effects {
            let result = self.rpc.call(&guid, method, params, limit).await;
            if !matches!(method, "closePage" | "closeServer") {
                result?;
            }
        }
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(state: &mut State, run: Uuid, target: &str) -> Uuid {
        let id = Uuid::new_v4();
        state.sockets.rules.push(Rule {
            id,
            run,
            target: target.into(),
        });
        id
    }

    fn open(state: &mut State, key: &str) -> Result<()> {
        state.event(json!({"guid":"page","method":"__create__","params":{
            "guid":key,"type":"WebSocketRoute","initializer":{"url":"ws://example.invalid/","protocols":[]}
        }}))?;
        state.socket_open("page", &json!({"webSocketRoute":{"guid":key}}))
    }

    #[test]
    fn predicates_and_cancellation_do_not_transfer_socket_authority() -> Result<()> {
        let mut s = State::default();
        for (parent, guid, kind) in [("", "ctx", "BrowserContext"), ("ctx", "page", "Page")] {
            s.event(json!({"guid":parent,"method":"__create__","params":{
                "guid":guid,"type":kind,"initializer":{}
            }}))?;
        }
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let wide = register(&mut s, b, "ctx");
        let local = register(&mut s, a, "page");
        open(&mut s, "one")?;
        assert!(s.sockets.next(b).is_none());
        let first = s.sockets.next(a).unwrap();
        assert!(s.socket_answer(b, local, &first).is_err());
        assert!(s.socket_answer(a, wide, &first).is_err());
        assert!(s.socket_answer(a, local, &first)?.is_empty());
        let mut retry = s.sockets.next(b).unwrap();
        assert_ne!(first["ticket"], retry["ticket"]);
        assert!(s.socket_answer(b, wide, &first).is_err());
        retry["decision"] = json!({"handlers":{"page":true,"pageClose":true}});
        assert_eq!(s.socket_answer(b, wide, &retry)?[0].1, "ensureOpened");
        assert!(s.socket_answer(b, wide, &retry).is_err());
        let action =
            json!({"socket":first["socket"]["id"],"command":{"side":"page","message":"ok"}});
        assert!(s.socket_action(a, local, &action).is_err());
        open(&mut s, "two")?;
        let second = s.sockets.next(a).unwrap();
        let released = s.release_sockets(Some(a), None);
        assert!(released.iter().any(|r| r.0 == "two" && r.1 == "closePage"));
        assert!(s.socket_answer(a, local, &second).is_err());
        assert_eq!(s.socket_action(b, wide, &action)?[0].0, "one");

        // A close and disposal can arrive before the interpreter has
        // handled the preceding message. Deliver both exactly once.
        s.socket_message("one", "messageFromPage", &json!({"message":"ok"}))?;
        let mut message = s.sockets.next(b).unwrap();
        for _ in 0..2 {
            s.socket_message("one", "closePage", &json!({"code":1000}))?;
        }
        assert_eq!(s.effects.len(), 1);
        assert_eq!(s.effects[0].1, "closePage");
        s.event(json!({"guid":"one","method":"__dispose__"}))?;
        assert!(s.socket_action(b, wide, &action).is_err());
        assert!(s.sockets.next(b).is_none());
        message["decision"] = retry["decision"].clone();
        assert!(s.socket_answer(b, wide, &message)?.is_empty());
        let mut close = s.sockets.next(b).unwrap();
        assert_eq!(close["socket"]["kind"], "close");
        assert_eq!(close["socket"]["last"], true);
        close["decision"] = retry["decision"].clone();
        assert!(s.socket_answer(b, wide, &close)?.is_empty());
        assert!(s.sockets.live.is_empty());
        Ok(())
    }
}
