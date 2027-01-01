//! Each host owns the tasks it launched. A handle never grants access to
//! another agent's work. Dropping a host also cancels its outstanding jobs.
use super::{Environment, Host, Output, files::string, tools};
use crate::session::Session;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::Record;
use cyberhand_model_api::Part;
use futures_util::future::select_all;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
};
use tokio::{
    sync::{Notify, oneshot},
    task::{JoinError, JoinHandle},
};
use uuid::Uuid;

/// A slot belongs to the running work, not the parent's unclaimed receipt.
/// Descendants retain their ancestors until the last task drops. Aborting
/// a Tokio task only schedules cancellation, so joining the first handle
/// alone cannot prove that a nested shell or desktop lease has gone away.
pub(super) struct Branch {
    pub parent_id: String,
    pub call_id: String,
    // A resumed session can launch its own descendants again. Their
    // cancellation tree belongs to this invocation, not to its journal.
    pub task_id: String,
    env: Rc<Environment>,
    _parent: Option<Rc<Branch>>,
    _closed: oneshot::Sender<()>,
}

impl Branch {
    fn reserve(host: &Host, call: &str) -> Result<(Rc<Self>, oneshot::Receiver<()>)> {
        let limit = host.env.config.agent.max_subagents;
        let active = &host.env.active_subagents;
        // Queueing here could deadlock if all available slots are held by
        // agents trying to delegate. Let the model continue the work itself.
        ensure!(
            active.get() < limit,
            "shared subagent limit ({limit}) reached. Continue locally or wait for a child to finish."
        );
        let (closed, drained) = oneshot::channel();
        active.set(active.get() + 1);
        let branch = Self {
            parent_id: host.log.id.clone(),
            call_id: call.to_owned(),
            task_id: Uuid::new_v4().to_string(),
            env: host.env.clone(),
            _parent: host.branch.clone(),
            _closed: closed,
        };
        Ok((Rc::new(branch), drained))
    }
}

impl Drop for Branch {
    fn drop(&mut self) {
        let active = &self.env.active_subagents;
        active.set(active.get() - 1);
        self.env.subagent_available.notify_one();
    }
}

/// Parents, scripts and their workers all run on the same LocalSet. Leave
/// the guidance in one place until the child's exclusive journal writer
/// commits it. In particular, wait() only observes readiness; cancellation
/// must not lose an item held by a partially polled tool future.
#[derive(Default)]
pub(super) struct Inbox {
    pending: RefCell<VecDeque<String>>,
    used: Cell<usize>,
    ready: Notify,
}

impl Inbox {
    // A burst of short corrections is common. Charge an envelope as well
    // as the text so even one-byte messages cannot exhaust the task heap.
    const LIMIT: usize = 1 << 20;
    const ENVELOPE: usize = 64;

    fn push(&self, text: &str) -> Result<()> {
        let used = self.used.get() + Self::ENVELOPE + text.len();
        ensure!(
            used <= Self::LIMIT,
            "Pending guidance exceeds 1 MiB. Shorten the message or let the child read the queue."
        );
        self.pending.borrow_mut().push_back(text.to_owned());
        self.used.set(used);
        self.ready.notify_one();
        Ok(())
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.borrow().is_empty()
    }

    async fn guided(&self) {
        // A notification can outlive an already consumed batch.
        while !self.pending() {
            self.ready.notified().await;
        }
    }

    pub(super) fn record(
        &self,
        log: &mut Session,
        mut live: Option<&mut Vec<Record>>,
    ) -> Result<()> {
        let mut pending = self.pending.borrow_mut();
        while let Some(text) = pending.front() {
            let id = log.next_id();
            if let Some(records) = live.as_mut() {
                log.record("guidance", text)?;
                records.push(Record::new(id, format!("Parent guidance: {text}")));
            } else {
                // A resumed child must see accepted instructions even when
                // stop or a failed inference won the delivery race.
                log.record_event("guidance", text, json!({"unread":true}))?;
            }
            self.used.set(self.used.get() - text.len() - Self::ENVELOPE);
            pending.pop_front();
        }
        Ok(())
    }
}

/// Construct this outside the spawned future. An abort before its first
/// poll, or dropping the parent's LocalSet, still runs the guard while
/// the session lock and the branch reservation belong to this child.
struct ChildRun(Host);

