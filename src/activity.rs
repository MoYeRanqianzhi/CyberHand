//! Display metadata belongs to one request. Never put it into tool results,
//! the replayable journal, compaction input or the model's runtime status.
use crate::session::{Session, title};
use cyberhand_computer_use::cursor::{Labels, Language};
use cyberhand_model_api::{Client, Prompt, Usage};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    runtime::Handle,
    task::{AbortHandle, JoinHandle},
};

/// A display title can contain personal information. The activity summary
/// only describes observable work, never model reasoning or tool arguments.
#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Activity {
    pub title: Option<String>,
    pub summary: String,
}

type Caption = (&'static str, &'static str);

#[derive(Default)]
struct Display {
    // Keep the surrounding phase while foreground operations overlap.
    // Jobs enter on dispatch, not when planned. A blocked second write
    // is not parallel work and a detached job does not own the tray.
    base: Caption,
    // None represents a future actually suspended on the desktop queue.
    // Waiters keep stale phases out of the UI but don't count as workers.
    foreground: BTreeMap<u64, Option<Caption>>,
    serial: u64,
    activity: Activity,
    // The host bounds the number of allocated pointer IDs. Only allocate
    // presentation data when a real desktop lease is about to be opened.
    pointers: BTreeMap<String, Pointer>,
    // All descendants share one physical desktop, but not their
    // journals, task names or accessibility cursors. A root keeps only
    // the most recent physical loan, regardless of the depth of the tree.
    root: Weak<Shared>,
    loan: Option<Loan>,
    chinese: bool,
    question: Option<Phase>,
    titled: bool,
    abort: Option<AbortHandle>,
}

enum Loan {
    Child(Weak<Shared>, Labels),
    Returned(Labels),
}

impl Display {
    // Clearing the title override would expose the overlay's original
    // fallback, inferred from the *child's* task. Always supply a neutral
    // subject while the parent has no safe or user-provided title.
    fn returned_title(&self) -> &str {
        self.activity.title.as_deref().unwrap_or(if self.chinese {
            "桌面任务"
        } else {
            "Desktop task"
        })
    }
}

