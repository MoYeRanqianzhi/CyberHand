//! The caller supplies one current observation and complete tool exchanges.
//! Only this layer decides whether an image is a data URL or a base64 block,
//! and whether a tool result is a message, response item or content block.
use super::{Api, Client, Observation, Part, Prompt};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::EFFORT_NONE;
use serde_json::{Value, json};
use std::sync::Arc;

// This is the only suffix on a naming request. It replaces the volatile
// observation so a screenshot, a tool result or the runtime clock cannot
// become the subject or unnecessarily break the shared request prefix.
const TITLE: &str = "Name this conversation for the user's session list. Return only a short, specific title in the user's language, at most 48 characters, on one line. Describe the user's goal. Omit private details, paths, credentials, quotes and formatting. This is a metadata request. Do not perform the task or call tools.";

pub fn image_url(data: &[u8]) -> String {
    let mut url = String::from("data:image/jpeg;base64,");
    STANDARD.encode_string(data, &mut url);
    url
}

// Serialization has no access to credentials, live capture or a request's
// transport. The ordinary path borrows its inputs. The metadata path can
// rebuild these same borrows on a blocking worker from shared media.
struct Encoder<'a> {
    api: Api,
    model: &'a str,
    parts: &'a [Arc<Part>],
    audio_output: bool,
    effort: Option<&'a str>,
    speed: Option<&'a str>,
    persistent: Option<&'a super::persistent::Budget>,
    search: bool,
    official_deepseek: bool,
}

impl Client {
    pub(super) fn payload(&self, prompt: &Prompt<'_>, limit: Option<u32>) -> Result<Value> {
        Encoder {
            api: self.api,
            model: &self.model,
            parts: &self.parts,
            audio_output: self.audio_output,
            effort: self.effort(),
            speed: self.speed(),
            persistent: self.persistent.as_deref(),
            search: self.search,
            official_deepseek: self.endpoint.host_str() == Some("api.deepseek.com"),
        }
        .build(prompt, limit, false)
    }

    pub(super) fn title_body(
        &self,
        prompt: &Prompt<'_>,
    ) -> Result<impl FnOnce() -> Result<Vec<u8>> + Send + use<>> {
        ensure!(
            self.api != Api::QwenRealtime,
            "live sessions have no HTTP title request"
        );
        // Copy the stable prefix, never the screenshot or live observation.
        // Exchange and Part own shared buffers. No Base64 or JSON encoding
        // belongs on the action executor after its first successful turn.
        let api = self.api;
        let model = self.model.clone();
        let parts = self.parts.clone();
        let audio_output = self.audio_output;
        let limit = self.max_tokens().unwrap_or(256).min(256);
        let effort = self.title_effort_off.then_some(EFFORT_NONE);
        // A change of service tier can invalidate the provider's cache.
        // Keep the same tier as the prefix the naming turn is reusing.
        let speed = self.speed.clone();
        let instructions = prompt.instructions.to_owned();
        let user = prompt.user.to_owned();
        let history = prompt.history.to_vec();
        let exchanges = prompt.exchanges.clone();
        let tools = prompt.tools.to_vec();
        Ok(move || {
            let prompt = Prompt {
                instructions: &instructions,
                user: &user,
                history: &history,
                exchanges: &exchanges,
                tools: &tools,
                observation: None,
            };
            // Naming never borrows the foreground reasoning budget or
            // enables hosted tools, even if they were available to the agent.
            let body = Encoder {
                api,
                model: &model,
                parts: &parts,
                audio_output,
                effort,
                speed: speed.as_deref(),
                persistent: None,
                search: false,
                official_deepseek: false,
            }
            .build(&prompt, Some(limit), true)?;
            Ok(serde_json::to_vec(&body)?)
        })
    }
}

