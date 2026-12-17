//! Validate stop reasons and reassemble one native function call per turn.
//! Only ordinary assistant text may become desktop action lines. Thinking,
//! signatures and reasoning summaries must never enter the action parser.
use super::{Api, ContextOverflow, Event, MAX_RESPONSE, OutputLimit, ToolCall, Usage};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Inspect the error envelope only. A successful completion may itself
/// quote a provider error, and a rate limit must never start compaction.
pub(super) fn overflow(error: &Value) -> bool {
    let message = error
        .as_str()
        .or_else(|| error["message"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let code = error["code"].as_str().unwrap_or_default();
    let kind = error["type"].as_str().unwrap_or_default();
    if [code, kind, &message].iter().any(|s| {
        s.contains("rate_limit") || s.contains("rate limit") || s.contains("too many requests")
    }) {
        return false;
    }
    [code, kind].iter().any(|s| {
        matches!(
            *s,
            "context_length_exceeded"
                | "context_window_exceeded"
                | "request_too_large"
                | "model_context_window_exceeded"
                | "input_too_long"
        )
    }) || [
        "prompt is too long",
        "prompt too long",
        "prompt exceeds max length",
        "exceeds the context window",
        "maximum context length",
        "context window exceeded",
        "context_length_exceeded",
        "exceeds the maximum allowed input length",
    ]
    .iter()
    .any(|s| message.contains(s))
}

pub(super) struct Decoder {
    api: Api,
    pub queue: VecDeque<Event>,
    pub finished: bool,
    usage: Usage,
    uncached: u64,
    cache_written: u64,
    call: ToolCall,
    has_call: bool,
    text_bytes: usize,
    // Chat sends one call in fragments, Responses repeats complete output
    // items at termination, Messages nests deltas in numbered blocks.
    chat_function: bool,
    items: Vec<Value>,
    block: Option<Value>,
    block_index: u64,
    partial: String,
    stop: Option<String>,
}

fn append(dest: &mut String, part: &Value, limit: usize) -> Result<()> {
    if !part.is_null() {
        let text = part.as_str().context("invalid model fragment")?;
        ensure!(dest.len() + text.len() <= limit, "oversized model fragment");
        dest.push_str(text);
    }
    Ok(())
}

impl Decoder {
    pub fn new(api: Api) -> Self {
        Self {
            api,
            queue: VecDeque::new(),
            finished: false,
            usage: Usage::default(),
            uncached: 0,
            cache_written: 0,
            call: ToolCall::default(),
            has_call: false,
            text_bytes: 0,
            chat_function: false,
            items: vec![],
            block: None,
            block_index: 0,
            partial: String::new(),
            stop: None,
        }
    }

    fn text(&mut self, value: &Value) -> Result<()> {
        let text = value.as_str().context("invalid assistant text")?;
        self.text_bytes += text.len();
        ensure!(self.text_bytes <= MAX_RESPONSE, "oversized assistant text");
        if !text.is_empty() {
            self.queue.push_back(Event::Text(text.to_owned()));
        }
        Ok(())
    }

    fn begin_call(&mut self, id: &Value, name: &Value) -> Result<()> {
        ensure!(!self.has_call, "only one tool call is allowed");
        self.has_call = true;
        append(&mut self.call.id, id, 512)?;
        append(&mut self.call.name, name, 128)
    }

    fn finish(&mut self) -> Result<()> {
        let call = if self.has_call {
            ensure!(
                !self.call.id.is_empty() && !self.call.name.is_empty(),
                "incomplete tool identity"
            );
            ensure!(
                self.call.arguments.len() <= 256 << 10,
                "oversized tool arguments"
            );
            let args: Value =
                serde_json::from_str(&self.call.arguments).context("invalid function arguments")?;
            ensure!(
                args.is_object(),
                "expected an object for function arguments"
            );
            Some(std::mem::take(&mut self.call))
        } else {
            None
        };
        self.queue.push_back(Event::Done {
            call,
            usage: self.usage,
        });
        self.finished = true;
        Ok(())
    }

    pub fn consume(&mut self, v: Value, stream: bool) -> Result<()> {
        if (!v["error"].is_null() && overflow(&v["error"]))
            || (v["type"] == "error" && overflow(&v))
            || (v["type"] == "response.failed" && overflow(&v["response"]["error"]))
        {
            return Err(ContextOverflow.into());
        }
        ensure!(v["error"].is_null(), "model rejected request");
        match self.api {
            Api::Chat => self.chat(&v, stream),
            Api::Openai => self.responses(v, stream),
            Api::Anthropic => self.messages(v, stream),
        }
    }

    /// Name the event still required at EOF. Each API terminates the
    /// entire turn separately from any individual function or text block.
    pub fn completion_event(&self) -> &'static str {
        match self.api {
            Api::Chat => "[DONE]",
            Api::Openai => "response.completed",
            Api::Anthropic => "message_stop",
        }
    }

    pub fn chat_done(&mut self) -> Result<()> {
        ensure!(self.api == Api::Chat, "unexpected end of stream");
        if self.stop.as_deref() == Some("length") {
            return Err(OutputLimit(self.usage).into());
        }
        ensure!(
            !self.has_call || (self.chat_function && self.stop.as_deref() == Some("tool_calls")),
            "invalid tool call"
        );
        ensure!(
            self.stop.as_deref() != Some("tool_calls") || self.has_call,
            "missing tool call"
        );
        self.finish()
    }

    fn chat(&mut self, v: &Value, stream: bool) -> Result<()> {
        let usage = &v["usage"];
        if usage.is_object() {
            self.usage = Usage {
                input_tokens: usage["prompt_tokens"].as_u64().unwrap_or_default(),
                output_tokens: usage["completion_tokens"].as_u64().unwrap_or_default(),
                cached_input_tokens: usage["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
                    .unwrap_or_default(),
            };
        }
        let choices = v["choices"].as_array().context("missing model choices")?;
        if stream && choices.is_empty() && usage.is_object() {
            return Ok(());
        }
        ensure!(choices.len() == 1, "expected one model choice");
        let choice = &choices[0];
        if !choice["finish_reason"].is_null() {
            let reason = choice["finish_reason"]
                .as_str()
                .context("invalid stop reason")?;
            ensure!(
                matches!(reason, "stop" | "tool_calls" | "length"),
                "model response interrupted"
            );
            self.stop = Some(reason.into());
        }
        // The final streaming usage block follows the finish reason.
        // Hold truncated calls until [DONE] and never expose their content.
        if self.stop.as_deref() == Some("length") {
            return if stream { Ok(()) } else { self.chat_done() };
        }
        let msg = &choice[if stream { "delta" } else { "message" }];
        ensure!(msg.is_object(), "missing model reply");
        if !msg["content"].is_null() {
            self.text(&msg["content"])?;
        }
        append(
            &mut self.call.reasoning_text,
            &msg["reasoning_content"],
            MAX_RESPONSE,
        )?;
        if !msg["tool_calls"].is_null() {
            let calls = msg["tool_calls"].as_array().context("invalid tool calls")?;
            ensure!(calls.len() <= 1, "only one tool call is allowed");
            if let Some(c) = calls.first() {
                ensure!(
                    c.get("index").is_none_or(|i| i == 0),
                    "only one tool call is allowed"
                );
                self.has_call = true;
                append(&mut self.call.id, &c["id"], 512)?;
                // The type is a discriminator, not a text delta. Some
                // providers repeat it on each argument fragment. Validate
                // every occurrence and require at least one before dispatch.
                if !c["type"].is_null() {
                    ensure!(c["type"] == "function", "invalid tool call type");
                    self.chat_function = true;
                }
                append(&mut self.call.name, &c["function"]["name"], 128)?;
                append(
                    &mut self.call.arguments,
                    &c["function"]["arguments"],
                    256 << 10,
                )?;
            }
        }
        if !stream {
            self.chat_done()?;
        }
        Ok(())
    }

    fn responses(&mut self, mut v: Value, stream: bool) -> Result<()> {
        if stream {
            match v["type"].as_str() {
                Some("response.output_text.delta") => return self.text(&v["delta"]),
                Some("response.output_item.done") => {
                    self.items.push(v["item"].take());
                    return Ok(());
                }
                Some("response.completed") => {
                    v = v["response"].take();
                    ensure!(v["status"] == "completed", "model response interrupted");
                }
                Some("response.incomplete")
                    if v["response"]["incomplete_details"]["reason"] == "max_output_tokens" =>
                {
                    v = v["response"].take();
                    v["status"] = json!("incomplete");
                }
                Some(
                    "response.failed" | "response.incomplete" | "response.cancelled" | "error",
                ) => bail!("model response interrupted"),
                // Function argument deltas are previews. The completed item
                // is authoritative even if the same arguments also arrived
                // in a function_call_arguments.done event.
                _ => return Ok(()),
            }
        }
        let usage = &v["usage"];
        self.usage = Usage {
            input_tokens: usage["input_tokens"].as_u64().unwrap_or_default(),
            output_tokens: usage["output_tokens"].as_u64().unwrap_or_default(),
            cached_input_tokens: usage["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or_default(),
        };
        if v["status"] == "incomplete" && v["incomplete_details"]["reason"] == "max_output_tokens" {
            return Err(OutputLimit(self.usage).into());
        }
        ensure!(
            v["status"] == "completed" && v["error"].is_null(),
            "model response interrupted"
        );
        if let Some(output) = v["output"].as_array_mut()
            && !output.is_empty()
        {
            self.items = std::mem::take(output);
        }
        let need_text = self.text_bytes == 0;
        for mut item in std::mem::take(&mut self.items) {
            match item["type"].as_str() {
                Some("function_call") => {
                    ensure!(
                        item["status"].is_null() || item["status"] == "completed",
                        "incomplete tool call"
                    );
                    self.begin_call(&item["call_id"], &item["name"])?;
                    append(&mut self.call.arguments, &item["arguments"], 256 << 10)?;
                }
                Some("message") if need_text => {
                    for part in item["content"]
                        .as_array()
                        .context("invalid message content")?
                    {
                        if part["type"] == "output_text" {
                            self.text(&part["text"])?;
                        }
                    }
                }
                Some("reasoning") if item["encrypted_content"].is_string() => {
                    // store=false means this response's remote ID cannot be
                    // dereferenced on a later call. Replay only the payload.
                    self.call
                        .reasoning
                        .push(json!({"type":"reasoning","summary":[],
                        "encrypted_content":item["encrypted_content"].take()}));
                }
                _ => {}
            }
        }
        self.finish()
    }

    fn message_usage(&mut self, v: &Value) {
        // Delta usage is cumulative, but providers omit unchanged fields.
        // Recompute the inclusive input sum without losing cached tokens.
        if let Some(n) = v["input_tokens"].as_u64() {
            self.uncached = n;
        }
        if let Some(n) = v["cache_read_input_tokens"].as_u64() {
            self.usage.cached_input_tokens = n;
        }
        if let Some(n) = v["cache_creation_input_tokens"].as_u64() {
            self.cache_written = n;
        }
        self.usage.input_tokens = self
            .uncached
            .saturating_add(self.cache_written)
            .saturating_add(self.usage.cached_input_tokens);
        if let Some(n) = v["output_tokens"].as_u64() {
            self.usage.output_tokens = n;
        }
    }

    fn message_block(&mut self, block: Value) -> Result<()> {
        match block["type"].as_str() {
            Some("tool_use") => {
                self.begin_call(&block["id"], &block["name"])?;
                self.call.arguments = if self.partial.is_empty() {
                    block["input"].to_string()
                } else {
                    std::mem::take(&mut self.partial)
                };
            }
            // Signed thinking and opaque redacted blocks must be returned
            // intact with tool results when extended thinking is enabled.
            Some("thinking" | "redacted_thinking") => self.call.reasoning.push(block),
            _ => {}
        }
        Ok(())
    }

    fn messages(&mut self, mut v: Value, stream: bool) -> Result<()> {
        if !stream {
            self.message_usage(&v["usage"]);
            self.stop = v["stop_reason"].as_str().map(str::to_owned);
            let blocks = v["content"]
                .as_array_mut()
                .context("missing message blocks")?;
            for block in std::mem::take(blocks) {
                if block["type"] == "text" {
                    self.text(&block["text"])?;
                }
                self.message_block(block)?;
            }
        } else {
            match v["type"].as_str() {
                Some("message_start") => self.message_usage(&v["message"]["usage"]),
                Some("content_block_start") => {
                    ensure!(
                        self.block.is_none() && v["index"] == self.block_index,
                        "unexpected block start"
                    );
                    let block = v["content_block"].take();
                    if block["type"] == "text" {
                        self.text(&block["text"])?;
                    }
                    self.block = Some(block);
                }
                Some("content_block_delta") => {
                    ensure!(v["index"] == self.block_index, "unexpected delta index");
                    let block = self.block.as_mut().context("delta outside block")?;
                    let d = &v["delta"];
                    match (block["type"].as_str(), d["type"].as_str()) {
                        (Some("tool_use"), Some("input_json_delta")) => {
                            append(&mut self.partial, &d["partial_json"], 256 << 10)?
                        }
                        (Some("text"), Some("text_delta")) => self.text(&d["text"])?,
                        (Some("thinking"), Some("thinking_delta" | "signature_delta")) => {
                            let key = if d["type"] == "thinking_delta" {
                                "thinking"
                            } else {
                                "signature"
                            };
                            if block[key].is_null() {
                                block[key] = json!("");
                            }
                            let Value::String(dest) = &mut block[key] else {
                                bail!("invalid thinking block")
                            };
                            append(dest, &d[key], MAX_RESPONSE)?;
                        }
                        (_, Some("citations_delta")) => {}
                        _ => bail!("unexpected message block delta"),
                    }
                }
                Some("content_block_stop") => {
                    ensure!(v["index"] == self.block_index, "unexpected block end");
                    let block = self.block.take().context("unopened content block")?;
                    self.message_block(block)?;
                    self.block_index += 1;
                }
                Some("message_delta") => {
                    self.message_usage(&v["usage"]);
                    self.stop = v["delta"]["stop_reason"].as_str().map(str::to_owned);
                }
                Some("message_stop") => return self.message_done(),
                Some("error") => bail!("model rejected request"),
                _ => {}
            }
            return Ok(());
        }
        self.message_done()
    }

    fn message_done(&mut self) -> Result<()> {
        ensure!(self.block.is_none(), "unterminated message block");
        match self.stop.as_deref() {
            Some("model_context_window_exceeded") => return Err(ContextOverflow.into()),
            Some("max_tokens") => return Err(OutputLimit(self.usage).into()),
            _ => (),
        }
        ensure!(
            matches!(
                (self.stop.as_deref(), self.has_call),
                (Some("tool_use"), true) | (Some("end_turn" | "stop_sequence"), false)
            ),
            "model response interrupted"
        );
        self.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_input_pressure_without_retrying_quota_or_partial_tools() -> Result<()> {
        for (api, v) in [
            (
                Api::Chat,
                json!({"error":{"code":"context_length_exceeded"}}),
            ),
            (
                Api::Openai,
                json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded"}}}),
            ),
            (
                Api::Anthropic,
                json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9000 tokens"}}),
            ),
        ] {
            let error = Decoder::new(api).consume(v, true).unwrap_err();
            assert!(error.is::<ContextOverflow>());
        }
        assert!(!overflow(
            &json!({"code":"rate_limit_exceeded","message":"prompt too long"})
        ));
        let mut decoder = Decoder::new(Api::Chat);
        decoder.consume(
            json!({"choices":[{"delta":{},"finish_reason":"length"}]}),
            true,
        )?;
        decoder.consume(
            json!({"choices":[],"usage":{"prompt_tokens":910,"completion_tokens":90}}),
            true,
        )?;
        let err = decoder.chat_done().unwrap_err();
        assert_eq!(
            err.downcast_ref::<OutputLimit>().unwrap().0.output_tokens,
            90
        );
        assert!(decoder.queue.is_empty());
        let mut decoder = Decoder::new(Api::Chat);
        let call = json!({"id":"x","type":"function","function":{"name":"tool","arguments":"{}"}});
        assert!(
            decoder
                .consume(
                    json!({"choices":[{"message":{"tool_calls":[call]}}]}),
                    false
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn message_deltas_preserve_omitted_cache_fields() {
        let mut d = Decoder::new(Api::Anthropic);
        d.message_usage(&json!({"input_tokens":100,"cache_read_input_tokens":8000,"cache_creation_input_tokens":100}));
        d.message_usage(&json!({"input_tokens":100,"output_tokens":3}));
        assert_eq!(d.usage.input_tokens, 8200);
        d.message_usage(&json!({"cache_read_input_tokens":7900}));
        assert_eq!(
            d.usage,
            Usage {
                input_tokens: 8100,
                cached_input_tokens: 7900,
                output_tokens: 3
            }
        );
    }

    #[test]
    fn chat_fragments_stay_private_until_the_terminal_event() -> Result<()> {
        let mut decoder = Decoder::new(Api::Chat);
        for delta in [
            json!({"reasoning_content":"{\"type\":\"click\"}\n"}),
            json!({"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"screen","arguments":"{"}}]}),
            json!({"tool_calls":[{"index":0,"function":{"name":"shot","arguments":"}"}}]}),
        ] {
            decoder.consume(json!({"choices":[{"delta":delta}]}), true)?;
            assert!(decoder.queue.is_empty());
        }
        decoder.consume(
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            true,
        )?;
        decoder.consume(
            json!({"choices":[],"usage":{"prompt_tokens":24,"completion_tokens":8}}),
            true,
        )?;
        decoder.chat_done()?;
        let Some(Event::Done {
            call: Some(call),
            usage,
        }) = decoder.queue.pop_front()
        else {
            panic!("missing call")
        };
        assert_eq!(
            (call.name.as_str(), call.arguments.as_str()),
            ("screenshot", "{}")
        );
        assert_eq!(usage.input_tokens, 24);
        Ok(())
    }

    #[test]
    fn chat_call_type_can_repeat_but_cannot_change_between_fragments() -> Result<()> {
        // One call ID and name can span multiple argument fragments. The
        // type may be present on every fragment or just the first one.
        for kind in [json!("function"), Value::Null, json!("custom")] {
            let mut decoder = Decoder::new(Api::Chat);
            decoder.consume(
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"type":"function",
                    "id":"c1","function":{"name":"computer","arguments":"{"}}]}}]}),
                true,
            )?;
            let rest = decoder.consume(
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"type":kind,
                    "function":{"arguments":r#""actions":[]}"#}}]},"finish_reason":"tool_calls"}]}),
                true,
            );
            assert!(decoder.queue.is_empty());
            let result = rest.and_then(|()| decoder.chat_done());
            if kind == "custom" {
                assert!(result.is_err() && decoder.queue.is_empty());
                continue;
            }
            result?;
            let Some(Event::Done {
                call: Some(call), ..
            }) = decoder.queue.pop_front()
            else {
                panic!("expected a single function call")
            };
            assert_eq!(call.id, "c1");
            assert_eq!(call.name, "computer");
            assert_eq!(call.arguments, r#"{"actions":[]}"#);
            assert!(decoder.queue.is_empty());
        }
        Ok(())
    }

    #[test]
    fn responses_previews_and_final_output_are_one_call() -> Result<()> {
        let mut decoder = Decoder::new(Api::Openai);
        let item =
            json!({"type":"function_call","call_id":"a","name":"screenshot","arguments":"{}"});
        for v in [
            json!({"type":"response.function_call_arguments.delta","delta":"{}"}),
            json!({"type":"response.function_call_arguments.done","arguments":"{}"}),
            json!({"type":"response.output_item.done","item":item}),
        ] {
            decoder.consume(v, true)?;
            assert!(decoder.queue.is_empty());
        }
        decoder.consume(
            json!({"type":"response.completed","response":{"status":"completed","output":[item]}}),
            true,
        )?;
        assert!(
            matches!(decoder.queue.pop_front(),Some(Event::Done{call:Some(c),..}) if c.id=="a")
        );
        assert!(decoder.queue.is_empty());
        Ok(())
    }

    #[test]
    fn messages_reassemble_tool_input_and_keep_signed_thinking_off_the_text_channel() -> Result<()>
    {
        let mut d = Decoder::new(Api::Anthropic);
        for v in [
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signature"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        ] {
            d.consume(v, true)?;
            assert!(d.queue.is_empty());
        }
        d.consume(json!({"type":"message_stop"}), true)?;
        let Some(Event::Done {
            call: Some(call), ..
        }) = d.queue.pop_front()
        else {
            panic!("missing result")
        };
        assert_eq!(call.arguments, r#"{"path":"a"}"#);
        assert_eq!(call.reasoning[0]["signature"], "signature");
        Ok(())
    }

    #[test]
    fn interruptions_and_parallel_calls_cannot_complete() {
        for (api, event) in [
            (
                Api::Chat,
                json!({"choices":[{"delta":{"tool_calls":[{"index":1}]}}]}),
            ),
            (Api::Openai, json!({"type":"response.incomplete"})),
            (
                Api::Openai,
                json!({"type":"response.completed","response":{"status":"completed","output":[
                {"type":"function_call","call_id":"a","name":"read","arguments":"{}"},
                {"type":"function_call","call_id":"b","name":"read","arguments":"{}"}]}}),
            ),
            (Api::Anthropic, json!({"type":"message_stop"})),
            (
                Api::Anthropic,
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}),
            ),
        ] {
            let mut d = Decoder::new(api);
            assert!(d.consume(event, true).is_err());
            assert!(!d.finished && d.queue.is_empty());
        }
    }
}