impl Drop for ChildRun {
    fn drop(&mut self) {
        if let Some(inbox) = &self.0.inbox {
            // On a storage error, retain uncommitted entries in the shared
            // queue so the parent can flag them on the cancellation receipt.
            let _ = inbox.record(&mut self.0.log, None);
        }
    }
}

struct Worker {
    session: String,
    log: PathBuf,
    input: Rc<Inbox>,
    drained: Option<oneshot::Receiver<()>>,
}

pub(super) struct Job {
    pub kind: &'static str,
    handle: JoinHandle<Result<Output>>,
    worker: Option<Worker>,
    pointer: Option<String>,
    _registration: Option<super::interaction::Registration>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn identify(mut output: Output, kind: &str, id: &str) -> Output {
    output.data["id"] = json!(id);
    output.data["tool"] = json!(kind);
    output
}

/// Starting a task and awaiting its receipt are separate operations so
/// independent desktop calls can start together without sharing a mutable
/// journal across await points. Dropping a foreground future aborts its job.
pub(super) enum Started {
    Foreground(String, Job),
    Background(Output),
}

impl Started {
    pub async fn result(self) -> Output {
        match self {
            Self::Foreground(id, mut job) => {
                let result = (&mut job.handle).await;
                job.receipt(&id, result)
            }
            Self::Background(output) => output,
        }
    }
}

impl Job {
    pub(super) fn session(&self) -> Option<&str> {
        self.worker.as_ref().map(|w| w.session.as_str())
    }

    pub(super) fn cancel(&self) {
        self.handle.abort();
    }

    /// The last branch owner includes every descendant. A script can
    /// switch to servicing other promises at either await. Remember a
    /// completed drain and consume the join result only on the final poll.
    pub(super) async fn child_report(&mut self, id: &str) -> Output {
        let worker = self.worker.as_mut().expect("subagent");
        if let Some(drained) = &mut worker.drained {
            let _ = drained.await;
            worker.drained = None;
        }
        let result = (&mut self.handle).await;
        self.receipt(id, result)
    }

    pub(super) fn guide(&self, id: &str, args: &Value) -> Result<Output> {
        let task = string(args, "task")?;
        ensure!(
            args.as_object().is_some_and(|obj| obj.len() == 3),
            "send takes a running task id and task text. Use start for resume or model."
        );
        let worker = self
            .worker
            .as_ref()
            .context("Use a running subagent task id.")?;
        ensure!(
            !self.handle.is_finished(),
            "Subagent finished. Use start with resume set to its session ID."
        );
        worker.input.push(task)?;
        Ok(Output::data(
            json!({"id":id,"session":worker.session,"status":"queued"}),
        ))
    }

    fn receipt(&self, id: &str, result: Result<Result<Output>, JoinError>) -> Output {
        let mut output = match result {
            Ok(Ok(report)) => report,
            Ok(Err(error)) => {
                let reason = cyberhand_model_api::request_diagnostic(&error)
                    .unwrap_or_else(|| tools::problem(&error));
                Output::data(json!({"status":"error","error":reason}))
            }
            Err(e) if e.is_cancelled() => Output::data(json!({"status":"cancelled",
                    "message":"Stopped. Check for partial effects before repeating any action."})),
            Err(_) => Output::data(json!({"status":"error",
                "error":"The worker exited unexpectedly. Check for partial effects before retrying."})),
        };
        output = identify(output, self.kind, id);
        if let Some(pointer) = &self.pointer {
            output.data["pointer_id"] = json!(pointer);
        }
        // Cancellation or failure can leave partial effects. Keep the
        // child's journal address even when no model report exists.
        if let Some(worker) = &self.worker {
            output.data["session"] = json!(worker.session);
            output.data["session_log"] = json!(worker.log);
            if worker.input.pending() {
                output.data["guidance_error"] = json!(
                    "Could not save all pending guidance. Check the child journal before resuming."
                );
            }
            if output.data["status"] == "error" {
                output.data["hint"] =
                    json!("Use read with session to check partial effects before resuming.");
            }
        }
        output
    }
}

impl Host {
    pub(super) fn capacity(&self, kind: &str) -> Result<()> {
        let count = self.jobs.values().filter(|job| job.kind == kind).count();
        match kind {
            "shell" => ensure!(count < 4, "wait for or stop a shell task first"),
            // The per-window queue orders conflicting operations. Keep
            // queued and active background jobs within one shared budget.
            _ => ensure!(
                self.jobs
                    .values()
                    .filter(|j| matches!(j.kind, "computer_use" | "computer_exec"))
                    .count()
                    < 4,
                "wait for or stop a desktop task first"
            ),
        }
        Ok(())
    }

