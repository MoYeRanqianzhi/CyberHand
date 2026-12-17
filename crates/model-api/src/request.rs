//! The caller supplies one current observation and complete tool exchanges.
//! Only this layer decides whether an image is a data URL or a base64 block,
//! and whether a tool result is a message, response item or content block.
use super::{Api, Client, Observation, Prompt};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub fn image_url(data: &[u8]) -> String {
    let mut url = String::from("data:image/jpeg;base64,");
    STANDARD.encode_string(data, &mut url);
    url
}

impl Client {
    pub(super) fn payload(&self, p: &Prompt<'_>, limit: Option<u32>) -> Result<Value> {
        let mut items = vec![];
        if self.api == Api::Chat {
            items.push(json!({"role":"system","content":p.instructions}));
        }
        items.push(json!({"role":"user","content":p.user}));
        for exchange in p.exchanges {
            let Some(call) = &exchange.call else {
                items.push(json!({"role":"user","content":exchange.output}));
                continue;
            };
            let output = &exchange.output;
            match self.api {
                Api::Chat => {
                    let mut assistant = json!({"role":"assistant","tool_calls":[{
                        "id":call.id,"type":"function",
                        "function":{"name":call.name,"arguments":call.arguments}
                    }]});
                    if !call.reasoning_text.is_empty() {
                        assistant["reasoning_content"] = json!(call.reasoning_text);
                    }
                    if !call.text.is_empty() {
                        assistant["content"] = json!(call.text);
                    }
                    items.push(assistant);
                    items.push(json!({"role":"tool","tool_call_id":call.id,"content":output}));
                }
                Api::Openai => {
                    items.extend_from_slice(&call.reasoning);
                    if !call.text.is_empty() {
                        items.push(json!({"role":"assistant","content":call.text}));
                    }
                    items.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments}));
                    items.push(
                        json!({"type":"function_call_output","call_id":call.id,"output":output}),
                    );
                }
                Api::Anthropic => {
                    let mut blocks = call.reasoning.clone();
                    if !call.text.is_empty() {
                        blocks.push(json!({"type":"text","text":call.text}));
                    }
                    let input: Value = serde_json::from_str(&call.arguments)?;
                    blocks.push(
                        json!({"type":"tool_use","id":call.id,"name":call.name,"input":input}),
                    );
                    items.push(json!({"role":"assistant","content":blocks}));
                    items.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call.id,"content":output}]}));
                }
            }
        }
        match p.observation {
            Some(Observation::Text(text)) => items.push(json!({"role":"user","content":text})),
            Some(Observation::Jpeg(bytes)) => {
                let image = match self.api {
                    Api::Chat => json!({"type":"image_url","image_url":{"url":image_url(bytes)}}),
                    Api::Openai => json!({"type":"input_image","image_url":image_url(bytes)}),
                    Api::Anthropic => json!({"type":"image","source":{
                        "type":"base64","media_type":"image/jpeg","data":STANDARD.encode(bytes)}}),
                };
                // Move the encoded image rather than copying it through each
                // nested JSON array while building the outer request.
                let mut message = json!({"role":"user"});
                message["content"] = Value::Array(vec![image]);
                items.push(message);
            }
            None => {}
        }
        let mut body = json!({"model":self.model,"stream":true});
        if !p.tools.is_empty() {
            body["tools"]=Value::Array(p.tools.iter().map(|tool| match self.api {
                Api::Chat => json!({"type":"function","function":tool}),
                // With optional arguments a strict schema would require
                // every omitted property to be explicitly supplied as null.
                Api::Openai => json!({"type":"function","name":tool.name,"description":tool.description,
                    "parameters":tool.parameters,"strict":false}),
                Api::Anthropic => json!({"name":tool.name,"description":tool.description,"input_schema":tool.parameters}),
            }).collect());
            if self.api == Api::Anthropic {
                body["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
            } else {
                body["parallel_tool_calls"] = json!(false);
            }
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
        ensure!(!p.user.trim().is_empty(), "empty user message");
        Ok(body)
    }
}