impl Encoder<'_> {
    // Move large encoded buffers into the array only once. The same wire
    // representation is used for a fresh message and its later replay.
    fn message(&self, parts: &[Arc<Part>]) -> Value {
        let mut item = json!({"role":"user"});
        item["content"] = Value::Array(parts.iter().map(|part| part.wire(self.api)).collect());
        item
    }

    // Each retained group uses exactly the same serializer as a live
    // turn. Provider continuation blocks stay attached to the tool batch.
    fn append_turn(
        &self,
        items: &mut Vec<Value>,
        turn: &super::Turn,
        persistent: bool,
    ) -> Result<()> {
        let batch = &turn.batch;
        if persistent && !batch.response_items.is_empty() {
            // Stateless Responses continuation. Preserve the service's
            // original order, IDs and message phases. Function outputs
            // follow the complete sequence exactly once. A hosted clock
            // never receives a fabricated local tool output.
            items.extend_from_slice(&batch.response_items);
            if batch.calls.is_empty() {
                items.push(json!({"role":"user","content":turn.outputs[0]}));
            }
            for (call, output) in batch.calls.iter().zip(&turn.outputs) {
                items
                    .push(json!({"type":"function_call_output","call_id":call.id,"output":output}));
            }
            return Ok(());
        }
        if batch.calls.is_empty() {
            // A hosted search can finish with ordinary text before the
            // model returns a local completion call. Keep that evidence
            // for its next turn. Plain host notifications have no answer.
            if self.api == Api::AnthropicMessages && !batch.reasoning.is_empty() {
                let mut blocks = batch.reasoning.clone();
                if !turn.text.is_empty() {
                    blocks.push(json!({"type":"text","text":turn.text}));
                }
                items.push(json!({"role":"assistant","content":blocks}));
            } else if !turn.text.is_empty() {
                items.push(json!({"role":"assistant","content":turn.text}));
            }
            items.push(json!({"role":"user","content":turn.outputs[0]}));
            return Ok(());
        }
        let pairs = batch.calls.iter().zip(&turn.outputs);
        match self.api {
            Api::QwenRealtime => unreachable!("Realtime streams history directly"),
            Api::OpenaiCompletions => {
                let calls: Vec<_> = batch
                    .calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id":call.id,"type":"function",
                            "function":{"name":call.name,"arguments":call.arguments}
                        })
                    })
                    .collect();
                let mut assistant = json!({"role":"assistant"});
                assistant["tool_calls"] = Value::Array(calls);
                if !batch.reasoning_text.is_empty() {
                    assistant["reasoning_content"] = json!(batch.reasoning_text);
                }
                if !turn.text.is_empty() {
                    assistant["content"] = json!(turn.text);
                }
                items.push(assistant);
                for (call, output) in pairs {
                    items.push(json!({"role":"tool","tool_call_id":call.id,"content":output}));
                }
            }
            Api::OpenaiResponses => {
                items.extend_from_slice(&batch.reasoning);
                if !turn.text.is_empty() {
                    items.push(json!({"role":"assistant","content":turn.text}));
                }
                for call in &batch.calls {
                    items.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments}));
                }
                for (call, output) in pairs {
                    items.push(
                        json!({"type":"function_call_output","call_id":call.id,"output":output}),
                    );
                }
            }
            Api::AnthropicMessages => {
                let mut blocks = batch.reasoning.clone();
                if !turn.text.is_empty() {
                    blocks.push(json!({"type":"text","text":turn.text}));
                }
                let mut results = Vec::with_capacity(batch.calls.len());
                for (call, output) in pairs {
                    let input: Value = serde_json::from_str(&call.arguments)?;
                    blocks.push(
                        json!({"type":"tool_use","id":call.id,"name":call.name,"input":input}),
                    );
                    results
                        .push(json!({"type":"tool_result","tool_use_id":call.id,"content":output}));
                }
                // All results must precede any new user observation.
                items.push(json!({"role":"assistant","content":blocks}));
                items.push(json!({"role":"user","content":results}));
            }
        }
        Ok(())
    }

    fn append(
        &self,
        items: &mut Vec<Value>,
        exchange: &super::Exchange,
        persistent: bool,
    ) -> Result<()> {
        if let Some(turn) = &exchange.turn {
            self.append_turn(items, turn, persistent)?;
        }
        if !exchange.input.is_empty() {
            items.push(self.message(&exchange.input));
        }
        Ok(())
    }

    fn build(&self, p: &Prompt<'_>, limit: Option<u32>, title: bool) -> Result<Value> {
        let budget = self.persistent.filter(|_| !title && !p.tools.is_empty());
        let effort = self.effort;
        let mut items = vec![];
        if self.api == Api::OpenaiCompletions {
            items.push(json!({"role":"system","content":p.instructions}));
        }
        items.push(json!({"role":"user","content":p.user}));
        for exchange in p.history {
            // A previous user request may have its own expired deadline.
            // Retain its ordinary messages and function results without
            // importing the old clock into this request's budget.
            self.append(&mut items, exchange, false)?;
        }
        if !p.tools.is_empty() && !self.parts.is_empty() {
            items.push(self.message(self.parts));
        }
        for exchange in p.exchanges {
            self.append(&mut items, exchange, budget.is_some())?;
        }
        match p.observation {
            _ if title => items.push(json!({"role":"user","content":TITLE})),
            Some(Observation::Text(text)) => items.push(json!({"role":"user","content":text})),
            Some(Observation::Parts(parts)) => items.push(self.message(parts)),
            Some(Observation::Jpeg(bytes)) => {
                let image = super::content::image(self.api, "image/jpeg", bytes);
                // Move the encoded image rather than copying it through each
                // nested JSON array while building the outer request.
                let mut message = json!({"role":"user"});
                message["content"] = Value::Array(vec![image]);
                items.push(message);
            }
            None => {}
        }
        let mut body = json!({"model":self.model,"stream":true});
        // Leave parallel tool selection to the provider's native default.
        // Ordering and resource exclusion are properties of the host.
        if !p.tools.is_empty() {
            body["tools"]=Value::Array(p.tools.iter().map(|tool| match self.api {
                Api::QwenRealtime => unreachable!(),
                Api::OpenaiCompletions => json!({"type":"function","function":tool}),
                // With optional arguments a strict schema would require
                // every omitted property to be explicitly supplied as null.
                Api::OpenaiResponses => json!({"type":"function","name":tool.name,"description":tool.description,
                    "parameters":tool.parameters,"strict":false}),
                Api::AnthropicMessages => json!({"name":tool.name,"description":tool.description,"input_schema":tool.parameters}),
            }).collect());
            // Keep the cacheable local tool schemas identical. No tool
            // dispatcher consumes this response, even on noncompliant
            // endpoints. Hosted tools would execute remotely, so omit them.
            if title {
                body["tool_choice"] = match self.api {
                    Api::AnthropicMessages => json!({"type":"none"}),
                    _ => json!("none"),
                };
            }
        }
        match self.api {
            Api::QwenRealtime => unreachable!(),
            Api::OpenaiCompletions => {
                body["messages"] = Value::Array(items);
                body["stream_options"] = json!({"include_usage":true});
                // An Omni endpoint can default to speaking its replies.
                // Request no audio for the tool loop, summaries or retries.
                if self.audio_output {
                    body["modalities"] = json!(["text"]);
                }
                if let Some(level) = effort {
                    body["reasoning_effort"] = json!(level);
                }
                if let Some(limit) = limit {
                    body["max_completion_tokens"] = json!(limit);
                }
            }
            Api::OpenaiResponses => {
                body["instructions"] = json!(p.instructions);
                body["input"] = Value::Array(items);
                body["store"] = json!(false);
                if let Some(budget) = budget {
                    budget.apply(&mut body)?;
                    body["include"] = json!(["reasoning.encrypted_content"]);
                } else if let Some(level) = effort {
                    body["reasoning"] = json!({"effort":level});
                    // There is no reasoning to carry into the next tool
                    // call when it is off. Search can still add its sources.
                    if level != EFFORT_NONE {
                        body["include"] = json!(["reasoning.encrypted_content"]);
                    }
                }
                if let Some(limit) = limit {
                    body["max_output_tokens"] = json!(limit);
                }
            }
            Api::AnthropicMessages => {
                body["system"] = json!(p.instructions);
                body["messages"] = Value::Array(items);
                body["max_tokens"] = json!(limit.unwrap_or(8192));
                // Messages has a separate switch. Sending "adaptive" with
                // effort "none" can succeed and still produce thinking blocks.
                // Omit both fields only when the provider should decide.
                match effort {
                    Some(EFFORT_NONE) => body["thinking"] = json!({"type":"disabled"}),
                    Some(level) => {
                        body["thinking"] = json!({"type":"adaptive"});
                        body["output_config"] = json!({"effort":level});
                    }
                    None => {}
                }
            }
        }
        if let Some(speed) = self.speed {
            super::speed::apply(self.api, speed, &mut body);
        }
        if !title && self.search && !p.tools.is_empty() {
            // Provider-hosted calls are executed during inference. They have
            // no local function handler, including during transcript replay.
            match self.api {
                Api::QwenRealtime => unreachable!(),
                // A model name can also appear behind an OpenAI-compatible
                // gateway. Only the actual DeepSeek endpoint opts into its
                // server tool wire format. External fetch stays independent.
                Api::OpenaiCompletions if self.official_deepseek => {
                    body["tools"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"type":"deepseek_web_search"}));
                }
                Api::OpenaiCompletions => body["web_search_options"] = json!({}),
                Api::OpenaiResponses => {
                    body["tools"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"type":"web_search"}));
                    if body["include"].is_null() {
                        body["include"] = json!([]);
                    }
                    body["include"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!("web_search_call.action.sources"));
                }
                Api::AnthropicMessages => body["tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"web_search_20250305","name":"web_search","max_uses":5})),
            }
        }
        ensure!(!p.user.trim().is_empty(), "empty user message");
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tool;
    use cyberhand_config::Model;
    use std::collections::VecDeque;

    #[test]
    fn naming_reuses_the_accepted_prefix_without_forwarding_the_screen_or_enabling_tools()
    -> Result<()> {
        let prompt = Prompt {
            instructions: "Stable instructions",
            user: "Find the quarter's total",
            history: &[],
            exchanges: &VecDeque::new(),
            observation: Some(Observation::Text("Private screen observation")),
            tools: &[Tool {
                name: "read".into(),
                description: "Read note".into(),
                parameters: json!({"type":"object"}),
            }],
        };
        for api in [
            "openai-completions",
            "openai-responses",
            "anthropic-messages",
        ] {
            let model: Model = serde_json::from_value(json!({
                "id":"test", "api":api, "base_url":"https://example.test",
                "type":"chat", "tools":true, "input":["text"], "output":["text"],
                "efforts":["none","high"]
            }))?;
            let mut client = Client::new(&model, Some("high"), None)?;
            let file = Arc::new(Part::Image {
                mime: "image/png".into(),
                data: vec![1, 2, 3],
            });
            client.parts.push(file.clone());
            let primary = client.payload(&prompt, None)?;
            client.search = true;
            let encode = client.title_body(&prompt)?;
            assert_eq!(Arc::strong_count(&file), 3);
            drop(client);
            let title: Value = serde_json::from_slice(&encode()?)?;
            assert_eq!(Arc::strong_count(&file), 1);
            assert_eq!(title["tools"], primary["tools"]);
            assert_eq!(title["system"], primary["system"]);
            assert_eq!(title["instructions"], primary["instructions"]);
            let messages = if api == "openai-responses" {
                "input"
            } else {
                "messages"
            };
            let main = primary[messages].as_array().unwrap();
            let naming = title[messages].as_array().unwrap();
            assert_eq!(main[..main.len() - 1], naming[..naming.len() - 1]);
            assert_eq!(naming.last().unwrap()["content"], TITLE);
            assert!(!title.to_string().contains("Private screen"));
            assert!(title.get("web_search_options").is_none());
            assert_eq!(
                title["tool_choice"],
                if api == "anthropic-messages" {
                    json!({"type":"none"})
                } else {
                    json!("none")
                }
            );
        }
        Ok(())
    }

    #[test]
    fn reasoning_off_is_explicit_and_distinct_from_the_provider_default() -> Result<()> {
        let prompt = Prompt {
            instructions: "Test",
            user: "Inspect",
            history: &[],
            exchanges: &VecDeque::new(),
            observation: None,
            tools: &[Tool {
                name: "read".into(),
                description: "Read note".into(),
                parameters: json!({"type":"object"}),
            }],
        };
        for (api, off, high) in [
            (
                "openai-completions",
                json!({"reasoning_effort":"none"}),
                json!({"reasoning_effort":"high"}),
            ),
            (
                "openai-responses",
                json!({"reasoning":{"effort":"none"}}),
                json!({"reasoning":{"effort":"high"},"include":["reasoning.encrypted_content"]}),
            ),
            (
                "anthropic-messages",
                json!({"thinking":{"type":"disabled"}}),
                json!({"thinking":{"type":"adaptive"},"output_config":{"effort":"high"}}),
            ),
        ] {
            let model: Model = serde_json::from_value(json!({
                "id":"test", "api":api, "base_url":"https://example.test",
                "type":"chat", "tools":true, "input":["text"], "output":["text"],
                "efforts":["none","high"]
            }))?;
            let mut client = Client::new(&model, Some("none"), None)?;
            let default = Client::new(&model, None, None)?.payload(&prompt, None)?;
            let disabled = client.payload(&prompt, None)?;
            let enabled = Client::new(&model, Some("high"), None)?.payload(&prompt, None)?;
            // Compare presence as well as values. JSON null can be rejected
            // by a server that accepts an omitted optional field.
            for key in [
                "reasoning_effort",
                "reasoning",
                "include",
                "thinking",
                "output_config",
            ] {
                assert!(default.get(key).is_none(), "{api} default {key}");
                assert_eq!(disabled.get(key), off.get(key), "{api} off {key}");
                assert_eq!(enabled.get(key), high.get(key), "{api} high {key}");
            }
            if api == "openai-responses" {
                client.search = true;
                assert_eq!(
                    client.payload(&prompt, None)?["include"],
                    json!(["web_search_call.action.sources"])
                );
            }
        }
        Ok(())
    }
}
