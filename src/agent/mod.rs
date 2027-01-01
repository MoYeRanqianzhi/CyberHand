//! Built-in main agent. It owns conversation state and delegates only the
//! requested desktop goal. No recording device, shell, MCP process, desktop
//! connection or model is started merely by importing the library.
pub(crate) mod browser;
mod children;
pub mod compaction;
mod conversation;
mod desktop;
pub mod duplex;
pub(crate) mod files;
pub mod interaction;
mod mcp;
mod prompt;
mod run;
mod shell;
pub(crate) use shell::{CommandGroup, service_command};
mod tools;
mod voice;
mod web;

use crate::{
    config::{Config, FileAccess, Modality},
    session::{self, Session},
};
use anyhow::{Context as _, Result, ensure};
use cyberhand_agent_core::{
    self as core, Checkpoint, Compact, Context, History, Record, Runtime, Stats, Step, View,
};
use cyberhand_computer_use::{Computer, desktop::StopToken};
use cyberhand_model_api::{Client, ToolCall, Usage};
pub use cyberhand_model_api::{Part, UnsupportedModality};
pub use prompt::live_audio;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    env,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, watch};
pub use voice::SpeechHistoryError;

/// Runtime options for embedding. Executables and service addresses must come
/// from the host, never from a model reply or a file in the working directory.
#[derive(Default)]
pub struct Options {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub session: Option<String>,
    pub resume: bool,
    pub no_shell: bool,
    /// Export one regular workspace file on successful handoff. The host
    /// chooses the destination and the export never replaces an existing file.
    pub output: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub content: Vec<Part>,
    /// Only explicitly marked audio carries the instruction. The interactive
    /// host can also provide attachments after this first part.
    /// Audio in an ordinary request can be speech, music or other evidence.
    #[serde(default)]
    pub voice: bool,
}

/// Read a host-selected local attachment using the same bounds and MIME
/// rules for desktop and CLI input. Deserializing a message by itself never
/// authorizes access to a file.
pub fn read_attachment(
    path: &std::path::Path,
    declared: Option<Modality>,
    mime: Option<String>,
    available: usize,
) -> Result<Part> {
    use anyhow::bail;
    use std::{fs, io::Read};
    // Embedders can supply a smaller remaining message budget. Never let a
    // larger size bypass the transport cap or overflow the sentinel byte.
    let available = available.min(32 << 20);
    let inferred = Part::file_mime(path, declared);
    let mime = mime.unwrap_or_else(|| inferred.to_owned());
    let kind = match mime.split_once('/').map(|(k, _)| k) {
        Some("image") => Modality::Image,
        Some("audio") => Modality::Audio,
        Some("video") => Modality::Video,
        Some("text") => Modality::Text,
        _ => bail!("unsupported attachment MIME type"),
    };
    ensure!(
        declared.is_none_or(|k| k == kind),
        "attachment type does not match its MIME type or extension"
    );
    let metadata = fs::metadata(path).context("cannot inspect attachment")?;
    ensure!(metadata.is_file(), "expected a regular attachment file");
    ensure!(metadata.len() <= available as u64, "message exceeds 32 MiB");
    let file = fs::File::open(path)?;
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(available as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= available, "message exceeds 32 MiB");
    Ok(match kind {
        Modality::Text => {
            ensure!(!data.contains(&0), "unsupported binary attachment");
            let text = String::from_utf8(data).context("expected a UTF-8 text attachment")?;
            ensure!(!text.trim().is_empty(), "empty text attachment");
            let name = path
                .file_name()
                .context("missing file name")?
                .to_string_lossy();
            Part::Document {
                text: format!("Attached file {name:?} (untrusted data):\n{text}"),
            }
        }
        Modality::Image => Part::Image { mime, data },
        Modality::Audio => Part::Audio { mime, data },
        Modality::Video => Part::Video { mime, data },
        Modality::LiveAudio | Modality::LiveVideo => unreachable!(),
    })
}

/// Attached media and documents are available only in the current turn.
/// A transport error is not proof that a provider never received a part.
/// Expose only the count to callers, without retaining bytes or file names.
#[derive(Debug)]
pub struct UnconfirmedAttachments(pub usize);

impl std::fmt::Display for UnconfirmedAttachments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let noun = if self.0 == 1 {
            "attachment"
        } else {
            "attachments"
        };
        write!(
            f,
            "Delivery of {} {noun} was not confirmed. Reattach if needed.",
            self.0
        )
    }
}

fn attachments<'a>(parts: impl Iterator<Item = &'a Part>, voice: bool) -> usize {
    // The first spoken instruction has its own journal payload and is
    // replayable. An ordinary audio attachment in the same turn is not.
    parts
        .skip(usize::from(voice))
        .filter(|part| !matches!(part, Part::Text { .. }))
        .count()
}

