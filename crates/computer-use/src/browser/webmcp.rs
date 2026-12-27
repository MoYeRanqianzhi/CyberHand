//! Page-provided WebMCP tools have document lifetimes. Identify a tool
//! by its registration, not just its name, and keep all results as
//! untrusted data rather than adding page methods to the agent's host.
use super::{Page, actions::text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Registry {
    enabled: bool,
    tools: BTreeMap<String, Value>,
    bytes: usize,
    replies: BTreeMap<String, Value>,
}

impl Registry {
    pub fn forget(&mut self, frame: &Value) {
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
    pub(super) async fn webmcp(&self, action: &str, p: &Value) -> Result<Value> {
        let wire = &self.browser.wire;
        let sessions = wire.state(|s| {
            let mut ids = vec![self.session.clone()];
            for target in &s.targets {
                if target.info.kind == "iframe" && ids.contains(&target.parent) {
                    ids.push(target.session.clone());
                }
            }
            ids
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
        let mut tools = wire.state(|s| {
            let mut tools = Vec::new();
            for target in s.targets.iter().filter(|t| sessions.contains(&t.session)) {
                for tool in target.webmcp.tools.values() {
                    if p.get("frame").is_none_or(|frame| tool["frameId"] == *frame)
                        && p.get("name").is_none_or(|name| tool["name"] == *name)
                        && p.get("toolId").is_none_or(|id| tool["toolId"] == *id)
                    {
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
        ensure!(
            p["name"].is_string() || p["toolId"].is_string(),
            "provide a registered tool name or ID"
        );
        ensure!(
            tools.len() <= 1,
            "multiple frames provide this tool. Specify a frame or toolId"
        );
        let (session, id, tool) = tools.pop().context("no such registered page tool")?;
        let mut target = self.clone();
        target.session = session;
        target.id = id;
        let input = p.get("params").cloned().unwrap_or(json!({}));
        ensure!(input.is_object(), "expected tool parameters");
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