    fn job(
        &self,
        kind: &'static str,
        id: &str,
        handle: JoinHandle<Result<Output>>,
        worker: Option<Worker>,
        background: bool,
        pointer: Option<String>,
    ) -> Job {
        let registration = self.env.registry.as_ref().map(|registry| {
            registry.register(
                super::interaction::TaskInfo {
                    id: id.into(),
                    tool: kind,
                    background,
                    pointer_id: pointer.clone(),
                    parent: self
                        .script_context
                        .as_ref()
                        .map(|s| s.id.clone())
                        .or_else(|| self.branch.as_ref().map(|branch| branch.task_id.clone())),
                },
                handle.abort_handle(),
            )
        });
        Job {
            kind,
            handle,
            worker,
            pointer,
            _registration: registration,
        }
    }

    /// The task ID names this operation only. The reusable pointer ID
    /// names the independent desktop journal and is never a stop handle.
    pub(super) fn launch(
        &mut self,
        kind: &'static str,
        background: bool,
        pointer: Option<String>,
        work: impl Future<Output = Result<Output>> + 'static,
    ) -> Result<Started> {
        let id = Uuid::new_v4().to_string();
        if background {
            self.log.record_event(
                "task_start",
                &format!("{kind} task {id} started."),
                json!({"task":id,"tool":kind}),
            )?;
        }
        // Keep the parent slot until this future releases its process or
        // input guards, including when its foreground waiter is cancelled.
        let branch = self.branch.clone();
        let released = self.script_context.as_mut().map(|script| script.track());
        let job = self.job(
            kind,
            &id,
            tokio::task::spawn_local(async move {
                let _branch = branch;
                let _released = released;
                work.await
            }),
            None,
            background,
            pointer,
        );
        if !background {
            return Ok(Started::Foreground(id, job));
        }
        let mut receipt = json!({"tool":kind,"id":id,"status":"running"});
        if let Some(pointer) = &job.pointer {
            receipt["pointer_id"] = json!(pointer);
        }
        self.jobs.insert(id, job);
        Ok(Started::Background(Output::data(receipt)))
    }

    /// A completion is claimed by exactly one of wait, stop or the next
    /// inference boundary. Only a subagent's explicit report is durable.
    /// Command output, files, screenshots and page contents stay out of JSONL.
    async fn complete(
        &mut self,
        id: &str,
        result: Result<Result<Output>, JoinError>,
    ) -> Result<Output> {
        let mut job = self.jobs.remove(id).expect("owned task");
        let output = job.receipt(id, result);
        if let Some(worker) = job.worker.take() {
            // Closing the last sender signals that the whole branch ended.
            // Only the parent joins it. No descendant waits on its parent.
            let _ = worker.drained.expect("unclaimed task").await;
            self.record_child(&output.data)?;
        } else {
            let status = output.data["status"].as_str().unwrap_or("done");
            let mut details = json!({"task":id,"tool":job.kind,"status":status,
                "exit_code":output.data.get("exit_code"),"executed":output.data.get("executed").or_else(||output.data.get("actions"))});
            if matches!(job.kind, "computer_use" | "computer_exec") {
                super::desktop::record_failure(&mut details, &output.data);
            }
            self.log.record_event(
                "task_result",
                &format!("{} task {id}: {status}", job.kind),
                details,
            )?;
        }
        Ok(output)
    }

    /// Normal reports are durable. In a script the report is intermediate
    /// data, so keep only enough metadata to find the child's own journal
    /// and to distinguish an interrupted assignment from a finished one.
    pub(super) fn record_child(&mut self, data: &Value) -> Result<()> {
        if let Some(sources) = data["sources"].as_array() {
            for url in sources.iter().filter_map(Value::as_str) {
                if self.sources.len() >= 128 {
                    break;
                }
                self.sources.insert(url.to_owned());
            }
        }
        let mut details = json!({"child":data["session"],"task_id":data["id"]});
        let text = if let Some(run) = &self.script_context {
            details["run"] = json!(run.id);
            details["status"] = data["status"].clone();
            format!("Subagent {}", data["status"].as_str().unwrap_or("finished"))
        } else {
            data.to_string()
        };
        self.log.record_event("child_result", &text, details)
    }

