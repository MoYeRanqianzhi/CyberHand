//! Keep stable session instructions separate from the per-request clock,
//! usage and transient media. Only the latter change while a task runs.
use super::{Client, Config, Host, Modality, Part, ToolCall, Usage, core, files};
use crate::config::Cost;
use anyhow::{Context, Result, ensure};
use std::fmt::Write;
use std::path::{Path, PathBuf};

const MAIN: &str = r#"You are CyberHand, a general-purpose AI agent running on the user's computer.

Your goal is to fulfill the user's requests as effectively and accurately as possible. You decide how to approach each task, which tools to use, and how to manage your context.

CyberHand provides a loop that sends you the conversation, executes your tool calls, and returns their results. You can make multiple tool calls in a single response.

Your session has a persistent workspace for files. Its contents remain available when the session resumes.

Your context is automatically compacted when approaching its capacity. You can also manage it yourself through the compact tool."#;

const CLI_HANDOFF: &str = r#"A standalone handoff call ends the current request and delivers your response to the user. Include your complete response in text. Set completed to true when the request is fulfilled, or false when further user input or intervention is needed."#;

const CHILD: &str = r#"You are a CyberHand subagent working on a task assigned by another agent.

You have your own conversation and context, and share the parent agent's workspace.

You decide how to approach your assigned task and which tools to use.

A standalone handoff call ends your task and returns your report to the parent agent. Include your complete report in text and indicate whether the task was completed."#;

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
    };
    let agent = std::path::absolute(home)?.join("agent");
    let instructions = setup.instructions(
        &client,
        &agent.join("workspaces").join(task),
        &agent.join("sessions").join(format!("{task}.jsonl")),
        files::user_instructions()?.as_deref(),
        &files::discover(&config.agent.skills, true)?,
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
    pub(super) fn instructions(
        &self,
        client: &Client,
        root: &Path,
        log: &Path,
        user_instructions: Option<&str>,
        skills: &[(PathBuf, String, String)],
    ) -> String {
        let mut prompt = if self.child {
            CHILD.to_owned()
        } else if let Some(speech) = self.speech {
            let mut prompt = MAIN.to_owned();
            prompt.push_str("\n\nOnly content you present with show");
            if speech {
                prompt.push_str(" or speak");
            }
            prompt.push_str(" reaches the user. Choose how to present results and ask questions. Use wait_for_reply when you need an answer. Finish with a standalone handoff, recording the outcome and whether the request was completed. The handoff itself is private.");
            prompt
        } else {
            format!("{MAIN}\n\n{CLI_HANDOFF}")
        };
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
        if let Some(level) = client.effort() {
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
            platform::os(),
            std::env::consts::ARCH
        )
        .unwrap();
        if let Some(shell) = self.shell {
            writeln!(prompt, "Shell: {}", shell.display()).unwrap();
        }
        writeln!(
            prompt,
            "Working directory: {}\nSession log (JSONL): {}",
            root.display(),
            log.display()
        )
        .unwrap();
        if let Some(zone) = platform::timezone() {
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
        if !skills.is_empty() {
            prompt.push_str("\n\n<skills>\nThe following skills provide specialized instructions and resources for particular tasks. You can read their files when relevant.\n");
            for (file, name, description) in skills {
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
        }
    }

    pub(super) fn media_tokens(&self) -> u64 {
        self.next_media.iter().map(|p| p.estimated_tokens()).sum()
    }

    /// This tail is replaced on each inference, including a retry. It never
    /// enters the checkpoint or the journal as a new user instruction.
    pub(super) fn runtime_status(&self, turn: core::TurnInfo) -> String {
        let model = &self.env.config.models[&self.profile];
        let mut text = String::new();
        for notice in &self.notices {
            writeln!(text, "{notice}").unwrap();
        }
        text.push_str("<runtime>\n");
        if let Some(local) = platform::local_time() {
            writeln!(text, "Local time: {local}").unwrap();
        }
        let seconds = self.started.elapsed().as_secs();
        writeln!(
            text,
            "Turn: {}\nElapsed time: {}m {}s",
            self.turns + 1,
            seconds / 60,
            seconds % 60
        )
        .unwrap();
        let tokens = turn.context_tokens.saturating_add(self.media_tokens());
        if let Some(window) = model.context_window {
            writeln!(
                text,
                "Context: {tokens} / {window} tokens ({:.2}%, estimated)",
                tokens as f64 * 100.0 / window as f64
            )
            .unwrap();
        } else {
            writeln!(text, "Context: {tokens} tokens (estimated)").unwrap();
        }
        let u = turn.usage;
        writeln!(
            text,
            "Total input: {} tokens\nCached input: {} tokens\nTotal output: {} tokens",
            u.input_tokens, u.cached_input_tokens, u.output_tokens
        )
        .unwrap();
        if u.cache_write_tokens > 0 {
            writeln!(text, "Cache writes: {} tokens", u.cache_write_tokens).unwrap();
        }
        if let Some(cost) = model.cost.as_ref().and_then(|price| cost(price, u)) {
            // The model catalog prices tokens. A hosted search can have
            // a separate price that cannot be inferred from token usage.
            if u.web_search_requests > 0 || u.web_fetch_requests > 0 {
                writeln!(
                    text,
                    "Estimated token cost: ${cost:.6} (excludes hosted tools)"
                )
                .unwrap();
            } else {
                writeln!(text, "Total cost: ${cost:.6} (estimated)").unwrap();
            }
        }
        // Active IDs remain actionable even across a model-written summary.
        for (id, job) in &self.jobs {
            writeln!(text, "Active task: {} {id}", job.kind).unwrap();
        }
        text.push_str("</runtime>");
        text
    }
}

/// Providers include cache hits and writes in input. Count each token once
/// and omit the estimate when prices for the consumed categories are unknown.
fn cost(price: &Cost, u: Usage) -> Option<f64> {
    let uncached = u
        .input_tokens
        .checked_sub(u.cached_input_tokens)?
        .checked_sub(u.cache_write_tokens)?;
    let mut total = 0.;
    for (tokens, rate) in [
        (uncached, price.input),
        (u.cached_input_tokens, price.cache_read),
        (u.cache_write_tokens, price.cache_write),
        (u.output_tokens, price.output),
    ] {
        if tokens > 0 {
            total += tokens as f64 * rate?;
        }
    }
    price
        .input
        .or(price.output)
        .or(price.cache_read)
        .or(price.cache_write)?;
    Some(total / 1_000_000.)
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
        _ => excerpt(out, &call.name, &call.arguments),
    }
    excerpt(out, "Result", result);
}

#[cfg(windows)]
mod platform {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Foundation::SYSTEMTIME,
            System::{
                SystemInformation::{GetLocalTime, OSVERSIONINFOEXW},
                SystemServices::{TIME_ZONE_ID_DAYLIGHT, VER_NT_WORKSTATION},
                Time::{
                    DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
                    TIME_ZONE_ID_INVALID,
                },
            },
        },
    };

    pub(super) fn os() -> String {
        let mut info = OSVERSIONINFOEXW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
            ..Default::default()
        };
        // RtlGetVersion selects the extended structure by its size. Desktop
        // Windows 11 and Windows Server can report the same NT 10.0 build.
        if unsafe { RtlGetVersion((&raw mut info).cast()) } != 0 {
            return "Windows".into();
        }
        if u32::from(info.wProductType) == VER_NT_WORKSTATION
            && (info.dwMajorVersion, info.dwMinorVersion) == (10, 0)
        {
            let version = if info.dwBuildNumber >= 22000 { 11 } else { 10 };
            return format!("Windows {version} (build {})", info.dwBuildNumber);
        }
        format!(
            "Windows NT {}.{} (build {})",
            info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
        )
    }

    fn zone() -> Option<(DYNAMIC_TIME_ZONE_INFORMATION, i32)> {
        let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // Windows bias is added to local time to obtain UTC.
        let state = unsafe { GetDynamicTimeZoneInformation(&mut info) };
        if state == TIME_ZONE_ID_INVALID {
            return None;
        }
        let bias = info.Bias
            + if state == TIME_ZONE_ID_DAYLIGHT {
                info.DaylightBias
            } else {
                info.StandardBias
            };
        Some((info, -bias))
    }

    pub(super) fn timezone() -> Option<String> {
        let key = zone()?.0.TimeZoneKeyName;
        let end = key.iter().position(|c| *c == 0).unwrap_or(key.len());
        (end > 0).then(|| String::from_utf16_lossy(&key[..end]))
    }

    pub(super) fn local_time() -> Option<String> {
        let (_, offset) = zone()?;
        let mut t = SYSTEMTIME::default();
        // GetLocalTime fills a caller-owned SYSTEMTIME synchronously.
        unsafe { GetLocalTime(&mut t) };
        let sign = if offset < 0 { '-' } else { '+' };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            offset.abs() / 60,
            offset.abs() % 60
        ))
    }
}

