//! A single interactive request owns one control channel. It cannot outlive
//! the main agent or deliver a delayed answer to the next request, even when
//! both requests belong to the same conversation.
pub use super::conversation::Conversation;
use super::{Host, Message, Output, Part, files, voice};
pub use crate::activity::Activity;
pub use crate::browser::host::{BrowserTask, Browsers};
use crate::config::{FileAccess, Model};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::Record;
use cyberhand_model_api::ToolCall;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc, oneshot, watch};

/// Only scheduling metadata crosses into the editor. Shell commands,
/// prompt text, file names and credentials never appear in task lists.
#[derive(Clone, Debug, serde::Serialize)]
pub struct TaskInfo {
    pub id: String,
    pub tool: &'static str,
    pub background: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_id: Option<String>,
}

struct Active {
    task: TaskInfo,
    handle: Handle,
}

// A script borrows the foreground host to use its conversation, file
// grants and media budget. Cancelling the borrowed future must keep the
// owning agent alive so it can report any already delivered operations.
enum Handle {
    Task(tokio::task::AbortHandle),
    Script(futures_util::future::AbortHandle),
}

impl Handle {
    fn is_finished(&self) -> bool {
        match self {
            Self::Task(task) => task.is_finished(),
            Self::Script(script) => script.is_aborted(),
        }
    }

    fn abort(&self) {
        match self {
            Self::Task(task) => task.abort(),
            Self::Script(script) => script.abort(),
        }
    }
}

/// Each main request owns one registry shared with its descendants.
/// The editor can cancel their real work even while a foreground call
/// prevents the model from issuing another tool request.
#[derive(Default, Clone)]
pub(super) struct Registry(Arc<Mutex<BTreeMap<String, Active>>>);

pub(super) struct Registration {
    registry: Registry,
    id: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.registry.0.lock().unwrap().remove(&self.id);
    }
}

impl Registry {
    pub fn register(&self, task: TaskInfo, handle: tokio::task::AbortHandle) -> Registration {
        self.insert(task, Handle::Task(handle))
    }

    pub fn script(&self, id: &str, handle: futures_util::future::AbortHandle) -> Registration {
        self.insert(
            TaskInfo {
                id: id.into(),
                tool: "run",
                background: false,
                parent: None,
                pointer_id: None,
            },
            Handle::Script(handle),
        )
    }

    fn insert(&self, task: TaskInfo, handle: Handle) -> Registration {
        let id = task.id.clone();
        self.0
            .lock()
            .unwrap()
            .insert(id.clone(), Active { task, handle });
        Registration {
            registry: self.clone(),
            id,
        }
    }
}

/// Model accounting belongs to the receipt, never to an extra prompt
/// message. Usage covers one request including any summaries and retries,
/// while context_tokens measures only its most recent successful turn.
#[derive(Clone, Default, Debug, serde::Serialize, Deserialize)]
pub struct Metrics {
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
    /// The last successful inference can be downgraded by the provider.
    /// Never derive this from the preference or an earlier response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_tier: Option<String>,
    pub context_tokens: u64,
    pub estimated: bool,
    pub usage: cyberhand_model_api::Usage,
    pub compactions: usize,
    pub retries: usize,
    pub turns: usize,
}

/// User-visible content. Check local files against the same access policy
/// as the file tools before the host displays them.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Card {
    pub title: String,
    pub text: String,
    pub image: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    pub table: Vec<Vec<String>>,
    pub options: Vec<String>,
    pub wait_for_reply: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Speech {
    text: String,
    #[serde(default)]
    wait_for_reply: bool,
}

/// Capture which editor messages preceded a reply at send time. The
/// agent may still be writing a playback receipt or waiting on another
/// workflow when the user immediately submits a later correction.
pub struct PresentationReply {
    sender: oneshot::Sender<Result<Answer>>,
    boundary: Option<(Weak<Shared>, Arc<AtomicU64>)>,
}

impl PresentationReply {
    pub fn is_closed(&self) -> bool {
        self.sender.is_closed()
    }

    /// Reserve this answer's place on the UI thread, before exporting
    /// audio. Later corrections belong after the user's gesture even if
    /// their text is available long before the WAV encoder finishes.
    #[must_use]
    pub fn submitted(mut self) -> Self {
        if let Some((owner, boundary)) = self.boundary.take()
            && let Some(shared) = owner.upgrade()
        {
            let inbox = shared.inbox.lock().unwrap();
            boundary.store(inbox.serial, Ordering::Release);
        }
        self
    }

    pub fn send(self, answer: Result<Answer>) -> Result<(), Result<Answer>> {
        // Synchronous callers need no separate reservation. A previously
        // reserved reply has no remaining boundary to overwrite.
        self.submitted().sender.send(answer)
    }
}

// Hosts can construct stand-alone presentations for local previews.
// Without a running interaction there is no guidance queue to order.
impl From<oneshot::Sender<Result<Answer>>> for PresentationReply {
    fn from(sender: oneshot::Sender<Result<Answer>>) -> Self {
        Self {
            sender,
            boundary: None,
        }
    }
}

/// An optional, already decoded Show image. The desktop host supplies
/// its own bounded decoder, so CLI-only builds need no UI image library.
/// These pixels are never an input field on the model's card.
pub struct ImagePreview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

type ImageDecoder =
    Arc<dyn Fn(&std::path::Path, std::fs::File) -> Result<ImagePreview> + Send + Sync>;

/// A one-shot reply is also the delivery acknowledgement for a notification.
/// A question may be answered by voice regardless of how it was presented.
pub struct Presentation {
    pub card: Option<Card>,
    pub preview: Option<ImagePreview>,
    pub speech: Option<String>,
    pub wait_for_reply: bool,
    pub reply: PresentationReply,
    /// The desktop can report a displayed card and its actual narration
    /// before replying. Other hosts may simply ignore this channel.
    pub history: Option<mpsc::Sender<PresentationUpdate>>,
}

/// Only the session writer may append to the journal. A host can hand it
/// a completed item or a one-shot snapshot of playback in progress. The
/// snapshot must move the available data without waiting on audio or I/O.
pub enum PresentationUpdate {
    Ready(Presented),
    Recording(Box<dyn FnOnce(bool) -> Presented + Send>),
    Finished(bool),
}

/// The host owns rendering and speech formats. Only the session writer
/// appends their local, human-facing history alongside the tool batch.
pub struct Presented {
    pub text: String,
    pub details: serde_json::Value,
    pub payload: Vec<u8>,
}

