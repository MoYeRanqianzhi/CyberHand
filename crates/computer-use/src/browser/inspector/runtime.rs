//! Inspector worlds and object lifetimes. Native object names have meaning
//! only in the document which produced them. Remember the world and group
//! for engines whose function, adoption and release calls require them.
use super::{Client, World, fields, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

// Juggler omits type information for primitive values. A missing
// value property denotes undefined, distinct from an explicit null.
// Normalizing at the boundary keeps polling and property handles
// consistent with the other engines.
pub(super) fn primitive(data: &mut Value) {
    if !data.is_object() || data.get("type").is_some() {
        return;
    }
    let kind = match data.get("value") {
        None if data.get("unserializableValue").is_some() => "number",
        None => "undefined",
        Some(Value::Null) => {
            data["subtype"] = json!("null");
            "object"
        }
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        _ => "object",
    };
    data["type"] = json!(kind);
}

impl Client {
    // Unlike an ordinary evaluation, a trusted input listener can be
    // idle for longer than a renderer command timeout. Pass the world's
    // retirement signal down to the native waiter on both transports.
    async fn run_expression(
        &self,
        sid: &str,
        id: i64,
        method: &str,
        params: Value,
        listen: bool,
    ) -> Result<Value> {
        if !listen {
            return self.render(sid, method, params).await;
        }
        let (sender, stop) = tokio::sync::oneshot::channel();
        let target = self.page(sid, |page| {
            ensure!(
                page.worlds.contains_key(&id),
                "Execution context was destroyed."
            );
            page.listeners.insert(id, sender);
            Ok(page.target.clone())
        })?;
        let result = self
            .request(
                super::Scope::Renderer(sid, &target),
                method,
                params,
                Some(stop),
            )
            .await;
        let _ = self.page(sid, |page| {
            // A later pick may already own this document.
            if page.listeners.get(&id).is_some_and(|tx| tx.is_closed()) {
                page.listeners.remove(&id);
            }
            Ok(())
        });
        result
    }

    pub(super) fn world(&self, sid: &str, p: &Value) -> Result<(i64, World, String)> {
        self.page(sid, |page| {
            let mut group = p["objectGroup"].as_str().unwrap_or_default().to_owned();
            // Console objects are borrowed from the journal. Resolve
            // their native IDs in the verified source world without
            // retaining every logged value in the script object table.
            let id = if let Some(id) = p["_consoleWorld"].as_i64() {
                id
            } else if let Some(object) = p["objectId"].as_str() {
                let (world, owner) = page.objects.get(object).context("remote object expired")?;
                if group.is_empty() {
                    group.clone_from(owner)
                }
                *world
            } else if let Some(world) = p["contextId"]
                .as_i64()
                .or_else(|| p["executionContextId"].as_i64())
            {
                world
            } else {
                page.world(&page.native, "")?
            };
            let world = page
                .worlds
                .get(&id)
                .context("Execution context was destroyed.")?
                .clone();
            Ok((id, world, group))
        })
    }

    pub(super) fn remember(&self, sid: &str, id: i64, group: &str, obj: &Value) -> Result<()> {
        if let Some(object) = obj["objectId"].as_str() {
            self.page(sid, |page| {
                ensure!(
                    page.worlds.contains_key(&id),
                    "Execution context was destroyed."
                );
                ensure!(page.objects.len() < 32768, "dispose unused remote objects");
                page.objects
                    .insert(object.to_owned(), (id, group.to_owned()));
                Ok(())
            })?;
        }
        Ok(())
    }
    pub(super) async fn release(&self, sid: &str, world: &Value, object: &str) -> Result<Value> {
        if self.firefox {
            self.render(
                sid,
                "Runtime.disposeObject",
                json!({"executionContextId":world,"objectId":object}),
            )
            .await
        } else {
            self.render(sid, "Runtime.releaseObject", json!({"objectId":object}))
                .await
        }
    }

    pub(super) async fn evaluate(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let (id, world, group) = self.world(sid, p)?;
        let call = method == "Runtime.callFunctionOn";
        let mut reply = if self.firefox {
            let mut params = fields(
                p,
                &[
                    "returnByValue",
                    "userGesture",
                    "expression",
                    "functionDeclaration",
                ],
            );
            params["executionContextId"] = world.raw;
            if call {
                let mut args = p["arguments"].as_array().cloned().unwrap_or_default();
                if let Some(object) = p.get("objectId") {
                    args.insert(0, json!({"objectId":object}));
                    let source = text(p, "functionDeclaration")?;
                    params["functionDeclaration"] = json!(format!(
                        "function(receiver,...args){{return Reflect.apply(({source}\n),receiver,args)}}"
                    ));
                }
                params["args"] = Value::Array(args);
            }
            self.run_expression(
                sid,
                id,
                if call { "Runtime.callFunction" } else { method },
                params,
                p["_listener"] == true,
            )
            .await?
        } else {
            let mut params = fields(
                p,
                &[
                    "returnByValue",
                    "objectId",
                    "expression",
                    "functionDeclaration",
                    "arguments",
                ],
            );
            params["emulateUserGesture"] = json!(p["userGesture"] == true);
            let mut global = None;
            if call {
                params["awaitPromise"] = json!(p["awaitPromise"] == true);
                if !p["objectId"].is_string() {
                    // WebKit's callFunctionOn requires a receiver, even
                    // for a static function. Resolve it in this exact world.
                    let mut global_params = json!({"expression":"globalThis"});
                    if !world.raw.is_null() {
                        global_params["contextId"] = world.raw.clone();
                    }
                    let data = self.render(sid, "Runtime.evaluate", global_params).await?;
                    let object = text(&data["result"], "objectId")?.to_owned();
                    params["objectId"] = json!(object);
                    global = Some(object)
                }
            } else {
                // The WebKit worker inspector has a single implicit
                // global. A page context ID would address another realm.
                if !world.raw.is_null() {
                    params["contextId"] = world.raw.clone();
                }
                if p["awaitPromise"] == true {
                    params["returnByValue"] = json!(false)
                }
            }
            let response = self
                .run_expression(sid, id, method, params, p["_listener"] == true)
                .await;
            if let Some(global) = global {
                let _ = self.release(sid, &world.raw, &global).await;
            }
            let mut data = response?;
            if !call
                && p["awaitPromise"] == true
                && data["wasThrown"] != true
                && let Some(object) = data["result"]["objectId"].as_str()
            {
                let result = if data["result"]["subtype"] == "promise"
                    || data["result"]["className"] == "Promise"
                {
                    Some(
                        self.render(sid, "Runtime.awaitPromise", json!({"promiseObjectId":object,"returnByValue":p["returnByValue"]==true}))
                            .await,
                    )
                } else if p["returnByValue"] == true {
                    Some(
                        self.render(
                            sid,
                            "Runtime.callFunctionOn",
                            json!({"objectId":object,"functionDeclaration":"function(){return this}","returnByValue":true}),
                        )
                        .await,
                    )
                } else {
                    None
                };
                if let Some(result) = result {
                    let _ = self.release(sid, &world.raw, object).await;
                    data = result?;
                }
            }
            if data["wasThrown"] == true {
                data["exceptionDetails"] =
                    json!({"exception":data["result"],"text":data["result"]["value"]})
            }
            data
        };
        if self.firefox
            && let Some(data) = reply.get_mut("result")
        {
            primitive(data);
        }
        self.remember(sid, id, &group, &reply["result"])?;
        if let Some(details) = reply.get_mut("exceptionDetails")
            && details["text"].is_null()
        {
            details["text"] = details["value"].clone()
        }
        Ok(reply)
    }

    pub(super) async fn runtime(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        match method {
            "Page.createIsolatedWorld" => {
                let frame = text(p, "frameId")?;
                let name = text(p, "worldName")?;
                let id = self.page(sid, |page| page.world(frame, name))?;
                Ok(json!({"executionContextId":id}))
            }
            "Page.getLayoutMetrics" => {
                let id = self.page(sid, |page| page.world(&page.native, "CyberHand"))?;
                let data=self.evaluate(sid,"Runtime.evaluate",&json!({"contextId":id,"returnByValue":true,
                    "expression":"({cssLayoutViewport:{pageX:scrollX,pageY:scrollY,clientWidth:innerWidth,clientHeight:innerHeight},cssContentSize:{x:0,y:0,width:Math.max(innerWidth,document.documentElement.scrollWidth),height:Math.max(innerHeight,document.documentElement.scrollHeight)}})"})).await?;
                Ok(data["result"]["value"].clone())
            }
            "Runtime.evaluate" | "Runtime.callFunctionOn" => self.evaluate(sid, method, p).await,
            "Runtime.releaseObjectGroup" => {
                let group = text(p, "objectGroup")?;
                let release = self.page(sid, |page| {
                    let mut release = vec![];
                    page.objects.retain(|key, (id, owner)| {
                        if owner != group {
                            return true;
                        }
                        if let Some(w) = page.worlds.get(id) {
                            release.push((w.raw.clone(), key.clone()))
                        }
                        false
                    });
                    Ok(release)
                })?;
                for (world, key) in release {
                    let _ = self.release(sid, &world, &key).await;
                }
                Ok(json!({}))
            }
            "Runtime.releaseObject" => {
                let object = text(p, "objectId")?;
                let (_, world, _) = self.world(sid, p)?;
                self.page(sid, |page| Ok(page.objects.remove(object)))?;
                self.release(sid, &world.raw, object).await
            }
            "Runtime.getProperties" => {
                let (id, world, group) = self.world(sid, p)?;
                let mut data = if self.firefox {
                    self.render(
                        sid,
                        "Runtime.getObjectProperties",
                        json!({"objectId":p["objectId"],"executionContextId":world.raw}),
                    )
                    .await?
                } else {
                    self.render(sid, method, fields(p, &["objectId", "ownProperties"]))
                        .await?
                };
                for entry in data["properties"].as_array_mut().into_iter().flatten() {
                    if self.firefox {
                        primitive(&mut entry["value"]);
                        entry["enumerable"] = json!(true)
                    }
                    self.remember(sid, id, &group, &entry["value"])?;
                }
                Ok(json!({"result":data["properties"].take()}))
            }
            _ => bail!(
                "{} does not support {method}",
                if self.firefox { "Firefox" } else { "WebKit" }
            ),
        }
    }
}