// The ID is still used verbatim for routing, isolation and color. Resolve
// a safe display name before the very first frame as well as on admission.
fn pointer_name(id: &str, number: usize, chinese: bool) -> Option<String> {
    (id != "main").then(|| {
        title::suggested_title(id).unwrap_or_else(|| {
            if chinese {
                format!("指针 {number}")
            } else {
                format!("Pointer {number}")
            }
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleSource {
    Local,
    Suggested,
    Saved,
    Manual,
}

/// Only fixed descriptions can reach status, the tray or an idle pointer.
/// A tool can suggest text on its own badge, but arbitrary arguments,
/// shell commands, model prose and private reasoning stay out of telemetry.
#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Preparing,
    Observing,
    Thinking,
    Compacting,
    Retrying,
    YieldingDesktop,
    WaitingForReply,
    Finishing,
    Live,
}

impl Phase {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Preparing => ("正在准备", "Preparing"),
            Self::Observing => ("正在查看桌面", "Observing desktop"),
            Self::Thinking => ("正在思考", "Thinking"),
            Self::Compacting => ("正在压缩上下文", "Compacting context"),
            Self::Retrying => ("正在重试请求", "Retrying request"),
            Self::YieldingDesktop => ("正在交还桌面", "Releasing desktop"),
            Self::WaitingForReply => ("等待回答", "Awaiting reply"),
            Self::Finishing => ("正在整理结果", "Finishing"),
            Self::Live => ("实时连接中", "Live session"),
        }
    }
}

#[derive(Default)]
struct Pointer {
    labels: Labels,
    // An accessibility step may temporarily use the same logical ID
    // as the retained physical cursor. Its gesture is for the badge only.
    resting: Option<Labels>,
    name: Option<String>,
    active: bool,
    // A delegated worker shares just this badge. Respect a caption that
    // the caller requested for the whole delegation, including its waits.
    fixed_name: bool,
    fixed_summary: bool,
}

/// A reservation serializes work on the same logical pointer. End this
/// guard before releasing it so cancellation cannot erase a newer step.
pub(crate) struct Step {
    live: Live,
    id: String,
    fixed_name: bool,
    fixed_summary: bool,
}

/// A desktop request can fail while validating its monitor, opening a
/// journal or acquiring an input lease. Give the first frame a private
/// label source so none of those paths can rename the preceding cursor.
pub(crate) struct Opening {
    live: Live,
    id: String,
    labels: Labels,
    name: Option<String>,
    summary: Option<String>,
}

impl Opening {
    pub fn labels(&self) -> Labels {
        self.labels.clone()
    }

    pub fn activate(self, coordinate: bool) -> Step {
        if coordinate {
            self.live.claim_pointer(&self.labels);
        }
        self.live.start_step(
            self.id,
            self.name,
            self.summary,
            Some((self.labels, coordinate)),
        )
    }
}

impl Step {
    /// The parent keeps owning the title and the task-level name. Let
    /// the worker publish its own stages only inside this reservation.
    pub fn worker(&self) -> Live {
        let display = self.live.0.display.lock().unwrap();
        let pointer = &display.pointers[&self.id];
        let worker = Live::default();
        {
            let mut view = worker.0.display.lock().unwrap();
            view.chinese = display.chinese;
            view.pointers.insert(
                "main".into(),
                Pointer {
                    labels: pointer.labels.clone(),
                    name: pointer.name.clone(),
                    fixed_name: self.fixed_name,
                    fixed_summary: self.fixed_summary,
                    ..Pointer::default()
                },
            );
        }
        worker
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let mut display = self.live.0.display.lock().unwrap();
        let pointer = display.pointers.get_mut(&self.id).expect("active pointer");
        pointer.active = false;
        if let Some(resting) = pointer.resting.take() {
            pointer.labels = resting;
        }
        // Worker names can change inside the task. Restore this owner's
        // last choice before the next idle frame, even after cancellation.
        pointer.labels.set_name(pointer.name.as_deref());
        if !pointer.fixed_summary {
            let labels = pointer.labels.clone();
            labels.set_summary(Some(&display.activity.summary));
        }
    }
}

#[derive(Default)]
struct Shared {
    display: Mutex<Display>,
    cancelled: AtomicBool,
    title_saved: OnceLock<TitleSink>,
    progress: OnceLock<(Weak<Shared>, u64)>,
    changed: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        // A worker may still be unwinding after the parent's stop receipt.
        // Return the cursor only after the last step has released it.
        // The weak handle compares allocation identity without upgrading
        // the dying owner or retaining a completed child in the root.
        let display = self.display.get_mut().unwrap_or_else(|e| e.into_inner());
        let Some(root) = display.root.upgrade() else {
            return;
        };
        let mut parent = root.display.lock().unwrap_or_else(|e| e.into_inner());
        let Some(Loan::Child(owner, labels)) = &parent.loan else {
            return;
        };
        if !std::ptr::eq(owner.as_ptr(), self) {
            return;
        }
        labels.set(
            parent.pointers.get("main").and_then(|p| p.name.as_deref()),
            Some(parent.returned_title()),
            Some(&parent.activity.summary),
        );
        parent.loan = Some(Loan::Returned(labels.clone()));
    }
}

type TitleSink = Box<dyn Fn(String, String) + Send + Sync>;

/// The editor and the agent see the same last value. Notifications contain
/// no copies of text and never hold a UI or desktop lock while posting.
#[derive(Clone, Default)]
pub(crate) struct Live(Arc<Shared>);

/// The lifetime of a foreground operation, including error and cancellation.
/// A delegated executor reports fixed phases through the same slot as its
/// caller. Never forward user content or a model-supplied cursor caption.
pub(crate) struct Work {
    live: Live,
    id: u64,
}

impl Work {
    pub fn follow(&self, worker: &Live) {
        let _ = worker
            .0
            .progress
            .set((Arc::downgrade(&self.live.0), self.id));
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.live.update(|display| {
            display.foreground.remove(&self.id);
        });
    }
}

/// A question temporarily covers the activity of the calling tool. A
/// script can keep running after a reply, or abandon the question without
/// starting another inference. Drop restores the underlying activity on
/// all those paths, even when no later tool updates it.
pub(crate) struct QuestionStatus(Live);

impl QuestionStatus {
    pub fn visible(&self) {
        self.0.question(Some(Phase::WaitingForReply));
    }
}

impl Drop for QuestionStatus {
    fn drop(&mut self) {
        self.0.question(None);
    }
}

impl Live {
    pub fn snapshot(&self) -> Activity {
        let display = self.0.display.lock().unwrap();
        let mut output = display.activity.clone();
        if let Some(phase) = display.question {
            let (zh, en) = phase.label();
            output.summary = if display.chinese { zh } else { en }.into();
        }
        output
    }

    fn question(&self, phase: Option<Phase>) {
        self.0.display.lock().unwrap().question = phase;
        self.notify();
    }

    pub fn yielding_desktop(&self) -> QuestionStatus {
        self.question(Some(Phase::YieldingDesktop));
        QuestionStatus(self.clone())
    }

    pub fn on_title(&self, saved: impl Fn(String, String) + Send + Sync + 'static) {
        let _ = self.0.title_saved.set(Box::new(saved));
    }

    pub fn listen(&self, changed: impl Fn() + Send + Sync + 'static) {
        let _ = self.0.changed.set(Box::new(changed));
    }

    pub(crate) fn notify(&self) {
        if let Some(changed) = self.0.changed.get() {
            changed();
        }
    }

    pub fn child(&self) -> Self {
        let parent = self.0.display.lock().unwrap();
        let child = Self::default();
        {
            let mut display = child.0.display.lock().unwrap();
            display.chinese = parent.chinese;
            display.root = if parent.root.strong_count() > 0 {
                parent.root.clone()
            } else {
                Arc::downgrade(&self.0)
            };
        }
        child
    }

    fn claim_pointer(&self, labels: &Labels) {
        let mut display = self.0.display.lock().unwrap();
        if let Some(root) = display.root.upgrade() {
            drop(display);
            root.display.lock().unwrap().loan =
                Some(Loan::Child(Arc::downgrade(&self.0), labels.clone()));
        } else {
            // A later main-agent step supersedes every previous loan.
            display.loan = None;
        }
    }

    pub fn language(&self, chinese: bool) {
        self.0.display.lock().unwrap().chinese = chinese;
    }

    pub fn phase(&self, phase: Phase) {
        self.update(|d| d.base = phase.label());
    }

    pub fn tool(&self, name: &str) {
        self.update(|d| d.base = Self::tool_caption(name));
    }

    pub fn working(&self, name: &str) -> Work {
        self.start_work(Some(Self::tool_caption(name)))
    }

    /// Poll once before publishing a wait. Uncontested leases must not
    /// flash a queue message. If the wait is cancelled the same guard
    /// removes its slot, so no caller needs a separate cleanup branch.
    pub async fn desktop_work(&self, name: &str, acquire: impl Future<Output = ()>) -> Work {
        let mut acquire = std::pin::pin!(acquire);
        if futures_util::poll!(&mut acquire).is_ready() {
            return self.working(name);
        }
        let work = self.start_work(None);
        acquire.await;
        self.worker_phase(work.id, Self::tool_caption(name));
        work
    }

    fn start_work(&self, caption: Option<Caption>) -> Work {
        let mut id = 0;
        self.update(|d| {
            d.serial += 1;
            id = d.serial;
            d.foreground.insert(id, caption);
        });
        Work {
            live: self.clone(),
            id,
        }
    }

    fn tool_caption(name: &str) -> Caption {
        match name {
            "read" => ("正在读取文件", "Reading files"),
            "glob" | "grep" => ("正在查找文件", "Searching files"),
            "edit" | "write" => ("正在编辑文件", "Editing files"),
            "shell" => ("正在执行命令", "Running command"),
            "run" => ("正在运行脚本", "Running script"),
            "computer" | "computer_use" => ("正在操作桌面", "Using desktop"),
            "computer_exec" => ("正在执行桌面任务", "Running desktop task"),
            "browser" => ("正在操作浏览器", "Using browser"),
            "annotate" => ("正在批注", "Annotating"),
            "webfetch" | "websearch" | "web_search" => ("正在查阅网页", "Checking the web"),
            "wait" => ("等待后台任务", "Waiting for tasks"),
            "send" | "subagent" => ("正在分派任务", "Coordinating tasks"),
            "show" => ("正在展示内容", "Showing results"),
            "speak" => ("正在播报", "Speaking"),
            "handoff" => Phase::Finishing.label(),
            "screenshot" => Phase::Observing.label(),
            _ => ("正在使用工具", "Using tools"),
        }
    }

    fn worker_phase(&self, id: u64, caption: Caption) {
        self.update(|state| {
            if let Some(slot) = state.foreground.get_mut(&id) {
                *slot = Some(caption);
            }
        });
    }

    fn update(&self, edit: impl FnOnce(&mut Display)) {
        let mut display = self.0.display.lock().unwrap();
        edit(&mut display);
        let mut active = display.foreground.values().flatten();
        let caption = match (active.next(), active.next()) {
            (None, _) if display.foreground.is_empty() => display.base,
            (None, _) => ("等待桌面操作", "Waiting for desktop"),
            (Some(only), None) => *only,
            _ => ("正在并行处理", "Working in parallel"),
        };
        let text = if display.chinese {
            caption.0
        } else {
            caption.1
        };
        if display.activity.summary == text {
            return;
        }
        text.clone_into(&mut display.activity.summary);
        if let Some(Loan::Returned(labels)) = &display.loan {
            labels.set_summary(Some(text));
        }
        for pointer in display.pointers.values() {
            if let Some(resting) = &pointer.resting {
                resting.set_summary(Some(text));
            }
            if !pointer.active && !pointer.fixed_summary {
                pointer.labels.set_summary(Some(text));
            }
        }
        drop(display);
        // The worker and the owner each have a separate display lock.
        // Do not hold either while notifying the other, and never revive
        // an expired slot when a late worker callback arrives.
        if let Some((parent, id)) = self.0.progress.get()
            && let Some(parent) = parent.upgrade()
        {
            Self(parent).worker_phase(*id, caption);
        }
        self.notify();
    }

    /// Standalone exec starts with the CLI's existing overlay. Attach
    /// without resetting its selected detail, input mode or visibility.
    pub fn attach(&self, labels: Labels) {
        let mut display = self.0.display.lock().unwrap();
        labels.set(
            None,
            display.activity.title.as_deref(),
            Some(&display.activity.summary),
        );
        display.pointers.insert(
            "main".into(),
            Pointer {
                labels,
                ..Pointer::default()
            },
        );
    }

    pub fn open(&self, id: &str, name: Option<&str>, summary: Option<&str>) -> Opening {
        let name = name.and_then(title::suggested_title);
        let summary = summary.and_then(title::suggested_title);
        let display = self.0.display.lock().unwrap();
        let labels = Labels::new(if display.chinese {
            Language::Chinese
        } else {
            Language::English
        });
        let fallback = if name.is_none() {
            display.pointers.get(id).map_or_else(
                || pointer_name(id, display.pointers.len() + 1, display.chinese),
                |p| p.name.clone(),
            )
        } else {
            None
        };
        labels.set(
            name.as_deref().or(fallback.as_deref()),
            display.activity.title.as_deref(),
            summary.as_deref(),
        );
        Opening {
            live: self.clone(),
            id: id.into(),
            labels,
            name,
            summary,
        }
    }

    // Standalone exec already has its validated desktop lease. It must
    // keep publishing to that same native subscription for each gesture.
    pub fn step(&self, id: &str, name: Option<&str>, summary: Option<&str>) -> Step {
        self.start_step(
            id.into(),
            name.and_then(title::suggested_title),
            summary.and_then(title::suggested_title),
            None,
        )
    }

    fn start_step(
        &self,
        id: String,
        name: Option<String>,
        summary: Option<String>,
        opening: Option<(Labels, bool)>,
    ) -> Step {
        let mut display = self.0.display.lock().unwrap();
        let Display {
            pointers,
            activity,
            chinese,
            loan,
            ..
        } = &mut *display;
        let number = pointers.len() + 1;
        let pointer = pointers.entry(id.clone()).or_insert_with(|| {
            let labels = Labels::default();
            labels.set_title(activity.title.as_deref());
            Pointer {
                labels,
                name: pointer_name(&id, number, *chinese),
                ..Pointer::default()
            }
        });
        if let Some((labels, coordinate)) = opening {
            // A rename can arrive during asynchronous admission.
            labels.set_title(activity.title.as_deref());
            let previous = std::mem::replace(&mut pointer.labels, labels);
            pointer.resting = (!coordinate).then_some(previous);
        }
        pointer.active = true;
        let fixed_name = pointer.fixed_name || name.is_some();
        if !pointer.fixed_name && name.is_some() {
            pointer.name = name;
            // The last physical badge may still be a returned loan while
            // main starts a semantic action. Share the explicit name but
            // never mirror a semantic action's per-gesture summary there.
            if id == "main"
                && let Some(Loan::Returned(labels)) = loan
            {
                labels.set_name(pointer.name.as_deref());
            }
        }
        pointer.labels.set_name(pointer.name.as_deref());
        if !pointer.fixed_summary {
            // No suggested text means that native gestures can describe
            // themselves until this batch ends. Never display typed text.
            pointer.labels.set_summary(summary.as_deref());
        }
        Step {
            live: self.clone(),
            id,
            fixed_name,
            fixed_summary: pointer.fixed_summary || summary.is_some(),
        }
    }

    pub fn suggestion(&self, name: String) {
        self.set_title(Some(name), TitleSource::Suggested);
    }

    pub fn rename(&self, name: String) {
        self.set_title(Some(name), TitleSource::Manual);
    }

    fn set_title(&self, name: Option<String>, source: TitleSource) {
        let mut display = self.0.display.lock().unwrap();
        // A late callback can arrive as the foreground worker is reading
        // its initial title. Compare and update under the same lock.
        if (display.titled && source != TitleSource::Manual)
            || (display.activity.title.is_some() && source == TitleSource::Local)
        {
            return;
        }
        if matches!(source, TitleSource::Manual | TitleSource::Saved) {
            display.titled = true;
            self.0.cancelled.store(true, Ordering::Release);
            if let Some(job) = display.abort.take() {
                job.abort();
            }
        }
        if display.activity.title != name {
            if let Some(Loan::Returned(labels)) = &display.loan {
                labels.set_title(name.as_deref());
            }
            for pointer in display.pointers.values() {
                pointer.labels.set_title(name.as_deref());
                if let Some(resting) = &pointer.resting {
                    resting.set_title(name.as_deref());
                }
            }
            display.activity.title = name;
            drop(display);
            self.notify();
        }
    }
}

/// The first accepted provider turn can name a new main conversation or
/// standalone desktop task. Child and delegated work share the calling
/// task's presentation without triggering an extra request per pointer.
#[derive(Default)]
pub(crate) struct Naming {
    pub live: Live,
    store: Option<PathBuf>,
    background: Option<Handle>,
    task: Option<JoinHandle<Option<Usage>>>,
}

impl Naming {
    pub fn prepare(
        &mut self,
        log: &Session,
        request: &str,
        generate: bool,
        background: Option<Handle>,
    ) {
        self.live.phase(Phase::Preparing);
        let Some(store) = log
            .log_path()
            .parent()
            .and_then(|sessions| sessions.parent())
        else {
            return;
        };
        let existing = title::lookup(store, &log.id);
        if generate
            && matches!(existing, Ok(None))
            && log.archived_goal().is_none()
            && !log.history.iter().any(|e| e.role == "user")
        {
            self.store = Some(store.to_owned());
            self.background = background;
        }
        // A persisted title outranks a late event from a previous run.
        // A manual rename can also have happened during admission.
        if let Ok(Some(name)) = existing {
            self.live.set_title(Some(name), TitleSource::Saved);
        } else {
            self.live
                .set_title(title::local_title(log.goal(request)), TitleSource::Local);
        }
    }

    pub fn start(&mut self, client: &Client, id: &str, prompt: &Prompt<'_>) {
        let Some(store) = self.store.take() else {
            return;
        };
        if self.live.0.display.lock().unwrap().titled {
            return;
        }
        let Ok(request) = client.title_request(id, prompt) else {
            return;
        };
        let id = id.to_owned();
        let live = self.live.clone();
        let work = async move {
            if live.0.cancelled.load(Ordering::Acquire) {
                return None;
            }
            let (name, usage) = request.await.ok()?;
            // An aborted JoinHandle cannot unschedule a blocking file
            // operation. The index also checks cancellation under its lock.
            let owner = live.clone();
            let pin = id.clone();
            let stored = tokio::task::spawn_blocking(move || {
                title::name_if_current(&store, &pin, &name, || {
                    !owner.0.cancelled.load(Ordering::Acquire)
                })
            })
            .await;
            if let Ok(Ok(name)) = stored
                && !live.0.cancelled.load(Ordering::Acquire)
            {
                live.suggestion(name.clone());
                if let Some(saved) = live.0.title_saved.get() {
                    saved(id, name);
                }
            }
            Some(usage)
        };
        let handle = self.background.clone().unwrap_or_else(Handle::current);
        let task = handle.spawn(work);
        let mut display = self.live.0.display.lock().unwrap();
        if display.titled {
            task.abort();
        } else {
            display.abort = Some(task.abort_handle());
            self.task = Some(task);
        }
    }

    /// Called only on normal completion, after restoring native input.
    /// Harness has an application reactor and can deliver the result
    /// immediately. A short-lived CLI gives a pending answer bounded time
    /// to reach disk. A title failure never changes the action receipt.
    pub async fn finish(&mut self, receipt: &mut Value) {
        if let Some(job) = &mut self.task
            && (job.is_finished() || self.background.is_none())
        {
            match tokio::time::timeout(Duration::from_secs(3), &mut *job).await {
                Ok(Ok(Some(usage))) if usage != Usage::default() => {
                    receipt["title_usage"] = json!(usage);
                }
                Err(_) => {
                    self.live.0.cancelled.store(true, Ordering::Release);
                    job.abort();
                }
                _ => {}
            }
        }
        // Only the app-owned request may outlive its foreground task.
        self.task.take();
        if let Some(title) = self.live.snapshot().title {
            receipt["title"] = json!(title);
        }
    }
}

impl Drop for Naming {
    fn drop(&mut self) {
        // A stop, failed task or abandoned caller cannot leave an extra
        // model request running. Dropping a JoinHandle alone detaches it.
        if let Some(job) = &self.task {
            self.live.0.cancelled.store(true, Ordering::Release);
            job.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_priority_survives_out_of_order_startup_and_completion() {
        let live = Live::default();
        live.suggestion("First turn".into());
        live.set_title(Some("Fallback".into()), TitleSource::Local);
        assert_eq!(live.snapshot().title.as_deref(), Some("First turn"));
        live.set_title(Some("On disk".into()), TitleSource::Saved);
        live.suggestion("Late suggestion".into());
        assert_eq!(live.snapshot().title.as_deref(), Some("On disk"));
        live.rename("Edited".into());
        live.set_title(Some("Old snapshot".into()), TitleSource::Saved);
        live.suggestion("Another event".into());
        assert_eq!(live.snapshot().title.as_deref(), Some("Edited"));
    }

    #[test]
    fn a_question_restores_the_script_phase_even_after_cancellation() {
        let live = Live::default();
        live.tool("run");
        let prompt = live.yielding_desktop();
        assert_eq!(live.snapshot().summary, "Releasing desktop");
        prompt.visible();
        assert_eq!(live.snapshot().summary, "Awaiting reply");
        drop(prompt);
        assert_eq!(live.snapshot().summary, "Running script");
        let prompt = live.yielding_desktop();
        live.phase(Phase::Finishing);
        drop(prompt);
        assert_eq!(live.snapshot().summary, "Finishing");
    }
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn pointer_names_and_overrides_are_scoped_and_cancel_safe() {
        let live = Live::default();
        live.language(true);
        live.phase(Phase::Thinking);
        let main = live.step("main", None, None);
        let sheet = live.step("sheet", Some("财务"), Some("核对总数"));
        let notes = live.step("notes", None, None);
        let worker = sheet.worker();
        let step = worker.step("main", Some("Other"), Some("Change name"));
        live.rename("季度报告".into());
        live.suggestion("Late automatic result".into());
        live.tool("shell");
        assert_eq!(
            live.snapshot(),
            Activity {
                title: Some("季度报告".into()),
                summary: "正在执行命令".into()
            }
        );
        {
            let view = worker.0.display.lock().unwrap();
            let badge = &view.pointers["main"];
            assert!(badge.fixed_summary && badge.fixed_name);
            assert_eq!(badge.name.as_deref(), Some("财务"));
        }
        drop((step, worker, sheet, notes));
        {
            let view = live.0.display.lock().unwrap();
            assert!(view.pointers["main"].active && view.pointers["main"].name.is_none());
            assert_eq!(view.pointers["notes"].name.as_deref(), Some("notes"));
            assert!(!view.pointers["sheet"].active);
            assert_eq!(view.pointers["sheet"].name.as_deref(), Some("财务"));
        }
        let _step = live.step("sheet", Some("password: private"), Some("bad\nline"));
        assert_eq!(
            live.0.display.lock().unwrap().pointers["sheet"]
                .name
                .as_deref(),
            Some("财务")
        );
        drop(main);
        live.phase(Phase::Thinking);
        assert_eq!(live.snapshot().summary, "正在思考");
    }

    #[test]
    fn an_unopened_display_cannot_rename_a_retained_pointer() {
        let live = Live::default();
        drop(live.open("main", Some("Canvas"), None).activate(true));
        let invalid = live.open("main", Some("Other screen"), None);
        drop(invalid);
        assert_eq!(
            live.0.display.lock().unwrap().pointers["main"]
                .name
                .as_deref(),
            Some("Canvas")
        );
        let badge = live.open("main", None, Some("Open menu")).activate(false);
        assert!(
            live.0.display.lock().unwrap().pointers["main"]
                .resting
                .is_some()
        );
        drop(badge);
        assert!(
            live.0.display.lock().unwrap().pointers["main"]
                .resting
                .is_none()
        );
        for id in [
            "123456",
            "case_12345678",
            "sk-private",
            "PIN5831",
            "otp_5831",
        ] {
            drop(live.open(id, None, None).activate(false));
            let display = live.0.display.lock().unwrap();
            assert!(
                display.pointers[id]
                    .name
                    .as_ref()
                    .unwrap()
                    .starts_with("Pointer ")
            );
        }
    }

    #[test]
    fn an_unlabeled_parent_never_revives_a_delegated_subject() {
        let root = Live::default();
        let child = root.child();
        child.rename("Checking email".into());
        drop(child.open("main", Some("Inbox"), None).activate(true));
        drop(child);
        drop(
            root.open("main", Some("Editor"), Some("Check spelling"))
                .activate(false),
        );
        {
            let view = root.0.display.lock().unwrap();
            assert!(matches!(view.loan, Some(Loan::Returned(_))));
            assert_eq!(view.returned_title(), "Desktop task");
            assert_eq!(view.pointers["main"].name.as_deref(), Some("Editor"));
        }
        root.language(true);
        assert_eq!(root.0.display.lock().unwrap().returned_title(), "桌面任务");
        root.rename("Notes".into());
        assert_eq!(root.0.display.lock().unwrap().returned_title(), "Notes");
        assert_eq!(pointer_name("main", 1, true), None);
        assert_eq!(pointer_name("otp_4276", 2, true).as_deref(), Some("指针 2"));
        assert_eq!(pointer_name("notes", 3, false).as_deref(), Some("notes"));
    }

    #[test]
    fn only_the_last_physical_child_can_return_the_pointer() {
        let root = Live::default();
        root.language(true);
        root.rename("Root".into());
        root.tool("wait");
        let old = root.child();
        let nested = old.child();
        nested.tool("shell");
        assert_eq!(nested.snapshot().summary, "正在执行命令");
        drop(old.open("main", None, None).activate(true));
        drop(nested.open("main", None, None).activate(true));
        // Dropping an ancestor must not take the mouse from its child.
        drop(old);
        assert!(matches!(
            root.0.display.lock().unwrap().loan,
            Some(Loan::Child(..))
        ));
        let pending = nested.open("main", None, None).activate(false);
        drop(nested);
        // A cancelled worker may still be releasing its last action.
        assert!(matches!(
            root.0.display.lock().unwrap().loan,
            Some(Loan::Child(..))
        ));
        drop(pending);
        assert!(matches!(
            root.0.display.lock().unwrap().loan,
            Some(Loan::Returned(_))
        ));
        root.rename("Updated".into());
        root.tool("shell");
        let late = root.child();
        drop(late.open("main", None, None).activate(true));
        drop(root.open("main", None, None).activate(true));
        drop(late);
        assert!(root.0.display.lock().unwrap().loan.is_none());
    }

    #[test]
    fn parallel_steps_restore_the_actual_survivor_and_ignore_late_worker_updates() {
        let live = Live::default();
        live.tool("run");
        let direct = live.working("computer_use");
        let delegated = live.working("computer_exec");
        let worker = Live::default();
        delegated.follow(&worker);
        worker.phase(Phase::Observing);
        assert_eq!(live.snapshot().summary, "Working in parallel");
        drop(direct);
        assert_eq!(live.snapshot().summary, "Observing desktop");
        let question = live.yielding_desktop();
        worker.phase(Phase::Retrying);
        assert_eq!(live.snapshot().summary, "Releasing desktop");
        drop(question);
        assert_eq!(live.snapshot().summary, "Retrying request");
        let file = live.working("read");
        drop(delegated);
        worker.phase(Phase::Finishing);
        assert_eq!(live.snapshot().summary, "Reading files");
        drop(file);
        assert_eq!(live.snapshot().summary, "Running script");
    }

    #[tokio::test]
    async fn a_blocked_desktop_call_has_a_cancel_safe_status_without_counting_as_parallel() {
        let live = Live::default();
        live.phase(Phase::Thinking);
        let command = live.working("shell");
        let (release, wait) = tokio::sync::oneshot::channel();
        let mut queued = Box::pin(live.desktop_work("computer_use", async { wait.await.unwrap() }));
        assert!(futures_util::poll!(&mut queued).is_pending());
        assert_eq!(live.snapshot().summary, "Running command");
        drop(command);
        assert_eq!(live.snapshot().summary, "Waiting for desktop");
        let mut cancelled = Box::pin(live.desktop_work("computer_exec", std::future::pending()));
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert_eq!(live.snapshot().summary, "Waiting for desktop");
        release.send(()).unwrap();
        let desktop = queued.await;
        assert_eq!(live.snapshot().summary, "Using desktop");
        drop(desktop);
        assert_eq!(live.snapshot().summary, "Waiting for desktop");
        drop(cancelled);
        assert_eq!(live.snapshot().summary, "Thinking");

        let delegation = live
            .desktop_work("computer_exec", std::future::ready(()))
            .await;
        let worker = Live::default();
        delegation.follow(&worker);
        worker.phase(Phase::Thinking);
        let read = worker.working("read");
        let gesture = worker.working("computer");
        assert_eq!(live.snapshot().summary, "Working in parallel");
        drop(read);
        assert_eq!(live.snapshot().summary, "Using desktop");
        drop(gesture);
        assert_eq!(live.snapshot().summary, "Thinking");
    }

    #[test]
    fn idle_activity_is_public_coalesced_and_does_not_allocate_pointers() {
        let live = Live::default();
        let count = Arc::new(AtomicUsize::new(0));
        let notified = count.clone();
        live.listen(move || {
            notified.fetch_add(1, Ordering::Relaxed);
        });
        live.tool("private-mcp-tool");
        live.tool("another-private-tool");
        assert_eq!(live.snapshot().summary, "Using tools");
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert!(live.0.display.lock().unwrap().pointers.is_empty());
    }
}
