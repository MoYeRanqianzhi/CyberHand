//! The pipe protocols can adopt DOM objects across worlds, but they do
//! not provide CDP backend node numbers. Keep one weak identity table
//! per isolated document. The high bits select a live world and the low
//! bits name the exact node. Never resolve a stale ID by selector.
use super::{Client, World, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const DESCRIBE: &str = concat!(
    "function(node){",
    include_str!("nodes.js"),
    "\nreturn {id:registry().id(node),nodeType:node.nodeType,multiple:!!node.multiple}}"
);
const RESOLVE: &str = concat!(
    "function(key){",
    include_str!("nodes.js"),
    "\nreturn registry().resolve(key)}"
);

fn backend(world: i64, local: &Value) -> Result<u64> {
    let local = local
        .as_u64()
        .filter(|v| *v <= u32::MAX.into())
        .context("invalid node number")?;
    Ok(((world as u64) << 32) | local)
}

impl Client {
    async fn adopt(
        &self,
        sid: &str,
        world: &World,
        object: Option<&str>,
        frame: &str,
    ) -> Result<Value> {
        let frame = self.page(sid, |page| Ok(page.raw_frame(frame)?.to_string()))?;
        let mut options = json!({"executionContextId":world.raw});
        if let Some(object) = object {
            options["objectId"] = json!(object)
        }
        if self.firefox || object.is_none() {
            options["frameId"] = json!(frame)
        }
        let result = self
            .render(
                sid,
                if self.firefox {
                    "Page.adoptNode"
                } else {
                    "DOM.resolveNode"
                },
                options,
            )
            .await?;
        let obj = &result[if self.firefox {
            "remoteObject"
        } else {
            "object"
        }];
        ensure!(obj["objectId"].is_string(), "stale element reference");
        Ok(obj.clone())
    }

    fn isolated(&self, sid: &str, frame: &str) -> Result<(i64, World)> {
        self.page(sid, |page| {
            let id = page.world(frame, "CyberHand")?;
            Ok((id, page.worlds[&id].clone()))
        })
    }

    async fn identity(&self, sid: &str, id: i64, object: &str) -> Result<Value> {
        let reply = self
            .evaluate(
                sid,
                "Runtime.callFunctionOn",
                &json!({
                    "executionContextId":id,"functionDeclaration":DESCRIBE,"returnByValue":true,
                    "arguments":[{"objectId":object}]
                }),
            )
            .await?;
        let mut info = super::super::value(reply)?;
        info["backendNodeId"] = json!(backend(id, &info["id"])?);
        Ok(info)
    }

    async fn describe(&self, sid: &str, p: &Value) -> Result<Value> {
        let (from, source, _) = self.world(sid, p)?;
        let (id, isolated) = self.isolated(sid, &source.frame)?;
        let object = text(p, "objectId")?;
        let raw = self.page(sid, |page| Ok(page.raw_frame(&source.frame)?.to_owned()))?;
        let frame = if self.firefox {
            self.render(
                sid,
                "Page.describeNode",
                json!({"frameId":raw,"objectId":object}),
            )
            .await?
        } else {
            self.render(sid, "DOM.describeNode", json!({"objectId":object}))
                .await?
        };
        let mut info = if from == id {
            self.identity(sid, id, object).await?
        } else {
            let adopted = self
                .adopt(sid, &isolated, Some(object), &source.frame)
                .await?;
            let key = text(&adopted, "objectId")?;
            let result = self.identity(sid, id, key).await;
            let _ = self.release(sid, &isolated.raw, key).await;
            result?
        };
        info["frameId"] = frame["contentFrameId"].clone();
        Ok(json!({"node":info}))
    }

    async fn resolve(&self, sid: &str, p: &Value) -> Result<Value> {
        let key = p["backendNodeId"]
            .as_u64()
            .context("missing node identity")?;
        let original = (key >> 32) as i64;
        let world = self.page(sid, |page| {
            page.worlds
                .get(&original)
                .cloned()
                .context("stale element reference")
        })?;
        let target = p["executionContextId"].as_i64().unwrap_or(original);
        let group = p["objectGroup"].as_str().unwrap_or_default();
        let result = self
            .evaluate(
                sid,
                "Runtime.callFunctionOn",
                &json!({
                    "executionContextId":original,"functionDeclaration":RESOLVE,
                    "arguments":[{"value":key as u32}],"objectGroup":group
                }),
            )
            .await?;
        let object = &result["result"];
        ensure!(object["subtype"] == "node", "stale element reference");
        if target == original {
            return Ok(json!({"object":object}));
        }
        let destination = self.page(sid, |page| {
            page.worlds
                .get(&target)
                .cloned()
                .context("frame has no active document")
        })?;
        ensure!(
            // An evaluation argument was validated against the run and
            // renderer before looking up either world in this session.
            destination.frame == world.frame || p["adoptArgument"] == true,
            "node belongs to a different frame"
        );
        let obj = self
            .adopt(
                sid,
                &destination,
                Some(text(object, "objectId")?),
                &world.frame,
            )
            .await?;
        self.remember(sid, target, group, &obj)?;
        Ok(json!({"object":obj}))
    }

    async fn frame_owner(&self, sid: &str, p: &Value) -> Result<Value> {
        let frame = text(p, "frameId")?;
        let parent = self.page(sid, |page| {
            let child = page.frames.get(frame).context("frame detached")?;
            Ok(text(child, "parentId")?.to_owned())
        })?;
        let (id, world) = self.isolated(sid, &parent)?;
        let object = self.adopt(sid, &world, None, frame).await?;
        let key = text(&object, "objectId")?;
        let result = self.identity(sid, id, key).await;
        let _ = self.release(sid, &world.raw, key).await;
        result
    }

    async fn set_files(&self, sid: &str, p: &Value) -> Result<Value> {
        let options = if p["objectId"].is_string() {
            p.clone()
        } else {
            self.resolve(sid, p).await?["object"].clone()
        };
        let object = text(&options, "objectId")?;
        let (_, world, _) = self.world(sid, &options)?;
        let result = if self.firefox {
            let raw = self.page(sid, |page| Ok(page.raw_frame(&world.frame)?.to_owned()))?;
            self.render(
                sid,
                "Page.setFileInputFiles",
                json!({"frameId":raw,"objectId":object,"files":p["files"]}),
            )
            .await
        } else {
            self.root(
                "Playwright.grantFileReadAccess",
                json!({"pageProxyId":sid,"paths":p["files"]}),
            )
            .await?;
            self.render(
                sid,
                "DOM.setInputFiles",
                json!({"objectId":object,"paths":p["files"]}),
            )
            .await
        };
        if !p["objectId"].is_string() {
            self.page(sid, |page| Ok(page.objects.remove(object)))?;
            let _ = self.release(sid, &world.raw, object).await;
        }
        result
    }

    async fn semantic_tree(&self, sid: &str, p: &Value) -> Result<Value> {
        let (id, _) = self.isolated(sid, text(p, "frameId")?)?;
        const COLLECT: &str = concat!(
            "function(boxes){",
            include_str!("nodes.js"),
            "\n",
            include_str!("snapshot.js"),
            "\nconst query=",
            include_str!("../selectors.js"),
            "\nreturn snapshot(query([], 'semantics', {}), boxes)}"
        );
        let result = self
            .evaluate(
                sid,
                "Runtime.callFunctionOn",
                &json!({
                    "executionContextId":id,"functionDeclaration":COLLECT,"returnByValue":true,
                    "arguments":[{"value":p["boxes"]==true}]
                }),
            )
            .await?;
        let mut data = super::super::value(result)?;
        let rows = data["nodes"]
            .as_array_mut()
            .context("missing inspector snapshot")?;
        let mut nodes = Vec::<Value>::with_capacity(rows.len());
        for (index, row) in rows.iter_mut().enumerate() {
            let key = index.to_string();
            if let Some(parent) = row["parent"].as_u64() {
                let node = nodes
                    .get_mut(parent as usize)
                    .context("invalid inspector snapshot")?;
                node["childIds"].as_array_mut().unwrap().push(json!(key))
            }
            let props = row["states"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, state)| json!({"name":name,"value":{"value":state}}))
                .collect::<Vec<_>>();
            nodes.push(json!({"nodeId":key,"backendDOMNodeId":backend(id,&row["id"])?,
              "role":{"value":row["role"]},"name":{"value":row["name"]},"value":{"value":row["value"]},
              "properties":props,"childIds":[],"box":row["box"]}));
        }
        Ok(json!({"nodes":nodes,"truncated":data["truncated"]}))
    }

    // Resolve the actual input before emitting the chooser event. An
    // intervening navigation retires the world and invalidates this event.
    async fn chooser(&self, sid: &str, p: &Value) -> Result<Value> {
        let object = &p["element"];
        let (id, world) = self.page(sid, |page| {
            let id = if self.firefox {
                *page
                    .worlds
                    .iter()
                    .find(|(_, w)| w.raw == p["executionContextId"])
                    .context("chooser document closed")?
                    .0
            } else {
                page.world(&page.frame(text(p, "frameId")?), "")?
            };
            Ok((id, page.worlds[&id].clone()))
        })?;
        self.remember(sid, id, "", object)?;
        let result = self.describe(sid, object).await;
        let key = text(object, "objectId")?;
        self.page(sid, |page| Ok(page.objects.remove(key)))?;
        let _ = self.release(sid, &world.raw, key).await;
        let node = &result?["node"];
        self.state(|s| {
            if s.pages.get(sid).is_some_and(|page| page.worlds.contains_key(&id) && p["sequence"] == page.chooser) {
                s.events.push_back(json!({"sessionId":sid,"method":"Page.fileChooserOpened","params":{
                    "frameId":world.frame,"backendNodeId":node["backendNodeId"],"mode":if node["multiple"]==true{"selectMultiple"}else{"selectSingle"}
                }}))
            }
        });
        Ok(json!({}))
    }

    pub(super) async fn dom(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        match method {
            "Inspector.snapshot" => self.semantic_tree(sid, p).await,
            "Inspector.chooser" => self.chooser(sid, p).await,
            "DOM.describeNode" => self.describe(sid, p).await,
            "DOM.resolveNode" => self.resolve(sid, p).await,
            "DOM.getFrameOwner" => self.frame_owner(sid, p).await,
            "DOM.setFileInputFiles" => self.set_files(sid, p).await,
            _ => bail!("unsupported inspector DOM operation {method}"),
        }
    }
}
