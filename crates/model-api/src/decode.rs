//! Validate stop reasons and reassemble complete native tool batches.
//! Only ordinary assistant text may become desktop action lines. Thinking,
//! signatures and reasoning summaries must never enter the action parser.
use super::{Api, ContextOverflow, Event, MAX_RESPONSE, OutputLimit, ToolBatch, ToolCall, Usage};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

/// A small response can contain thousands of empty calls or a maliciously
/// large stream index. Bound both the decoder and downstream fan-out.
pub const MAX_CALLS: usize = u64::BITS as usize;

/// A gateway may include empty tool arrays in every delta. Only accept
/// a message for direct delivery when it contains no refusal or action.
pub(super) fn standalone_reply(message: &Value) -> bool {
    message["refusal"].is_null()
        && message["function_call"].is_null()
        && ["tool_calls", "server_tool_calls"].iter().all(|key| {
            let value = &message[*key];
            value.is_null() || value.as_array().is_some_and(Vec::is_empty)
        })
}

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
    pub(super) persistent: Option<std::sync::Arc<super::persistent::Budget>>,
    // For an exact text result a refusal or action invalidates even
    // previously received prose. A conversational turn can handle both.
    text_only: bool,
    pub queue: VecDeque<Event>,
    pub finished: bool,
    usage: Usage,
    uncached: u64,
    batch: ToolBatch,
    text_bytes: usize,
    // Chat appends directly to the indexed batch. Responses repeats complete
    // items at termination and Messages nests deltas in numbered blocks.
    items: Vec<(u64, Value)>,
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
            persistent: None,
            text_only: false,
            queue: VecDeque::new(),
            finished: false,
            usage: Usage::default(),
            uncached: 0,
            batch: ToolBatch::default(),
            text_bytes: 0,
            items: vec![],
            block: None,
            block_index: 0,
            partial: String::new(),
            stop: None,
        }
    }

    pub fn text_only(api: Api) -> Self {
        Self {
            text_only: true,
            ..Self::new(api)
        }
    }

    // Hosted search can send the same URL as a result, a streaming citation
    // and a final annotation. Treat all of them as data, never as local calls.
    fn source(&mut self, value: &Value) {
        if let Some(url) = value["url"]
            .as_str()
            .or_else(|| value["url_citation"]["url"].as_str())
            && url.len() <= 4096
            && (url.starts_with("https://") || url.starts_with("http://"))
            && self.batch.sources.len() < 64
            && !self.batch.sources.iter().any(|s| s == url)
        {
            self.batch.sources.push(url.to_string());
        }
    }

    fn sources(&mut self, array: &Value) {
        if let Some(items) = array.as_array() {
            for item in items {
                self.source(item);
            }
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

    fn begin_call(&mut self, id: &Value, name: &Value) -> Result<&mut ToolCall> {
        ensure!(
            self.batch.calls.len() < MAX_CALLS,
            "Tool batch exceeds {MAX_CALLS} calls. Batch rejected."
        );
        let mut call = ToolCall::default();
        append(&mut call.id, id, 512)?;
        append(&mut call.name, name, 128)?;
        Ok(self.batch.calls.push_mut(call))
    }

    fn finish(&mut self) -> Result<()> {
        // Do not deliver a valid prefix of a malformed or truncated batch.
        // A duplicate ID would make a later result ambiguous on replay.
        let mut ids = HashSet::with_capacity(self.batch.calls.len());
        for (index, call) in self.batch.calls.iter().enumerate() {
            ensure!(
                !call.id.is_empty() && !call.name.is_empty(),
                "calls[{index}] needs a tool name and call ID. Batch rejected."
            );
            ensure!(
                ids.insert(&call.id),
                "calls[{index}] repeats a tool call ID. Batch rejected."
            );
            ensure!(
                call.arguments.len() <= 256 << 10,
                "calls[{index}] arguments exceed 256 KiB. Batch rejected."
            );
            // Keep the slot and JSON location, never the argument text.
            // This is a protocol failure before any native call is admitted.
            let args: Value = serde_json::from_str(&call.arguments).map_err(|e|
                anyhow::anyhow!("calls[{index}] has invalid JSON arguments at line {}, column {}. Batch rejected.",
                    e.line(), e.column()))?;
            ensure!(
                args.is_object(),
                "calls[{index}] arguments must be a JSON object. Batch rejected."
            );
        }
        self.queue.push_back(Event::Done {
            batch: std::mem::take(&mut self.batch),
            usage: self.usage,
        });
        self.finished = true;
        Ok(())
    }

    pub fn consume(&mut self, v: Value, stream: bool) -> Result<()> {
        if !v["error"].is_null() || v["type"] == "error" || v["type"] == "response.failed" {
            let error = if v["type"] == "response.failed" {
                &v["response"]["error"]
            } else {
                v.get("error").filter(|e| !e.is_null()).unwrap_or(&v)
            };
            if overflow(error) {
                return Err(ContextOverflow.into());
            }
            if super::retry::temporary_event(error) {
                return Err(super::Transient::new("temporary model service error").into());
            }
            return Err(super::retry::Rejection::Event.into());
        }
        match self.api {
            Api::QwenRealtime => self.realtime(v),
            Api::OpenaiCompletions => self.chat(&v, stream),
            Api::OpenaiResponses => self.responses(v, stream),
            Api::AnthropicMessages => self.messages(v, stream),
        }
    }

    /// Name the event still required at EOF. Each API terminates the
    /// entire turn separately from any individual function or text block.
    pub fn completion_event(&self) -> &'static str {
        match self.api {
            Api::QwenRealtime => "response.done",
            Api::OpenaiCompletions => "[DONE]",
            Api::OpenaiResponses => "response.completed",
            Api::AnthropicMessages => "message_stop",
        }
    }

    pub fn chat_done(&mut self) -> Result<()> {
        ensure!(
            self.api == Api::OpenaiCompletions,
            "unexpected end of stream"
        );
        if self.stop.as_deref() == Some("length") {
            return Err(OutputLimit(self.usage).into());
        }
        ensure!(
            self.batch.calls.is_empty() || self.stop.as_deref() == Some("tool_calls"),
            "tool batch requires finish_reason=tool_calls"
        );
        ensure!(
            self.stop.as_deref() != Some("tool_calls") || !self.batch.calls.is_empty(),
            "missing tool call"
        );
        self.finish()
    }

    fn server_usage(&mut self, usage: &Value) {
        // Usage events are cumulative within a turn. A later partial
        // event may omit a counter reported by an earlier event.
        let tools = &usage["server_tool_use"];
        if let Some(n) = tools["web_search_requests"].as_u64() {
            self.usage.web_search_requests = n;
        }
        if let Some(n) = tools["web_fetch_requests"].as_u64() {
            self.usage.web_fetch_requests = n;
        }
    }

    fn chat(&mut self, v: &Value, stream: bool) -> Result<()> {
        self.batch.observe_tier(&v["service_tier"]);
        let usage = &v["usage"];
        if usage.is_object() {
            self.usage = Usage {
                cache_write_tokens: 0,
                input_tokens: usage["prompt_tokens"].as_u64().unwrap_or_default(),
                output_tokens: usage["completion_tokens"].as_u64().unwrap_or_default(),
                cached_input_tokens: usage["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
                    .unwrap_or_default(),
                ..self.usage
            };
            self.server_usage(usage);
        }
        let choices = v["choices"].as_array().context("missing model choices")?;
        if stream && choices.is_empty() && usage.is_object() {
            return Ok(());
        }
        ensure!(choices.len() == 1, "expected one model choice");
        let choice = &choices[0];
        let after_finish = self.stop.is_some();
        // Some gateways serialize a pending reason as "" instead of null.
        // Treat it as absent only in SSE. It cannot authorize a batch at
        // [DONE] or erase a length limit while waiting for usage.
        let reason = &choice["finish_reason"];
        if !reason.is_null() && (!stream || reason != "") {
            // Distinguish a refusal from an incompatible endpoint without
            // echoing arbitrary provider strings into diagnostics.
            let reason = reason
                .as_str()
                .context("invalid Chat Completions finish_reason")?;
            match reason {
                "stop" | "tool_calls" | "length" => {}
                "content_filter" => bail!("model response blocked by content_filter"),
                "function_call" => bail!("legacy function_call is unsupported, use tool_calls"),
                _ => bail!("unsupported Chat Completions finish_reason"),
            }
            // A later chunk must not turn a truncated batch into an
            // executable one by overwriting the first terminal reason.
            ensure!(
                self.stop.as_deref().is_none_or(|prior| prior == reason),
                "conflicting Chat Completions finish_reason values"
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
        if self.text_only {
            // A complete JSON message has no following [DONE] event to
            // distinguish a finished answer from an interrupted one.
            ensure!(
                (stream || (choice["finish_reason"] == "stop" && msg["content"].is_string()))
                    && standalone_reply(msg),
                "expected a complete text reply"
            );
        }
        self.sources(&msg["annotations"]);
        // The server already performed these operations. Keep provenance
        // from its results, never reissue them as local function calls.
        for call in msg["server_tool_calls"].as_array().into_iter().flatten() {
            if call["type"] == "deepseek_web_search" {
                self.sources(&call["results"]);
            }
        }
        if !msg["content"].is_null() {
            self.text(&msg["content"])?;
        }
        append(
            &mut self.batch.reasoning_text,
            &msg["reasoning_content"],
            MAX_RESPONSE,
        )?;
        if !msg["tool_calls"].is_null() {
            let calls = msg["tool_calls"].as_array().context("invalid tool calls")?;
            // The terminal frame can contain the last argument bytes.
            // Later usage frames cannot add work to the closed batch.
            ensure!(
                !after_finish || calls.is_empty(),
                "tool call after Chat Completions finish_reason"
            );
            for (position, c) in calls.iter().enumerate() {
                // A streaming delta may omit the discriminator entirely.
                // Only function fields contribute to the eventual name and
                // arguments, both required by finish() for every index.
                // Reject any conflicting fragment before it can be folded
                // into a valid call. Complete JSON messages still need type.
                let function = &c["function"];
                ensure!(
                    c.is_object() && (function.is_null() || function.is_object()),
                    "invalid tool call fragment"
                );
                ensure!(
                    (c["type"] == "function" || (stream && c["type"].is_null()))
                        && c["custom"].is_null(),
                    "invalid tool call type"
                );
                // Non-streaming calls are ordered by array position. In SSE,
                // index is local to the entire turn, not to this delta.
                let index = match c.get("index") {
                    Some(value) => usize::try_from(value.as_u64().context("invalid tool index")?)?,
                    None if !stream => position,
                    None if calls.len() == 1 && self.batch.calls.len() <= 1 => 0,
                    None => bail!("ambiguous streaming tool index"),
                };
                ensure!(
                    index < MAX_CALLS && (stream || index == position),
                    "invalid tool index"
                );
                if self.batch.calls.len() <= index {
                    self.batch.calls.resize_with(index + 1, ToolCall::default);
                }
                let call = &mut self.batch.calls[index];
                append(&mut call.id, &c["id"], 512)?;
                append(&mut call.name, &function["name"], 128)?;
                append(&mut call.arguments, &function["arguments"], 256 << 10)?;
            }
        }
        if !stream {
            self.chat_done()?;
        }
        Ok(())
    }

    // Arguments and individual completed items are only previews. The final
    // Realtime envelope repeats the authoritative batch in Responses order.
    fn realtime(&mut self, mut event: Value) -> Result<()> {
        match event["type"].as_str() {
            Some("response.text.delta") => self.text(&event["delta"]),
            Some("response.done") => {
                let mut response = event["response"].take();
                let items = response["output"]
                    .as_array_mut()
                    .context("missing realtime output")?;
                ensure!(!items.is_empty(), "empty realtime output");
                for item in items {
                    ensure!(
                        item["status"] == "completed" && standalone_reply(item),
                        "invalid realtime output"
                    );
                    match item["type"].as_str() {
                        Some("function_call") if !self.text_only => {}
                        Some("message") => {
                            ensure!(item["role"] == "assistant", "invalid realtime role");
                            for part in item["content"]
                                .as_array_mut()
                                .context("missing realtime content")?
                            {
                                ensure!(part["type"] == "text", "expected realtime text");
                                part["type"] = json!("output_text");
                            }
                        }
                        _ => bail!("unexpected realtime output"),
                    }
                }
                self.responses(response, false)
            }
            Some("response.refusal.delta" | "response.refusal.done" | "response.audio.delta") => {
                bail!("expected a complete text reply")
            }
            _ => Ok(()),
        }
    }

    fn responses(&mut self, mut v: Value, stream: bool) -> Result<()> {
        let response = if stream { &v["response"] } else { &v };
        self.batch.observe_tier(&response["service_tier"]);
        if let Some(budget) = &self.persistent {
            if response["incomplete_details"]["reason"] == "reasoning_deadline_exceeded" {
                bail!("persistent reasoning deadline reached");
            }
            // A stream can break after acknowledging the deadline but
            // before committing a tool batch. Bind retries immediately.
            if stream && v["type"] == "response.output_item.done" {
                budget.observe(&v["item"])?;
            }
            if let Some(items) = response["output"].as_array() {
                for item in items {
                    budget.observe(item)?;
                }
            }
        }
        if stream {
            match v["type"].as_str() {
                Some("response.refusal.delta" | "response.refusal.done") if self.text_only => {
                    bail!("expected a complete text reply")
                }
                Some("response.output_text.delta") => return self.text(&v["delta"]),
                Some("response.output_text.annotation.added") => {
                    self.source(&v["annotation"]);
                    return Ok(());
                }
                Some("response.output_item.done") => {
                    let index = match v.get("output_index") {
                        Some(index) => index.as_u64().context("invalid output index")?,
                        None => self.items.len() as u64,
                    };
                    self.items.push((index, v["item"].take()));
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
            cache_write_tokens: 0,
            input_tokens: usage["input_tokens"].as_u64().unwrap_or_default(),
            output_tokens: usage["output_tokens"].as_u64().unwrap_or_default(),
            cached_input_tokens: usage["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or_default(),
            ..Default::default()
        };
        self.server_usage(usage);
        if v["status"] == "incomplete" && v["incomplete_details"]["reason"] == "max_output_tokens" {
            return Err(OutputLimit(self.usage).into());
        }
        ensure!(
            v["status"] == "completed" && v["error"].is_null(),
            "model response interrupted"
        );
        if let Some(budget) = &self.persistent {
            budget.validate()?;
        }
        let mut items = if let Some(output) = v["output"].as_array_mut()
            && !output.is_empty()
        {
            std::mem::take(output)
        } else {
            // Some endpoints send only item completions and a terminal
            // status. Never let completion order reorder desktop input.
            self.items.sort_unstable_by_key(|(index, _)| *index);
            let mut items = Vec::with_capacity(self.items.len());
            for (index, item) in self.items.drain(..) {
                ensure!(
                    index == items.len() as u64,
                    "missing or duplicate response item"
                );
                items.push(item);
            }
            items
        };
        let need_text = self.text_bytes == 0;
        for item in &mut items {
            if self.persistent.is_some() {
                // Only assistant output and the item families we expose
                // may be replayed. A relay must not introduce an input
                // message or a tool receipt in the assistant sequence.
                ensure!(
                    matches!(
                        item["type"].as_str(),
                        Some(
                            "function_call"
                                | "reasoning_deadline"
                                | "clock_call"
                                | "reasoning"
                                | "message"
                                | "web_search_call"
                        )
                    ) && (item["role"].is_null() || item["role"] == "assistant"),
                    "unexpected persistent Responses output item"
                );
            }
            if self.text_only {
                ensure!(
                    matches!(item["type"].as_str(), Some("message" | "reasoning"))
                        && (item["status"].is_null() || item["status"] == "completed"),
                    "expected a complete text reply"
                );
            }
            match item["type"].as_str() {
                Some("function_call") => {
                    ensure!(
                        item["status"].is_null() || item["status"] == "completed",
                        "incomplete tool call"
                    );
                    let call = self.begin_call(&item["call_id"], &item["name"])?;
                    append(&mut call.arguments, &item["arguments"], 256 << 10)?;
                }
                Some("web_search_call") => {
                    self.sources(&item["action"]["sources"]);
                    self.source(&item["action"]);
                }
                Some("message") => {
                    for part in item["content"]
                        .as_array()
                        .context("invalid message content")?
                    {
                        ensure!(
                            !self.text_only || part["type"] == "output_text",
                            "expected a complete text reply"
                        );
                        self.sources(&part["annotations"]);
                        if need_text && part["type"] == "output_text" {
                            self.text(&part["text"])?;
                        }
                    }
                }
                Some("reasoning")
                    if self.persistent.is_none() && item["encrypted_content"].is_string() =>
                {
                    // store=false means this response's remote ID cannot be
                    // dereferenced on a later call. Replay only the payload.
                    self.batch
                        .reasoning
                        .push(json!({"type":"reasoning","summary":[],
                        "encrypted_content":item["encrypted_content"].take()}));
                }
                _ => {}
            }
        }
        if self.persistent.is_some() {
            self.batch.response_items = items;
        }
        self.finish()
    }

    fn message_usage(&mut self, v: &Value) {
        // Anthropic service_tier describes capacity allocation. The
        // independent inference-speed receipt lives in usage.speed.
        self.batch.observe_tier(&v["speed"]);
        self.server_usage(v);
        // Delta usage is cumulative, but providers omit unchanged fields.
        // Recompute the inclusive input sum without losing cached tokens.
        if let Some(n) = v["input_tokens"].as_u64() {
            self.uncached = n;
        }
        if let Some(n) = v["cache_read_input_tokens"].as_u64() {
            self.usage.cached_input_tokens = n;
        }
        if let Some(n) = v["cache_creation_input_tokens"].as_u64() {
            self.usage.cache_write_tokens = n;
        }
        self.usage.input_tokens = self
            .uncached
            .saturating_add(self.usage.cache_write_tokens)
            .saturating_add(self.usage.cached_input_tokens);
        if let Some(n) = v["output_tokens"].as_u64() {
            self.usage.output_tokens = n;
        }
    }

    fn message_block(&mut self, mut block: Value) -> Result<()> {
        match block["type"].as_str() {
            Some("text") => self.sources(&block["citations"]),
            Some("server_tool_use") => {
                if !self.partial.is_empty() {
                    block["input"] = serde_json::from_str(&std::mem::take(&mut self.partial))?;
                }
                self.batch.reasoning.push(block);
            }
            Some("web_search_tool_result" | "web_fetch_tool_result") => {
                self.sources(&block["content"]);
                self.source(&block["content"]);
                self.batch.reasoning.push(block);
            }
            Some("tool_use") => {
                let arguments = if self.partial.is_empty() {
                    block["input"].to_string()
                } else {
                    std::mem::take(&mut self.partial)
                };
                self.begin_call(&block["id"], &block["name"])?.arguments = arguments;
            }
            // Signed thinking and opaque redacted blocks must be returned
            // intact with tool results when extended thinking is enabled.
            Some("thinking" | "redacted_thinking") => self.batch.reasoning.push(block),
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
                        (Some("tool_use" | "server_tool_use"), Some("input_json_delta")) => {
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
                        (_, Some("citations_delta")) => self.source(&d["citation"]),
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
                (self.stop.as_deref(), !self.batch.calls.is_empty()),
                (Some("tool_use"), true) | (Some("end_turn" | "stop_sequence"), false)
            ) || (self.stop.as_deref() == Some("pause_turn")
                && self.batch.calls.is_empty()
                && self
                    .batch
                    .reasoning
                    .iter()
                    .any(|b| b["type"] == "server_tool_use")),
            "model response interrupted"
        );
        self.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_hosted_search_counts_once_and_keeps_only_source_urls() -> Result<()> {
        for stream in [false, true] {
            let mut decoder = Decoder::new(Api::OpenaiCompletions);
            let msg = json!({
                "server_tool_calls":[{"type":"deepseek_web_search","id":"search","results":[
                    {"url":"https://example.org/a","snippet":"not a local command"},
                    {"url":"https://example.org/b"}]}],
                "annotations":[{"url":"https://example.org/a"}],
                "tool_calls":[{"index":0,"id":"done","type":"function",
                    "function":{"name":"handoff","arguments":"{}"}}]
            });
            let usage = json!({"prompt_tokens":12,"completion_tokens":4,
                "server_tool_use":{"web_search_requests":3,"web_fetch_requests":1}});
            if stream {
                decoder.consume(
                    json!({"choices":[{"delta":msg, "finish_reason":"tool_calls"}]}),
                    true,
                )?;
                decoder.consume(json!({"choices":[],"usage":usage}), true)?;
                decoder.chat_done()?;
            } else {
                decoder.consume(
                    json!({"choices":[{"message":msg,"finish_reason":"tool_calls"}],"usage":usage}),
                    false,
                )?;
            }
            let Some(Event::Done { batch, usage }) = decoder.queue.pop_front() else {
                panic!()
            };
            assert_eq!(batch.calls.len(), 1);
            assert_eq!(batch.calls[0].name, "handoff");
            assert_eq!(
                batch.sources,
                ["https://example.org/a", "https://example.org/b"]
            );
            assert_eq!(
                (usage.web_search_requests, usage.web_fetch_requests),
                (3, 1)
            );
            let mut sum = usage;
            sum.add(usage);
            assert_eq!((sum.web_search_requests, sum.web_fetch_requests), (6, 2));
        }
        Ok(())
    }

    #[test]
    fn hosted_search_does_not_turn_into_a_local_function() -> Result<()> {
        let mut decoder = Decoder::new(Api::AnthropicMessages);
        for part in [
            json!({"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"srv","name":"web_search","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"one\"}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"srv","content":[{"url":"https://example.org/"}]}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"one","name":"handoff","input":{"completed":true}}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            json!({"type":"message_stop"}),
        ] {
            decoder.consume(part, true)?;
        }
        let Some(Event::Done { batch, .. }) = decoder.queue.pop_front() else {
            panic!()
        };
        assert_eq!(batch.calls.len(), 1);
        assert_eq!(batch.calls[0].arguments, r#"{"completed":true}"#);
        assert_eq!(batch.sources, ["https://example.org/"]);
        assert_eq!(batch.reasoning[0]["input"]["query"], "one");
        Ok(())
    }

    #[test]
    fn classify_input_pressure_without_retrying_quota_or_partial_tools() -> Result<()> {
        for (api, v) in [
            (
                Api::OpenaiCompletions,
                json!({"error":{"code":"context_length_exceeded"}}),
            ),
            (
                Api::OpenaiResponses,
                json!({"type":"response.failed","response":{"error":{"code":"context_length_exceeded"}}}),
            ),
            (
                Api::AnthropicMessages,
                json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9000 tokens"}}),
            ),
        ] {
            let error = Decoder::new(api).consume(v, true).unwrap_err();
            assert!(error.is::<ContextOverflow>());
        }
        assert!(!overflow(
            &json!({"code":"rate_limit_exceeded","message":"prompt too long"})
        ));
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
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
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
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
        let mut d = Decoder::new(Api::AnthropicMessages);
        d.message_usage(&json!({"input_tokens":100,"cache_read_input_tokens":8000,"cache_creation_input_tokens":100}));
        d.message_usage(&json!({"input_tokens":100,"output_tokens":3}));
        assert_eq!(d.usage.input_tokens, 8200);
        d.message_usage(&json!({"cache_read_input_tokens":7900}));
        assert_eq!(
            d.usage,
            Usage {
                input_tokens: 8100,
                cached_input_tokens: 7900,
                cache_write_tokens: 100,
                output_tokens: 3,
                ..Default::default()
            }
        );
    }

    #[test]
    fn chat_fragments_stay_private_until_the_terminal_event() -> Result<()> {
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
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
        let Some(Event::Done { batch, usage }) = decoder.queue.pop_front() else {
            panic!("missing call")
        };
        let [call] = batch.calls.as_slice() else {
            panic!("expected one call")
        };
        assert_eq!(
            (call.name.as_str(), call.arguments.as_str()),
            ("screenshot", "{}")
        );
        assert_eq!(usage.input_tokens, 24);
        Ok(())
    }

    #[test]
    fn chat_reassembles_interleaved_calls_by_index_and_rejects_ambiguous_batches() -> Result<()> {
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
        for delta in [
            json!({"tool_calls":[
                {"index":1,"id":"b","function":{"name":"write","arguments":"{"}},
                {"index":0,"type":"function","id":"a","function":{"name":"r","arguments":"{"}}]}),
            json!({"tool_calls":[{"index":0,"function":{"name":"ead","arguments":r#""path":"p"}"#}}]}),
            json!({"tool_calls":[{"index":1,"function":{"arguments":r#""path":"q"}"#}}]}),
        ] {
            decoder.consume(json!({"choices":[{"delta":delta}]}), true)?;
            assert!(decoder.queue.is_empty());
        }
        decoder.consume(
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            true,
        )?;
        decoder.chat_done()?;
        let Some(Event::Done { batch, .. }) = decoder.queue.pop_front() else {
            panic!("no batch")
        };
        assert_eq!(batch.calls.len(), 2);
        for (call, (id, name, path)) in batch
            .calls
            .iter()
            .zip([("a", "read", "p"), ("b", "write", "q")])
        {
            assert_eq!(call.id, id);
            assert_eq!(call.name, name);
            assert_eq!(
                serde_json::from_str::<Value>(&call.arguments)?["path"],
                path
            );
        }
        for second in [
            json!({"index":2,"id":"b","type":"function","function":{"name":"read","arguments":"{}"}}),
            json!({"index":1,"id":"b","function":{"arguments":"{}"}}),
            json!({"index":1,"function":{"name":"read","arguments":"{}"}}),
            json!({"index":1,"id":"b","type":"function","function":{"name":"read","arguments":"{"}}),
            json!({"index":1,"id":"a","type":"function","function":{"name":"read","arguments":"{}"}}),
        ] {
            let mut decoder = Decoder::new(Api::OpenaiCompletions);
            decoder.consume(json!({"choices":[{"finish_reason":"tool_calls","delta":{"tool_calls":[
                {"index":0,"id":"a","type":"function","function":{"name":"read","arguments":"{}"}},second
            ]}}]}), true)?;
            assert!(decoder.chat_done().is_err());
            assert!(decoder.queue.is_empty());
        }
        Ok(())
    }

    #[test]
    fn chat_pending_reason_cannot_authorize_a_tool_batch() -> Result<()> {
        let call = json!({"index":0,"id":"a","function":{"name":"read","arguments":"{}"}});
        let pending = json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":""}]});
        // A pending reason must leave the real termination outcome intact.
        for (reason, expected) in [
            ("", "finish_reason=tool_calls"),
            ("stop", "finish_reason=tool_calls"),
            ("content_filter", "content_filter"),
            ("function_call", "legacy function_call"),
            (
                "private-value",
                "unsupported Chat Completions finish_reason",
            ),
        ] {
            let mut decoder = Decoder::new(Api::OpenaiCompletions);
            decoder.consume(pending.clone(), true)?;
            let end = json!({"choices":[{"delta":{},"finish_reason":reason}]});
            let result = decoder
                .consume(end, true)
                .and_then(|()| decoder.chat_done());
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(expected) && !error.contains("private-value"),
                "{error}"
            );
            assert!(decoder.queue.is_empty());
        }
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
        decoder.consume(pending.clone(), true)?;
        decoder.consume(
            json!({"choices":[{"delta":{},"finish_reason":"length"}]}),
            true,
        )?;
        let end = json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]});
        assert!(decoder.consume(end.clone(), true).is_err() && decoder.queue.is_empty());

        let mut decoder = Decoder::new(Api::OpenaiCompletions);
        decoder.consume(end, true)?;
        assert!(decoder.consume(pending, true).is_err() && decoder.queue.is_empty());
        Ok(())
    }

    #[test]
    fn chat_infers_only_streamed_function_calls() {
        let call = json!({"index":0,"id":"a","function":{"name":"read","arguments":"{}"}});
        let mut decoder = Decoder::new(Api::OpenaiCompletions);
        let mixed = json!({"tool_calls":[call,{"index":0,"custom":{"input":"data"}}]});
        assert!(
            decoder
                .consume(json!({"choices":[{"delta":mixed}]}), true)
                .is_err()
        );
        assert!(decoder.queue.is_empty());

        // The complete message schema has a required type discriminator.
        let message = json!({"tool_calls":[call]});
        let reply = json!({"choices":[{"message":message,"finish_reason":"tool_calls"}]});
        assert!(
            Decoder::new(Api::OpenaiCompletions)
                .consume(reply, false)
                .is_err()
        );
    }

    #[test]
    fn chat_call_type_can_repeat_but_cannot_change_between_fragments() -> Result<()> {
        // One call ID and name can span multiple argument fragments. The
        // type may be present on every fragment or just the first one.
        for kind in [json!("function"), Value::Null, json!("custom")] {
            let mut decoder = Decoder::new(Api::OpenaiCompletions);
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
            let Some(Event::Done { batch, .. }) = decoder.queue.pop_front() else {
                panic!("expected a single function call")
            };
            let [call] = batch.calls.as_slice() else {
                panic!("expected one call")
            };
            assert_eq!(call.id, "c1");
            assert_eq!(call.name, "computer");
            assert_eq!(call.arguments, r#"{"actions":[]}"#);
            assert!(decoder.queue.is_empty());
        }
        Ok(())
    }

    #[test]
    fn persistent_binds_streamed_deadline_before_admitting_local_work() -> Result<()> {
        use crate::persistent::Budget;
        use std::sync::Arc;
        let marker =
            json!({"type":"reasoning_deadline","id":"rd_1","deadline":"2099-02-13T08:11:12Z"});
        let mut decoder = Decoder::new(Api::OpenaiResponses);
        let budget = Arc::new(Budget::new());
        decoder.persistent = Some(budget.clone());
        let tool = json!({"type":"function_call","name":"read","call_id":"f","arguments":"{}"});
        decoder.consume(
            json!({"type":"response.output_item.done","item":marker}),
            true,
        )?;
        assert!(decoder.queue.is_empty());
        // A retry after losing the first stream, or a checkpoint that
        // drops its first exchange, must still reuse the original clock.
        let mut body = json!({"input":[{"role":"user","content":"goal"}],"tools":[]});
        budget.apply(&mut body)?;
        assert_eq!(body["input"][1], marker);
        assert_eq!(
            body["reasoning"]["experimental"]["persistent"]["deadline"],
            "24h"
        );
        assert!(budget.remaining()? <= crate::persistent::WINDOW);
        decoder.consume(
            json!({"type":"response.output_item.done","item":tool}),
            true,
        )?;
        decoder.consume(
            json!({"type":"response.completed","response":{"status":"completed"}}),
            true,
        )?;
        assert!(
            matches!(decoder.queue.pop_front(),Some(Event::Done{batch,..}) if batch.response_items == [marker, tool.clone()] && batch.calls.len() == 1)
        );
        for item in [
            json!({"type":"reasoning_deadline","deadline":"2099-02-14T08:11:12Z"}),
            json!({"type":"reasoning_deadline","deadline":"24h"}),
        ] {
            assert!(budget.observe(&item).is_err());
        }
        for output in [
            json!([tool]),
            json!([{"type":"reasoning_deadline","deadline":"2000-01-01T00:00:00Z"},tool]),
        ] {
            let mut missing = Decoder::new(Api::OpenaiResponses);
            missing.persistent = Some(Arc::new(Budget::new()));
            assert!(
                missing
                    .consume(json!({"status":"completed","output":output}), false)
                    .is_err()
            );
            assert!(missing.queue.is_empty());
        }
        Ok(())
    }

    #[test]
    fn responses_previews_and_final_output_are_one_call() -> Result<()> {
        let mut decoder = Decoder::new(Api::OpenaiResponses);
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
            matches!(decoder.queue.pop_front(),Some(Event::Done{batch,..}) if batch.calls.len()==1 && batch.calls[0].id=="a")
        );
        assert!(decoder.queue.is_empty());
        Ok(())
    }

    #[test]
    fn responses_fallback_orders_completed_items_and_rejects_gaps() -> Result<()> {
        for indices in [[1, 0], [0, 0], [0, 2]] {
            let mut decoder = Decoder::new(Api::OpenaiResponses);
            for index in indices {
                decoder.consume(json!({"type":"response.output_item.done","output_index":index,
                    "item":{"type":"function_call","call_id":format!("call-{index}"),"name":"read","arguments":"{}"}}), true)?;
                assert!(decoder.queue.is_empty());
            }
            let result = decoder.consume(
                json!({"type":"response.completed","response":{"status":"completed"}}),
                true,
            );
            if indices != [1, 0] {
                assert!(result.is_err() && decoder.queue.is_empty());
                continue;
            }
            result?;
            let Some(Event::Done { batch, .. }) = decoder.queue.pop_front() else {
                panic!("missing batch")
            };
            assert_eq!(batch.calls[0].id, "call-0");
            assert_eq!(batch.calls[1].id, "call-1");
        }
        Ok(())
    }

    #[test]
    fn messages_reassemble_tool_input_and_keep_signed_thinking_off_the_text_channel() -> Result<()>
    {
        let mut d = Decoder::new(Api::AnthropicMessages);
        for v in [
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signature"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"c","name":"glob","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":r#"{"pattern":"*"}"#}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        ] {
            d.consume(v, true)?;
            assert!(d.queue.is_empty());
        }
        d.consume(json!({"type":"message_stop"}), true)?;
        let Some(Event::Done { batch, .. }) = d.queue.pop_front() else {
            panic!("missing result")
        };
        assert_eq!(batch.calls[0].arguments, r#"{"path":"a"}"#);
        assert_eq!(batch.calls.len(), 2);
        assert_eq!(batch.calls[1].arguments, r#"{"pattern":"*"}"#);
        assert_eq!(batch.reasoning[0]["signature"], "signature");
        Ok(())
    }

    #[test]
    fn interruptions_invalid_indices_and_duplicate_ids_cannot_complete() {
        for (api, event) in [
            (
                Api::OpenaiCompletions,
                json!({"choices":[{"delta":{"tool_calls":[{"index":18446744073709551615u64}]}}]}),
            ),
            (Api::OpenaiResponses, json!({"type":"response.incomplete"})),
            (
                Api::OpenaiResponses,
                json!({"type":"response.completed","response":{"status":"completed","output":[
                {"type":"function_call","call_id":"a","name":"read","arguments":"{}"},
                {"type":"function_call","call_id":"a","name":"read","arguments":"{}"}]}}),
            ),
            (Api::AnthropicMessages, json!({"type":"message_stop"})),
            (
                Api::AnthropicMessages,
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}),
            ),
        ] {
            let mut d = Decoder::new(api);
            assert!(d.consume(event, true).is_err());
            assert!(!d.finished && d.queue.is_empty());
        }
    }
}
