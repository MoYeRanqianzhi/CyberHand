//! Page-to-script calls use a browser-assigned execution context and a
//! single-use host ticket. The document can supply values to its exposed
//! function, never a controller, target, command, or continuation token.
use super::{
    Browser,
    actions::text,
    callbacks::run_id,
    events::{Effect, State},
    value,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::VecDeque;
use uuid::Uuid;

pub(super) struct Binding {
    pub run: Uuid,
    pub name: String,
    key: String,
    hidden: bool,
    // A function passed to evaluate belongs to the current page
    // document. An initialization callback spans future navigations.
    pub document: bool,
    socket: bool,
    wide: bool,
}

impl Binding {
    pub fn new(p: &Value, id: Uuid) -> Result<Self> {
        let socket = p["action"] == "route-websocket";
        let hidden = !socket && p["noGlobal"] == true;
        let name = if socket {
            // Also scope late socket actions inside a shared document.
            // The renderer's own socket ID is only unique within a rule.
            id.to_string()
        } else if hidden && p["name"].is_null() {
            Uuid::new_v4().to_string()
        } else {
            text(p, "name")?.to_owned()
        };
        ensure!(
            !name.is_empty() && name.len() <= 1024,
            "invalid binding name"
        );
        Ok(Self {
            run: run_id(p)?,
            name,
            hidden,
            document: hidden && p["document"] == true && p["contextWide"] != true,
            socket,
            wide: p["contextWide"] == true,
            key: format!("__ch_{}", Uuid::new_v4().simple()),
        })
    }
    pub fn source(&self, channel: bool) -> String {
        format!(
            "({})({},{},({}),({}),({}),{},{},({}))",
            include_str!("binding.js"),
            json!(self.name),
            json!(self.key),
            include_str!("return.js"),
            include_str!("argument.js"),
            if self.socket {
                include_str!("websocket.js")
            } else {
                "null"
            },
            self.wide,
            if channel && self.socket {
                "'socket'"
            } else if channel {
                "true"
            } else {
                "false"
            },
            if self.hidden {
                include_str!("server/binding.js")
            } else {
                "null"
            }
        )
    }
    pub fn params(&self) -> Value {
        json!({"name":self.key})
    }
    pub fn cleanup(&self, s: &State, session: &str, effects: &mut Vec<Effect>) {
        if let Some(t) = s.find(session) {
            effects.push((session.to_owned(), "Runtime.removeBinding", self.params()));
            for world in t.worlds.values() {
                effects.push((session.to_owned(),"Runtime.callFunctionOn",json!({
                    "executionContextId":world,"functionDeclaration":"function(key){globalThis[key]?.dispose?.()}",
                    "arguments":[{"value":self.key}],"returnByValue":true
                })));
            }
        }
    }
}

struct Pending {
    run: Uuid,
    registration: Uuid,
    session: String,
    world: i64,
    key: String,
    call: u64,
    ticket: Uuid,
    data: Option<Value>,
    bytes: usize,
}

impl Pending {
    fn reply(&self, data: &Value, error: &Value) -> Effect {
        (
            self.session.clone(),
            "Runtime.callFunctionOn",
            json!({
                "executionContextId":self.world,"returnByValue":true,
                "functionDeclaration":"function(key,id,data,error){globalThis[key]?.receive?.(id,data,error)}",
                "arguments":[{"value":self.key},{"value":self.call},{"value":data},{"value":error}]
            }),
        )
    }
}

#[derive(Default)]
pub(super) struct Calls(VecDeque<Pending>);
impl Calls {
    pub fn waiting(&self, run: Uuid) -> bool {
        self.0
            .iter()
            .any(|item| item.run == run && item.data.is_some())
    }
    pub fn take(&mut self, run: Uuid) -> Option<Value> {
        self.0
            .iter_mut()
            .find(|item| item.run == run && item.data.is_some())?
            .data
            .take()
    }
    // Channel socket actions may arrive after the opening call has
    // returned. Only the browser supplies this execution address.
    pub fn take_channel(&mut self, run: Uuid) -> Option<Value> {
        let item = self
            .0
            .iter_mut()
            .find(|item| item.run == run && item.data.is_some())?;
        let mut data = item.data.take()?;
        data["session"] = json!(item.session);
        data["world"] = json!(item.world);
        Some(data)
    }
    pub fn destroyed(&mut self, session: &str, world: Option<i64>) {
        self.0
            .retain(|v| v.session != session || world.is_some_and(|w| v.world != w));
    }
    pub fn remove(&mut self, id: Uuid) {
        self.0.retain(|v| v.registration != id)
    }
}

impl State {
    pub fn binding_called(&mut self, session: &str, p: &Value) -> Vec<Effect> {
        let Some(target) = self.find(session) else {
            return vec![];
        };
        let Some(tab) = self.page_owner(session) else {
            return vec![];
        };
        let Some((frame, &world)) = target
            .worlds
            .iter()
            .find(|(_, w)| p["executionContextId"] == **w)
        else {
            return vec![];
        };
        let Some((reg, binding)) = self.scripts.iter().find_map(|r| {
            let b = r.binding.as_ref()?;
            (p["name"] == b.key && r.applies(target, &tab)).then_some((r, b))
        }) else {
            return vec![];
        };
        let Some(payload) = p["payload"].as_str() else {
            return vec![];
        };
        // Only ordinary sub-megabyte payloads enter the JSON decoder.
        // Never put arguments (which may include secrets) in the journal.
        if payload.len() > 1 << 20 {
            return vec![];
        }
        let Ok((call, args)) = serde_json::from_str::<(u64, Value)>(payload) else {
            return vec![];
        };
        let ticket = Uuid::new_v4();
        let mut pending = Pending {
            run: binding.run,
            registration: reg.id,
            session: session.into(),
            world,
            key: binding.key.clone(),
            call,
            ticket,
            data: None,
            bytes: payload.len(),
        };
        if self.calls.0.len() >= 64
            || self.calls.0.iter().map(|c| c.bytes).sum::<usize>() + payload.len() > 4 << 20
        {
            return vec![pending.reply(&Value::Null, &json!("Binding queue is full"))];
        }
        pending.data = Some(
            json!({"handler":reg.id.to_string(),"ticket":ticket.to_string(),
            "tab":tab,"frame":frame,"context":target.info.context,"args":args}),
        );
        self.calls.0.push_back(pending);
        vec![]
    }
}

impl Browser {
    pub(super) fn binding_reply(&self, p: &Value) -> Result<Effect> {
        let run = run_id(p)?;
        let ticket = Uuid::parse_str(text(p, "ticket")?)?;
        self.wire
            .state(|s| {
                let index = s
                    .calls
                    .0
                    .iter()
                    .position(|v| v.run == run && v.ticket == ticket && v.data.is_none())?;
                Some(s.calls.0.remove(index)?.reply(&p["arg"], &p["error"]))
            })
            .context("binding document or ticket expired")
    }
    pub(super) async fn answer_binding(&self, p: &Value) -> Result<Value> {
        let (sid, method, params) = self.binding_reply(p)?;
        value(self.wire.call(&sid, method, params).await?)?;
        Ok(Value::Null)
    }
}
