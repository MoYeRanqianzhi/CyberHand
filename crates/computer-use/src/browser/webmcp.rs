//! Page-provided WebMCP tools have document lifetimes. Identify a tool
//! by its registration, not just its name, and keep all results as
//! untrusted data rather than adding page methods to the agent's host.
use super::{Engine, Frame, Page, actions::text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// Firefox and the Playwright channel expose tool names. Give CLI
// references document-local identities and discard them on a reported
// tool change, navigation or frame removal. A browser-supplied
// string never gets to choose a host identifier.
#[derive(Default)]
pub(super) struct Catalog {
    ids: BTreeMap<(String, String), String>,
}

impl Catalog {
    pub fn current(&self, tool: &Value) -> Result<bool> {
        let key = (
            text(tool, "frameId")?.to_owned(),
            text(tool, "name")?.to_owned(),
        );
        Ok(self.ids.get(&key).is_some_and(|id| *id == tool["toolId"]))
    }

    pub fn forget(&mut self, frame: &str) {
        self.ids.retain(|(id, _), _| id != frame);
    }

    pub fn identify(&mut self, frame: &str, tools: &mut [Value]) -> Result<()> {
        let names = tools
            .iter()
            .map(|t| text(t, "name"))
            .collect::<Result<std::collections::BTreeSet<_>>>()?;
        ensure!(
            names.len() == tools.len() && names.iter().all(|n| !n.is_empty() && n.len() <= 4096),
            "invalid WebMCP tool names"
        );
        self.ids
            .retain(|(id, name), _| id != frame || names.contains(name.as_str()));
        let other = self.ids.keys().filter(|(id, _)| id != frame).count();
        ensure!(other + tools.len() <= 1024, "too many WebMCP registrations");
        for tool in tools {
            let key = (frame.to_owned(), text(tool, "name")?.to_owned());
            let id = self
                .ids
                .entry(key)
                .or_insert_with(|| uuid::Uuid::new_v4().to_string());
            tool["toolId"] = json!(id);
            tool["frameId"] = json!(frame);
        }
        Ok(())
    }
}

// Only expose the documented descriptors to scripts and channel
// clients. The CLI also carries the frame and its opaque tool ID.
pub(super) fn description(input: &Value) -> Result<Value> {
    let mut out = json!({"name":text(input,"name")?,"description":input["description"].as_str().unwrap_or_default()});
    if let Some(schema) = input.get("inputSchema").filter(|v| !v.is_null()) {
        out["inputSchema"] = schema.clone()
    }
    for name in ["readOnly", "untrustedContent", "consequential"] {
        let flags = &input["annotations"];
        if flags[name] == true || flags[format!("{name}Hint")] == true {
            out["annotations"][name] = json!(true)
        }
    }
    Ok(out)
}

pub(super) fn matches(tool: &Value, p: &Value) -> bool {
    ["name", "toolId"]
        .iter()
        .all(|&key| p.get(key).is_none_or(|v| tool[key] == *v))
}

pub(super) fn choose<'a, T>(tools: &'a [T], p: &Value) -> Result<&'a T> {
    ensure!(
        p["name"].is_string() || p["toolId"].is_string(),
        "provide a registered tool name or ID"
    );
    ensure!(
        tools.len() <= 1,
        "multiple frames provide this tool. Specify a frame or toolId"
    );
    tools.first().with_context(|| match p["name"].as_str() {
        Some(name) => format!("No WebMCP tool named {name:?}."),
        None => "no such registered page tool".to_string(),
    })
}

pub(super) fn input(p: &Value) -> Result<Value> {
    let args = p
        .get("params")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!({}));
    ensure!(
        args.is_object() && args.to_string().len() <= 2 << 20,
        "expected WebMCP parameters up to 2 MiB"
    );
    Ok(args)
}