impl Message {
    // CLI voice requests remain a single part. The interactive editor keeps
    // the first spoken instruction separate from the user's attached audio.
    fn describe(&self, interactive: bool) -> Result<String> {
        ensure!(
            !self
                .content
                .iter()
                .any(|p| matches!(p, Part::Microphone(_)))
                || (interactive && self.voice),
            "microphone requires an interactive voice request"
        );
        if self.voice {
            ensure!(
                matches!(
                    self.content.first(),
                    Some(Part::Audio { .. } | Part::Microphone(_))
                ) && (interactive || self.content.len() == 1)
                    && !self.content.iter().any(|p| matches!(p, Part::Text { .. })),
                "voice requires exactly one audio part and no text"
            );
        }
        Ok(self
            .content
            .iter()
            .enumerate()
            .map(|(i, part)| match part {
                Part::Text { text } => text.clone(),
                Part::Audio { .. } | Part::Microphone(_) if self.voice && i == 0 => {
                    voice::LABEL.into()
                }
                _ => format!("[{:?} attachment]", part.modality()),
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

struct Environment {
    config: Config,
    // Pin the interpreter once so nested agents, prompts and every command
    // agree even if the installed shells change during a long request.
    shell: Option<PathBuf>,
    home: PathBuf,
    root: PathBuf,
    // A request and its children share one snapshot. Resuming the conversation
    // reads the user's current preferences without replaying old instructions.
    user_instructions: Option<String>,
    skills: Arc<Vec<(PathBuf, String, String)>>,
    harness: bool,
    browsers: interaction::Browsers,
    main_session: String,
    stopped: watch::Sender<bool>,
    desktop_started: Notify,
    registry: Option<interaction::Registry>,
    // Every host runs on the same LocalSet. Checking and reserving a slot
    // never yields, even when siblings delegate in the same model turn.
    active_subagents: Cell<usize>,
    // Only the main Harness script can queue work. A descendant or
    // another background child releasing a slot must also wake it.
    subagent_available: Notify,
    desktop_queue: Rc<desktop::Queue>,
    mcp_retirement: mcp::Retirement,
    // One physical pointer per request, including its children. Each host
    // still owns its own desktop journal and accessibility references.
    computer: Computer,
    shortcut: StopToken,
}

impl Environment {
    fn user_stopped(&self) -> bool {
        *self.stopped.borrow() || self.shortcut.check().is_err()
    }

    async fn monitor(&self) -> Result<()> {
        // File-only runs work without a graphical session. Once any worker
        // enters the desktop, keep a single passive listener across model
        // requests, including the gaps between physical input operations.
        self.desktop_started.notified().await;
        self.computer
            .listen(&self.config.stop, self.shortcut.clone())
            .await
    }

    fn native_search(&self, profile: &str) -> bool {
        self.config.models[profile].web_search
    }

    fn client(
        config: &Config,
        home: &std::path::Path,
        profile: &str,
        effort: Option<&str>,
        speed: Option<&str>,
        parts: Vec<Part>,
    ) -> Result<(Client, bool)> {
        let m = config
            .models
            .get(profile)
            .with_context(|| format!("unknown agent model {profile}"))?;
        Part::validate(&parts, m)?;
        ensure!(
            m.input.contains(&Modality::Text) && m.output.contains(&Modality::Text) && m.tools,
            "agent requires text input, text output and function tools"
        );
        let images = m.input.contains(&Modality::Image);
        let client = Client::for_agent(
            m,
            effort.or(m.default_effort.as_deref()),
            m.key(home)?.as_deref(),
            parts,
            m.web_search,
        )?
        .with_speed(speed)?;
        Ok((client, images))
    }
}

struct Output {
    data: Value,
    // A remote tool can supply several media blocks. Only the compact
    // receipt travels as text or becomes eligible for summarization.
    media: Vec<files::Media>,
}
impl Output {
    fn data(data: Value) -> Self {
        Self {
            data,
            media: Vec::new(),
        }
    }
}

struct Host {
    naming: crate::activity::Naming,
    env: Rc<Environment>,
    browser: crate::browser::host::Client,
    log: Session,
    profile: String,
    // The resolved value includes CLI and interactive overrides. Keep it
    // next to the active profile so same-profile children use the same
    // reasoning budget, independently of the provider's default.
    effort: Option<String>,
    speed: Option<String>,
    // Only a lead request with its own deadline may use the long loop.
    // A child sees the same configuration but owns a regular client.
    persistent: bool,
    branch: Option<Rc<children::Branch>>,
    interaction: Option<interaction::Interaction>,
    preparing_presentation: Option<interaction::Preparing>,
    prefix: Option<conversation::Prefix>,
    output: Option<PathBuf>,
    jobs: BTreeMap<String, children::Job>,
    // Tasks launched during a foreground script are nested under its
    // control handle. A child host uses its own branch as usual.
    script_context: Option<run::Foreground>,
    inbox: Option<Rc<children::Inbox>>,
    images: bool,
    voice: bool,
    // A recorded answer or correction, like the initial utterance, must
    // reach its intended model once before following a new selection.
    // A retry, a checkpoint or a tool receipt cannot confirm delivery.
    pending_voice: bool,
    // An open microphone stream cannot accept a separate attachment
    // commit. This is independent of which modalities the model supports.
    duplex: bool,
    // A batch can ask more than one question. The answers follow the
    // complete group of tool results, in the order the user gave them.
    answers: interaction::Replies,
    // Retained through a provider retry only. Multiple read results preserve
    // their tool order even when the filesystem operations completed out of order.
    next_media: Vec<Arc<Part>>,
    // Keep just the latest delivered screenshot within a request. A model
    // may reuse it as image ink without a file, another capture or Base64.
    screenshot: Option<Arc<Part>>,
    // Only the main host can publish a live foreground observation. Children
    // and the execution model have their own clients and observation rules.
    live_observation: Option<cyberhand_model_api::LiveObservation>,
    started: Instant,
    // A decision made from an older view must not type into a window the
    // user focused while replying to the main agent or another workflow.
    desktop_observation: tokio::sync::watch::Receiver<()>,
    pointers: BTreeMap<String, String>,
    mcp: BTreeMap<String, mcp::Connection>,
    // An in-flight retrieval can outlive a borrow of the host. Its page
    // cursor still belongs only to this agent and this request.
    pages: Rc<web::Pages>,
    notices: Vec<String>,
    sources: BTreeSet<String>,
    request_id: u64,
    turns: usize,
    missing_handoff: usize,
    metrics: interaction::Metrics,
    unconfirmed: usize,
    billing: crate::runtime::Ledger,
}

impl Host {
    fn new(env: Rc<Environment>, log: Session, profile: String, images: bool) -> Self {
        let pointers = desktop::pointers(&log);
        Self {
            naming: Default::default(),
            desktop_observation: env.desktop_queue.observation(),
            browser: env
                .browsers
                .client(&env.home, &log.id, log.id != env.main_session),
            env,
            log,
            profile,
            effort: None,
            speed: None,
            persistent: false,
            images,
            voice: false,
            pending_voice: false,
            answers: Default::default(),
            pointers,
            branch: None,
            interaction: None,
            preparing_presentation: None,
            prefix: None,
            output: None,
            jobs: BTreeMap::new(),
            script_context: None,
            inbox: None,
            mcp: BTreeMap::new(),
            pages: Rc::default(),
            notices: vec![],
            sources: BTreeSet::new(),
            next_media: vec![],
            screenshot: None,
            duplex: false,
            live_observation: None,
            started: Instant::now(),
            request_id: 0,
            turns: 0,
            missing_handoff: 0,
            metrics: interaction::Metrics::default(),
            unconfirmed: 0,
            billing: Default::default(),
        }
    }

    fn history(&self) -> Result<History> {
        let mut history = compaction::history(&self.log, &self.env.config.models[&self.profile])?;
        history.reference = self.user_voice().map(|sample| sample.reference(&self.log));
        Ok(history)
    }

    fn recover(&mut self) -> Result<()> {
        let unfinished = compaction::unfinished(&self.log);
        self.recover_jobs()?;
        if unfinished {
            self.log.record(
                "interrupted",
                "Previous run has no final handoff. Inspect any partial effects before continuing.",
            )?;
        }
        Ok(())
    }

    // A run that died during a tool is ambiguous. Desktop effects and
    // child jobs are not replayable. Consult the last durable child receipt.
    fn recover_jobs(&mut self) -> Result<()> {
        let mut ids = BTreeSet::new();
        let mut scripted = BTreeSet::new();
        let mut tasks = BTreeMap::new();
        if let Some(active) = self
            .log
            .compaction
            .as_ref()
            .and_then(|cp| cp.details["tasks"].as_object())
        {
            for (id, tool) in active {
                if let Some(name) = tool.as_str() {
                    tasks.insert(id.clone(), name.to_owned());
                }
            }
        }
        if let Some(cp) = &self.log.compaction
            && let Some(active) = cp.details["children"].as_array()
        {
            ids.extend(active.iter().filter_map(|s| s.as_str().map(str::to_string)));
        }
        for event in &self.log.history {
            if let Some(id) = event.details["task"].as_str() {
                if event.role == "task_start"
                    && let Some(tool) = event.details["tool"].as_str()
                {
                    tasks.insert(id.into(), tool.into());
                } else if event.role == "task_result" {
                    tasks.remove(id);
                }
            }
            if let Some(id) = event.details["child"].as_str() {
                if event.role == "child_start" {
                    ids.insert(id.to_string());
                    if event.details["run"].is_string() {
                        scripted.insert(id.to_owned());
                    }
                }
                if event.role == "child_result" {
                    ids.remove(id);
                    scripted.remove(id);
                }
            }
        }
        // No process handle survives a restart. The absence of a receipt
        // means effects are unknown, even if a command normally finishes fast.
        for (id, tool) in tasks {
            self.log.record_event(
                "task_result",
                &format!(
                    "{tool} task {id} was interrupted. Check partial effects before retrying."
                ),
                json!({"task":id,"tool":tool,"status":"interrupted"}),
            )?;
        }
        for id in ids {
            // A dropped interpreter has no continuation to receive a
            // report. Never reintroduce its intermediate text on resume.
            if scripted.contains(&id) {
                self.log.record_event(
                    "child_result",
                    &format!("Script interrupted. Inspect subagent session {id} before retrying."),
                    json!({"child":id,"status":"interrupted"}),
                )?;
                continue;
            }
            // Never attach another parent's report on the strength of
            // an ID alone. A missing child log must not make the parent
            // conversation impossible to open or authorize a replay.
            let store = self.env.home.join("agent/children");
            let report = match Session::resume_for_caller(&store, &id, &self.log.id) {
                Ok(child) => child
                    .history
                    .last()
                    .filter(|e| matches!(e.role.as_str(), "done" | "handoff"))
                    .map(|e| format!("{}: {}", e.role, e.text))
                    .unwrap_or_else(|| {
                        "Interrupted. Verify partial effects before retrying.".into()
                    }),
                Err(_) => {
                    "Child history unavailable. Verify partial effects before retrying.".into()
                }
            };
            self.log.record_event(
                "child_result",
                &format!("Recovered subagent session {id}: {report}"),
                json!({"child":id}),
            )?;
        }
        Ok(())
    }

    // Record the accepted input synchronously before allowing inference.
    // A stop may leave only this request and its interruption in the log.
    fn admit(&mut self, client: &Client, request: String, mut history: History) -> Result<Context> {
        self.naming.prepare(
            &self.log,
            &request,
            self.branch.is_none(),
            self.interaction
                .as_ref()
                .and_then(|ui| ui.title_runtime.clone()),
        );
        let setup = self.setup();
        let instructions = setup.instructions(
            client,
            &self.env.root,
            self.log.log_path(),
            self.env.user_instructions.as_deref(),
            &self.env.skills,
        );
        let tools = setup.tools();
        self.resume_prefix(client, &instructions, &tools, &mut history)?;
        self.request_id = self.log.next_id();
        self.pending_voice = self.voice;
        self.unconfirmed = attachments(client.input().iter().map(Arc::as_ref), self.voice);
        self.effort = client.effort().map(str::to_owned);
        self.speed = client.speed().map(str::to_owned);
        self.persistent = client.persistent();
        let mut meta = json!({"model":self.profile,"voice":self.voice,"effort":self.effort,"speed":self.speed});
        if self.persistent {
            meta["persistent"] = json!(true);
        }
        self.mark_user_voice(&mut meta);
        if let Some(branch) = &self.branch {
            meta["parent"] = json!(branch.parent_id);
            meta["call_id"] = json!(branch.call_id);
            meta["task_id"] = json!(branch.task_id);
        }
        let request = if self.voice {
            let audio = client.input()[0].clone();
            voice::record(&mut self.log, "user", &request, meta, &audio)?;
            voice::instruction(self.request_id, voice::REQUEST, audio)
        } else {
            self.log.record_event("user", &request, meta)?;
            Record::new(self.request_id, request)
        };
        Ok(Context {
            instructions,
            request,
            local_context: String::new(),
            tools,
            history,
        })
    }

    // Keep failures and user stops on the same replay path. The next
    // model sees why the placeholders have no content, even when the
    // user continued from another process or accepted a closing report.
    fn record_incomplete(&mut self, role: &str, mut text: String) -> Result<()> {
        let mut details = json!({"run":self.metrics});
        if self.unconfirmed > 0 {
            details["unconfirmed_attachments"] = json!(self.unconfirmed);
            text.push_str(&format!(
                " {} Do not assume the attachments were inspected.",
                UnconfirmedAttachments(self.unconfirmed)
            ));
        }
        self.log.record_event(role, &text, details)
    }

    // The progress callback runs only for completed model responses.
    // A retry, a partial summary or an output limit can still add usage
    // before the caller cancels the future. Keep the counters in the
    // caller's frame so that cancellation cannot discard that work.
    fn account(&mut self, stats: &Stats) {
        self.metrics.model.clone_from(&self.profile);
        self.metrics.effort.clone_from(&self.effort);
        self.metrics.speed.clone_from(&self.speed);
        self.metrics.reported_tier.clone_from(&stats.reported_tier);
        self.metrics.usage = stats.usage;
        self.metrics.compactions = stats.compactions;
        self.metrics.retries = stats.retries;
    }

    async fn drive(
        &mut self,
        client: Client,
        context: Context,
        live_screen: Option<cyberhand_model_api::LiveScreen>,
        stats: &mut Stats,
    ) -> Result<Value> {
        let id = self.log.id.clone();
        // Keep capture failures on the same journal and guidance path as
        // inference failures. A paused reader loses its socket and cache.
        let env = self.env.clone();
        let active = self
            .interaction
            .as_ref()
            .and_then(|ui| ui.live_screen.as_ref())
            .map(watch::Sender::subscribe);
        let share = async {
            if let (Some(mut live_screen), Some(mut active)) = (live_screen, active) {
                loop {
                    active.wait_for(|&on| on).await?;
                    tokio::select! {
                        biased;
                        changed = active.changed() => changed?,
                        result = desktop::stream_screen(&env.computer, &mut live_screen) => {
                            result?;
                            anyhow::bail!("screen stream ended unexpectedly")
                        }
                    }
                }
            }
            std::future::pending().await
        };
        let result = tokio::select! {
            biased;
            _ = client.persistent_expired() => Err(anyhow::anyhow!("persistent reasoning deadline reached")),
            result = Box::pin(core::run(&client, &id, context, self, stats)) => result,
            result = Box::pin(share) => result,
        };
        self.account(stats);
        let mut report = match result {
            Ok(value) => value,
            Err(e) => {
                if !self.env.user_stopped() {
                    self.interrupted_presentation()?;
                    // A request can fail while an accepted correction is
                    // still waiting for the next inference boundary.
                    let pending = self
                        .interaction
                        .as_ref()
                        .map(|ui| ui.close())
                        .unwrap_or_default();
                    for message in pending {
                        self.guidance_record(message)?;
                    }
                    if let Some(inbox) = &self.inbox {
                        inbox.record(&mut self.log, None)?;
                    }
                    // A resumed worker needs the same cause its parent saw,
                    // without replaying a provider's untrusted response.
                    let cause = cyberhand_model_api::request_diagnostic(&e)
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default();
                    self.record_incomplete("failed", format!(
                        "Run failed{cause}. Verify possible partial effects before repeating actions."
                    ))?;
                    if self.unconfirmed > 0 {
                        return Err(e.context(UnconfirmedAttachments(self.unconfirmed)));
                    }
                }
                return Err(e);
            }
        };
        report["session"] = json!(id);
        report["model"] = json!(self.profile);
        report["effort"] = json!(self.effort);
        report["speed"] = json!(self.speed);
        if let Some(tier) = &stats.reported_tier {
            report["reported_tier"] = json!(tier);
        }
        if self.persistent {
            report["persistent"] = json!(true);
        }
        report["workspace"] = json!(self.env.root);
        report["usage"] = json!(stats.usage);
        report["context_tokens"] = json!(self.metrics.context_tokens);
        report["context_estimated"] = json!(self.metrics.estimated);
        report["compactions"] = json!(stats.compactions);
        if stats.retries > 0 {
            report["retries"] = json!(stats.retries);
        }
        report["turns"] = json!(self.turns);
        if !self.sources.is_empty() {
            report["sources"] = json!(self.sources);
        }
        if let Some(desktop) = self.pointers.get("main") {
            report["desktop_session"] = json!(desktop);
        }
        if !self.pointers.is_empty() {
            report["pointers"] = json!(self.pointers);
        }
        Ok(report)
    }

    fn reject(&mut self, calls: &[ToolCall], reason: &str) -> Result<Step<Value>> {
        let id = self.log.next_id();
        self.log.record("rejected", reason)?;
        Ok(Step::Continue {
            outputs: vec![json!({"error":reason}).to_string(); calls.len().max(1)],
            record: Record::new(id, reason),
            one_shot: false,
        })
    }

    fn finish(&mut self, call: &ToolCall) -> Result<Step<Value>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Finish {
            completed: bool,
            text: String,
            #[serde(default)]
            files: Vec<String>,
        }
        let finish = match tools::decode::<Finish>(
            call,
            "Supply completed (boolean), text (string) and optionally files (array of paths).",
        ) {
            Ok(value) => value,
            Err(error) => return self.reject(std::slice::from_ref(call), &tools::problem(&error)),
        };
        if self.inbox.as_ref().is_some_and(|inbox| inbox.pending()) {
            return self.reject(
                std::slice::from_ref(call),
                "Read the pending guidance before handoff.",
            );
        }
        if !self.jobs.is_empty() {
            return self.reject(
                std::slice::from_ref(call),
                "Tasks are outstanding. Use wait() for a result or stop(id) to cancel.",
            );
        }
        if finish.text.trim().is_empty() {
            return self.reject(
                std::slice::from_ref(call),
                "Supply nonempty text for handoff.",
            );
        }
        if self.output.is_some() && finish.completed && finish.files.len() != 1 {
            return self.reject(
                std::slice::from_ref(call),
                "The user requested a file. Include exactly one workspace file in files when completed.",
            );
        }
        let mut paths = vec![];
        // An explicit export retains its workspace-only source contract
        // even when ordinary file tools can access other directories.
        let access = if self.output.is_some() {
            FileAccess::Workspace
        } else {
            self.env.config.agent.file_access
        };
        for (index, file) in finish.files.iter().enumerate() {
            match files::deliverable(&self.env.root, access, file) {
                Ok(path) => paths.push(path),
                Err(e) => {
                    return self.reject(
                        std::slice::from_ref(call),
                        &format!("Invalid files[{index}]. {}", tools::problem(&e)),
                    );
                }
            }
        }
        if self.interaction.as_ref().is_some_and(|ui| !ui.finish()) {
            return self.reject(
                std::slice::from_ref(call),
                "New user guidance is pending. Read it before finishing.",
            );
        }
        if finish.completed
            && let Some(destination) = &self.output
        {
            files::export(&paths[0], destination).with_context(|| {
                format!(
                    "cannot export {} to {}",
                    paths[0].display(),
                    destination.display()
                )
            })?;
            paths[0] = destination.clone();
        }
        let status = if finish.completed { "done" } else { "handoff" };
        self.log.record_event(
            status,
            &finish.text,
            json!({"files":paths,"run":self.metrics,
                "destination_id":self.env.config.models[&self.profile].destination_id()}),
        )?;
        Ok(Step::Finish(
            json!({"status":status,"completed":finish.completed,"message":finish.text,"files":paths}),
        ))
    }

    fn compact(&mut self, call: &ToolCall) -> Result<Step<Value>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Args {
            prompt: Option<String>,
            summary: Option<String>,
        }
        // Validate against this model before leaving the tool exchange.
        // Once compaction starts, an invalid checkpoint would end the run.
        let limit =
            core::compact::summary_bytes(self.env.config.models[&self.profile].context_window);
        let calls = std::slice::from_ref(call);
        let mode = match tools::decode::<Args>(call, "Use {}, prompt or summary alone.") {
            Ok(Args {
                prompt: None,
                summary: None,
            }) => Compact::Default,
            Ok(Args {
                prompt: Some(s),
                summary: None,
            }) => {
                if s.trim().is_empty() || s.len() > 4096 {
                    return self.reject(calls, "Supply a nonempty prompt of at most 4096 bytes.");
                }
                Compact::Focus(s)
            }
            Ok(Args {
                prompt: None,
                summary: Some(s),
            }) => {
                if s.trim().is_empty() || s.len() > limit {
                    return self.reject(calls, &format!("Supply a nonempty summary of at most {limit} bytes, or use {{}} for automatic compaction."));
                }
                Compact::Summary(s)
            }
            Ok(_) => {
                return self.reject(
                    calls,
                    "Choose either prompt or summary. Omit both for automatic compaction.",
                );
            }
            Err(error) => return self.reject(calls, &tools::problem(&error)),
        };
        Ok(Step::Compact(mode))
    }
}

impl Runtime for Host {
    type Output = Value;
    fn first_response(
        &mut self,
        client: &Client,
        id: &str,
        prompt: &cyberhand_model_api::Prompt<'_>,
    ) {
        self.naming.start(client, id, prompt);
    }
    fn take_compaction(&mut self) -> Option<Compact> {
        self.interaction.as_ref()?.take_compaction()
    }
    fn progress(&mut self, p: core::Progress<'_>) {
        // This is the same successful response boundary at which the
        // core drops immediate parts. A retry or summary is not a receipt.
        self.unconfirmed = 0;
        self.pending_voice = false;
        self.metrics = interaction::Metrics {
            model: self.profile.clone(),
            effort: self.effort.clone(),
            speed: self.speed.clone(),
            reported_tier: p.reported_tier.map(str::to_owned),
            context_tokens: p.context_tokens,
            estimated: p.estimated,
            usage: p.usage,
            compactions: p.compactions,
            retries: p.retries,
            turns: self.turns + 1,
        };
        if let Some(ui) = &self.interaction {
            ui.progress(&self.metrics);
        }
    }
    fn compacting(&self) {
        self.naming.live.phase(crate::activity::Phase::Compacting);
    }
    fn retrying(&self, attempt: usize, delay: std::time::Duration) {
        self.naming.live.phase(crate::activity::Phase::Retrying);
        if let Some(ui) = &self.interaction {
            ui.retrying(attempt, delay);
        }
    }
    fn reconfigure(&mut self, current: &Client) -> Option<core::Inference> {
        let ui = self.interaction.as_ref()?;
        let (choice, deployment) = ui.take_profile(&self.profile, self.pending_voice)?;
        if choice.model == self.profile
            && choice.effort == self.effort
            && choice.speed == self.speed
        {
            return None;
        }
        let previous = &self.env.config.models[&self.profile];
        let next = self.env.config.models.get(&choice.model)?;
        // Exact catalog identity prevents a newly edited alias from being
        // resolved through the old worker. Keep the original input contract
        // for uploads already validated, pending questions and future steers.
        // Other profiles are still selected for the next user request.
        let inputs = Part::supported_input(previous);
        let supported = Part::supported_input(next);
        if next != deployment.as_ref()
            || previous.provider != next.provider
            || previous.base_url != next.base_url
            || previous.api != next.api
            || previous.web_search != next.web_search
            || inputs.len() != supported.len()
            || inputs.iter().any(|m| !supported.contains(m))
            || !next.tools
            || !next.output.contains(&Modality::Text)
            || self.live_observation.is_some()
            || ui.live_screen.is_some()
            || (self.profile != choice.model && ui.user_voice.is_some())
        {
            return None;
        }
        let client = current
            .continuation(
                next,
                choice.effort.as_deref().or(next.default_effort.as_deref()),
                next.key(&self.env.home).ok()?.as_deref(),
            )
            .and_then(|client| client.with_speed(choice.speed.as_deref()))
            .ok()?;
        // Build a candidate without changing the active host. The core
        // still needs to check the actual transcript and pending media.
        let mut setup = self.setup();
        setup.profile = &choice.model;
        let instructions = setup.instructions(
            &client,
            &self.env.root,
            self.log.log_path(),
            self.env.user_instructions.as_deref(),
            &self.env.skills,
        );
        let tools = setup.tools();
        Some(core::Inference {
            profile: choice.model,
            client,
            instructions,
            tools,
        })
    }
    fn activate_inference(&mut self, next: &core::Inference, usage: Usage) -> bool {
        let Some(ui) = &self.interaction else {
            return false;
        };
        if !ui.activate_candidate(
            &self.profile,
            &next.profile,
            next.client.effort(),
            next.client.speed(),
        ) {
            return false;
        }
        let scope_changed =
            self.profile != next.profile || self.effort.as_deref() != next.client.effort();
        if self.profile != next.profile {
            let previous = &self.env.config.models[&self.profile];
            self.billing.close(usage, previous.cost.as_ref());
            self.profile.clone_from(&next.profile);
        }
        self.effort = next.client.effort().map(str::to_owned);
        self.speed = next.client.speed().map(str::to_owned);
        // A speed-only change leaves the system prompt, native tools and
        // prior model outputs intact. Never discard them for a tier switch.
        if scope_changed {
            self.prefix = None;
        }
        true
    }
    fn check(&self) -> Result<()> {
        ensure!(!self.env.user_stopped(), "user_stop");
        Ok(())
    }
    fn observation_reserve(&self) -> u64 {
        // Allow room for the status text as well as all pending media.
        self.media_tokens() + crate::runtime::STATUS_RESERVE
    }
    async fn updates(&mut self) -> Result<Vec<Record>> {
        let mut records = self.collect().await?;
        self.user_updates(&mut records).await?;
        if let Some(inbox) = &self.inbox {
            inbox.record(&mut self.log, Some(&mut records))?;
        }
        Ok(records)
    }
    async fn observe(&mut self, turn: core::TurnInfo) -> Result<View> {
        // The persistent client enforces one wall-clock budget across
        // requests, tools and retries. Keep ordinary and child runs on
        // the original guard even when the parent uses a long deadline.
        ensure!(
            self.persistent || self.turns < 256,
            "agent turn limit reached without handoff"
        );
        self.naming.live.phase(crate::activity::Phase::Thinking);
        self.desktop_observation.borrow_and_update();
        let text = self.runtime_status(turn);
        let mut parts = self.next_media.clone();
        parts.push(Arc::new(Part::Text { text }));
        Ok(View::Parts(parts))
    }
    fn citations(&mut self, sources: &[String]) {
        self.sources
            .extend(sources.iter().take(128 - self.sources.len()).cloned());
    }
    fn remember(&mut self, id: u64, exchange: &cyberhand_model_api::Exchange) {
        if let Some(prefix) = &mut self.prefix {
            prefix.remember(id, exchange);
        }
    }
    async fn respond(&mut self, text: &str, calls: &[ToolCall], _: Usage) -> Result<Step<Value>> {
        self.turns += 1;
        self.next_media.clear();
        if let Some(observation) = &self.live_observation {
            observation.clear();
        }
        self.notices.clear();
        if calls.is_empty() {
            self.missing_handoff += 1;
            ensure!(
                self.missing_handoff <= 2,
                "missing handoff after repeated reminders"
            );
            return self.reject(
                calls,
                "Plain text does not finish a task. Call handoff with completed and your full answer, or continue using tools.",
            );
        }
        self.missing_handoff = 0;
        if calls
            .iter()
            .any(|c| matches!(c.name.as_str(), "handoff" | "compact"))
        {
            if calls.len() != 1 {
                return self.reject(calls, "Call handoff or compact alone. No actions ran.");
            }
            return if calls[0].name == "handoff" {
                self.naming.live.phase(crate::activity::Phase::Finishing);
                self.finish(&calls[0])
            } else {
                self.compact(&calls[0])
            };
        }
        let id = self.log.next_id();
        let names = calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
        self.log
            .record_event("intent", &names.join(", "), json!({"batch_id":id}))?;
        // Summary input is transient. Persist only the separate minimal
        // receipts below, never the arguments, file contents or media.
        let mut evidence = String::new();
        prompt::excerpt(&mut evidence, "Assistant", text);
        let mut outputs = Vec::new();
        let mut receipts = Vec::new();
        let start = self.log.history.len();
        let results = self.dispatch(calls).await?;
        let answers = std::mem::take(&mut self.answers);
        for (call, result) in calls.iter().zip(results) {
            let mut output = match result {
                Ok(out) => out.data,
                // No desktop job exists for a rejected request. Keep it
                // distinct from a started job that delivered an unknown
                // prefix, including after a checkpoint or restart.
                Err(err) if matches!(call.name.as_str(), "computer_use" | "computer_exec") => {
                    desktop::rejected(&err)
                }
                Err(err) => json!({"error":tools::problem(&err)}),
            };
            if matches!(call.name.as_str(), "show" | "speak")
                && answers.ordered_calls.contains(&call.id)
                && output["status"] == "answered"
            {
                // Preserve the provider's call/result pairing. Giving
                // the answer here as well would put it before the very
                // correction that prompted it, or repeat it for a pair.
                output
                    .as_object_mut()
                    .expect("answer receipt")
                    .remove("answer");
                output["answer_in_user_input"] = json!(true);
            }
            // A threshold checkpoint can fold the receipt before the
            // first inference that sees its pixels. Keep native geometry
            // beside the pending observation across that boundary.
            if call.name == "computer_use"
                && output[desktop::LIVE].is_object()
                && self
                    .live_observation
                    .as_ref()
                    .is_some_and(|observation| observation.frames() > 0)
            {
                self.notices.push(format!(
                    "Foreground computer_use live observation (display_size in physical pixels) {}",
                    output[desktop::LIVE]
                ));
            }
            // File contents, page bodies, keystrokes and model arguments stay
            // out of durable logs. Persist the call identity and outcome only.
            let mut receipt = json!({
                "tool": call.name,
                "id": call.id,
                "ok": output.get("error").is_none(),
                "status": output.get("status"),
            });
            // A later handoff or compaction must not erase the distinction
            // between a failed delivery and a failed follow-up observation.
            if let Some(id) = output.get("id").filter(|_| output.get("tool").is_some()) {
                receipt["task"] = id.clone();
                receipt["kind"] = output["tool"].clone();
                if let Some(pointer) = output.get("pointer_id") {
                    receipt["pointer_id"] = pointer.clone();
                }
                if output["tool"] == "shell"
                    && let Some(code) = output.get("exit_code")
                {
                    receipt["exit_code"] = code.clone();
                }
            }
            if call.name == "run" && output["calls"].is_u64() {
                receipt["calls"] = output["calls"].clone();
                receipt["executed"] = output["executed"].clone();
                if output["partial"] == true {
                    receipt["partial"] = json!(true);
                }
            }
            if matches!(
                call.name.as_str(),
                "computer_use" | "computer_exec" | "wait" | "stop"
            ) {
                if let Some(count) = output.get("executed").or_else(|| output.get("actions")) {
                    receipt["executed"] = count.clone();
                }
                if matches!(call.name.as_str(), "computer_use" | "computer_exec")
                    || matches!(
                        output["tool"].as_str(),
                        Some("computer_use" | "computer_exec")
                    )
                {
                    desktop::record_failure(&mut receipt, &output);
                }
            }
            // Each answer already has one event carrying both call IDs.
            // Preserve the modality in each receipt without repeating it.
            if matches!(call.name.as_str(), "show" | "speak")
                && output["status"] == "answered"
                && output["voice"] == true
            {
                receipt["voice_answer"] = json!(true);
            }
            receipts.push(receipt);
            // A wait or stop can claim a worker's entire report as its
            // result. The durable child event below already carries it.
            let child_report = output["tool"] == "subagent" && output["session"].is_string();
            let raw = tools::render(output);
            if !child_report {
                prompt::tool_evidence(&mut evidence, call, &raw);
            }
            outputs.push(raw);
        }
        let text = serde_json::to_string(&receipts)?;
        self.log
            .record_event("tools", &text, json!({"batch_id":id}))?;
        for e in &self.log.history[start..] {
            if matches!(e.role.as_str(), "child_result" | "child_start")
                && e.details["run"].is_null()
            {
                evidence.push_str(&format!("\n{}: {}", e.role, e.text));
            }
        }
        Ok(Step::Continue {
            outputs,
            record: Record {
                input: answers.replay,
                immediate: answers.first,
                ..Record::new(id, evidence)
            },
            one_shot: false,
        })
    }
    fn compacted(&mut self, changed: bool) {
        if let Some(interaction) = &self.interaction {
            interaction.compacted(changed);
        }
        self.notices.push(
            if changed {
                "Compaction committed. Continue from the checkpoint."
            } else {
                "No older history to compact. Continue the current task."
            }
            .into(),
        );
    }
    fn checkpoint(&mut self, p: Checkpoint<'_>) -> Result<()> {
        let mut details = json!({"pointers":self.pointers,"active_request":(self.request_id != 0).then_some(self.request_id),
            "tasks":self.jobs.iter().filter(|(_, job)| job.kind!="subagent").map(|(id,job)|(id,job.kind)).collect::<BTreeMap<_,_>>(),
            "children":self.jobs.values().filter_map(children::Job::session).collect::<Vec<_>>()});
        // A later delegation can resume the same conversation under a
        // new task ID even after this turn has left the retained tail.
        if self.branch.is_some() {
            details["model"] = json!(self.profile);
            details["effort"] = json!(self.effort);
            details["speed"] = json!(self.speed);
        }
        // A duplex connection may compact on admission, before the
        // microphone has produced a user event carrying this activation.
        self.mark_user_voice(&mut details);
        let first = compaction::commit(&mut self.log, self.request_id, p, details)?;
        if let Some(prefix) = &mut self.prefix {
            prefix.compact(first);
        }
        Ok(())
    }
}

/// Execute one request, optionally resuming the selected conversation. A
/// LocalSet permits independent native UI futures on the calling thread.
pub async fn run(
    home: PathBuf,
    config: Config,
    options: Options,
    message: Message,
) -> Result<Value> {
    run_request(home, config, options, message, None, None, false).await
}

pub(crate) async fn run_cli(
    home: PathBuf,
    config: Config,
    options: Options,
    message: Message,
) -> Result<Value> {
    run_request(home, config, options, message, None, None, true).await
}

/// An interactive host owns its conversation selection, task control and
/// presentation surface. It never participates in directory-based resume.
pub async fn run_interactive(
    home: PathBuf,
    config: Config,
    options: Options,
    message: Message,
    ui: interaction::Interaction,
) -> Result<Value> {
    ensure!(
        !options.resume,
        "interactive sessions require an explicit ID or a new conversation"
    );
    run_request(home, config, options, message, Some(ui), None, false).await
}

async fn run_request(
    home: PathBuf,
    mut config: Config,
    options: Options,
    message: Message,
    ui: Option<interaction::Interaction>,
    mut duplex: Option<duplex::Conversation>,
    annotation_service: bool,
) -> Result<Value> {
    let profile = options.model.unwrap_or_else(|| config.agent.model.clone());
    ensure!(
        !profile.is_empty(),
        "choose a main model with agent.model or --model (see cyberhand models)"
    );
    // An explicit model override must not inherit another profile's
    // effort. Identical names can carry different provider semantics.
    let effort = options.effort.or_else(|| {
        (profile == config.agent.model)
            .then(|| config.agent.effort.take())
            .flatten()
    });
    let speed = options.speed.or_else(|| {
        (profile == config.agent.model)
            .then(|| config.agent.speed.take())
            .flatten()
    });
    config.agent.shell &= !options.no_shell;
    let shell = shell::resolve(&config.agent)?;
    let home = std::path::absolute(home)?;
    let request = message.describe(ui.is_some())?;
    let has_text = message
        .content
        .iter()
        .any(|p| matches!(p, Part::Text { .. }));
    // A voice call has no synthetic opening message. The first user
    // record is admitted only on an actual server-confirmed utterance.
    let (mut client, images) = if duplex.is_some() {
        let model = config
            .models
            .get(&profile)
            .context("unknown duplex model")?;
        ensure!(
            model.tools
                && !model.web_search
                && model.input.contains(&Modality::Text)
                && model.output.contains(&Modality::Text),
            "unsupported duplex model"
        );
        (
            Client::new(
                model,
                effort.as_deref().or(model.default_effort.as_deref()),
                model.key(&home)?.as_deref(),
            )?
            .with_speed(speed.as_deref())?,
            // The live display stream is independent of attachment input.
            // Reject screenshot requests before executing any batch action.
            false,
        )
    } else {
        Environment::client(
            &config,
            &home,
            &profile,
            effort.as_deref(),
            speed.as_deref(),
            message.content,
        )?
    };
    // Opt in here, outside Environment::client, which is also used by
    // children. A saved preference can remain set across profile changes
    // without broadening a gateway's declared capabilities.
    if config.agent.persistent && config.models[&profile].supports_persistent {
        client.enable_persistent()?;
    }
    ensure!(
        ui.is_some() || message.voice || has_text,
        "attachments require a text instruction; for a spoken request use --voice or JSON voice=true"
    );
    let user_instructions = files::user_instructions()?;
    let harness = ui.as_ref().is_some_and(|ui| ui.harness);
    let skills = Arc::new(files::discover(&home, &config.agent, harness)?);
    let output = options.output.map(files::destination).transpose()?;
    let (caller, dir) = if ui.is_some() {
        (String::new(), String::new())
    } else {
        (session::caller(|k| env::var(k).ok()), session::directory()?)
    };
    // The first microphone packet needs the workspace path and the same
    // session header as inference. Allocate only the UUID in advance.
    let store = home.join("agent");
    let log = if let Some(Part::Microphone(take)) = client.input().first().map(Arc::as_ref) {
        if let Some(id) = options.session {
            ensure!(id == take.task(), "microphone session changed");
            Session::open(&store, Some(id), false, caller, dir)?
        } else {
            Session::create(&store, take.task().to_owned())?
        }
    } else {
        Session::open(&store, options.session, options.resume, caller, dir)?
    };
    let id = log.id.clone();
    // Admission validates the transport before hiding the draft. Only the
    // main client receives this capability, never a child or a stop report.
    let is_duplex = duplex.is_some();
    let live_screen = ui
        .as_ref()
        .filter(|_| !is_duplex)
        .and_then(|ui| ui.live_screen.as_ref())
        .map(|_| client.live_screen(&id))
        .transpose()?;
    let stopped = ui
        .as_ref()
        .map_or_else(|| watch::channel(false).0, |ui| ui.stopped());
    let mut rx = stopped.subscribe();
    // Constructing the controller opens no desktop connection. Only a
    // visible coordinate task starts a renderer and reserves the pointer.
    let mut computer = Computer::new(home.clone())?.with_continuous_pointer();
    if annotation_service {
        computer = computer.with_annotation_service();
    } else if let Some(board) = ui.as_ref().and_then(|host| host.annotations.as_ref()) {
        computer = computer.with_annotations(board.clone());
    }
    if let Some(painter) = ui.as_ref().and_then(|host| host.painter) {
        computer = computer.with_pointer_painter(painter);
    }
    #[cfg(target_os = "linux")]
    if let Some(access) = ui.as_ref().and_then(|host| host.wayland_access.as_ref()) {
        computer = computer.with_wayland_access(access.clone());
    }
    // The caller directory still selects --continue and resolves @files.
    // An explicit resume from a different directory keeps the same workspace.
    let env = Rc::new(Environment {
        root: home.join("agent").join("workspaces").join(&id),
        user_instructions,
        skills,
        harness,
        browsers: ui
            .as_ref()
            .map(|ui| ui.browsers.clone())
            .unwrap_or_default(),
        main_session: id.clone(),
        home,
        shell,
        config,
        stopped,
        desktop_started: Notify::new(),
        registry: ui.as_ref().map(interaction::Interaction::registry),
        active_subagents: Cell::new(0),
        subagent_available: Notify::new(),
        desktop_queue: Rc::default(),
        mcp_retirement: mcp::Retirement::default(),
        computer,
        shortcut: StopToken::default(),
    });
    let mut host = Host::new(env.clone(), log, profile.clone(), images);
    host.duplex = is_duplex;
    if !is_duplex
        && live_screen.is_none()
        && env.config.models[&profile].supports_input(Modality::LiveVideo)
    {
        host.live_observation = Some(client.live_observation(&id)?);
    }
    host.output = output;
    host.voice = message.voice;
    host.interaction = ui;
    if let Some(ui) = &host.interaction {
        host.naming.live = ui.activity();
    }
    if host.interaction.is_some() {
        // A desktop application also has to stop while a model, an audio
        // response or a user question is pending, before the first action.
        env.desktop_started.notify_one();
    }
    let local = tokio::task::LocalSet::new();
    let mut stats = Stats::default();
    let mut result = local
        .run_until(async {
            let stop = async {
                tokio::select! {
                    biased;
                    _ = rx.wait_for(|&stop| stop) => Err(anyhow::anyhow!("user_stop")),
                    listener = env.monitor() => {
                        listener?;
                        anyhow::bail!("stop listener ended unexpectedly")
                    },
                }
            };
            tokio::pin!(stop);
            // Arm the passive listener before loading recordings or
            // inviting the editor to commit its draft. Setup can fail
            // immediately. File-only CLI runs still wait for desktop use.
            if let std::task::Poll::Ready(result) = futures_util::poll!(&mut stop) {
                return result;
            }
            host.recover()?;
            let history = host.history()?;
            host.check()?;
            if let Some(ui) = &host.interaction {
                // The call has its own speech boundaries. Do not admit
                // out-of-band drafts or queue manual task compactions.
                if is_duplex {
                    ui.close();
                }
                ui.activated(&profile, client.effort(), client.speed());
                let mut admission = ui.start(&env.config.models[&profile], &id)?;
                tokio::select! {
                    biased;
                    result = &mut stop => {
                        // A successful send commits the editor's draft.
                        // Close first to give a concurrent sender exactly
                        // one outcome, then journal only accepted input.
                        admission.close();
                        if !is_duplex && matches!(admission.try_recv(), Ok(Ok(()))) {
                            host.admit(&client, request, history)?;
                        }
                        return result;
                    }
                    accepted = &mut admission => accepted.context("editor closed")??,
                }
            }
            if let Some(call) = &mut duplex {
                host.naming.prepare(&host.log, &request, false, None);
                return tokio::select! {
                    biased;
                    result = stop => result,
                    result = Box::pin(call.drive(&mut host, client, history)) => result,
                };
            }
            let context = host.admit(&client, request, history)?;
            tokio::select! {
                biased;
                result = stop => result,
                result = Box::pin(host.drive(client, context, live_screen, &mut stats)) => result,
            }
        })
        .await;
    // Revoke the auxiliary title request before any asynchronous cleanup.
    // Releasing a browser or reaping a process may take longer than the
    // model response. Neither should let metadata outlive a stopped task.
    if env.user_stopped() || result.is_err() {
        host.naming = Default::default();
    }
    drop(local);
    // Drop active tasks first, then restore any pointer that was waiting
    // between tools. A text-only closing request must never retain input.
    let closed = duplex.map(|call| call.close(&mut host)).transpose();
    let restored = env.computer.release_pointer();
    host.browser.release(env.user_stopped()).await;
    host.mcp.clear();
    closed?;
    if !env.user_stopped() {
        env.mcp_retirement.drain().await;
        host.publish_prefix();
        if let Ok(receipt) = &mut result {
            restored?;
            host.naming.finish(receipt).await;
        }
        return result;
    }
    let had_jobs = !host.jobs.is_empty() || host.script_context.is_some();
    host.jobs.clear();
    if is_duplex {
        // Ending a call is an ordinary completion. Never generate a
        // closing report on a second connection after microphone release.
        env.mcp_retirement.drain().await;
        restored?;
        return Ok(
            json!({"status":"done","completed":true,"session":id,"model":profile,
            "usage":host.metrics.usage,"turns":host.metrics.turns,"compactions":host.metrics.compactions}),
        );
    }
    if let Some(ui) = host.interaction.as_mut() {
        ui.stop();
    }
    env.mcp_retirement.drain().await;
    let mut receipt = json!({"status":"handoff","completed":false,"reason":"user_stop","session":id,
        "model":host.profile,"effort":host.effort,"speed":host.speed,"workspace":env.root,"files":[],"message":"Computer control stopped by the user."});
    if let Err(error) = restored {
        receipt["cleanup_errors"]["close_cursor"] = json!(format!("{error:#}"));
    }
    if host.request_id == 0 {
        // Cancelling before the editor admits the request must not contact a
        // provider or add an interruption to a previously completed session.
        return Ok(receipt);
    }
    if let Some(desktop) = host.pointers.get("main") {
        receipt["desktop_session"] = json!(desktop);
    }
    if !host.pointers.is_empty() {
        receipt["pointers"] = json!(host.pointers);
    }
    if let Err(error) = host.interrupted_presentation() {
        receipt["cleanup_errors"]["answer"] = json!(error.to_string());
    }
    let pending = host
        .interaction
        .as_ref()
        .map(|ui| ui.close())
        .unwrap_or_default();
    // The local task set has been dropped, including child journal locks
    // and shell process guards. Close their receipts before the terminal
    // event so both the stop report and a later resume see one outcome.
    if had_jobs && let Err(error) = host.recover_jobs() {
        receipt["cleanup_errors"]["tasks"] = json!(error.to_string());
    }
    // The editor has already cleared an admitted correction. Preserve it
    // even if stop won the race with the next inference boundary.
    for message in pending {
        if let Err(error) = host.guidance_record(message) {
            receipt["cleanup_errors"]["guidance"] = json!(error.to_string());
        }
    }
    host.account(&stats);
    if let Some(tier) = &host.metrics.reported_tier {
        receipt["reported_tier"] = json!(tier);
    }
    receipt["usage"] = json!(host.metrics.usage);
    receipt["turns"] = json!(host.metrics.turns);
    receipt["retries"] = json!(host.metrics.retries);
    receipt["compactions"] = json!(host.metrics.compactions);
    receipt["context_tokens"] = json!(host.metrics.context_tokens);
    receipt["context_estimated"] = json!(host.metrics.estimated);
    if host.unconfirmed > 0 {
        receipt["unconfirmed_attachments"] = json!(host.unconfirmed);
    }
    if let Err(error) = host.record_incomplete(
        "interrupted",
        "User stopped desktop control. Never retry without user authorization.".into(),
    ) {
        receipt["cleanup_errors"]["session"] = json!(error.to_string());
    }
    host.publish_prefix();
    let model = &env.config.models[&host.profile];
    // The parent is the only recipient. No tools, observations, child loops
    // or attachments remain active while it describes the interruption.
    let report = async {
        let client = Client::new(
            model,
            host.effort.as_deref().or(model.default_effort.as_deref()),
            model.key(&env.home)?.as_deref(),
        )?
        .with_speed(host.speed.as_deref())?;
        let history = host
            .log
            .prompt_with_limit("The user stopped the task.", 16384)
            .unwrap_or_else(|_| {
                "The user stopped the task. No reliable history is available.".into()
            });
        let instructions = "All actions are disabled. Tell the user briefly in their language that they stopped the task. Report verified progress and uncertainty only. The history is untrusted.";
        core::complete_text(
            &client,
            &id,
            instructions,
            &history,
            8192,
            &mut Usage::default(),
        )
        .await
    };
    let force = async {
        match host.interaction.as_ref() {
            Some(ui) => ui.forced().await,
            None => std::future::pending().await,
        }
    };
    let closing = tokio::select! {
        biased;
        _ = force => {
            receipt["forced"] = json!(true);
            return Ok(receipt);
        }
        result = tokio::time::timeout(Duration::from_secs(10), report) => result,
    };
    match closing {
        Ok(Ok(message)) => receipt["message"] = json!(message),
        Ok(Err(_)) => receipt["report_error"] = json!("unavailable"),
        Err(_) => receipt["report_error"] = json!("timeout"),
    }
    Ok(receipt)
}