#[cfg(unix)]
mod platform {
    use std::{env, fs, mem::MaybeUninit};

    pub(super) fn os() -> String {
        fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines().find_map(|line| {
                    line.strip_prefix("PRETTY_NAME=")
                        .map(|v| v.trim_matches('"').to_owned())
                })
            })
            .unwrap_or_else(|| env::consts::OS.to_owned())
    }

    pub(super) fn timezone() -> Option<String> {
        if let Ok(name) = env::var("TZ") {
            return (!name.is_empty()).then_some(name);
        }
        let path = fs::canonicalize("/etc/localtime").ok()?;
        Some(path.to_str()?.split_once("/zoneinfo/")?.1.to_owned())
    }

    pub(super) fn local_time() -> Option<String> {
        let mut time = MaybeUninit::<libc::tm>::uninit();
        // localtime_r applies the host's current DST rule and writes only
        // to this call's buffer. Never read the buffer if conversion failed.
        let t = unsafe {
            let now = libc::time(std::ptr::null_mut());
            if libc::localtime_r(&now, time.as_mut_ptr()).is_null() {
                return None;
            }
            time.assume_init()
        };
        let offset = t.tm_gmtoff / 60;
        let sign = if offset < 0 { '-' } else { '+' };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec,
            offset.abs() / 60,
            offset.abs() % 60
        ))
    }
}
