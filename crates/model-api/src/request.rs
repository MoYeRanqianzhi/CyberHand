//! The caller supplies one current observation and complete tool exchanges.
//! Only this layer decides whether an image is a data URL or a base64 block,
//! and whether a tool result is a message, response item or content block.
use super::{Api, Client, Observation, Part, Prompt};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn image_url(data: &[u8]) -> String {
    let mut url = String::from("data:image/jpeg;base64,");
    STANDARD.encode_string(data, &mut url);
    url
}

impl Client {
    // Move large encoded buffers into the array only once. The same wire
    // representation is used for a fresh message and its later replay.
    fn message(&self, parts: &[Arc<Part>]) -> Value {
        let mut item = json!({"role":"user"});
        item["content"] = Value::Array(parts.iter().map(|part| part.wire(self.api)).collect());
        item
    }

    pub(super) fn payload(&self, p: &Prompt<'_>, limit: Option<u32>) -> Result<Value> {
        let mut items = vec![];
        if self.api == Api::Chat {
            items.push(json!({"role":"system","content":p.instructions}));
        }
        items.push(json!({"role":"user","content":p.user}));
        items.extend(p.history.iter().map(|parts| self.message(parts)));
        if !p.tools.is_empty() && !self.parts.is_empty() {
            items.push(self.message(&self.parts));
        }
        for exchange in p.exchanges {
            let batch = &exchange.batch;
            if batch.calls.is_empty() {
                // A hosted search can finish with ordinary text before the
                // model returns a local completion call. Keep that evidence
                // for its next turn. Plain host notifications have no answer.
                if self.api == Api::Anthropic && !batch.reasoning.is_empty() {
                    let mut blocks = batch.reasoning.clone();
                    if !exchange.text.is_empty() {
                        blocks.push(json!({"type":"text","text":exchange.text}));
                    }
                    items.push(json!({"role":"assistant","content":blocks}));
                } else if !exchange.text.is_empty() {
                    items.push(json!({"role":"assistant","content":exchange.text}));
                }
                items.push(json!({"role":"user","content":exchange.outputs[0]}));
                if !exchange.input.is_empty() {
                    items.push(self.message(&exchange.input));
                }
                continue;
            }
            let pairs = batch.calls.iter().zip(&exchange.outputs);
            match self.api {
                Api::Chat => {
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
                    if !exchange.text.is_empty() {
                        assistant["content"] = json!(exchange.text);
                    }
                    items.push(assistant);
                    for (call, output) in pairs {
                        items.push(json!({"role":"tool","tool_call_id":call.id,"content":output}));
                    }
                }
                Api::Openai => {
                    items.extend_from_slice(&batch.reasoning);
                    if !exchange.text.is_empty() {
                        items.push(json!({"role":"assistant","content":exchange.text}));
                    }
                    for call in &batch.calls {
                        items.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments}));
                    }
                    for (call, output) in pairs {
                        items.push(json!({"type":"function_call_output","call_id":call.id,"output":output}));
                    }
                }
                Api::Anthropic => {
                    let mut blocks = batch.reasoning.clone();
                    if !exchange.text.is_empty() {
                        blocks.push(json!({"type":"text","text":exchange.text}));
                    }
                    let mut results = Vec::with_capacity(batch.calls.len());
                    for (call, output) in pairs {
                        let input: Value = serde_json::from_str(&call.arguments)?;
                        blocks.push(
                            json!({"type":"tool_use","id":call.id,"name":call.name,"input":input}),
                        );
                        results.push(
                            json!({"type":"tool_result","tool_use_id":call.id,"content":output}),
                        );
                    }
                    // All results must precede any new user observation.
                    items.push(json!({"role":"assistant","content":blocks}));
                    items.push(json!({"role":"user","content":results}));
                }
            }
            if !exchange.input.is_empty() {
                items.push(self.message(&exchange.input));
            }
        }
        match p.observation {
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
                Api::Chat => json!({"type":"function","function":tool}),
                // With optional arguments a strict schema would require
                // every omitted property to be explicitly supplied as null.
                Api::Openai => json!({"type":"function","name":tool.name,"description":tool.description,
                    "parameters":tool.parameters,"strict":false}),
                Api::Anthropic => json!({"name":tool.name,"description":tool.description,"input_schema":tool.parameters}),
            }).collect());
        }
        match self.api {
            Api::Chat => {
                body["messages"] = Value::Array(items);
                body["stream_options"] = json!({"include_usage":true});
                if let Some(level) = self.effort() {
                    body["reasoning_effort"] = json!(level);
                }
                if let Some(limit) = limit {
                    body["max_completion_tokens"] = json!(limit);
                }
            }
            Api::Openai => {
                body["instructions"] = json!(p.instructions);
                body["input"] = Value::Array(items);
                body["store"] = json!(false);
                if let Some(level) = self.effort() {
                    body["reasoning"] = json!({"effort":level});
                    body["include"] = json!(["reasoning.encrypted_content"]);
                }
                if let Some(limit) = limit {
                    body["max_output_tokens"] = json!(limit);
                }
            }
            Api::Anthropic => {
                body["system"] = json!(p.instructions);
                body["messages"] = Value::Array(items);
                body["max_tokens"] = json!(limit.unwrap_or(8192));
                if let Some(level) = self.effort() {
                    body["thinking"] = json!({"type":"adaptive"});
                    body["output_config"] = json!({"effort":level});
                }
            }
        }
        if self.search && !p.tools.is_empty() {
            // Provider-hosted calls are executed during inference. They have
            // no local function handler, including during transcript replay.
            match self.api {
                Api::Chat => body["web_search_options"] = json!({}),
                Api::Openai => {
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
                Api::Anthropic => body["tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"web_search_20250305","name":"web_search","max_uses":5})),
            }
        }
        ensure!(!p.user.trim().is_empty(), "empty user message");
        Ok(body)
    }
}
