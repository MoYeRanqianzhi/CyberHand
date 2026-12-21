//! Expose only the tools available to this particular model and principal.
//! Tool names are fixed. An MCP server cannot replace a local function.
use super::{Host, Output, Part, UnsupportedModality, files, mcp, shell, web};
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

impl Host {
    pub(super) fn tools(&self) -> Vec<Tool> {
        let s = json!({"type":"string"});
        let offset = json!({"type":"integer","minimum":0});
        let delivery = if self.output.is_some() {
            "The user requested a file. When completed, provide exactly one workspace file to export. The host handles the destination."
        } else {
            "Workspace files to deliver as absolute paths."
        };
        // A selector is exclusive. Explain the fields on both tools so a
        // model can reuse an exact window without also guessing its title.
        let target = json!({
            "display":{
                "type":"string","minLength":1,
                "description":"Coordinate input only. Use an ID from list-displays. Omit for the primary screen."
            },
            "app":{
                "type":"string","minLength":1,
                "description":"Accessibility only. Name filter for finding a window. Omit when using window_id."
            },
            "window_id":{
                "type":"string","minLength":1,
                "description":"Accessibility only. Use the exact window ID. Omit app and display entirely."
            }
        });
        let background = json!({"type":"boolean","default":false,"description":"Return a task ID immediately. Reports arrive automatically. Use wait() for any completion or stop(id) to cancel."});
        let mut direct = target.clone();
        direct["background"] = background.clone();
        direct["observe"] = json!({"type":"string","description":"Use list-windows to identify a window, then snapshot with window_id for its controls and ref_id values. Observe alone or after actions of the same kind. Use list-displays or pointer alone.","enum":["list-windows","snapshot","screenshot","list-displays","pointer"]});
        direct["region"] = json!({"type":"object","description":"Optional screenshot crop {at:[x,y],size:[width,height]} in display pixels."});
        direct["actions"] = json!({"type":"array","description":"Use exact ref_id as ref from the latest snapshot or find. For example, click with ref, set-value with ref and text, or check with ref. Refresh stale refs. Use separate calls for physical input: click with at, drag with at and to, text with text, press with key. Coordinates are display-local pixels.","maxItems":32,"items":{"type":"object","required":["type"],"properties":{
            "type":{"type":"string","enum":["click","double","move","drag","stroke","scroll","text","press","hold","wait","modified","find","read","focus","select","set-value","toggle","check","uncheck","expand","collapse","scroll-to"]},
            "ref":s,"text":s,"key":s,"at":{"type":"array","items":{"type":"integer"}},"to":{"type":"array","items":{"type":"integer"}},
            "points":{"type":"array","items":{"type":"array","items":{"type":"integer"}}},"duration_ms":{"type":"integer"},
            "dx":{"type":"integer"},"dy":{"type":"integer"},"ms":{"type":"integer"},"button":s,
            "role":s,"name":s,"focused":{"type":"boolean"},"direction":s,"amount":{"type":"integer"},
            "modifiers":{"type":"array","items":s},"action":{"type":"object"}
        }}});
        let mut tools = vec![
            tool(
                "computer_use",
                "Observe and operate the desktop. Prefer accessibility controls for ordinary UI. Snapshot or find the target and act by ref to leave the user's pointer in place. Use screenshots for visual evidence and physical input for gestures, canvases or controls unavailable through accessibility. Physical input shares the user's pointer and keyboard. Use only CyberHand computer tools for desktop control.",
                direct,
                &[],
            ),
            tool(
                "read",
                "Read text, images, audio or video, or list a directory. Supports workspace files, the current session log and listed skills. The log shows speech metadata. To hear one recording, read that log with modality audio and offset set to the event's id.",
                json!({"path":s,"offset":{"type":"integer","minimum":0,"description":"Text byte offset from next_offset, or the speech event ID for session audio."},"modality":{"type":"string","enum":["audio","video"],"description":"Use audio for a session recording or audio-only WebM. WebM defaults to video."}}),
                &["path"],
            ),
            tool(
                "write",
                "Create or overwrite a text file in the session workspace.",
                json!({"path":s,"content":s}),
                &["path", "content"],
            ),
            tool(
                "edit",
                "Modify a file by replacing a unique exact text match.",
                json!({"path":s,"old_text":s,"new_text":s}),
                &["path", "old_text", "new_text"],
            ),
            tool(
                "webfetch",
                "Retrieve the contents of a public web page. Continue with next_offset.",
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
                if self.interaction.is_some() {
                    "Close this task and record the outcome privately. Call separately after any user-facing presentation."
                } else {
                    "End the current task and deliver the final response. Call separately."
                },
                json!({"completed":{"type":"boolean"},"text":s,"files":{"type":"array","items":s,"description":delivery}}),
                &["completed", "text"],
            ),
        ];
        if let Some(ui) = &self.interaction {
            let wait = json!({"type":"boolean","default":false,"description":"Wait for one user reply. Adjacent show and speak can share a reply."});
            tools.push(tool(
                "show", "Display content or ask a question in a floating window. Use local workspace paths for images and files. A question always accepts free input.",
                json!({"title":s,"text":s,"image":s,
                    "files":{"type":"array","items":s,"maxItems":16},
                    "table":{"type":"array","items":{"type":"array","items":s,"maxItems":8},"maxItems":64},
                    "options":{"type":"array","items":s,"maxItems":8,"description":"Choices when waiting for a reply. The app adds Other."},
                    "wait_for_reply":wait}), &[],
            ));
            if ui.speech {
                tools.push(tool(
                    "speak",
                    "Read a message aloud or ask a spoken question.",
                    json!({"text":s,"wait_for_reply":wait}),
                    &["text"],
                ));
            }
        }
        let env = &self.env;
        if !env.config.exec.model.is_empty() {
            let mut delegate = target;
            delegate["task"] = s.clone();
            delegate["background"] = background.clone();
            delegate["input"] = json!({
                "type":"string","enum":["accessibility","coordinate"],
                "description":"Choose accessibility for window controls, with window_id or app if known. Choose coordinate for visual tasks and gestures. Omitting input uses coordinate."
            });
            tools.push(tool(
                "computer_exec",
                "Delegate a desktop task in the same desktop session as computer_use. Prefer input=accessibility to avoid moving the user's pointer. The worker stays in the chosen mode for the task.",
                delegate,
                &["task"],
            ));
        }
        if self.parent.is_none() {
            tools.push(tool(
                "subagent",
                "Start up to four independent subagents or send guidance by ID. Reports arrive automatically. Use wait() or stop(id).",
                json!({
                    "action":{"type":"string","enum":["start","send"]},
                    "id":{"type":"string","description":"Task ID for send."},"task":{"type":"string","description":"Assignment for start or guidance for send."},"model":{"type":"string","description":"Optional provider/model profile for start."}
                }),
                &["action"],
            ));
        }
        if env.config.agent.shell {
            tools.push(tool(
                "shell",
                "Execute a shell command in the session workspace and return its output and exit code. Desktop control and capture are reserved for CyberHand computer tools.",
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
            "Cancel one of your running tasks by ID. Other tasks continue.",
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
        if !env.config.agent.mcp.is_empty() {
            tools.push(tool(
                "mcp",
                "Discover and invoke tools provided by configured MCP servers. Specify just the server to list tools. Desktop control and capture use CyberHand computer tools.",
                json!({
                    "server":{"type":"string","enum":env.config.agent.mcp.keys().collect::<Vec<_>>()},
                    "tool":s,"arguments":{"type":"object"}
                }),
                &["server"],
            ));
        }
        tools
    }

    fn external_search(&self) -> bool {
        self.env.config.agent.search.is_some() && !self.env.native_search(&self.profile)
    }

    // Shell and MCP operations have unknown effects. Desktop actions and
    // child lifecycle changes also form explicit barriers. Within each
    // group, overlap public retrieval and file reads, but order mutations
    // against other file access, including path aliases and directory reads.
    pub(super) async fn dispatch(&mut self, mut calls: &[ToolCall]) -> Result<Vec<Result<Output>>> {
        let mut results = Vec::with_capacity(calls.len());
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
            let group = if matches!(calls[0].name.as_str(), "show" | "speak")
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
        let Some(media) = out.media.take() else {
            return;
        };
        let model = &self.env.config.models[&self.profile];
        let (kind, mime) = media.format();
        if let Err(error) = Part::check_input(model, 0, kind, mime) {
            if let Some(e) = error.downcast_ref::<UnsupportedModality>() {
                out.data = json!({"error":"unsupported_modality",
                    "message":"This model or protocol does not support this input modality.",
                    "model":e.model,"modality":e.modality,"supported":e.supported})
            } else {
                out.data = json!({"error":"unsupported_media_format","mime":mime,"model":self.profile,
                    "message":"This input format is not supported by the selected protocol."})
            }
            return;
        }
        let used: usize = self
            .next_media
            .iter()
            .map(|part| match part.as_ref() {
                Part::Audio { data, .. } | Part::Image { data, .. } | Part::Video { data, .. } => {
                    data.len()
                }
                Part::Text { text } | Part::Document { text } => text.len(),
            })
            .sum();
        let remaining = (32usize << 20).saturating_sub(used);
        match media.load(remaining).await {
            Ok(part) => self.next_media.push(std::sync::Arc::new(part)),
            Err(error) => out.data["error"] = json!(error.to_string()),
        }
    }

    async fn exclusive(&mut self, call: &ToolCall) -> Result<Output> {
        if (!self.next_media.is_empty() || !self.answers.is_empty())
            && matches!(call.name.as_str(), "computer_use" | "computer_exec")
        {
            bail!("inspect pending media before continuing desktop work");
        }
        let mut args: Value = serde_json::from_str(&call.arguments)?;
        let background = if matches!(
            call.name.as_str(),
            "computer_use" | "computer_exec" | "shell"
        ) {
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
            "computer_use" => self.desktop(false, args, background).await,
            "computer_exec" if !env.config.exec.model.is_empty() => {
                self.desktop(true, args, background).await
            }
            "subagent" => self.child(&call.id, args).await,
            "wait" => self.wait(args).await,
            "stop" => self.stop(args).await,
            "shell" if env.config.agent.shell => {
                if background {
                    self.capacity("shell")?;
                }
                let work = shell::start(&env.root, args)?;
                Ok(self.launch("shell", background, None, work)?.result().await)
            }
            "mcp" => {
                mcp::call(
                    &env.config.agent.mcp,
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
            "webfetch" => web::fetch(env.config.agent.fetch.as_ref(), &args).await,
            "websearch" if self.external_search() => {
                web::search(env.config.agent.search.as_ref().unwrap(), &args).await
            }
            "read" => {
                // A blocked filesystem must not stall model streams or stop
                // handling. Only read-only work may outlive cancellation.
                let root = env.root.clone();
                let skills = env.skills.clone();
                let log = self.log.log_path().to_owned();
                tokio::task::spawn_blocking(move || files::read(&root, &log, &skills, &args))
                    .await?
            }
            "edit" | "write" => files::write(&env.root, &call.name, &args),
            _ => bail!("unavailable tool or invalid control call"),
        }
    }
}