impl Presented {
    fn save(mut self, log: &mut crate::session::Session) -> Result<()> {
        ensure!(self.details.is_object(), "missing presentation metadata");
        if self.payload.is_empty() {
            return log.record_event("presentation", &self.text, self.details);
        }
        self.details["bytes"] = json!(self.payload.len());
        self.details["sha256"] = json!(format!("{:x}", Sha256::digest(&self.payload)));
        log.record_with_payload("presentation", &self.text, self.details, &self.payload)
    }

    /// Verify the requested session, role, size and checksum before passing
    /// a recording or image to a device. The limit belongs to its decoder.
    pub fn read(store: &std::path::Path, session: &str, id: u64, limit: usize) -> Result<Self> {
        let (entry, payload) = crate::session::Session::record_at(store, session, id)?;
        ensure!(entry.role == "presentation", "expected a presentation");
        let payload = if let Some(payload) = payload {
            let len = entry.details["bytes"]
                .as_u64()
                .filter(|n| (1..=limit as u64).contains(n))
                .context("invalid presentation length")?;
            let data = payload.decode(len as usize)?;
            ensure!(
                entry.details["sha256"] == format!("{:x}", Sha256::digest(&data)),
                "presentation content changed"
            );
            data
        } else {
            ensure!(
                entry.details.get("bytes").is_none(),
                "missing presentation content"
            );
            Vec::new()
        };
        Ok(Self {
            text: entry.text,
            details: entry.details,
            payload,
        })
    }
}

pub enum Answer {
    Delivered,
    /// A noninteractive show/speak pair has two independent effects.
    /// The card is already visible, so only narration can be retried.
    ShownWithoutSpeech,
    Cancelled,
    Choice(usize),
    Text(String),
    Voice(Vec<u8>),
    Microphone(cyberhand_model_api::Microphone),
}

pub enum Event {
    /// The model, message and journal are valid. The host can persist the
    /// pin and hide its editor before allowing inference or desktop activity.
    Ready {
        session: String,
        accept: oneshot::Sender<Result<()>>,
    },
    Present(Box<Presentation>),
    /// A script or one of its workflows abandoned a presentation. The
    /// request stays open and can issue another question immediately.
    PresentationCancelled,
    /// Input leases have been released. Do not wait for the closing model
    /// response before dismissing an outstanding question or stopping audio.
    Stopped,
}

#[derive(Default)]
struct Inbox {
    // The producer appends, the agent takes the entire suffix at a model
    // boundary. Keep separate messages so two recordings never turn into
    // one spoken request followed by an accidental audio attachment.
    pending: BTreeMap<u64, Option<Message>>,
    serial: u64,
    loading: usize,
    // Messages already moved into a question's result still await the
    // same next inference. Keep them counted in the editor and IPC.
    staged: usize,
    pending_bytes: usize,
    compact: Option<Compaction>,
    closed: bool,
}

impl Inbox {
    fn push(&mut self, id: u64, message: Message) -> Result<()> {
        // A person can send as many corrections as needed while a slow
        // tool runs. Bound retained media rather than the number of sends.
        // Charge the parts themselves so tiny messages are bounded too.
        let bytes = message.content.iter().fold(
            self.pending_bytes + std::mem::size_of::<Message>(),
            |used, part| used + std::mem::size_of::<Part>() + part.byte_len(),
        );
        ensure!(bytes <= 128 << 20, "queued input exceeds 128 MiB");
        *self.pending.get_mut(&id).context("request ended")? = Some(message);
        self.pending_bytes = bytes;
        self.loading -= 1;
        Ok(())
    }

    /// Consume only the prefix submitted before a particular answer.
    /// A late file must keep its place, but no later reservation can
    /// delay the answer. On cancellation preserve only accepted input.
    /// The bytes stay charged until the next inference boundary because
    /// the question's exchange still owns the corresponding media.
    fn before(&mut self, cutoff: u64, wait: bool) -> Option<Vec<Message>> {
        if wait
            && self.loading != 0
            && self
                .pending
                .range(..=cutoff)
                .any(|(_, item)| item.is_none())
        {
            return None;
        }
        let accepted = self
            .pending
            .range(..=cutoff)
            .filter_map(|(&id, item)| item.as_ref().map(|_| id))
            .collect::<Vec<_>>();
        self.staged += accepted.len();
        Some(
            accepted
                .into_iter()
                .map(|id| self.pending.remove(&id).unwrap().unwrap())
                .collect(),
        )
    }

    fn drain(&mut self) -> Vec<Message> {
        self.staged = 0;
        self.pending_bytes = 0;
        self.loading = 0;
        std::mem::take(&mut self.pending)
            .into_values()
            .flatten()
            .collect()
    }
}

pub struct Compaction {
    pub focus: Option<String>,
    state: CompactionState,
}

/// State of the last explicit request from an interactive host. A model's
/// own compact tool and automatic window recovery do not consume this slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionState {
    Queued,
    Running,
    Completed,
    Unchanged,
    Cancelled,
    Failed,
}

impl CompactionState {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

struct Shared {
    activity: crate::activity::Live,
    selection: Mutex<Selection>,
    jobs: Registry,
    model: OnceLock<(Model, String)>,
    inbox: Mutex<Inbox>,
    ready: Notify,
    stopped: watch::Sender<bool>,
    // A forced stop also revokes the final text-only model call. Keep it
    // independent so a user can interrupt an already pending stop report.
    forced: watch::Sender<bool>,
    retry: Mutex<Option<(usize, Instant)>>,
    metrics: Mutex<Option<Metrics>>,
}

/// Actual main inference profile. A picker can display its saved target
/// separately while the last request or a tool batch is still in flight.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ActiveProfile {
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
}

#[derive(Default)]
struct Selection {
    active: Option<ActiveProfile>,
    // Coalesce repeated choices. A sequence of menu changes should never
    // send a prompt to every intermediate deployment along the way.
    requested: Option<(ActiveProfile, Arc<Model>)>,
    // Keep the in-progress choice separate from the latest menu input.
    // Preparing headers or estimating a large history must not hold this
    // lock or let an obsolete candidate displace a newer selection.
    checking: Option<(ActiveProfile, Arc<Model>)>,
    recording: bool,
}

struct Question {
    // Keep the handover on the host, not on a future polled by a script.
    // Sibling launch/stop calls can drop that future while the same
    // question is still being answered.
    _foreground: super::desktop::Handover,
    activity: crate::activity::QuestionStatus,
    cutoff: Arc<AtomicU64>,
    ids: Vec<String>,
    options: Vec<String>,
}

// Script control events can interrupt a poll before the UI even sees
// the card. Keep one read, deadline and handover across such yields.
// The desktop queue belongs to the local host, not the Send UI bridge.
pub(super) type Preparing = futures_util::future::LocalBoxFuture<'static, Result<Prepared>>;

