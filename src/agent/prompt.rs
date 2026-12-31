//! Keep stable session instructions separate from the per-request clock,
//! usage and transient media. Only the latter change while a task runs.
use super::{Client, Config, Host, Modality, Part, ToolCall, core, files};
use crate::runtime;
use anyhow::{Context, Result, ensure};
use std::fmt::Write;
use std::path::{Path, PathBuf};

const MAIN: &str = r#"You are CyberHand, a general-purpose AI agent running on the user's computer.

Your goal is to fulfill the user's requests as effectively and accurately as possible. You decide how to approach each task, which tools to use, and how to manage your context.

Your session has a persistent workspace for files. Its contents remain available when the session resumes."#;

const CLI_HANDOFF: &str = r#"A standalone handoff call ends the current request and delivers your response to the user. Include your complete response in text. Set completed to true when the request is fulfilled, or false when further user input or intervention is needed."#;

const CHILD: &str = r#"You are a CyberHand subagent working on a task assigned by another agent.

You have your own conversation and share the parent agent's workspace. You decide how to approach your assignment and which tools to use."#;

const CHILD_HANDOFF: &str = r#"A standalone handoff call ends your task and returns your report to the parent agent. Include your complete report in text and indicate whether the task was completed."#;

// Each level runs the same loop and keeps its own journal. Explain history
// once in the stable instructions so a checkpoint cannot erase the lookup
// method or require a new reminder in every observation.
const LOOP: &str = r#"You can make multiple tool calls in one response. CyberHand executes them and returns the results.

Your context is automatically compacted near its limit. You can also call compact yourself. Use read with your session ID or JSONL path to revisit earlier requests, tool receipts and reports, including events before a checkpoint."#;

