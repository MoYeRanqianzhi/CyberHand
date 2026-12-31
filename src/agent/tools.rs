//! Expose only the tools available to this particular model and principal.
//! Tool names are fixed. An MCP server cannot replace a local function.
use super::{Host, Output, Part, UnsupportedModality, files, mcp, shell, web};
use crate::config::FileAccess;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::{Runtime, schedule};
use cyberhand_model_api::{Tool, ToolCall};
use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};

/// Foreground work owns the minimum inputs it needs across I/O. Keeping
/// the journal outside the future lets a script record child activity.
pub(super) type Work = LocalBoxFuture<'static, Result<Vec<Result<Output>>>>;

/// The transport has already checked that every call is a JSON object.
/// Keep typed field errors local. Parser messages can quote command
/// text or credentials supplied in an unexpected field.
pub(super) fn decode<T: serde::de::DeserializeOwned>(
    call: &ToolCall,
    fields: &'static str,
) -> Result<T> {
    serde_json::from_str(&call.arguments).context(fields)
}

/// These tools consume JSON directly. Enforce their closed schemas
/// before a misspelled field can turn an intended partial operation
/// into a write, a new web request or a different MCP invocation.
fn arguments(call: &ToolCall) -> Result<Value> {
    let args: Value = decode(call, "Supply arguments as a JSON object.")?;
    let allowed: &[&str] = match call.name.as_str() {
        "read" => &["path", "session", "offset", "modality"],
        "write" => &["path", "content"],
        "edit" => &["path", "old_text", "new_text"],
        "websearch" => &["query"],
        "webfetch" => &["url", "offset"],
        "mcp" => &["server", "tool", "arguments"],
        _ => return Ok(args),
    };
    ensure!(
        args.as_object()
            .is_some_and(|object| object.keys().all(|k| allowed.contains(&k.as_str()))),
        "Unexpected field. Accepted fields are {}.",
        allowed.join(", ")
    );
    Ok(args)
}