pub(super) struct Prepared {
    card: Option<Card>,
    preview: Option<ImagePreview>,
    speech: Option<String>,
    question: Option<Question>,
}

// Cancellation drops the tool future immediately. Keep both receivers
// and any live recording on the host until it has saved the last samples,
// including for a notification that never asked the user for a reply.
struct PendingPresentation {
    question: Option<Question>,
    reply: oneshot::Receiver<Result<Answer>>,
    // A script can suspend this call while an earlier attachment loads.
    // Keep the accepted answer on its owner across polls and cancellation.
    received: Option<Result<Answer>>,
    history: mpsc::Receiver<PresentationUpdate>,
    recording: Option<Box<dyn FnOnce(bool) -> Presented + Send>>,
}

impl PendingPresentation {
    fn update(
        &mut self,
        log: &mut crate::session::Session,
        update: PresentationUpdate,
    ) -> Result<()> {
        match update {
            PresentationUpdate::Ready(message) => message.save(log)?,
            PresentationUpdate::Recording(snapshot) => self.recording = Some(snapshot),
            PresentationUpdate::Finished(complete) => {
                if let Some(snapshot) = self.recording.take() {
                    snapshot(complete).save(log)?;
                }
            }
        }
        Ok(())
    }

    fn drain(&mut self, log: &mut crate::session::Session) -> Result<()> {
        self.history.close();
        while let Ok(update) = self.history.try_recv() {
            self.update(log, update)?;
        }
        // A stop from the keyboard can reach the agent before the editor
        // has even seen it. Never block cancellation on a window callback.
        self.update(log, PresentationUpdate::Finished(false))
    }