fn modalities(list: &[Modality]) -> String {
    list.iter()
        .map(|m| match m {
            Modality::Text => "text",
            Modality::Audio => "audio",
            Modality::Video => "video",
            Modality::LiveVideo => "live_video",
            Modality::LiveAudio => "live_audio",
            Modality::Image => "image",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Only stable capabilities participate in tool registration. A microphone
/// can negotiate them without opening a journal, recovering jobs, reading
/// history, connecting to the desktop or starting any tool.
pub(super) struct Setup<'a> {
    pub config: &'a Config,
    pub shell: Option<&'a Path>,
    pub profile: &'a str,
    pub child: bool,
    pub export: bool,
    pub observe: bool,
    pub speech: Option<bool>,
    pub scripts: bool,
    pub browser: bool,
}

/// Open a manual microphone buffer for the interactive main agent. The
/// caller supplies the pinned or preallocated session UUID and controls
/// the capture lifetime. No draft, conversation or attachment is sent.
pub async fn live_audio(
    home: &Path,
    config: &Config,
    profile: &str,
    task: &str,
    speech: bool,
) -> Result<cyberhand_model_api::LiveAudio> {
    ensure!(crate::session::valid(task), "invalid microphone session");
    let model = config
        .models
        .get(profile)
        .context("unknown microphone model")?;
    ensure!(
        model.supports_input(Modality::LiveAudio)
            && model.tools
            && !model.web_search
            && model.input.contains(&Modality::Text)
            && model.output.contains(&Modality::Text),
        "unsupported microphone model"
    );
    let client = Client::new(
        model,
        model.default_effort.as_deref(),
        model.key(home)?.as_deref(),
    )?;
    let shell = super::shell::resolve(&config.agent)?;
    let setup = Setup {
        config,
        shell: shell.as_deref(),
        profile,
        child: false,
        export: false,
        observe: model.supports_input(Modality::LiveVideo),
        speech: Some(speech),
        scripts: true,
        browser: true,
    };
    let home = std::path::absolute(home)?;
    let agent = home.join("agent");
    let instructions = setup.instructions(
        &client,
        &agent.join("workspaces").join(task),
        &agent.join("sessions").join(format!("{task}.jsonl")),
        files::user_instructions()?.as_deref(),
        &files::discover(&home, &config.agent, true)?,
    );
    client
        .live_audio(
            task,
            &instructions,
            &setup.tools(),
            core::compact::reserved_output(&client)?,
        )
        .await
}

impl Setup<'_> {
    // Prompt discovery and read authorization must follow the same tool
    // registration, including for children and full-duplex conversations.
    pub(super) fn skill_scope(&self) -> files::SkillScope {
        files::SkillScope {
            browser: self.browser,
            run: self.scripts,
            workflows: self.scripts && self.config.agent.max_subagents > 0,
        }
    }

    pub(super) fn instructions(
        &self,
        client: &Client,
        root: &Path,
        log: &Path,
        user_instructions: Option<&str>,
        skills: &[(PathBuf, String, String)],
    ) -> String {
        let role = if self.child { CHILD } else { MAIN };
        let mut prompt = format!("{role}\n\n{LOOP}\n\n");
        if self.child {
            prompt.push_str(CHILD_HANDOFF);
        } else if let Some(speech) = self.speech {
            prompt.push_str("Only content you present with show");
            if speech {
                prompt.push_str(" or speak");
            }
            prompt.push_str(" reaches the user. Choose how to present results and ask questions. Use wait_for_reply when you need an answer. Finish with a standalone handoff, recording the outcome and whether the request was completed. The handoff itself is private.");
        } else {
            prompt.push_str(CLI_HANDOFF);
        }
        if client.persistent() {
            // Keep the prefix stable through tool continuations and
            // compaction. The hosted clock and runtime tail supply time.
            prompt.push_str("\n\nPersistent mode is on. Follow the user's goal through execution and verification. Work through recoverable setbacks and pursue useful next steps within scope. Respect the user's limits and stop requests. Use the clock to plan around the deadline. Finish as soon as the goal is met or further progress needs the user.");
        }
        // Only the lead agent coordinates the work. In particular, do
        // not amplify the preference recursively, advertise workflows
        // to CLI runs, or suggest delegation on the duplex voice path
        // (which builds its instructions separately via describe).
        let agent = &self.config.agent;
        if !self.child && agent.ultrahand && agent.max_subagents > 0 {
            prompt.push_str("\n\nUltrahand mode is on. Proactively delegate independent work to subagents when parallelism helps. Keep the critical path moving locally and integrate their results.");
            if self.skill_scope().workflows {
                prompt.push_str(" Consider workflows for repeated or structured parallel tasks.");
            }
        }
        self.describe(&mut prompt, client, root, log, user_instructions, skills);
        prompt
    }

    pub(super) fn describe(
        &self,
        prompt: &mut String,
        client: &Client,
        root: &Path,
        log: &Path,
        user_instructions: Option<&str>,
        skills: &[(PathBuf, String, String)],
    ) {
        let model = &self.config.models[self.profile];
        write!(
            prompt,
            "\n\n<model>\nName: {}\nID: {}\nProvider: {}\n",
            model.name, model.id, model.provider
        )
        .unwrap();
        if client.persistent() {
            prompt.push_str("Reasoning: persistent (up to 24 hours for this request)\n");
        } else if let Some(level) = client.effort() {
            writeln!(prompt, "Reasoning effort: {level}").unwrap();
        }
        writeln!(
            prompt,
            "Input modalities: {}\nOutput modalities: {}",
            modalities(&Part::supported_input(model)),
            modalities(&model.output)
        )
        .unwrap();
        if let Some(window) = model.context_window {
            writeln!(prompt, "Context window: {window} tokens").unwrap();
        }
        if let Some(limit) = model.max_tokens {
            writeln!(prompt, "Maximum output: {limit} tokens").unwrap();
        }
        write!(
            prompt,
            "</model>\n\n<environment>\nOperating system: {}\nArchitecture: {}\n",
            runtime::os(),
            std::env::consts::ARCH
        )
        .unwrap();
        if let Some(shell) = self.shell {
            writeln!(prompt, "Shell: {}", shell.display()).unwrap();
        }
        // Preallocated microphone sessions and open journals use the same
        // UUID filename. Keep their wire prefixes identical at admission.
        let session = log
            .file_stem()
            .expect("session journal has a UUID filename");
        writeln!(
            prompt,
            "Working directory: {}\nSession ID: {}\nSession log (JSONL): {}",
            root.display(),
            session.to_string_lossy(),
            log.display()
        )
        .unwrap();
        if let Some(zone) = runtime::timezone() {
            writeln!(prompt, "Timezone: {zone}").unwrap();
        }
        prompt.push_str("</environment>");
        if let Some(instructions) = user_instructions {
            write!(
                prompt,
                "\n\n<user_instructions>\n{instructions}\n</user_instructions>"
            )
            .unwrap();
        }
        let scope = self.skill_scope();
        let mut listed = skills.iter().filter(|entry| scope.lists(entry)).peekable();
        if listed.peek().is_some() {
            prompt.push_str("\n\n<skills>\nThe following skills provide specialized instructions and resources for particular tasks. You can read their files when relevant.\n");
            for (file, name, description) in listed {
                writeln!(
                    prompt,
                    "\n<skill>\nName: {name}\nDescription: {description}\nLocation: {}\n</skill>",
                    file.display()
                )
                .unwrap();
            }
            prompt.push_str("</skills>");
        }
        if !self.config.agent.mcp.is_empty() {
            prompt.push_str(
                "\n\n<mcp_servers>\nAvailable MCP servers can be accessed through the mcp tool.\n",
            );
            for (name, server) in &self.config.agent.mcp {
                writeln!(prompt, "\n<server>\nName: {name}").unwrap();
                if let Some(description) = &server.description {
                    writeln!(prompt, "Description: {description}").unwrap();
                }
                prompt.push_str("</server>\n");
            }
            prompt.push_str("</mcp_servers>");
        }
    }
}

impl Host {
    pub(super) fn setup(&self) -> Setup<'_> {
        Setup {
            config: &self.env.config,
            shell: self.env.shell.as_deref(),
            profile: &self.profile,
            child: self.branch.is_some(),
            export: self.output.is_some(),
            observe: self.live_observation.is_some(),
            speech: self.interaction.as_ref().map(|ui| ui.speech),
            scripts: self.env.harness && self.interaction.is_some() && !self.duplex,
            browser: self.env.harness && !self.duplex,
        }
    }

    pub(super) fn media_tokens(&self) -> u64 {
        self.next_media.iter().map(|p| p.estimated_tokens()).sum()
    }

    /// This tail is replaced on each inference, including a retry. It never
    /// enters the checkpoint or the journal as a new user instruction.
    pub(super) fn runtime_status(&self, turn: core::TurnInfo) -> String {
        let model = &self.env.config.models[&self.profile];
        runtime::Status {
            started: self.started,
            turn: self.turns + 1,
            context_tokens: turn.context_tokens.saturating_add(self.media_tokens()),
            window: model.context_window,
            usage: turn.usage,
            estimated_cost: self.billing.estimate(turn.usage, model.cost.as_ref()),
        }
        .render(
            &self.notices,
            self.jobs
                .iter()
                .map(|(id, job)| (job.kind, id.as_str(), job.session())),
        )
    }
}

/// Bounded evidence is only for the summarizer. Its length must not grow
/// with an entire file, a long command output, or a large web response.
pub(super) fn excerpt(out: &mut String, label: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let end = text.floor_char_boundary(text.len().min(4096));
    let suffix = if end < text.len() { " [truncated]" } else { "" };
    writeln!(out, "{label}: {}{suffix}", &text[..end]).unwrap();
}

pub(super) fn tool_evidence(out: &mut String, call: &ToolCall, result: &str) {
    // Do not duplicate an entire write payload, keystrokes or clipboard data.
    // The outcome and later reads establish what the action actually changed.
    match call.name.as_str() {
        "write" | "edit" => {
            if let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) {
                excerpt(out, &call.name, args["path"].as_str().unwrap_or(""));
            }
        }
        "computer_use" => out.push_str("computer_use\n"),
        // Source can contain file contents or pending user questions.
        // Only the selected return value is useful to the summarizer.
        "run" => out.push_str("run\n"),
        _ => excerpt(out, &call.name, &call.arguments),
    }
    excerpt(out, "Result", result);
}