/// Only the outer diagnostic belongs in a tool receipt. A contextual
/// error already explains the operation, whereas an unwrapped OS error
/// can be localized and a transport error can include a private URL.
pub(super) fn problem(error: &anyhow::Error) -> String {
    let outer: &(dyn std::error::Error + 'static) = error.as_ref();
    if let Some(io) = outer.downcast_ref::<std::io::Error>() {
        use std::io::ErrorKind::*;
        return match io.kind() {
            NotFound => "Path not found. Check the file and its parent directory.",
            PermissionDenied => "Access denied. Check permissions or use a different path.",
            AlreadyExists => "The destination already exists. Choose a different path.",
            InvalidData => "Invalid file data. Text files must be UTF-8.",
            InvalidInput => "Invalid path or input. Check the supplied values.",
            NotADirectory => "A path component is not a directory.",
            IsADirectory => "Expected a file, received a directory.",
            StorageFull => "Storage is full. No space is available for this operation.",
            UnexpectedEof => "The file ended during the read. Check whether it changed.",
            _ => {
                return format!(
                    "I/O error ({:?}). Check the target and its availability.",
                    io.kind()
                );
            }
        }
        .into();
    }
    if let Some(e) = outer.downcast_ref::<reqwest::Error>() {
        return if e.is_timeout() {
            "The network request timed out."
        } else if e.is_connect() {
            "Connection failed. Check the host and network availability."
        } else {
            "The network request failed. Check the endpoint and response format."
        }
        .into();
    }
    if outer.is::<serde_json::Error>() {
        return "Invalid JSON data. Check the required fields and types.".into();
    }
    if outer.is::<tokio::task::JoinError>() {
        return "The worker exited unexpectedly. Check for partial results before retrying.".into();
    }
    // Even an embedded host can supply an empty or multiline diagnostic.
    // Keep the first useful line, with a hard bound on the model's prompt.
    let message = error.to_string();
    let line = message
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("No result was returned. Verify the target before retrying.");
    if line.len() > 320 {
        format!("{}…", &line[..line.floor_char_boundary(317)])
    } else {
        line.to_owned()
    }
}

pub(super) const RECEIPT_BYTES: usize = 64 << 10;

/// A truncated JSON string can lose a trailing failure or task ID and
/// become impossible to parse. Keep the control fields first, then fit
/// payloads at UTF-8 or whole-item boundaries. Paged tools calculate
/// their own limit before advancing their byte cursor.
pub(super) fn render(data: Value) -> String {
    let raw = data.to_string();
    if raw.len() <= RECEIPT_BYTES {
        return raw;
    }
    drop(raw);
    let Value::Object(mut fields) = data else {
        return json!({"truncated":true,"error":"Result exceeds 64 KiB. Request a smaller result."}).to_string();
    };
    let mut out = json!({"truncated":true});
    if fields.get("tool").and_then(Value::as_str) == Some("subagent") {
        out["hint"] = json!("Use read with session for the full report.");
    }
    // IDs and codes must remain exact. Drop an oversized field from an
    // external tool rather than creating a plausible but invalid handle.
    let mut remaining = RECEIPT_BYTES - out.to_string().len();
    for key in [
        "error",
        "error_code",
        "status",
        "tool",
        "id",
        "session",
        "session_log",
        "pointer_id",
        "executed",
        "failed_index",
        "display_size",
        "exit_code",
        "completed",
        "timeout_s",
    ] {
        if let Some(value) = fields.remove(key) {
            let size = key.len() + 4 + value.to_string().len();
            if size <= remaining.min(4096) {
                remaining -= size;
                out[key] = value;
            }
        }
    }
    for (key, mut value) in fields {
        if key == "truncated" || out.get(&key).is_some() {
            continue;
        }
        let overhead = json!(key).to_string().len() + 2;
        while overhead < remaining {
            let size = overhead + value.to_string().len();
            if size <= remaining {
                remaining -= size;
                out[key] = value;
                break;
            }
            match &mut value {
                Value::String(s) if !s.is_empty() => s.truncate(s.floor_char_boundary(s.len() / 2)),
                Value::Array(a) if !a.is_empty() => a.truncate(a.len() / 2),
                _ => break,
            }
        }
    }
    out.to_string()
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Tool {
    Tool {
        name: name.into(),
        description: description.into(),
        parameters: json!({
            "type":"object","properties":properties,"required":required,"additionalProperties":false
        }),
    }
}

impl super::prompt::Setup<'_> {
    pub(super) fn tools(&self) -> Vec<Tool> {
        let s = json!({"type":"string"});
        let offset = json!({"type":"integer","minimum":0});
        // Keep scope in the tool schemas so both live and ordinary requests
        // describe exactly the file permissions granted for this session.
        let restricted = self.config.agent.file_access == FileAccess::Workspace;
        let file_path = if restricted {
            json!({"type":"string","description":"File in the session workspace."})
        } else {
            json!({"type":"string","description":"Local file path, absolute or relative to the session workspace."})
        };
        let delivery = if self.export {
            "The user requested a file. When completed, provide exactly one workspace file to export. The host handles the destination."
        } else if restricted {
            "Workspace files to deliver as absolute paths."
        } else {
            "Local files to deliver as absolute paths."
        };
        // A selector is exclusive. Explain the fields on both tools so a
        // model can reuse an exact window without also guessing its title.
        let mut target = json!({
            "pointer_id":{
                "type":"string","pattern":"^[A-Za-z0-9_-]{1,48}$","default":"main",
                "description":"Stable ID for one desktop history, control references and cursor color. Reuse it for snapshot and ref actions. To run accessibility actions concurrently, use different pointer_id values and target different windows by window_id. Use cursor_name to change the visible label. All coordinate actions share one system pointer."
            },
            "display":{
                "type":"string","minLength":1,
                "description":"For screenshot pixels and coordinate input. ID from list-displays. Actions use pixels from that screen's top left, defaulting to the primary screen. The pointer query without a display reports global coordinates."
            },
            "app":{
                "type":"string","minLength":1,
                "description":"Accessibility selector by app name or a unique title fragment. Omit when using window_id. An ambiguous match needs an exact ID."
            },
            "window_id":{
                "type":"string","minLength":1,
                "description":"Exact accessibility target from list-windows, including a background window. Omit app and display. Operations on this window are ordered. Focus may affect keyboard input."
            }
        });
        crate::direct::cursor_fields(&mut target);
        let background = json!({"type":"boolean","default":false,"description":"Return a task ID immediately. Reports arrive automatically. Use wait() for any completion or stop(id) to cancel."});
        let mut direct = target.clone();
        direct["background"] = background.clone();
        direct["observe"] = json!({"type":"string","description":"list-windows gives window_id. snapshot returns accessible controls with ref_id without moving the system pointer. screenshot returns visible pixels. Observe alone or after actions of the same input type. Use list-displays or pointer alone.","enum":["list-windows","snapshot","screenshot","list-displays","pointer"]});
        if self.observe {
            let observe = &mut direct["observe"];
            observe["enum"]
                .as_array_mut()
                .unwrap()
                .push(json!(super::desktop::LIVE));
            observe["description"] = json!(format!(
                "{} For a changing screen, use live to stream the selected display before, during and after one foreground coordinate batch. Omit background, region, app and window_id. Inspect the final frame on the next turn. Use a screenshot for static state.",
                observe["description"].as_str().unwrap()
            ));
        }
        direct["region"] = json!({"type":"object","description":"Optional screenshot crop {at:[x,y],size:[width,height]} in display pixels."});
        direct["actions"] = json!({"type":"array","description":"Ordered operations of one input type. Accessibility uses find or a ref_id for controls. Physical input uses pixels or keyboard events and can interfere with the user. Separate the two in different calls.","maxItems":32,"items":{"type":"object","required":["type"],"properties":{
            "type":{"type":"string","enum":["click","double","move","drag","stroke","scroll","text","press","hold","wait","modified","find","read","focus","select","set-value","toggle","check","uncheck","expand","collapse","scroll-to"]},
            "ref":{"type":"string","description":"Exact ref_id from this pointer's latest snapshot or find. click, read, check or set-value can target background controls without moving the system pointer. Refresh stale references. focus needs the foreground window."},
            "text":{"type":"string","description":"set-value with ref targets one accessible field. text without ref types into the focused application."},
            "key":{"type":"string","description":"Physical key or chord sent to the focused application."},
            "at":{"type":"array","items":{"type":"integer"},"minItems":2,"maxItems":2,"description":"[x,y] in the selected screenshot. Moves the shared system pointer for gestures, drawing or visual targets. Omit for a control ref."},
            "to":{"type":"array","items":{"type":"integer"},"minItems":2,"maxItems":2,"description":"End of a physical drag in the same screen pixels."},
            "points":{"type":"array","items":{"type":"array","items":{"type":"integer"}}},"duration_ms":{"type":"integer"},
            "dx":{"type":"integer"},"dy":{"type":"integer"},"ms":{"type":"integer"},"button":s,
            "role":s,"name":s,"focused":{"type":"boolean"},"direction":s,"amount":{"type":"integer"},
            "modifiers":{"type":"array","items":s},"action":{"type":"object"}
        }}});
        let mut tools = vec![
            tool(
                "computer_use",
                "Observe the desktop or operate it through accessibility controls or the system pointer and keyboard.",
                direct,
                &[],
            ),
            crate::annotations::tool(true),
            tool(
                "read",
                "Read text, images, audio, video, directories, skills or session logs. Supply path or session, never both. For speech in your own log, use modality audio and the event ID as offset.",
                json!({"path":{"type":"string","description":if restricted {"Workspace path, listed skill or authorized session log."} else {"Listed skill location, absolute path or path relative to the session workspace."}},
                    "session":{"type":"string","description":"Your session UUID or a direct child's session UUID. Reads the JSONL history, including archived events. Omit path."},
                    "offset":{"type":"integer","minimum":0,"description":"Text byte offset from next_offset, or the speech event ID for session audio."},"modality":{"type":"string","enum":["audio","video"],"description":"Use audio for a session recording or audio-only WebM. WebM defaults to video."}}),
                &[],
            ),
            tool(
                "write",
                "Create or overwrite a text file in an existing directory.",
                json!({"path":file_path,"content":s}),
                &["path", "content"],
            ),
            tool(
                "edit",
                "Modify a file by replacing a unique exact text match.",
                json!({"path":file_path,"old_text":s,"new_text":s}),
                &["path", "old_text", "new_text"],
            ),
            tool(
                "webfetch",
                "Retrieve a public page. Continue the same snapshot with the original url and offset set to next_offset. Omitting offset or using 0 makes a new request.",
                json!({"url":s,"offset":offset}),
                &["url"],
            ),
            tool(
                "compact",
                "Compact the conversation history using automatic summarization, a custom prompt, or a supplied summary. Call separately.",
                json!({"prompt":{"type":"string","description":"Optional focus for automatic summarization. Omit with summary."},"summary":{"type":"string","description":"Full replacement checkpoint. Skips summarization. Omit with prompt."}}),
                &[],
            ),
            tool(
                "handoff",
                if self.speech.is_some() {
                    "Close this task and record the outcome privately. Call separately after any user-facing presentation."
                } else {
                    "End the current task and deliver the final response. Call separately."
                },
                json!({"completed":{"type":"boolean"},"text":s,"files":{"type":"array","items":s,"description":delivery}}),
                &["completed", "text"],
            ),
        ];
        if let Some(speech) = self.speech {
            let wait = json!({"type":"boolean","default":false,"description":"Wait for one user reply. Adjacent show and speak can share a reply."});
            tools.push(tool(
                "show", "Display content or ask a question in a floating window. A question always accepts free input.",
                json!({"title":s,"text":s,"image":file_path,
                    "files":{"type":"array","items":file_path,"maxItems":16},
                    "table":{"type":"array","items":{"type":"array","items":s,"maxItems":8},"maxItems":64},
                    "options":{"type":"array","items":s,"maxItems":8,"description":"Choices when waiting for a reply. The app adds Other."},
                    "wait_for_reply":wait}), &[],
            ));
            if speech {
                tools.push(tool(
                    "speak",
                    "Read a message aloud or ask a spoken question.",
                    json!({"text":s,"wait_for_reply":wait}),
                    &["text"],
                ));
            }
        }
        let modes = crate::exec::delegation::inputs(self.config);
        if !modes.is_empty() {
            let mut delegate = target;
            delegate["task"] = s.clone();
            delegate["background"] = background.clone();
            let description = match modes.as_slice() {
                [crate::config::Input::Accessibility] => {
                    delegate.as_object_mut().unwrap().remove("display");
                    "Only accessibility is available. It uses a window's control tree, can work in the background and leaves the system pointer in place."
                }
                [crate::config::Input::Coordinate] => {
                    let fields = delegate.as_object_mut().unwrap();
                    fields.remove("app");
                    fields.remove("window_id");
                    "Only coordinate is available. It uses visible pixels, the shared pointer and keyboard for visual interaction or gestures."
                }
                _ => {
                    "accessibility uses a window's control tree, can work in the background and leaves the system pointer in place. coordinate uses visible pixels, the shared pointer and keyboard for visual interaction or gestures. The worker stays in this mode. Omitting input selects accessibility with window_id or app, otherwise coordinate."
                }
            };
            delegate["input"] = json!({
                "type":"string","enum":modes, "description":description
            });
            tools.push(tool(
                "computer_exec",
                "Delegate a desktop task to the execution model with a pointer shared with computer_use. See input for the available accessibility or coordinate modes.",
                delegate,
                &["task"],
            ));
        }
        let limit = self.config.agent.max_subagents;
        if limit > 0 {
            tools.push(tool(
                "subagent",
                &format!("Start or resume a direct child, or send guidance while it runs. Each start returns a new task id, a persistent session and its session_log path. Use read with session for history. Reports arrive automatically. All levels share {limit} slots."),
                json!({
                    "action":{"type":"string","enum":["start","send"]},
                    "id":{"type":"string","description":"For send, the current task ID from start. Also accepted by stop."},
                    "task":{"type":"string","description":"New assignment for start or guidance for send."},
                    "resume":{"type":"string","description":"For start, continue an inactive child's session UUID with its history. Omit for a fresh session. Use send while running."},
                    "model":{"type":"string","description":"Optional provider/model for start. Defaults to the previous model on resume, otherwise your model."}
                }),
                &["action", "task"],
            ));
        }
        if self.shell.is_some() {
            tools.push(tool(
                "shell",
                "Run a command with the shell listed in the environment. The starting directory is the session workspace. The process has the user's OS permissions. Desktop control and capture use CyberHand computer tools.",
                json!({"command":s,"background":background,"timeout_s":{"type":"integer","minimum":1,"maximum":u32::MAX,"default":shell::DEFAULT_SECONDS,"description":"Execution deadline in seconds, including in the background. Set a larger value for long commands."}}),
                &["command"],
            ));
        }
        tools.push(tool(
            "wait",
            "Wait until any background task or subagent finishes. Takes no ID. Returns immediately if idle.",
            json!({}), &[],
        ));
        tools.push(tool(
            "stop",
            "Cancel one of your running tasks by ID, including its descendants. Other tasks continue.",
            json!({"id":{"type":"string","description":"The task ID returned at launch."}}),
            &["id"],
        ));
        if self.external_search() {
            tools.push(tool(
                "websearch",
                "Search the web and return relevant results.",
                json!({"query":s}),
                &["query"],
            ));
        }
        if !self.config.agent.mcp.is_empty() {
            tools.push(tool(
                "mcp",
                "Discover and invoke tools provided by configured MCP servers. Specify just the server to list tools. Desktop control and capture use CyberHand computer tools.",
                json!({
                    "server":{"type":"string","enum":self.config.agent.mcp.keys().collect::<Vec<_>>()},
                    "tool":s,"arguments":{"type":"object"}
                }),
                &["server"],
            ));
        }
        if self.browser {
            tools.push(super::browser::tool());
        }
        if self.scripts {
            tools.push(super::run::tool(self));
        }
        tools
    }

    pub(super) fn external_search(&self) -> bool {
        self.config.agent.search.is_some() && !self.config.models[self.profile].web_search
    }
}

impl Host {
    // Shell and MCP operations have unknown effects. Desktop actions and
    // child lifecycle changes also form explicit barriers. Within each
    // group, overlap public retrieval and file reads, but order mutations
    // against other file access, including path aliases and directory reads.
    pub(super) async fn dispatch(&mut self, mut calls: &[ToolCall]) -> Result<Vec<Result<Output>>> {
        let original = calls;
        let mut results = Vec::with_capacity(calls.len());
        // One response can address the same physical desktop through
        // several pointers. A fresh model turn can reassess a failure,
        // whereas jobs already queued by this response cannot.
        let input_blocked = Rc::new(Cell::new(false));
        // A script is a barrier in the model's batch. Its nested calls
        // use the same input failure latch and cannot enter another run.
        while !calls.is_empty() {
            let count = calls.iter().take_while(|call| call.name != "run").count();
            if count > 0 {
                results.extend(
                    self.dispatch_tools(&calls[..count], input_blocked.clone())
                        .await?,
                );
                calls = &calls[count..];
            } else {
                self.check()?;
                self.naming.live.tool("run");
                results.push(Box::pin(self.script(&calls[0], input_blocked.clone())).await);
                self.check()?;
                calls = &calls[1..];
            }
        }
        for (call, out) in original.iter().zip(&mut results) {
            if matches!(call.name.as_str(), "browser" | "run")
                && let Ok(output) = out
            {
                crate::browser::redact_fixtures(&mut output.data);
            }
        }
        Ok(results)
    }

    // A paired card and narration have one delivery outcome but two
    // tool calls. Preserve both positions even on a validation error.
    pub(super) async fn dispatch_presentation(
        &mut self,
        group: &[ToolCall],
    ) -> Vec<Result<Output>> {
        // Both native calls and run scripts arrive here. A waiting
        // question temporarily overrides this shared delivery phase.
        let _working = self.naming.live.working(&group[0].name);
        match self.present(group).await {
            Ok(results) => results.into_iter().map(Ok).collect(),
            Err(error) => {
                let reason = problem(&error);
                group
                    .iter()
                    .map(|_| Err(anyhow::anyhow!(reason.clone())))
                    .collect()
            }
        }
    }

    /// Start one contiguous group. Reserve desktop conflicts in call order
    /// and stop at a screenshot so later actions see the pending image.
    /// Presentation and model-only controls keep their own reply channels.
    pub(super) fn begin_tools(
        &mut self,
        calls: &[ToolCall],
        blocked: Rc<Cell<bool>>,
        scope: Option<&crate::script::Scope>,
    ) -> Option<Work> {
        let first = &calls[0];
        if first.name == "browser" && self.setup().browser {
            let client = if let Some(group) = scope {
                group
                    .browser
                    .get_or_init(|| self.browser.workflow(&uuid::Uuid::new_v4()))
                    .clone()
            } else {
                self.browser.clone()
            };
            let jobs: Vec<_> = calls
                .iter()
                .take(4)
                .take_while(|c| c.name == "browser")
                .map(|call| {
                    let args = arguments(call);
                    let root = self.env.root.clone();
                    let access = self.env.config.agent.file_access;
                    let client = client.clone();
                    let live = self.naming.live.clone();
                    async move {
                        let _working = live.working("browser");
                        super::browser::execute(client, root, access, args?).await
                    }
                })
                .collect();
            return Some(Box::pin(async move {
                Ok(futures_util::future::join_all(jobs).await)
            }));
        }
        let desktop = |c: &ToolCall| matches!(c.name.as_str(), "computer_use" | "computer_exec");
        if desktop(first) {
            let mut jobs = Vec::new();
            for call in calls.iter().take(4).take_while(|c| desktop(c)) {
                let job = self.desktop(call, blocked.clone());
                let ends_group = matches!(job, Ok((_, true)));
                jobs.push(job);
                if ends_group {
                    break;
                }
            }
            return Some(Box::pin(async move {
                Ok(futures_util::future::join_all(
                    jobs.into_iter()
                        .map(|job| async { Ok(job?.0.result().await) }),
                )
                .await)
            }));
        }
        if first.name == "annotate" {
            let edits = self.annotate(arguments(first));
            let live = self.naming.live.clone();
            return Some(Box::pin(async move {
                let _working = live.working("annotate");
                Ok(vec![edits.await])
            }));
        }
        // File writes depend on all earlier file operations. Web tools
        // can overlap them. Each operation keeps the original agent's
        // permissions and checks for takeover when its dependencies clear.
        let jobs: Vec<_> = calls
            .iter()
            .take(4)
            .map_while(|call| {
                let file_write = match call.name.as_str() {
                    "webfetch" | "websearch" => None,
                    "read" => Some(false),
                    "write" | "edit" => Some(true),
                    _ => return None,
                };
                Some((file_write, self.independent(call)))
            })
            .collect();
        if jobs.is_empty() {
            return None;
        }
        let env = self.env.clone();
        Some(Box::pin(schedule(
            jobs,
            4,
            |a, b| a.0.zip(b.0).is_some_and(|(x, y)| x || y),
            move |_, (_, work)| {
                let stopped = env.user_stopped();
                async move {
                    ensure!(!stopped, "user_stop");
                    Ok(work.await)
                }
            },
        )))
    }

    async fn dispatch_tools(
        &mut self,
        mut calls: &[ToolCall],
        input_blocked: Rc<Cell<bool>>,
    ) -> Result<Vec<Result<Output>>> {
        let mut results = Vec::with_capacity(calls.len());
        while !calls.is_empty() {
            self.check()?;
            let mut group = if let Some(work) = self.begin_tools(calls, input_blocked.clone(), None)
            {
                work.await?
            } else if matches!(calls[0].name.as_str(), "show" | "speak")
                && self.interaction.is_some()
            {
                let pair = calls
                    .get(1)
                    .is_some_and(|call| self.pair_presentation(&calls[0].name, &call.name));
                self.dispatch_presentation(&calls[..if pair { 2 } else { 1 }])
                    .await
            } else {
                let _working = self.naming.live.working(&calls[0].name);
                vec![self.exclusive(&calls[0]).await]
            };
            self.finish_tools(calls, &mut group).await?;
            calls = &calls[group.len()..];
            results.extend(group);
        }
        Ok(results)
    }

    /// Side channels belong to the conversation even if a script keeps
    /// only one field from the corresponding JSON result.
    pub(super) async fn finish_tools(
        &mut self,
        calls: &[ToolCall],
        group: &mut [Result<Output>],
    ) -> Result<()> {
        self.check()?;
        for (call, result) in calls.iter().zip(group) {
            if let Ok(out) = result {
                // Attribute public retrieval even if a script returns
                // only the filtered data and omits the original URLs.
                if matches!(call.name.as_str(), "websearch" | "webfetch") {
                    for row in out.data["results"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .chain(std::iter::once(&out.data))
                    {
                        if let Some(url) = row["url"].as_str()
                            && self.sources.len() < 128
                        {
                            self.sources.insert(url.to_owned());
                        }
                    }
                }
                self.receive_media(out).await;
            }
        }
        Ok(())
    }

    // Completed background observations share a single budget with this
    // turn's foreground reads. Preserve task identity on a rejected image.
    pub(super) async fn receive_media(&mut self, out: &mut Output) {
        if out.media.is_empty() {
            return;
        }
        if self.duplex {
            // Mark the exact read or MCP call that yielded a binary block.
            // Other results in the batch remain valid. Do not upload data
            // or open a new media turn in the middle of an utterance.
            out.media.clear();
            out.data["error"] = json!("tool_media_unavailable");
            out.data["message"] = json!(
                "No attachment was sent during live voice. Request text or use an accessibility snapshot."
            );
            return;
        }
        let model = &self.env.config.models[&self.profile];
        let start = self.next_media.len();
        let used: usize = self.next_media.iter().map(|part| part.byte_len()).sum();
        let mut remaining = (32usize << 20).saturating_sub(used);
        // Keep room for the runtime observation. A failed attachment must
        // not leave earlier parts of the same tool result in the prompt.
        if start + out.media.len() > 63 {
            out.media.clear();
            out.data["error"] =
                json!("At most 63 media items fit in one turn. Request fewer items.");
            return;
        }
        for (index, media) in std::mem::take(&mut out.media).into_iter().enumerate() {
            let screenshot = matches!(media, files::Media::Screenshot(_));
            let (kind, mime) = media.format();
            let live = match &media {
                files::Media::Speech(clip) => clip.replay(model, &self.log.id),
                _ => None,
            };
            if live.is_none()
                && let Err(error) = Part::check_input(model, index, kind, mime)
            {
                self.next_media.truncate(start);
                if let Some(e) = error.downcast_ref::<UnsupportedModality>() {
                    out.data["error"] = json!("unsupported_modality");
                    out.data["message"] =
                        json!("This model or protocol does not support this input modality.");
                    out.data["model"] = json!(e.model);
                    out.data["modality"] = json!(e.modality);
                    out.data["supported"] = json!(e.supported);
                } else {
                    out.data["error"] = json!("unsupported_media_format");
                    out.data["mime"] = json!(mime);
                    out.data["model"] = json!(self.profile);
                    out.data["message"] =
                        json!("This input format is not supported by the selected protocol.");
                }
                return;
            }
            match media.load(remaining, live).await {
                Ok(part) => {
                    // Apply deployment-specific byte and recording checks
                    // before enqueueing media that could poison every retry.
                    if let Err(error) = Part::validate(std::slice::from_ref(&part), model) {
                        self.next_media.truncate(start);
                        out.data["error"] = json!(problem(&error));
                        return;
                    }
                    remaining -= part.byte_len();
                    let part = std::sync::Arc::new(part);
                    if screenshot {
                        self.screenshot = Some(part.clone());
                    }
                    self.next_media.push(part);
                }
                Err(error) => {
                    self.next_media.truncate(start);
                    out.data["error"] = json!(problem(&error));
                    return;
                }
            }
        }
    }

    async fn exclusive(&mut self, call: &ToolCall) -> Result<Output> {
        let mut args = arguments(call)?;
        let background = if call.name == "shell" {
            args.as_object_mut()
                .and_then(|a| a.remove("background"))
                .map(|v| v.as_bool().context("background must be true or false."))
                .transpose()?
                .unwrap_or(false)
        } else {
            false
        };
        let env = &self.env;
        match call.name.as_str() {
            "subagent" if env.config.agent.max_subagents > 0 => self.child(&call.id, args),
            "wait" => self.wait(args).await,
            "stop" => self.stop(args).await,
            "shell" => {
                let Some(program) = &env.shell else {
                    bail!("shell is disabled");
                };
                if background {
                    self.capacity("shell")?;
                }
                let work = shell::start(program, &env.root, env.harness, args)?;
                Ok(self.launch("shell", background, None, work)?.result().await)
            }
            "mcp" if !env.config.agent.mcp.is_empty() => {
                mcp::call(
                    &env.config.agent.mcp,
                    &env.mcp_retirement,
                    &mut self.mcp,
                    &files::workspace(&env.root)?,
                    &args,
                )
                .await
            }
            _ => bail!("Tool unavailable in this session. Choose a listed tool."),
        }
    }

    fn independent(&self, call: &ToolCall) -> impl Future<Output = Result<Output>> + use<> {
        let args = arguments(call);
        let name = call.name.clone();
        let env = self.env.clone();
        let pages = self.pages.clone();
        let setup = self.setup();
        let search = setup.external_search();
        let scope = setup.skill_scope();
        let log = self.log.log_path().to_owned();
        let live = self.naming.live.clone();
        async move {
            let _working = live.working(&name);
            let args = args?;
            match name.as_str() {
                "webfetch" => pages.fetch(env.config.agent.fetch.as_ref(), &args).await,
                "websearch" if search => {
                    web::search(env.config.agent.search.as_ref().unwrap(), &args).await
                }
                "read" => {
                    // A blocked filesystem must not stall model streams or stop
                    // handling. Only read-only work may outlive cancellation.
                    let root = env.root.clone();
                    let skills = env.skills.clone();
                    let access = env.config.agent.file_access;
                    tokio::task::spawn_blocking(move || {
                        files::read(&root, access, &log, &skills, scope, &args)
                    })
                    .await?
                }
                "edit" | "write" => {
                    files::write(&env.root, env.config.agent.file_access, &name, &args)
                }
                _ => bail!("Search unavailable as a local tool. Use a listed retrieval tool."),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_receipts_keep_job_identity_and_failure_details() -> Result<()> {
        let body = "测\n\u{0001}\"".repeat(24_000);
        for data in [
            json!({"tool":"subagent","status":"error","id":"task","session":"child",
                "session_log":"child.jsonl","message":body,"error":"Model request failed."}),
            json!({"tool":"shell","id":"task","status":"failed","exit_code":1,
                "stderr":body,"stdout":body,"error":"Shell command failed."}),
            json!({"tool":"computer_use","id":"task","status":"error","error_code":"invalid_action",
                "executed":3,"failed_index":3,"results":vec!["测";30_000],"error":"Check actions[3]."}),
        ] {
            let raw = render(data.clone());
            assert!(raw.len() <= RECEIPT_BYTES);
            let parsed: Value = serde_json::from_str(&raw)?;
            assert_eq!(parsed["truncated"], true);
            for key in [
                "tool",
                "id",
                "status",
                "error",
                "error_code",
                "executed",
                "failed_index",
                "session",
                "session_log",
                "exit_code",
            ] {
                assert_eq!(parsed[key], data[key]);
            }
            for key in ["message", "stderr", "stdout"] {
                if let Some(text) = data[key].as_str() {
                    let prefix = parsed[key].as_str().unwrap();
                    assert!(!prefix.is_empty() && text.starts_with(prefix));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn diagnostics_are_one_bounded_line_and_preserve_context() {
        assert_eq!(
            problem(&anyhow::anyhow!("\n Reason\nprivate detail")),
            "Reason"
        );
        assert!(!problem(&anyhow::anyhow!(" ")).is_empty());
        assert!(problem(&anyhow::anyhow!("界".repeat(2048))).len() <= 320);
        let e = serde_json::from_str::<bool>("\"private\"").unwrap_err();
        assert_eq!(
            problem(&anyhow::Error::new(e).context("Use a boolean.")),
            "Use a boolean."
        );
    }
}