    /// Wait on all handles without polling timers or consuming a specific
    /// task. A late wait after automatic delivery is an instant idle receipt.
    pub(super) async fn wait(&mut self, args: Value) -> Result<Output> {
        ensure!(
            args.as_object().is_some_and(|v| v.is_empty()),
            "wait takes no arguments. Call wait() for the next completion."
        );
        if self.jobs.is_empty() {
            return Ok(Output::data(json!({"status":"idle"})));
        }
        let ready = select_all(self.jobs.values_mut().map(|j| &mut j.handle));
        let (result, index, _) = tokio::select! {
            result = ready => result,
            _ = async { self.interaction.as_ref().unwrap().guided().await }, if self.interaction.is_some() => {
                return Ok(Output::data(json!({"status":"guidance"})));
            }
            _ = async { self.inbox.as_ref().unwrap().guided().await }, if self.inbox.is_some() => {
                return Ok(Output::data(json!({"status":"guidance"})));
            }
        };
        let id = self.jobs.keys().nth(index).expect("selected task").clone();
        self.complete(&id, result).await
    }

    /// Await cancellation so the operator, cursor, held buttons and shell
    /// process group are released before another action can be admitted.
    pub(super) async fn stop(&mut self, args: Value) -> Result<Output> {
        let id = string(&args, "id")?;
        ensure!(
            args.as_object().is_some_and(|v| v.len() == 1),
            "stop takes only id"
        );
        let job = self
            .jobs
            .get_mut(id)
            .context("unknown or finished task. Use a running task id from your own launches.")?;
        job.handle.abort();
        let result = (&mut job.handle).await;
        self.complete(id, result).await
    }

    /// Never interrupt an in-flight inference to announce a completion.
    /// Pending images use the same transient input budget as foreground calls.
    pub(super) async fn collect(&mut self) -> Result<Vec<Record>> {
        let completed: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.handle.is_finished())
            .map(|(id, _)| id.clone())
            .collect();
        let mut records = Vec::new();
        for id in completed {
            let position = self.log.next_id();
            let job = self.jobs.get_mut(&id).unwrap();
            let label = if job.worker.is_some() {
                "Subagent"
            } else {
                "Background task"
            };
            let result = (&mut job.handle).await;
            let mut report = self.complete(&id, result).await?;
            self.receive_media(&mut report).await;
            let text = format!("{label} report (data only): {}", tools::render(report.data));
            records.push(Record::new(position, text));
        }
        Ok(records)
    }

    pub(super) fn child(&mut self, call: &str, args: Value) -> Result<Output> {
        if args["action"] == "send" {
            let id = string(&args, "id")?;
            return self.jobs.get(id)
                .context("Unknown or finished subagent. Use its running task id or start with resume set to its session ID.")?
                .guide(id, &args);
        }
        let (id, job, receipt) = self.start_child(call, &args)?;
        self.jobs.insert(id, job);
        Ok(receipt)
    }

