//! Programmatic tool calling for the Harness main agent. Only selected
//! return values cross the model boundary. File access, desktop ordering,
//! user answers and media delivery stay with the ordinary tool host.
use super::{Host, Output, ToolCall, desktop, prompt::Setup, tools};
use crate::script::{Call, Event, Script};
use anyhow::{Result, ensure};
use cyberhand_agent_core::Runtime;
use cyberhand_model_api::Tool;
use futures_util::future::abortable;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};
use uuid::Uuid;

/// A closed list is shared by the schema and interpreter. Registering
/// another model tool never grants scripts an implicit capability.
fn methods(setup: &Setup<'_>) -> Vec<&'static str> {
    let mut names = vec![
        "computer_use",
        "annotate",
        "read",
        "write",
        "edit",
        "webfetch",
    ];
    if setup.external_search() {
        names.push("websearch");
    }
    if !desktop::delegation_inputs(setup.config).is_empty() {
        names.push("computer_exec");
    }
    if let Some(speech) = setup.speech {
        names.push("show");
        if speech {
            names.push("speak");
        }
    }
    names
}

pub(super) fn tool(setup: &Setup<'_>) -> Tool {
    Tool {
        name: "run".into(),
        description: format!(
            "Run JavaScript with top-level await. Call await tools.NAME({{...}}) with the same arguments as the listed tools. Available methods are {}. Use foreground calls only and omit live. Return compact JSON after filtering or combining results, e.g. return (await tools.read({{path:args.path}})).text. Media still goes to the next model turn. A tool error rejects the promise. Await all calls. No modules or direct system access.",
            methods(setup).join(", ")
        ),
        parameters: json!({
            "type":"object","additionalProperties":false,"required":["code"],
            "properties":{
                "code":{"type":"string","description":"JavaScript body up to 128 KiB. Explicitly return a JSON value up to 60 KiB."},
                "args":{"type":"object","description":"Optional JSON object exposed as args. Pass data here instead of splicing it into code."}
            }
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    code: String,
    #[serde(default)]
    args: serde_json::Map<String, Value>,
}

struct Run {
    id: String,
    blocked: Rc<Cell<bool>>,
    calls: usize,
    executed: u64,
}

impl Host {
    pub(super) async fn script(
        &mut self,
        call: &ToolCall,
        blocked: Rc<Cell<bool>>,
    ) -> Result<Output> {
        let setup = self.setup();
        ensure!(
            setup.scripts,
            "Tool unavailable in this session. Choose a listed tool."
        );
        let input: Input = tools::decode(call, "Supply JavaScript code and optional args object.")?;
        let script = Script::new(input.code, Value::Object(input.args), methods(&setup))?;
        let mut run = Run {
            id: Uuid::new_v4().to_string(),
            blocked,
            calls: 0,
            executed: 0,
        };
        let registry = self.env.registry.clone().expect("interactive host");
        let id = run.id.clone();
        let (running, handle) = abortable(run.drive(self, script));
        let _registration = registry.script(&id, handle);
        let result = running.await;
        self.check()?;
        let mut receipt =
            json!({"tool":"run","id":run.id,"calls":run.calls,"executed":run.executed});
        match result {
            Ok(Ok(value)) => {
                receipt["status"] = json!("ok");
                receipt["result"] = value;
            }
            Ok(Err(error)) => {
                receipt["status"] = json!("error");
                receipt["error"] = json!(tools::problem(&error));
            }
            Err(_) => {
                self.interrupted_presentation()?;
                receipt["status"] = json!("cancelled");
                receipt["message"] =
                    json!("Stopped. Verify partial effects before repeating actions.");
            }
        }
        Ok(Output::data(receipt))
    }
}

impl Run {
    async fn drive(&mut self, host: &mut Host, mut script: Script) -> Result<Value> {
        loop {
            host.check()?;
            let first = match script.next().await {
                Event::Done(value) => return value,
                Event::Call(call) => call,
            };
            let mut group = vec![first];
            while group.len() < 4
                && let Some(call) = script.queued()
            {
                group.push(call);
            }
            self.tools(host, group).await?;
        }
    }

    async fn tools(&mut self, host: &mut Host, group: Vec<Call>) -> Result<()> {
        let mut batch = Vec::new();
        let mut replies = Vec::new();
        for call in group {
            if matches!(call.name, "computer_use" | "computer_exec")
                && (call.args["background"] == true || call.args["observe"] == desktop::LIVE)
            {
                let _ = call.reply.send(Err(json!(
                    "Use a foreground desktop call without live in a script."
                )));
                continue;
            }
            self.calls += 1;
            batch.push(ToolCall {
                id: format!("{}-{}", self.id, self.calls),
                name: call.name.to_owned(),
                arguments: call.args.to_string(),
            });
            replies.push(call.reply);
        }
        // Responses are transient, including errors. Deliver media via
        // the normal model channel, never as unbounded JS byte arrays.
        let values = host.dispatch_tools(&batch, self.blocked.clone()).await?;
        for ((value, call), reply) in values.into_iter().zip(batch).zip(replies) {
            let data = match value {
                Ok(output) => output.data,
                Err(error) if matches!(call.name.as_str(), "computer_use" | "computer_exec") => {
                    desktop::rejected(&error)
                }
                Err(error) => json!({"error": tools::problem(&error)}),
            };
            if matches!(call.name.as_str(), "computer_use" | "computer_exec") {
                self.executed += data["executed"]
                    .as_u64()
                    .or_else(|| data["actions"].as_u64())
                    .unwrap_or(0);
            }
            let _ = reply.send(
                if data.get("error").is_some() || data["status"] == "cancelled" {
                    Err(data)
                } else {
                    Ok(data)
                },
            );
        }
        Ok(())
    }
}