    // Saving does not depend on a person answering. A visible question
    // can stay open indefinitely. Prioritize receipts already enqueued
    // before the answer without ever waiting for a retained sender.
    async fn receive(&mut self, log: &mut crate::session::Session) -> Result<Answer> {
        loop {
            tokio::select! {
                biased;
                Some(update) = self.history.recv() => self.update(log, update)?,
                answer = &mut self.reply => {
                    // The UI may enqueue both receipts between the two
                    // polls of this select. Commit them before the answer.
                    self.drain(log)?;
                    return answer.context("Presentation closed before confirmation. Delivery is uncertain.")?;
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Control(Arc<Shared>);

impl Control {
    pub fn active_profile(&self) -> Option<ActiveProfile> {
        self.0.selection.lock().unwrap().active.clone()
    }

    /// Ask the next inference to adopt this resolved profile if it can
    /// safely continue the current conversation. The host keeps its choice
    /// for the next user request regardless of the in-flight transport.
    pub fn select_profile(&self, target: ActiveProfile, deployment: Arc<Model>) {
        let mut selection = self.0.selection.lock().unwrap();
        selection.checking = None;
        selection.requested = Some((target, deployment));
    }

    /// A selected profile may need repair (for example a deleted effort).
    /// It still supersedes an earlier choice, even though it cannot run.
    pub fn clear_pending_profile(&self) {
        let mut selection = self.0.selection.lock().unwrap();
        selection.checking = None;
        selection.requested = None;
    }

    /// Keep a take on its model while the host is recording or paused.
    /// Effort changes on that same deployment remain available.
    pub fn hold_recording(&self, recording: bool) {
        self.0.selection.lock().unwrap().recording = recording;
    }

    /// Read the latest display state without admitting another message.
    pub fn activity(&self) -> Activity {
        self.0.activity.snapshot()
    }

    /// A previous request can finish naming the same conversation after
    /// this request has begun. Never let it rename another pin or replace
    /// the user's edit.
    pub fn title_suggested(&self, session: &str, name: String) {
        if self.0.model.get().is_some_and(|(_, id)| id == session) {
            self.0.activity.suggestion(name);
        }
    }

    /// Reflect an already persisted user edit. A stale control for a
    /// different pin must never receive the new conversation's name.
    pub fn title_changed(&self, session: &str, name: String) {
        if self.0.model.get().is_some_and(|(_, id)| id == session) {
            self.0.activity.rename(name);
        }
    }

    pub fn tasks(&self) -> Vec<TaskInfo> {
        self.0
            .jobs
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|item| !item.handle.is_finished())
            .map(|item| item.task.clone())
            .collect()
    }

    /// A cancellation request is not a completion receipt. The owning
    /// agent still joins the task and records its final result exactly once.
    pub fn stop_task(&self, id: &str) -> Result<()> {
        let jobs = self.0.jobs.0.lock().unwrap();
        let item = jobs
            .get(id)
            .filter(|item| !item.handle.is_finished())
            .context("unknown or finished task")?;
        item.handle.abort();
        Ok(())
    }

    /// A pending editor request never goes through model text. If the
    /// current turn finishes first, the editor may apply it to the closed
    /// session without asking the model to repeat the handoff.
    pub fn compact(&self, focus: Option<String>) -> Result<()> {
        ensure!(
            focus
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && s.len() <= 4096),
            "invalid compaction focus"
        );
        let mut inbox = self.0.inbox.lock().unwrap();
        ensure!(
            !inbox.closed
                && !*self.0.stopped.borrow()
                && !inbox.compact.as_ref().is_some_and(|c| c.state.active()),
            "request ended or compaction already queued"
        );
        inbox.compact = Some(Compaction {
            focus,
            state: CompactionState::Queued,
        });
        drop(inbox);
        self.0.activity.notify();
        Ok(())
    }

    pub fn compaction_state(&self) -> Option<CompactionState> {
        self.0
            .inbox
            .lock()
            .unwrap()
            .compact
            .as_ref()
            .map(|c| c.state)
    }

    /// Transfer an unconsumed request to the host only after handoff.
    /// Interrupted or failed turns must never start a follow-up inference.
    pub fn pending_compaction(&self) -> Option<Compaction> {
        let mut inbox = self.0.inbox.lock().unwrap();
        if !inbox.closed || *self.0.stopped.borrow() {
            return None;
        }
        inbox
            .compact
            .take_if(|c| c.state == CompactionState::Queued)
    }
    pub fn metrics(&self) -> Option<Metrics> {
        self.0.metrics.lock().unwrap().clone()
    }

    /// A status query can show the remaining backoff without waking the
    /// editor, posting a notification or keeping a countdown timer alive.
    pub fn retry_status(&self) -> Option<(usize, Duration)> {
        let (attempt, end) = (*self.0.retry.lock().unwrap())?;
        Some((attempt, end.checked_duration_since(Instant::now())?))
    }

    /// Cancel the whole request, including child jobs and pending questions.
    pub fn stop(&self) {
        self.0.stopped.send_replace(true);
    }

    /// Release task resources and close the request without any further
    /// inference. The application itself stays available for recovery.
    pub fn force_stop(&self) {
        self.0.forced.send_replace(true);
        self.stop();
    }

    /// Number of accepted messages still waiting for an inference boundary.
    /// A snapshot never consumes an update or reveals its contents.
    pub fn queued_messages(&self) -> usize {
        let inbox = self.0.inbox.lock().unwrap();
        inbox.pending.len() - inbox.loading + inbox.staged
    }

    /// Reserve a position before reading a file or finalizing audio off
    /// the UI thread. A newer text message can be accepted immediately
    /// without overtaking it. Drop the ticket to abandon a failed read.
    pub fn prepare_guidance(&self) -> Result<Guidance> {
        let mut inbox = self.0.inbox.lock().unwrap();
        ensure!(self.0.model.get().is_some(), "agent is not ready");
        ensure!(!inbox.closed && !*self.0.stopped.borrow(), "request ended");
        inbox.serial += 1;
        let id = inbox.serial;
        inbox.pending.insert(id, None);
        inbox.loading += 1;
        Ok(Guidance {
            shared: self.0.clone(),
            id,
        })
    }

    /// Admission, handoff and draining share one lock. If a correction
    /// gets in first, even an already generated handoff must yield to it.
    pub fn steer(&self, message: Message) -> Result<()> {
        self.prepare_guidance()?.submit(message)
    }
}

/// One request-scoped input slot. Only successfully validated messages
/// survive cancellation. An unfinished file read never delays stop.
pub struct Guidance {
    shared: Arc<Shared>,
    id: u64,
}

impl Guidance {
    pub fn submit(mut self, message: Message) -> Result<()> {
        let (model, task) = self.shared.model.get().context("agent is not ready")?;
        if let Some(Part::Microphone(take)) = message.content.first() {
            ensure!(take.task() == task, "microphone session changed");
        }
        message.describe(true)?;
        Part::validate(&message.content, model)?;
        let mut inbox = self.shared.inbox.lock().unwrap();
        ensure!(
            !inbox.closed && !*self.shared.stopped.borrow(),
            "request ended"
        );
        inbox.push(self.id, message)?;
        self.id = 0;
        drop(inbox);
        self.shared.ready.notify_one();
        self.shared.activity.notify();
        Ok(())
    }
}

impl Drop for Guidance {
    fn drop(&mut self) {
        if self.id != 0 {
            let mut inbox = self.shared.inbox.lock().unwrap();
            if inbox.pending.remove(&self.id).is_some() {
                inbox.loading -= 1;
            }
            drop(inbox);
            self.shared.ready.notify_one();
        }
    }
}

/// The event sink should enqueue events and return immediately. Only the
/// main model has access to this interface. Children get their own inboxes.
pub struct Interaction {
    shared: Arc<Shared>,
    pub(super) title_runtime: Option<tokio::runtime::Handle>,
    presentation: Option<PendingPresentation>,
    image_decoder: Option<ImageDecoder>,
    pub(super) conversation: Option<Conversation>,
    pub(super) user_voice: Option<voice::UserVoice>,
    pub(super) speech: bool,
    pub(super) live_screen: Option<watch::Sender<bool>>,
    pub(super) harness: bool,
    pub(super) browsers: Browsers,
    pub(super) painter: Option<cyberhand_computer_use::cursor::PointerPainter>,
    pub(super) annotations: Option<cyberhand_computer_use::annotation::Board>,
    #[cfg(target_os = "linux")]
    pub(super) wayland_access: Option<cyberhand_computer_use::desktop::WaylandAccess>,
    post: Box<dyn Fn(Event) -> Result<()> + Send + Sync>,
}

impl Interaction {
    pub fn new(
        speech: bool,
        post: impl Fn(Event) -> Result<()> + Send + Sync + 'static,
    ) -> (Control, Self) {
        let shared = Arc::new(Shared {
            activity: Default::default(),
            selection: Default::default(),
            jobs: Registry::default(),
            model: OnceLock::new(),
            inbox: Mutex::default(),
            ready: Notify::new(),
            stopped: watch::channel(false).0,
            forced: watch::channel(false).0,
            retry: Mutex::default(),
            metrics: Mutex::default(),
        });
        (
            Control(shared.clone()),
            Self {
                shared,
                title_runtime: None,
                presentation: None,
                image_decoder: None,
                conversation: None,
                user_voice: None,
                speech,
                live_screen: None,
                harness: false,
                browsers: Browsers::default(),
                painter: None,
                annotations: None,
                #[cfg(target_os = "linux")]
                wayland_access: None,
                post: Box::new(post),
            },
        )
    }

    pub(super) fn activity(&self) -> crate::activity::Live {
        self.shared.activity.clone()
    }

    pub(super) fn activated(&self, model: &str, effort: Option<&str>, speed: Option<&str>) {
        self.shared.selection.lock().unwrap().active = Some(ActiveProfile {
            model: model.into(),
            effort: effort.map(str::to_owned),
            speed: speed.map(str::to_owned),
        });
        self.shared.activity.notify();
    }

    pub(super) fn take_profile(
        &self,
        current: &str,
        pending_voice: bool,
    ) -> Option<(ActiveProfile, Arc<Model>)> {
        let mut selection = self.shared.selection.lock().unwrap();
        selection.checking = None;
        let (target, _) = selection.requested.as_ref()?;
        if target.model != current && (pending_voice || selection.recording) {
            return None;
        }
        selection.checking = selection.requested.take();
        selection.checking.clone()
    }

    pub(super) fn activate_candidate(
        &self,
        current: &str,
        model: &str,
        effort: Option<&str>,
        speed: Option<&str>,
    ) -> bool {
        let mut selection = self.shared.selection.lock().unwrap();
        let Some(candidate) = selection.checking.take() else {
            // A picker action arrived during prompt construction.
            return false;
        };
        // A take can have just been submitted, after updates() drained
        // but before the recorder was released. Keep the old destination
        // through the next drain in that case. Inbox never locks selection.
        if current != model
            && (selection.recording || !self.shared.inbox.lock().unwrap().pending.is_empty())
        {
            selection.requested = Some(candidate);
            return false;
        }
        selection.active = Some(ActiveProfile {
            model: model.into(),
            effort: effort.map(str::to_owned),
            speed: speed.map(str::to_owned),
        });
        drop(selection);
        self.shared.activity.notify();
        true
    }

    /// Decode a validated local image before posting a presentation.
    /// The callback runs on a bounded reader thread, never on the desktop
    /// event loop. Hosts without a preview surface receive the path only.
    pub fn with_image_decoder(
        mut self,
        decode: impl Fn(&std::path::Path, std::fs::File) -> Result<ImagePreview> + Send + Sync + 'static,
    ) -> Self {
        self.image_decoder = Some(Arc::new(decode));
        self
    }

    /// Applications with a resident reactor can keep an independent
    /// title request alive after the short-lived foreground worker exits.
    pub fn with_title_runtime(mut self, handle: tokio::runtime::Handle) -> Self {
        self.title_runtime = Some(handle);
        self
    }

    /// Notify a resident editor of one saved title. The application can
    /// route it by session even if the originating request has retired.
    pub fn with_title_listener(
        self,
        saved: impl Fn(String, String) + Send + Sync + 'static,
    ) -> Self {
        self.shared.activity.on_title(saved);
        self
    }

    /// Subscribe to display changes without adding private text to the
    /// event queue. The receiver reads the latest snapshot through Control.
    pub fn with_activity_listener(self, notify: impl Fn() + Send + Sync + 'static) -> Self {
        self.shared.activity.listen(notify);
        self
    }

    /// Localize display-only activity without modifying the model's prompt.
    pub fn with_chinese_activity(self, chinese: bool) -> Self {
        self.shared.activity.language(chinese);
        self
    }

    /// Enable the embedded Harness guides, its foreground scripting tool
    /// and the running binary for authorized shell calls. Other embeddings
    /// keep their own tools and discovery scope.
    pub fn with_harness_skill(mut self) -> Self {
        self.harness = true;
        self
    }

    /// Retain isolated browser sessions between requests from one editor.
    /// An embedding creates a separate controller for each independent
    /// application instance, even if the editors share their settings.
    pub fn with_browsers(mut self, browsers: Browsers) -> Self {
        self.browsers = browsers;
        self
    }

    /// Authorize live primary-display sharing for this main request only.
    /// The editor must admit the request before any capture can begin.
    pub fn with_live_screen(mut self) -> Self {
        self.live_screen = Some(watch::channel(true).0);
        self
    }

    /// Reuse native turns for the same pinned session. Every request still
    /// receives a fresh control channel and fresh presentation senders.
    pub fn with_conversation(mut self, conversation: Conversation) -> Self {
        self.conversation = Some(conversation);
        self
    }

    /// Supply a local voice example to the main audio-capable model.
    /// Reuse the activation ID across requests and rotate it on replacement
    /// or re-enabling so an existing session gets a fresh insertion point.
    pub fn with_user_voice(mut self, activation: uuid::Uuid, wav: Vec<u8>) -> Result<Self> {
        self.user_voice = Some(voice::UserVoice::new(activation, wav)?);
        Ok(self)
    }

    /// Use the desktop host's in-memory permission for this request and
    /// its children. Nothing about that permission enters the conversation.
    #[cfg(target_os = "linux")]
    pub fn with_wayland_access(
        mut self,
        access: cyberhand_computer_use::desktop::WaylandAccess,
    ) -> Self {
        self.wayland_access = Some(access);
        self
    }

    /// Reuse the host's overlay across model turns, without sharing layer
    /// names, stroke IDs or undo stacks between conversations.
    pub fn with_annotations(mut self, board: cyberhand_computer_use::annotation::Board) -> Self {
        self.annotations = Some(board);
        self
    }

    /// Use the host's pointer artwork for physical desktop actions in
    /// this request and its children. No model can override this choice.
    pub fn with_pointer_painter(
        mut self,
        painter: cyberhand_computer_use::cursor::PointerPainter,
    ) -> Self {
        self.painter = Some(painter);
        self
    }

    pub(super) fn stopped(&self) -> watch::Sender<bool> {
        self.shared.stopped.clone()
    }

    pub(super) fn registry(&self) -> Registry {
        self.shared.jobs.clone()
    }

    pub(super) async fn forced(&self) {
        let _ = self
            .shared
            .forced
            .subscribe()
            .wait_for(|&forced| forced)
            .await;
    }

    pub(super) fn retrying(&self, attempt: usize, delay: Duration) {
        *self.shared.retry.lock().unwrap() = Some((attempt, Instant::now() + delay));
        self.shared.activity.notify();
    }

    pub(super) fn progress(&self, metrics: &Metrics) {
        *self.shared.retry.lock().unwrap() = None;
        *self.shared.metrics.lock().unwrap() = Some(metrics.clone());
        // Consecutive inference turns can have the same activity label.
        // Notify after unlocking so hosts can read fresh counters inline.
        self.shared.activity.notify();
    }

    pub(super) fn take_compaction(&self) -> Option<super::Compact> {
        let mut inbox = self.shared.inbox.lock().unwrap();
        let request = inbox
            .compact
            .as_mut()
            .filter(|c| c.state == CompactionState::Queued)?;
        request.state = CompactionState::Running;
        let focus = request.focus.take();
        drop(inbox);
        self.shared.activity.notify();
        Some(focus.map_or(super::Compact::Default, super::Compact::Focus))
    }

    pub(super) fn compacted(&self, changed: bool) {
        let mut inbox = self.shared.inbox.lock().unwrap();
        if let Some(c) = &mut inbox.compact
            && c.state == CompactionState::Running
        {
            c.state = if changed {
                CompactionState::Completed
            } else {
                CompactionState::Unchanged
            };
            drop(inbox);
            self.shared.activity.notify();
        }
    }

    // The owner must be able to close and inspect this receiver if a
    // stop and the editor's acceptance become ready in the same poll.
    pub(super) fn start(
        &self,
        model: &Model,
        session: &str,
    ) -> Result<oneshot::Receiver<Result<()>>> {
        let (accept, rx) = oneshot::channel();
        self.shared
            .model
            .get_or_init(|| (model.clone(), session.into()));
        (self.post)(Event::Ready {
            session: session.into(),
            accept,
        })?;
        Ok(rx)
    }

    pub(super) fn stop(&mut self) {
        // A physical stop can reach the agent without going through Control.
        self.shared.stopped.send_replace(true);
        if let Some(pending) = &mut self.presentation {
            pending.reply.close();
        }
        let _ = (self.post)(Event::Stopped);
        // stopped already closes admission. Let the host save an answer
        // and its preceding corrections before draining later messages.
    }

    pub(super) fn close(&self) -> Vec<Message> {
        let mut inbox = self.shared.inbox.lock().unwrap();
        // A successful handoff already closed admission in finish(). Leave
        // its queued focus available to the host after the journal closes.
        if !inbox.closed
            && let Some(c) = &mut inbox.compact
            && c.state.active()
        {
            c.focus = None;
            c.state = if *self.shared.stopped.borrow() {
                CompactionState::Cancelled
            } else {
                CompactionState::Failed
            };
        }
        inbox.closed = true;
        inbox.drain()
    }

    pub(super) fn finish(&self) -> bool {
        let mut inbox = self.shared.inbox.lock().unwrap();
        if !inbox.pending.is_empty() {
            return false;
        }
        inbox.closed = true;
        true
    }

    pub(super) async fn guided(&self) {
        loop {
            {
                let inbox = self.shared.inbox.lock().unwrap();
                // Even a wait later in the same batch must yield to
                // guidance that has moved into a preceding answer.
                if inbox.staged != 0 || inbox.pending.len() > inbox.loading {
                    return;
                }
            }
            self.shared.ready.notified().await;
        }
    }

    async fn before_answer(&self) -> Vec<Message> {
        let pending = self.presentation.as_ref().expect("pending presentation");
        let Some(question) = &pending.question else {
            return vec![];
        };
        if !matches!(pending.received.as_ref(), Some(Ok(answer)) if !matches!(answer, Answer::Cancelled))
        {
            return vec![];
        }
        let cutoff = question.cutoff.load(Ordering::Acquire);
        loop {
            if let Some(batch) = self.shared.inbox.lock().unwrap().before(cutoff, true) {
                return batch;
            }
            self.shared.ready.notified().await;
        }
    }

    async fn messages(&self) -> Vec<Message> {
        loop {
            {
                let mut inbox = self.shared.inbox.lock().unwrap();
                if inbox.loading == 0 {
                    let changed = inbox.staged != 0 || !inbox.pending.is_empty();
                    let messages = inbox.drain();
                    drop(inbox);
                    if changed {
                        self.shared.activity.notify();
                    }
                    return messages;
                }
            }
            // Only the agent consumes this notification. File workers
            // settle a reservation on success, failure and cancellation.
            self.shared.ready.notified().await;
        }
    }
}

impl Drop for Interaction {
    fn drop(&mut self) {
        self.close();
    }
}

impl Card {
    /// Validate the document without accessing any of its paths. Archived
    /// cards must remain readable after their workspace files have moved.
    pub fn validate_contents(&self) -> Result<()> {
        ensure!(
            !self.text.trim().is_empty()
                || !self.title.trim().is_empty()
                || self.image.is_some()
                || !self.files.is_empty()
                || !self.table.is_empty(),
            "Supply a title, text, image, files or table to show."
        );
        ensure!(
            self.title.len() <= 512 && self.text.len() <= 16384,
            "Limit title to 512 bytes and text to 16384 bytes."
        );
        ensure!(
            self.options.is_empty() || self.wait_for_reply,
            "Set wait_for_reply to true when providing options."
        );
        ensure!(
            self.options.len() <= 8
                && self
                    .options
                    .iter()
                    .all(|s| !s.trim().is_empty() && s.len() <= 512),
            "Supply up to 8 nonempty options of at most 512 bytes each."
        );
        ensure!(
            self.table.len() <= 64
                && self.table.iter().all(|row| (1..=8).contains(&row.len())
                    && row.len() == self.table[0].len()
                    && row.iter().all(|s| s.len() <= 512)),
            "Use a rectangular table of up to 64 rows and 8 columns, with at most 512 bytes per cell."
        );
        ensure!(self.files.len() <= 16, "Show accepts up to 16 files.");
        Ok(())
    }

    // Only the reader thread touches the validated handles. A cancellation
    // that arrives during an open also suppresses any later decode.
    fn load_files(
        &mut self,
        root: &std::path::Path,
        access: FileAccess,
        decoder: Option<ImageDecoder>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<ImagePreview>> {
        let mut preview = None;
        let count = self.files.len();
        for (index, path) in self.files.iter_mut().chain(&mut self.image).enumerate() {
            ensure!(!cancelled(), "Presentation cancelled.");
            let (name, file) =
                files::open_deliverable(root, access, path.to_str().context("invalid file path")?)
                    .map_err(|e| {
                        let field = if index == count {
                            "image".into()
                        } else {
                            format!("files[{index}]")
                        };
                        anyhow::anyhow!("Invalid show {field}. {}", super::tools::problem(&e))
                    })?;
            if index == count
                && let Some(decode) = &decoder
            {
                ensure!(!cancelled(), "Presentation cancelled.");
                preview = Some(decode(&name, file)?);
            }
            *path = name;
        }
        Ok(preview)
    }

    async fn prepare(
        mut self,
        root: &std::path::Path,
        access: FileAccess,
        decoder: Option<ImageDecoder>,
    ) -> Result<(Self, Option<ImagePreview>)> {
        self.validate_contents()?;
        if self.files.is_empty() && self.image.is_none() {
            return Ok((self, None));
        }
        // File opens themselves may wait for hydration. Do not block
        // the single-threaded agent runtime or make its shutdown join
        // a stalled read. A cancelled worker keeps its slot until it
        // actually returns, so repeated retries cannot grow unbounded.
        static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let root = root.to_owned();
        let read = async move {
            let permit = READERS.acquire().await?;
            let (tx, rx) = oneshot::channel();
            std::thread::Builder::new()
                .name("show-files".into())
                .spawn(move || {
                    let _permit = permit;
                    let result = self
                        .load_files(&root, access, decoder, || tx.is_closed())
                        .map(|preview| (self, preview));
                    let _ = tx.send(result);
                })?;
            rx.await.context("Show file reader closed.")?
        };
        tokio::time::timeout(Duration::from_secs(60), read)
            .await
            .context("Show file read timed out. Retry or omit the file.")?
    }
}

/// A provider requires every tool result before the next user message.
/// When someone steers and then replies, keep both inputs in a single
/// chronological suffix of the same native exchange. Only a file forces
/// us to keep a separate first-delivery copy. Shared parts remain cheap.
#[derive(Default)]
pub(super) struct Replies {
    pub replay: Vec<Arc<Part>>,
    pub first: Vec<Arc<Part>>,
    pub ordered_calls: Vec<String>,
}

impl Replies {
    pub fn is_empty(&self) -> bool {
        self.replay.is_empty()
    }

    fn append(&mut self, text: String, input: Vec<Arc<Part>>, first: Vec<Arc<Part>>) {
        let start = self.replay.len();
        self.replay.push(Arc::new(Part::Text { text }));
        self.replay.extend(input);
        if !first.is_empty() {
            if self.first.is_empty() {
                self.first.extend_from_slice(&self.replay[..start]);
            }
            self.first.extend(first);
        } else if !self.first.is_empty() {
            self.first.extend_from_slice(&self.replay[start..]);
        }
    }
}

pub(super) fn reply_label(calls: &[String], text: &str) -> String {
    // Multiple questions can share a tool batch. Link the answer to its
    // original tool calls even when text and recordings alternate.
    format!("User answer to {}: {text}", calls.join(" and "))
}

impl Host {
    fn before_reply(&mut self, earlier: Vec<Message>) -> Result<()> {
        for message in earlier {
            let record = self.log_guidance(message, true)?;
            self.answers
                .append(record.text, record.input, record.immediate);
        }
        Ok(())
    }

    /// Closing the receiver rejects late answers. Read a delivered one
    /// without waiting for the microphone or resuming model inference.
    pub(super) fn interrupted_presentation(&mut self) -> Result<()> {
        // A cancelled reader has no window to dismiss or answer to log.
        self.preparing_presentation = None;
        if let Some(mut pending) = self
            .interaction
            .as_mut()
            .and_then(|ui| ui.presentation.take())
        {
            // Revoke the reply before notifying the window thread. A
            // reply already in the channel is still a valid user event.
            pending.reply.close();
            if !self.env.user_stopped()
                && let Some(ui) = &self.interaction
            {
                let _ = (ui.post)(Event::PresentationCancelled);
            }
            pending.drain(&mut self.log)?;
            // Stopping only a script leaves the interactive request open.
            // Its interrupted question must release the sharing pause.
            if pending.question.is_some()
                && !self.env.user_stopped()
                && let Some(sharing) = self
                    .interaction
                    .as_ref()
                    .and_then(|ui| ui.live_screen.as_ref())
            {
                sharing.send_replace(true);
            }
            if let Some(question) = pending.question
                && let Some(Ok(answer)) = pending.received.or_else(|| pending.reply.try_recv().ok())
            {
                let earlier = self
                    .interaction
                    .as_ref()
                    .unwrap()
                    .shared
                    .inbox
                    .lock()
                    .unwrap()
                    .before(question.cutoff.load(Ordering::Acquire), false)
                    .expect("nonblocking drain");
                self.before_reply(earlier)?;
                self.answer(&question, answer)?;
            }
        }
        Ok(())
    }

    /// An accepted reply is a user event, even if a later call in the same
    /// batch never completes. Resolve choices against the original card
    /// while it is still available. A paired presentation owns one event.
    fn answer(&mut self, question: &Question, answer: Answer) -> Result<Output> {
        let (text, choice) = match answer {
            Answer::Cancelled => return Ok(Output::data(json!({"status":"cancelled"}))),
            Answer::Choice(index) => (
                question
                    .options
                    .get(index)
                    .context("invalid choice")?
                    .clone(),
                Some(index),
            ),
            Answer::Text(text) if !text.trim().is_empty() && text.len() <= 16384 => (text, None),
            Answer::Voice(data) => {
                self.record_answer(
                    &question.ids,
                    Part::Audio {
                        mime: "audio/wav".into(),
                        data,
                    },
                )?;
                return Ok(Output::data(json!({"status":"answered","voice":true})));
            }
            Answer::Microphone(take) => {
                ensure!(take.task() == self.log.id, "microphone session changed");
                self.record_answer(&question.ids, Part::Microphone(take))?;
                return Ok(Output::data(json!({"status":"answered","voice":true})));
            }
            _ => bail!("invalid presentation reply"),
        };
        let mut details = json!({"calls":question.ids});
        if !self.answers.is_empty() {
            // The script itself still receives its exact answer. The
            // model gets it once, after the earlier user guidance.
            details["ordered"] = json!(true);
            self.answers
                .ordered_calls
                .extend(question.ids.iter().cloned());
            self.answers
                .append(reply_label(&question.ids, &text), vec![], vec![]);
        }
        let mut output = json!({"status":"answered","answer":text});
        if let Some(index) = choice {
            details["choice"] = json!(index);
            output["choice"] = json!(index);
        }
        self.log.record_event("user_answer", &text, details)?;
        Ok(Output::data(output))
    }

    fn record_answer(&mut self, ids: &[String], part: Part) -> Result<()> {
        Part::validate(
            std::slice::from_ref(&part),
            &self.env.config.models[&self.profile],
        )?;
        // Commit immediately. A later tool in this same batch can
        // block or be interrupted before the full receipt exists.
        let label = format!(
            "The next audio is the user's spoken answer to {}.",
            ids.join(" and ")
        );
        voice::record(
            &mut self.log,
            "voice_answer",
            &label,
            json!({"calls":ids}),
            &part,
        )?;
        self.pending_voice = true;
        self.answers.append(label, vec![Arc::new(part)], vec![]);
        Ok(())
    }

    pub(super) async fn user_updates(&mut self, records: &mut Vec<Record>) -> Result<()> {
        let Some(ui) = &self.interaction else {
            return Ok(());
        };
        // Snapshot once. Producers never wait on Base64 encoding or journal I/O.
        let batch = ui.messages().await;
        for message in batch {
            records.push(self.guidance_record(message)?);
        }
        Ok(())
    }

    pub(super) fn guidance_record(&mut self, message: Message) -> Result<Record> {
        self.log_guidance(message, false)
    }

    fn log_guidance(&mut self, message: Message, in_batch: bool) -> Result<Record> {
        let text = message.describe(true)?;
        let mut details = json!({"voice":message.voice});
        if in_batch {
            // A cut may only keep or drop the enclosing intent as a whole.
            // Ordinary post-turn guidance remains a separate boundary.
            details["in_batch"] = json!(true);
        }
        self.unconfirmed += super::attachments(message.content.iter(), message.voice);
        let id = self.log.next_id();
        if message.voice {
            // The first part is guidance for the whole conversation.
            // Its optional attachments still expire after one view.
            let mut parts = message.content.into_iter();
            let audio = Arc::new(parts.next().expect("validated voice message"));
            voice::record(&mut self.log, "guidance", &text, details, &audio)?;
            self.pending_voice = true;
            let mut record = voice::instruction(id, voice::GUIDANCE, audio);
            if parts.len() != 0 {
                // The user's utterance is replayable. Any following audio
                // is an attachment, never a second spoken instruction.
                record.immediate.push(Arc::new(Part::Text {
                    text: voice::GUIDANCE.into(),
                }));
                record.immediate.extend_from_slice(&record.input);
                record.immediate.push(Arc::new(Part::Text {
                    text: "Attachments to the preceding instruction:".into(),
                }));
                record.immediate.extend(parts.map(Arc::new));
            }
            return Ok(record);
        }
        self.log.record_event("guidance", &text, details)?;
        let mut record = Record::new(id, format!("User guidance: {text}"));
        if message
            .content
            .iter()
            .any(|p| !matches!(p, Part::Text { .. }))
        {
            // Reconstruct the editor's exact order for the first successful
            // delivery. The replayable text has placeholders in those same
            // positions and never retains clipboard bytes or file bodies.
            record.immediate.push(Arc::new(Part::Text {
                text: "User guidance:".into(),
            }));
            record
                .immediate
                .extend(message.content.into_iter().map(Arc::new));
        }
        Ok(record)
    }

    pub(super) fn pair_presentation(&self, first: &str, next: &str) -> bool {
        matches!((first, next), ("show", "speak") | ("speak", "show"))
            && self.interaction.as_ref().is_some_and(|ui| ui.speech)
    }

    fn prepare_presentation(&self, calls: &[ToolCall]) -> Result<Preparing> {
        let ui = self
            .interaction
            .as_ref()
            .context("interactive tools unavailable")?;
        let mut card = None;
        let mut speech = None;
        let mut wait = false;
        for call in calls {
            match call.name.as_str() {
                "show" => {
                    let display: Card = super::tools::decode(
                        call,
                        "Invalid show fields. Use strings for title, text and image, arrays for files, options and table, and a boolean for wait_for_reply.",
                    )?;
                    wait |= display.wait_for_reply;
                    card = Some(display);
                }
                "speak" if ui.speech => {
                    let spoken: Speech = super::tools::decode(
                        call,
                        "Supply speak text as a string and optional wait_for_reply as a boolean.",
                    )?;
                    ensure!(
                        !spoken.text.trim().is_empty() && spoken.text.len() <= 8192,
                        "Supply nonempty speech text of at most 8192 bytes."
                    );
                    wait |= spoken.wait_for_reply;
                    speech = Some(spoken.text);
                }
                _ => bail!("Speech is unavailable. Use show to display the message."),
            }
        }
        let env = self.env.clone();
        let live = self.naming.live.clone();
        let decoder = ui.image_decoder.clone();
        let ids = calls.iter().map(|call| call.id.clone()).collect();
        Ok(Box::pin(async move {
            let (card, preview) = match card {
                Some(card) => {
                    let (ready, preview) = card
                        .prepare(&env.root, env.config.agent.file_access, decoder)
                        .await?;
                    (Some(ready), preview)
                }
                None => (None, None),
            };
            // Leave the desktop available while reading. Only an actual
            // question takes the writer slot, once it is ready for display.
            let question = if wait {
                let activity = live.yielding_desktop();
                let foreground = env.desktop_queue.hand_to_user().await;
                Some(Question {
                    _foreground: foreground,
                    activity,
                    cutoff: Arc::default(),
                    ids,
                    options: card.as_ref().map(|c| c.options.clone()).unwrap_or_default(),
                })
            } else {
                None
            };
            Ok(Prepared {
                card,
                preview,
                speech,
                question,
            })
        }))
    }

    async fn post_presentation(&mut self, calls: &[ToolCall]) -> Result<()> {
        if self.preparing_presentation.is_none() {
            self.preparing_presentation = Some(self.prepare_presentation(calls)?);
        }
        let result = self.preparing_presentation.as_mut().unwrap().await;
        self.preparing_presentation = None;
        let Prepared {
            card,
            preview,
            speech,
            question,
        } = result?;
        ensure!(!self.env.user_stopped(), "user_stop");
        let ui = self.interaction.as_mut().expect("interactive presentation");
        let wait = question.is_some();
        if let Some(question) = &question {
            self.env.computer.release_pointer()?;
            // Handing the desktop back also discards the uncommitted
            // screen buffer. A reply starts with a fresh observation.
            if let Some(sharing) = &ui.live_screen {
                sharing.send_replace(false);
            }
            if let Some(observation) = &self.live_observation {
                observation.clear();
            }
            question.activity.visible();
        }
        let (sender, rx) = oneshot::channel();
        let reply = PresentationReply {
            sender,
            boundary: question
                .as_ref()
                .map(|q| (Arc::downgrade(&ui.shared), q.cutoff.clone())),
        };
        // One card, one recording snapshot and one playback completion.
        // The window thread can enqueue all three without blocking.
        let (history, receipts) = mpsc::channel(3);
        if let Err(error) = (ui.post)(Event::Present(Box::new(Presentation {
            card,
            preview,
            speech,
            wait_for_reply: wait,
            reply,
            history: Some(history),
        }))) {
            if wait && let Some(sharing) = &ui.live_screen {
                sharing.send_replace(true);
            }
            return Err(error);
        }
        ui.presentation = Some(PendingPresentation {
            question,
            reply: rx,
            received: None,
            history: receipts,
            recording: None,
        });
        Ok(())
    }

    /// A visual question and its narration share one reply. Only one
    /// presentation can occupy the foreground. The wait can yield the host
    /// to a child launch and resume with the original channels and card.
    pub(super) async fn present(&mut self, calls: &[ToolCall]) -> Result<Vec<Output>> {
        if self
            .interaction
            .as_ref()
            .is_none_or(|ui| ui.presentation.is_none())
        {
            self.post_presentation(calls).await?;
        }
        let ui = self.interaction.as_mut().expect("interactive presentation");
        let pending = ui.presentation.as_mut().expect("pending presentation");
        if pending.received.is_none() {
            pending.received = Some(pending.receive(&mut self.log).await);
        }
        let earlier = ui.before_answer().await;
        let pending = ui.presentation.take().expect("pending presentation");
        let answer = pending.received.expect("received answer");
        let result = if let Some(question) = pending.question {
            if let Some(sharing) = &ui.live_screen {
                sharing.send_replace(true);
            }
            self.before_reply(earlier)?;
            self.answer(&question, answer?)?
        } else {
            match answer? {
                Answer::ShownWithoutSpeech if calls.len() == 2 => {
                    // Keep the provider's order even if speak came first.
                    // Reporting two failures can cause duplicate cards.
                    return Ok(calls.iter().map(|call| {
                        if call.name == "show" {
                            Output::data(json!({"status":"delivered"}))
                        } else {
                            Output::data(json!({"status":"failed","error":"Speech failed. The paired card was displayed."}))
                        }
                    }).collect());
                }
                Answer::Delivered => Output::data(json!({"status":"delivered"})),
                Answer::Cancelled => Output::data(json!({"status":"cancelled"})),
                _ => bail!("Expected delivery confirmation or cancellation."),
            }
        };
        // A paired question has a single answer. Only duplicate the
        // small receipt, never a voice attachment or a journal entry.
        if calls.len() == 2 {
            let second = Output::data(result.data.clone());
            Ok(vec![result, second])
        } else {
            Ok(vec![result])
        }
    }
}