pub(super) fn select_frames<'a>(frames: &'a [Frame], p: &Value) -> Result<Vec<&'a Frame>> {
    let id = p.get("frame").or_else(|| p.get("frameId"));
    if let Some(id) = id {
        return Ok(vec![
            frames
                .iter()
                .find(|f| f.id == *id)
                .context("frame detached or belongs to another page")?,
        ]);
    }
    if p["frameOnly"] == true {
        return Ok(vec![frames.first().context("page has no main frame")?]);
    }
    Ok(frames.iter().collect())
}

#[derive(Default)]
pub(super) struct Registry {
    pub enabled: bool,
    catalog: Catalog,
    tools: BTreeMap<String, Value>,
    bytes: usize,
    replies: BTreeMap<String, Value>,
}

impl Registry {
    pub fn forget(&mut self, frame: &Value) {
        if let Some(id) = frame.as_str() {
            self.catalog.forget(id);
        }
        self.tools.retain(|_, tool| tool["frameId"] != *frame);
        self.bytes = self.tools.values().map(|v| v.to_string().len()).sum();
    }
    pub fn event(&mut self, method: &str, p: &Value) {
        if method == "WebMCP.toolResponded" {
            if let Some(id) = p["invocationId"].as_str() {
                if self.replies.len() >= 16 {
                    self.replies.pop_first();
                }
                let outcome = if p.to_string().len() > 2 << 20 {
                    json!({"errorText":"tool output exceeds 2 MiB"})
                } else {
                    p.clone()
                };
                self.replies.insert(id.to_owned(), outcome);
            }
            return;
        }
        for entry in p["tools"].as_array().into_iter().flatten() {
            let Some(id) = entry["toolId"].as_str() else {
                continue;
            };
            if let Some(old) = self.tools.remove(id) {
                self.bytes -= old.to_string().len();
            }
            if method == "WebMCP.toolsAdded" {
                let mut entry = entry.clone();
                entry.as_object_mut().unwrap().remove("stackTrace");
                let bytes = entry.to_string().len();
                if self.tools.len() < 256 && self.bytes + bytes <= 2 << 20 {
                    self.bytes += bytes;
                    self.tools.insert(id.to_owned(), entry);
                }
            }
        }
    }
}

struct Invocation<'a, 'b> {
    page: &'a Page<'b>,
    id: Option<String>,
}
impl Drop for Invocation<'_, '_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.page.browser.wire.release(
                &self.page.session,
                "WebMCP.cancelInvocation",
                json!({"invocationId":id}),
            );
        }
    }
}

