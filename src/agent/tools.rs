//! Expose only the tools available to this particular model and principal.
//! Tool names are fixed. An MCP server cannot replace a local function.
use super::{Host, Output, Part, UnsupportedModality, files, mcp, shell, web};
use crate::config::FileAccess;
use anyhow::{Result, bail};
use cyberhand_agent_core::{Runtime, schedule};
use cyberhand_model_api::{Tool, ToolCall};
use serde_json::{Value, json};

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
        let target = json!({
            "pointer_id":{
                "type":"string","pattern":"^[A-Za-z0-9_-]{1,48}$","default":"main",
                "description":"Reusable name for one desktop history, control references and cursor color. Use the same name for snapshot and ref actions. Different names with distinct window_id values can work concurrently. All coordinate actions share one system pointer."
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
            tool(
                "read",
                "Read a file, directory, listed skill or session log. Supply exactly one of path or session. Logs show speech metadata. To hear a recording in your own session, use modality audio and its event ID as offset.",
                json!({"path":file_path,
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
        if !self.config.exec.model.is_empty() {
            let mut delegate = target;
            delegate["task"] = s.clone();
            delegate["background"] = background.clone();
            delegate["input"] = json!({
                "type":"string","enum":["accessibility","coordinate"],
                "description":"accessibility uses a window's control tree, can work in the background and leaves the system pointer in place. coordinate uses visible pixels, the shared pointer and keyboard for visual interaction or gestures. The worker stays in this mode. Omitting input selects accessibility with window_id or app, otherwise coordinate."
            });
            tools.push(tool(
                "computer_exec",
                "Delegate a desktop task to the execution model using an accessibility or coordinate pointer shared with computer_use.",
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
        tools
    }

    fn external_search(&self) -> bool {
        self.config.agent.search.is_some() && !self.config.models[self.profile].web_search
    }
}

impl Host {
    // Shell and MCP operations have unknown effects. Desktop actions and
    // child lifecycle changes also form explicit barriers. Within each
    // group, overlap public retrieval and file reads, but order mutations
    // against other file access, including path aliases and directory reads.
    pub(super) async fn dispatch(&mut self, mut calls: &[ToolCall]) -> Result<Vec<Result<Output>>> {
        let mut results = Vec::with_capacity(calls.len());
        // One response can address the same physical desktop through
        // several pointers. A fresh model turn can reassess a failure,
        // whereas jobs already queued by this response cannot.
        let input_blocked = std::rc::Rc::new(std::cell::Cell::new(false));
        while !calls.is_empty() {
            self.check()?;
            let count = calls
                .iter()
                .take_while(|c| {
                    matches!(
                        c.name.as_str(),
                        "webfetch" | "websearch" | "read" | "write" | "edit"
                    )
                })
                .count()
                .min(4);
            let desktop =
                |call: &ToolCall| matches!(call.name.as_str(), "computer_use" | "computer_exec");
            let group = if desktop(&calls[0]) {
                // Allocate journals and reserve conflicts in provider order.
                // Only the work overlaps. Media and receipts keep that order.
                let mut jobs = Vec::new();
                for call in calls.iter().take(4).take_while(|c| desktop(c)) {
                    let job = self.desktop(call, input_blocked.clone());
                    let ends_group = matches!(job, Ok((_, true)));
                    jobs.push(job);
                    if ends_group {
                        break;
                    }
                }
                futures_util::future::join_all(
                    jobs.into_iter()
                        .map(|job| async { Ok(job?.0.result().await) }),
                )
                .await
            } else if matches!(calls[0].name.as_str(), "show" | "speak")
                && self.interaction.is_some()
            {
                let pair = calls.get(1).is_some_and(|call| {
                    matches!(
                        (calls[0].name.as_str(), call.name.as_str()),
                        ("show", "speak") | ("speak", "show")
                    )
                }) && self.interaction.as_ref().is_some_and(|ui| ui.speech);
                let result = self.present(&calls[..if pair { 2 } else { 1 }]).await;
                if pair {
                    let second = match &result {
                        Ok(out) => Ok(Output::data(out.data.clone())),
                        Err(error) => Err(anyhow::anyhow!(error.to_string())),
                    };
                    vec![result, second]
                } else {
                    vec![result]
                }
            } else if count == 0 {
                vec![self.exclusive(&calls[0]).await]
            } else {
                let file = |c: &&ToolCall| matches!(c.name.as_str(), "read" | "write" | "edit");
                schedule(
                    calls[..count].iter().collect(),
                    4,
                    |a, b| file(a) && file(b) && (a.name != "read" || b.name != "read"),
                    async |_, call| {
                        self.check()?;
                        Ok(self.independent(call).await)
                    },
                )
                .await?
            };
            self.check()?;
            calls = &calls[group.len()..];
            for mut result in group {
                if let Ok(out) = &mut result {
                    self.receive_media(out).await;
                }
                results.push(result);
            }
        }
        Ok(results)
    }

    // Completed background observations share a single budget with this
    // turn's foreground reads. Preserve task identity on a rejected image.
    pub(super) async fn receive_media(&mut self, out: &mut Output) {
        if out.media.is_empty() {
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
            out.data["error"] = json!("too many media items in one observation");
            return;
        }
        for (index, media) in std::mem::take(&mut out.media).into_iter().enumerate() {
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
                        out.data["error"] = json!(error.to_string());
                        return;
                    }
                    remaining -= part.byte_len();
                    self.next_media.push(std::sync::Arc::new(part));
                }
                Err(error) => {
                    self.next_media.truncate(start);
                    out.data["error"] = json!(error.to_string());
                    return;
                }
            }
        }
    }

    async fn exclusive(&mut self, call: &ToolCall) -> Result<Output> {
        let mut args: Value = serde_json::from_str(&call.arguments)?;
        let background = if call.name == "shell" {
            args.as_object_mut()
                .and_then(|a| a.remove("background"))
                .map(serde_json::from_value::<bool>)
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
            "mcp" => {
                mcp::call(
                    &env.config.agent.mcp,
                    &env.mcp_retirement,
                    &mut self.mcp,
                    &files::workspace(&env.root)?,
                    &args,
                )
                .await
            }
            _ => bail!("unavailable tool or invalid control call"),
        }
    }

    async fn independent(&self, call: &ToolCall) -> Result<Output> {
        let args: Value = serde_json::from_str(&call.arguments)?;
        let env = &self.env;
        match call.name.as_str() {
            "webfetch" => {
                self.pages
                    .fetch(env.config.agent.fetch.as_ref(), &args)
                    .await
            }
            "websearch" if self.setup().external_search() => {
                web::search(env.config.agent.search.as_ref().unwrap(), &args).await
            }
            "read" => {
                // A blocked filesystem must not stall model streams or stop
                // handling. Only read-only work may outlive cancellation.
                let root = env.root.clone();
                let skills = env.skills.clone();
                let log = self.log.log_path().to_owned();
                let access = env.config.agent.file_access;
                tokio::task::spawn_blocking(move || {
                    files::read(&root, access, &log, &skills, &args)
                })
                .await?
            }
            "edit" | "write" => {
                files::write(&env.root, env.config.agent.file_access, &call.name, &args)
            }
            _ => bail!("unavailable tool or invalid control call"),
        }
    }
}