    /// The caller takes ownership before yielding. Script children use
    /// their own table so an ordinary model wait can never take a report
    /// intended for a JavaScript promise, or vice versa.
    pub(super) fn start_child(
        &mut self,
        call: &str,
        args: &Value,
    ) -> Result<(String, Job, Output)> {
        ensure!(
            string(args, "action")? == "start",
            "Use start for a new or resumed subagent, or send for a running task."
        );
        // A misspelled resume field must never silently start a fresh
        // worker. Some providers do not enforce additionalProperties.
        ensure!(
            args.as_object().is_some_and(|obj| obj
                .keys()
                .all(|k| matches!(k.as_str(), "action" | "task" | "id" | "resume" | "model"))),
            "Unknown subagent field. Use resume for a session ID or id for send."
        );
        ensure!(
            args.get("id").is_none(),
            "Use resume with a session ID to continue, or omit id for a new subagent."
        );

        // Check ownership in the live job table before charging a slot.
        // Even at capacity, the actionable answer for an active session
        // is its existing task ID. A finished job still owns its report
        // until wait or the next inference boundary collects it.
        let resume = args
            .get("resume")
            .map(|_| string(args, "resume"))
            .transpose()?;
        if let Some(session) = resume {
            ensure!(
                crate::session::valid(session),
                "resume requires the session UUID from subagent start."
            );
            if let Some((id, job)) = self.jobs.iter().find(|(_, j)| j.session() == Some(session)) {
                if job.handle.is_finished() {
                    bail!("Subagent finished. Collect its report with wait before resuming.");
                }
                bail!("Subagent is already running and cannot resume. Use send with task id {id}.");
            }
            ensure!(
                !self.jobs.contains_key(session),
                "resume needs the session ID, not the running task id. Use send for guidance."
            );
        }
        let task = string(args, "task")?;
        let (branch, drained) = Branch::reserve(self, call)?;
        let store = self.env.home.join("agent/children");
        let previous = resume
            .map(|id| {
                Session::resume_for_caller(&store, id, &self.log.id).map_err(|e| {
                    anyhow::anyhow!(
                        "Cannot resume. Use an inactive direct child's session UUID. {}",
                        tools::problem(&e)
                    )
                })
            })
            .transpose()?;

        // A checkpoint can archive the latest assignment. Its saved route
        // remains valid until the next user event selects a new model.
        // Re-evaluate the current configuration and credentials every time.
        let route = previous.as_ref().and_then(|log| {
            log.history
                .iter()
                .rev()
                .find(|e| e.role == "user")
                .into_iter()
                .chain(&log.compaction)
                .filter(|e| e.details["model"].is_string())
                .max_by_key(|e| e.id)
                .map(|e| &e.details)
        });
        let model = args
            .get("model")
            .map(|_| string(args, "model"))
            .transpose()?
            .or_else(|| route.and_then(|r| r["model"].as_str()))
            .unwrap_or(&self.profile);
        let effort = if let Some(saved) = route.filter(|r| r["model"] == model) {
            saved["effort"].as_str()
        } else if model == self.profile {
            self.effort.as_deref()
        } else {
            None
        };
        // A resumed child keeps its own tier, including after compaction.
        // New children may inherit the parent's override only when using
        // that same deployment. Cross-model work uses its own default.
        let speed = if let Some(saved) = route.filter(|r| r["model"] == model) {
            saved["speed"].as_str()
        } else if model == self.profile {
            self.speed.as_deref()
        } else {
            None
        };
        // A model identifier from a tool call is untrusted. Avoid echoing
        // arbitrary argument text through the CLI's configuration errors.
        ensure!(
            self.env.config.models.contains_key(model),
            "unknown agent model. Use a configured provider/model or omit model to inherit."
        );
        let (client, images) = Environment::client(
            &self.env.config,
            &self.env.home,
            model,
            effort,
            speed,
            vec![Part::Text {
                text: task.to_owned(),
            }],
        )?;
        let model = model.to_owned();
        let log = match previous {
            Some(log) => log,
            None => Session::open(&store, None, false, self.log.id.clone(), String::new())?,
        };
        let id = branch.task_id.clone();
        let input = Rc::<Inbox>::default();
        let worker = Worker {
            session: log.id.clone(),
            log: log.log_path().to_owned(),
            input: input.clone(),
            drained: Some(drained),
        };
        let mut host = Host::new(self.env.clone(), log, model, images);
        // Inherit the display language and return the shared physical
        // cursor to the main task when the last child action winds down.
        host.naming.live = self.naming.live.child();
        host.branch = Some(branch);
        host.inbox = Some(input);
        if resume.is_some() {
            host.recover()?;
        }
        let history = host.history()?;
        // Commit the new assignment before publishing the task. An immediate
        // read can see it, and recovery cannot mistake a previous handoff
        // for the result of a run cancelled before its first inference.
        let context = host.admit(&client, task.to_owned(), history)?;
        let receipt = json!({"id":id,"tool":"subagent","status":"running",
            "session":worker.session,"session_log":worker.log,"model":host.profile,"effort":host.effort,"speed":host.speed});
        let mut details =
            json!({"child":worker.session,"task_id":id,"call_id":call,"session_log":worker.log});
        let description = if let Some(run) = &self.script_context {
            details["run"] = json!(run.id);
            "Subagent started".to_owned()
        } else {
            format!("Subagent task {id}, session {}: {task}", worker.session)
        };
        self.log
            .record_event("child_start", &description, details)?;
        let run = ChildRun(host);
        let handle = tokio::task::spawn_local(async move {
            let mut run = run;
            let mut stats = super::Stats::default();
            Box::pin(run.0.drive(client, context, None, &mut stats))
                .await
                .map(Output::data)
        });
        let job = self.job("subagent", &id, handle, Some(worker), true, None);
        Ok((id, job, Output::data(receipt)))
    }
}