impl Page<'_> {
    // Firefox exposes the browser's testing API in the document.
    // Inspect the registry in the isolated world and create invocation
    // arguments in the page realm, where the registered callback lives.
    async fn firefox_tools(&self, action: &str, p: &Value) -> Result<Value> {
        let frames = self.frames();
        let mut tools = Vec::new();
        let mut bytes = 0;
        for frame in select_frames(&frames, p)? {
            let page = self.frame_by_id(&frame.id).await?;
            let context = page.world(false).await?;
            let result=super::value(page.call("Runtime.evaluate",json!({
                "contextId":context,"returnByValue":true,"awaitPromise":true,
                "expression":"(async()=>{const api=navigator.modelContext;if(!api?.getTools)throw Error('WebMCP unavailable in this Firefox document');return await api.getTools()})()"
            })).await?)?;
            bytes += result.to_string().len();
            ensure!(bytes <= 2 << 20, "WebMCP catalog exceeds 2 MiB");
            let mut rows = result
                .as_array()
                .context("expected Firefox WebMCP tools")?
                .iter()
                .map(description)
                .collect::<Result<Vec<_>>>()?;
            self.browser.wire.state(|s| -> Result<_> {
                let t = s
                    .targets
                    .iter_mut()
                    .find(|t| t.session == page.session)
                    .context("frame closed")?;
                ensure!(
                    t.utility_worlds.get(&frame.id) == Some(&context),
                    "WebMCP document changed"
                );
                t.webmcp.catalog.identify(&frame.id, &mut rows)
            })?;
            tools.extend(rows.into_iter().filter(|t| matches(t, p)));
        }
        if action == "webmcp-list" {
            return Ok(json!({"untrusted":true,"tools":tools}));
        }
        let tool = choose(&tools, p)?;
        let id = text(tool, "frameId")?;
        let page = self.frame_by_id(id).await?;
        let context = page.world(true).await?;
        ensure!(
            page.attached(|t| t.webmcp.catalog.current(tool))??,
            "WebMCP document changed"
        );
        let output=super::value(page.call("Runtime.callFunctionOn",json!({
            "functionDeclaration":"async (name,args)=>await navigator.modelContext.invokeTool(name,args)",
            "executionContextId":context,"returnByValue":true,"awaitPromise":true,
            "arguments":[{"value":tool["name"]},{"value":input(p)?}]
        })).await?)?;
        ensure!(
            output.to_string().len() <= 2 << 20,
            "WebMCP output exceeds 2 MiB"
        );
        Ok(json!({"untrusted":true,"output":output}))
    }

    pub(super) async fn enable_webmcp(&self) -> Result<Vec<String>> {
        let wire = &self.browser.wire;
        let sessions = wire.state(|s| {
            s.targets
                .iter()
                .filter(|t| {
                    s.under(t, &self.top) && matches!(t.info.kind.as_str(), "page" | "iframe")
                })
                .map(|t| t.session.clone())
                .collect::<Vec<_>>()
        });
        for id in &sessions {
            if wire.state(|s| s.find(id).is_some_and(|t| !t.webmcp.enabled)) {
                wire.call(id, "WebMCP.enable", json!({}))
                    .await
                    .context("WebMCP unavailable in this browser or extension")?;
                wire.state(|s| {
                    if let Some(target) = s.targets.iter_mut().find(|t| t.session == *id) {
                        target.webmcp.enabled = true;
                    }
                });
            }
        }
        Ok(sessions)
    }

    pub(super) async fn webmcp(&self, action: &str, p: &Value) -> Result<Value> {
        if self.browser.engine() == Engine::Firefox {
            return Box::pin(self.firefox_tools(action, p)).await;
        }
        ensure!(
            self.browser.engine() != Engine::WebKit,
            "WebMCP is not supported in WebKit"
        );
        let wire = &self.browser.wire;
        let sessions = self.enable_webmcp().await?;
        let frames = self.frames();
        let selected = select_frames(&frames, p)?;
        let tools = wire.state(|s| {
            let mut tools = Vec::new();
            for target in s.targets.iter().filter(|t| sessions.contains(&t.session)) {
                for tool in target.webmcp.tools.values() {
                    if selected.iter().any(|f| f.id == tool["frameId"]) && matches(tool, p) {
                        tools.push((target.session.clone(), target.info.id.clone(), tool.clone()));
                    }
                }
            }
            tools
        });
        if action == "webmcp-list" {
            return Ok(
                json!({"untrusted":true,"tools":tools.into_iter().map(|(_,_,entry)|entry).collect::<Vec<_>>()}),
            );
        }
        let (session, id, tool) = choose(&tools, p)?;
        let mut target = self.clone();
        target.session.clone_from(session);
        target.id.clone_from(id);
        let input = input(p)?;
        let reply = target
            .call(
                "WebMCP.invokeTool",
                json!({"toolId":tool["toolId"],"frameId":tool["frameId"],"input":input}),
            )
            .await?;
        let invocation = text(&reply, "invocationId")?.to_owned();
        let mut pending = Invocation {
            page: &target,
            id: Some(invocation.clone()),
        };
        wire.wait(|s| {
            s.find(&target.session)
                .is_none_or(|t| t.webmcp.replies.contains_key(&invocation))
                .then_some(())
        })
        .await?;
        let outcome = wire
            .state(|s| {
                s.targets
                    .iter_mut()
                    .find(|t| t.session == target.session)?
                    .webmcp
                    .replies
                    .remove(&invocation)
            })
            .context("page tool was revoked")?;
        pending.id = None;
        ensure!(
            outcome["status"] == "Completed",
            "page tool failed: {}",
            outcome["errorText"].as_str().unwrap_or("cancelled")
        );
        Ok(json!({"untrusted":true,"output":outcome["output"]}))
    }
}
