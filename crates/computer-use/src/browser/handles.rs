//! Remote objects remain in their original renderer and execution world.
//! Scripts only see random capabilities. A DOM operation resolves the
//! original backend node rather than executing the original selector again.
use super::{
    Page,
    actions::{target, text},
    events::Effect,
    value,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Element {
    None,
    Known(u64),
    // A console event is delivered while the transport processes the
    // browser's reply. Resolve the backend node on first use, never by
    // waiting for another protocol reply inside that reader.
    Console,
}

#[derive(Clone)]
pub(super) struct Remote {
    run: Uuid,
    world: i64,
    pub argument: Value,
    element: Element,
    // Console objects belong to the renderer's console group. Separate
    // script capabilities can borrow the same object without one
    // observer's dispose invalidating another observer's reference.
    borrowed: bool,
}

#[derive(Default)]
pub(super) struct Handles {
    objects: HashMap<Uuid, Remote>,
    // One instance per interpreter, world and registration. Using a
    // remote reference keeps mutable factory state out of page globals.
    engines: HashMap<(Uuid, i64, String), Value>,
    groups: HashSet<Uuid>,
}

impl Handles {
    pub(super) fn console(
        &mut self,
        run: Uuid,
        world: i64,
        frame: Option<&str>,
        args: &[Value],
    ) -> Vec<Value> {
        if self.objects.len() + args.len() > 4096 {
            return vec![];
        }
        args.iter()
            .map(|data| {
                let id = Uuid::new_v4();
                let node = data["type"] == "node" && data["objectId"].is_string();
                let remote = Remote {
                    run,
                    world,
                    argument: argument(data),
                    element: if node { Element::Console } else { Element::None },
                    borrowed: true,
                };
                self.objects.insert(id, remote);
                let preview = data.get("unserializableValue").or_else(||data.get("value"))
                    .filter(|v|v.to_string().len()<=256);
                json!({"id":id.to_string(),"element":node,"frameId":frame,"type":data["type"],"preview":preview})
            })
            .collect()
    }

    pub fn clear(&mut self, world: Option<i64>) {
        self.engines
            .retain(|(_, w, _), _| world.is_some_and(|id| *w != id));
        self.objects
            .retain(|_, r| world.is_some_and(|w| r.world != w))
    }
    pub fn release(&mut self, session: &str, run: Option<Uuid>) -> Vec<Effect> {
        self.engines
            .retain(|(owner, _, _), _| run.is_some_and(|id| *owner != id));
        self.objects
            .retain(|_, r| run.is_some_and(|id| r.run != id));
        let mut commands = Vec::new();
        self.groups.retain(|id| {
            if run.is_some_and(|owner| owner != *id) {
                return true;
            }
            commands.push((
                session.to_owned(),
                "Runtime.releaseObjectGroup",
                json!({"objectGroup":id.to_string()}),
            ));
            false
        });
        commands
    }
}

// An argument is either a reference or a protocol scalar. Undefined
// intentionally carries no value field.
pub(super) fn argument(data: &Value) -> Value {
    let mut arg = json!({});
    for key in ["objectId", "unserializableValue", "value"] {
        if let Some(value) = data.get(key) {
            arg[key] = value.clone();
        }
    }
    arg
}

impl Page<'_> {
    pub(super) async fn selector_engine(
        &self,
        world: i64,
        name: &str,
        source: &super::locator::SelectorSource,
    ) -> Result<Value> {
        let run = self
            .run
            .context("selector engines require a running script")?;
        let key = (run, world, name.to_owned());
        if let Some(arg) = self.attached(|t| t.handles.engines.get(&key).cloned())? {
            return Ok(arg);
        }
        self.register_group(run)?;
        ensure!(
            self.attached(|t| t.handles.engines.len())? < 512,
            "too many selector engines in this tab"
        );
        // Only the explicitly registered script is executable. The
        // selector body is always a separate argument to the query.
        let code = source.code.trim().trim_end_matches(';');
        let factory = format!(
            "function(){{const engine=({code}\n); return typeof engine==='function'?engine():engine}}"
        );
        let reply = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world, "functionDeclaration":factory,
                    "objectGroup":run.to_string(),"returnByValue":false,"awaitPromise":true
                }),
            )
            .await?;
        if reply.get("exceptionDetails").is_some() {
            return value(reply);
        }
        let data = &reply["result"];
        ensure!(
            data["objectId"].is_string(),
            "selector factory must return an object"
        );
        let arg = argument(data);
        self.browser.wire.state(|s| {
            if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                t.handles.engines.insert(key, arg.clone());
            }
        });
        Ok(arg)
    }

    fn owned_remote(&self, id: &str) -> Result<Remote> {
        let id = Uuid::parse_str(id)?;
        self.attached(|t| t.handles.objects.get(&id).cloned())?
            .filter(|r| Some(r.run) == self.run)
            .context("handle disposed, document changed or wrong page")
    }

    pub(super) async fn remote(&self, id: &str) -> Result<Remote> {
        let remote = self.owned_remote(id)?;
        ensure!(
            self.world(true).await? == remote.world,
            "handle belongs to a different frame"
        );
        Ok(remote)
    }

    async fn node_backend(&self, object: &Value, borrowed: Option<i64>) -> Result<Option<u64>> {
        let mut p = json!({"objectId":object, "depth":0});
        if self.browser.inspector()
            && let Some(world) = borrowed
        {
            p["_consoleWorld"] = json!(world);
        }
        let description = self.call("DOM.describeNode", p).await?;
        let node = &description["node"];
        Ok(if node["nodeType"] == 1 {
            node["backendNodeId"].as_u64()
        } else {
            None
        })
    }

    pub(super) async fn element_backend(&self, remote: &Remote) -> Result<Option<u64>> {
        match remote.element {
            Element::None => Ok(None),
            Element::Known(id) => Ok(Some(id)),
            Element::Console => {
                self.node_backend(&remote.argument["objectId"], Some(remote.world))
                    .await
            }
        }
    }

    async fn remember_remote(&self, run: Uuid, world: i64, data: &Value) -> Result<Value> {
        let id = Uuid::new_v4();
        let argument = argument(data);
        let backend = if data["subtype"] == "node" {
            self.node_backend(&data["objectId"], None).await?
        } else {
            None
        };
        self.browser.wire.state(|s| -> Result<_> {
            let t = s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session)
                .context("page closed")?;
            ensure!(
                t.worlds.values().any(|&n| n == world),
                "handle document destroyed"
            );
            ensure!(t.handles.objects.len() < 4096, "dispose unused handles");
            t.handles.objects.insert(
                id,
                Remote {
                    run,
                    world,
                    element: backend.map_or(Element::None, Element::Known),
                    argument,
                    borrowed: false,
                },
            );
            Ok(())
        })?;
        Ok(
            json!({"id":id.to_string(),"frameId":self.frame,"element":backend.is_some(),"type":data.get("subtype").unwrap_or(&data["type"]),
            "preview":data.get("unserializableValue").or_else(||data.get("value")).filter(|v|v.to_string().len()<=256)}),
        )
    }

    pub(super) async fn resolve_backend(
        &self,
        backend: &Value,
        world: i64,
        group: &str,
    ) -> Result<Value> {
        let object = self
            .call(
                "DOM.resolveNode",
                json!({"backendNodeId":backend,"executionContextId":world,"objectGroup":group}),
            )
            .await?;
        Ok(object["object"].clone())
    }

    fn register_group(&self, run: Uuid) -> Result<()> {
        self.browser.wire.state(|s| {
            let t = s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session)
                .context("page closed")?;
            ensure!(
                t.handles.groups.len() < 128 || t.handles.groups.contains(&run),
                "too many handle owners"
            );
            t.handles.groups.insert(run);
            Ok(())
        })
    }

    pub(super) async fn handle(&self, action: &str, p: &Value) -> Result<Value> {
        let run = self.run.context("handles require a running script")?;
        // Keep property names in the encoded argument graph. Both
        // protocol clients and embedded scripts use the same object
        // ownership checks, world selection and result serializer.
        let operation;
        let (action, p) = if matches!(action, "handle-property" | "handle-json") {
            let property = action == "handle-property";
            let arg = if property {
                json!(["value", text(p, "name")?])
            } else {
                json!(["undefined"])
            };
            operation = json!({"code":"(obj,key)=>key===undefined?obj:obj[key]",
                "handle":text(p,"handle")?,"arg":arg,"remote":property});
            ("handle-eval", &operation)
        } else {
            (action, p)
        };
        // A locator predicate returns no handle. Release the node and
        // any result object immediately, even after a rejected promise or
        // cancellation. Page waits still transfer their successful handle.
        let probe = action == "handle-wait" && p.get("target").is_some();
        let local = probe.then(|| super::locator::Group {
            page: self,
            name: Uuid::new_v4().to_string(),
        });
        let group = local
            .as_ref()
            .map_or_else(|| run.to_string(), |g| g.name.clone());
        if action == "handle-dispose" {
            let id = Uuid::parse_str(text(p, "handle")?)?;
            let entry = self.browser.wire.state(|s| {
                let handles = &mut s
                    .targets
                    .iter_mut()
                    .find(|t| t.session == self.session)?
                    .handles;
                if handles.objects.get(&id)?.run != run {
                    return None;
                }
                handles.objects.remove(&id)
            });
            if let Some(r) = entry
                && !r.borrowed
                && let Some(object) = r.argument.get("objectId")
            {
                self.call("Runtime.releaseObject", json!({"objectId":object}))
                    .await?;
            }
            return Ok(Value::Null);
        }
        let world = self.world(true).await?;
        self.register_group(run)?;
        let owner = if p.get("handle").is_some() {
            Some(self.remote(text(p, "handle")?).await?)
        } else {
            None
        };
        if action == "handle-chooser" {
            let node = self.chooser_node(p)?;
            let object = self
                .resolve_backend(&node["backendNodeId"], world, &group)
                .await?;
            return self.remember_remote(run, world, &object).await;
        }
        if action == "handle-frame-owner" {
            let backend = self.owner_backend(text(p, "child")?).await?;
            let object = self.resolve_backend(&backend, world, &group).await?;
            return self.remember_remote(run, world, &object).await;
        }
        if action == "handle-properties" {
            let remote = owner.context("expected object handle")?;
            let mut values = Vec::new();
            if let Some(id) = remote.argument.get("objectId") {
                let mut params =
                    json!({"objectId":id,"ownProperties":true,"generatePreview":false});
                if self.browser.inspector() && remote.borrowed {
                    params["_consoleWorld"] = json!(world);
                    params["objectGroup"] = json!(group);
                }
                let list = self.call("Runtime.getProperties", params).await?;
                for pair in list["result"].as_array().context("expected properties")? {
                    if pair["enumerable"] != true || pair.get("value").is_none() {
                        continue;
                    }
                    let data = self.remember_remote(run, world, &pair["value"]).await?;
                    values.push(json!([pair["name"], data]));
                }
            }
            return Ok(Value::Array(values));
        }
        if matches!(action, "handle-node" | "handle-nodes") {
            let locator = target(p)?;
            if action == "handle-node" {
                // The selector returns the same node whose visibility
                // was tested. A separate count or visibility probe could
                // let a replacement satisfy only half the operation.
                let node = self.resolve(&locator, "node", p).await?;
                if node.get("retry").is_some() {
                    return Ok(Value::Null);
                }
                let object = self
                    .resolve_backend(&node["backendNodeId"], world, &group)
                    .await?;
                return self.remember_remote(run, world, &object).await;
            }
            let mut list = Vec::new();
            for backend in self
                .query(&locator, "nodes", p.clone())
                .await?
                .as_array()
                .context("expected nodes")?
            {
                let object = self.resolve_backend(backend, world, &group).await?;
                list.push(self.remember_remote(run, world, &object).await?);
            }
            return Ok(Value::Array(list));
        }
        ensure!(
            matches!(action, "handle-eval" | "handle-wait"),
            "unknown handle operation"
        );
        let mut args = vec![json!({"value":p["arg"]})];
        // A DOM element passed as an argument can be represented in a
        // sibling world within this renderer. Leave the original handle
        // untouched. The temporary wrappers live only through this call.
        // Receivers and ordinary JS objects still require the exact world.
        let mut adopted = None;
        for token in p["handles"].as_array().into_iter().flatten() {
            let remote = self.owned_remote(token.as_str().context("expected handle token")?)?;
            if remote.world == world {
                args.push(remote.argument);
                continue;
            }
            let backend = self
                .element_backend(&remote)
                .await?
                .context("handle belongs to a different frame")?;
            let temporary = adopted.get_or_insert_with(|| super::locator::Group {
                page: self,
                name: Uuid::new_v4().to_string(),
            });
            let mut params = json!({"backendNodeId":backend,"executionContextId":world,"objectGroup":temporary.name});
            if self.browser.inspector() {
                params["adoptArgument"] = json!(true);
            }
            let node = self.call("DOM.resolveNode", params).await?;
            let id =
                text(&node["object"], "objectId").context("cannot adopt element in this frame")?;
            args.push(json!({"objectId":id}));
        }
        let refs = args.len() - 1;
        let prefix = if let Some(remote) = owner {
            args.push(remote.argument);
            "rest[refs],"
        } else if p.get("target").is_some() {
            let locator = target(p)?;
            if p["all"] == true {
                for backend in self
                    .query(&locator, "nodes", p.clone())
                    .await?
                    .as_array()
                    .context("expected nodes")?
                {
                    let node = self.resolve_backend(backend, world, &group).await?;
                    args.push(json!({"objectId":node["objectId"]}));
                }
                "rest.slice(refs),"
            } else {
                let node = if probe {
                    let node = self.resolve(&locator, "node", &json!({})).await?;
                    if node.get("retry").is_some() {
                        return Ok(json!(false));
                    }
                    node
                } else {
                    self.query(&locator, "node", p.clone()).await?
                };
                let object = self
                    .resolve_backend(&node["backendNodeId"], world, &group)
                    .await?;
                args.push(json!({"objectId":object["objectId"]}));
                "rest[refs],"
            }
        } else if p["all"] == true {
            // A missing frame owner has no nodes to adopt. Preserve
            // the callback's ordinary argument in the second slot.
            "[],"
        } else {
            ""
        };
        // Only the supplied function is source. Property names, values
        // and handles are always separate protocol arguments, including
        // when values contain quotes or reference an earlier object.
        let code = text(p, "code")?;
        let expression = p["expression"] == true;
        let remote = p["remote"] == true || action == "handle-wait";
        // Firefox suppresses page microtasks when JavaScript is disabled.
        // Its inspector can still unwrap a fulfilled promise directly.
        // Let it do so before invoking the synchronous value encoder.
        let disabled = self.browser.wire.state(|s| {
            s.engine == super::Engine::Firefox
                && s.find(&self.session)
                    .and_then(|page| s.defaults.get(&page.info.context))
                    .is_some_and(super::context::Defaults::scripts_disabled)
        });
        let raw = remote || disabled || expression;
        let (method, params) = if expression {
            // Script text has its own completion value, global declaration
            // scope and sourceURL. Wrapping it as a return expression
            // breaks multi-statement, comment-only and debugger scripts.
            (
                "Runtime.evaluate",
                json!({"contextId":world,"expression":code,"awaitPromise":true,
                "userGesture":true,"returnByValue":false,"objectGroup":group}),
            )
        } else {
            let call = format!("({code}\n)({prefix}arg)");
            let output = if raw {
                format!("return {call}")
            } else {
                format!(
                    "const result=await {call}; return ({})(result)",
                    include_str!("return.js")
                )
            };
            let asynchronous = if raw { "" } else { "async " };
            let bindings = if let Some(names) = p.get("evaluationBindings") {
                self.browser
                    .wire
                    .state(|s| s.evaluation_source(&self.session, run, names))?
            } else {
                String::new()
            };
            let source = format!(
                "{asynchronous}function(input,...rest){{ {bindings}const refs={refs}; const arg=({})(input,rest); {output}; }}",
                include_str!("argument.js"),
            );
            (
                "Runtime.callFunctionOn",
                json!({"executionContextId":world,"functionDeclaration":source,"arguments":args,
                "awaitPromise":true,"userGesture":true,"returnByValue":!raw,"objectGroup":group}),
            )
        };
        if action == "handle-wait" {
            return Box::pin(self.poll_function(p, run, world, method, params)).await;
        }
        let response = self.call(method, params).await?;
        if raw && !remote && response.get("exceptionDetails").is_none() {
            let data = &response["result"];
            let result = self
                .call(
                    "Runtime.callFunctionOn",
                    json!({
                        "executionContextId":world,"functionDeclaration":include_str!("return.js"),
                        "arguments":[argument(data)],"returnByValue":true,"objectGroup":group
                    }),
                )
                .await;
            if let Some(object) = data.get("objectId") {
                self.browser.wire.release(
                    &self.session,
                    "Runtime.releaseObject",
                    json!({"objectId":object}),
                );
            }
            return value(result?);
        }
        if !remote || response.get("exceptionDetails").is_some() {
            return value(response);
        }
        let data = &response["result"];
        if data.get("type").is_none() {
            bail!("missing evaluation result")
        }
        self.remember_remote(run, world, data).await
    }

    // Keep the scheduling loop in Rust. Abandoning a pending wait drops
    // its timer and cannot start another invocation in the renderer. A
    // navigation can destroy the world even while a predicate is awaiting
    // a promise that will never settle in the old document.
    async fn poll_function(
        &self,
        p: &Value,
        run: Uuid,
        world: i64,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        const NEXT_FRAME: &str = r#"function(){
            return new Promise(done=>{
                const id=requestAnimationFrame(()=>{clearTimeout(timer);done()})
                const timer=setTimeout(()=>{cancelAnimationFrame(id);done()},100)
            })
        }"#;
        let wire = &self.browser.wire;
        let destroyed = wire.wait(|s| {
            let current = s
                .find(&self.session)
                .is_some_and(|t| t.worlds.values().any(|id| *id == world));
            (!current).then_some(())
        });
        let polling = async {
            let mut animation = None;
            loop {
                let result = wire
                    .wait_call(&self.session, method, params.clone())
                    .await?;
                if result.get("exceptionDetails").is_some() {
                    return value(result);
                }
                let data = &result["result"];
                ensure!(data.get("type").is_some(), "missing evaluation result");
                let v = &data["value"];
                let pending = data["type"] == "undefined"
                    || data["subtype"] == "null"
                    || v == false
                    || v == ""
                    || v.as_f64() == Some(0.)
                    || matches!(
                        data["unserializableValue"].as_str(),
                        Some("NaN" | "-0" | "0n")
                    );
                if p.get("target").is_some() {
                    return Ok(json!(!pending));
                }
                if !pending {
                    return self.remember_remote(run, world, data).await;
                }
                if let Some(interval) = p["polling"].as_f64() {
                    tokio::time::sleep(std::time::Duration::from_millis(interval.ceil() as u64))
                        .await;
                } else {
                    // Prefer real animation frames in the utility world.
                    // A headless renderer may suspend them even while
                    // document timers run. Cancel the pending callback
                    // before resampling a predicate in a suspended view.
                    let id = match animation {
                        Some(id) => id,
                        None => {
                            let id = self.world(false).await?;
                            animation = Some(id);
                            id
                        }
                    };
                    let request = json!({
                        "executionContextId":id,"awaitPromise":true,"returnByValue":true,
                        "functionDeclaration":NEXT_FRAME
                    });
                    let frame = wire
                        .wait_call(&self.session, "Runtime.callFunctionOn", request)
                        .await?;
                    value(frame)?;
                }
            }
        };
        tokio::select! {
            biased;
            result=destroyed=>{result?;bail!("Execution context was destroyed.")},
            result=polling=>result,
        }
    }
}
