//! Each host owns the tasks it launched. A handle never grants access to
//! another agent's work. Dropping a host also cancels its outstanding jobs.
use super::{Environment, Host, Output, files::string};
use crate::session::Session;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::Record;
use cyberhand_model_api::Part;
use futures_util::future::select_all;
use serde_json::{Value, json};
use std::rc::Rc;
use tokio::{
    sync::{mpsc, oneshot},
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
    }
}

struct Worker {
    input: mpsc::Sender<String>,
    drained: oneshot::Receiver<()>,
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
    fn receipt(&self, id: &str, result: Result<Result<Output>, JoinError>) -> Output {
        let mut output = match result {
            Ok(result) => result.unwrap_or_else(failure),
            Err(e) if e.is_cancelled() => {
                let mut report = json!({"status":"cancelled"});
                if matches!(self.kind, "computer_use" | "computer_exec") {
                    report["message"] = json!(
                        "Stopped. Some actions may already have taken effect. Inspect the target before retrying."
                    );
                }
                Output::data(report)
            }
            Err(_) => Output::data(json!({"status":"error","error":"task failed"})),
        };
        output = identify(output, self.kind, id);
        if let Some(pointer) = &self.pointer {
            output.data["pointer_id"] = json!(pointer);
        }
        output
    }
}

fn failure(error: anyhow::Error) -> Output {
    Output::data(json!({"status":"error","error":error.to_string()}))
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
                    parent: self.branch.as_ref().map(|_| self.log.id.clone()),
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
        let job = self.job(
            kind,
            &id,
            tokio::task::spawn_local(async move {
                let _branch = branch;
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
        let mut output = job.receipt(id, result);
        if let Some(worker) = job.worker.take() {
            // Closing the last sender signals that the whole branch ended.
            // Only the parent joins it. No descendant waits on its parent.
            let _ = worker.drained.await;
            // Both wait and automatic collection deliver the same report.
            // A worker's sources come from its retrieval tools or provider,
            // independent of any links the model writes in its answer.
            if let Some(sources) = output.data["sources"].as_array() {
                for url in sources.iter().filter_map(Value::as_str) {
                    if self.sources.len() >= 128 {
                        break;
                    }
                    self.sources.insert(url.to_owned());
                }
            }
            output.data["session"] = json!(id);
            self.log.record_event(
                "child_result",
                &output.data.to_string(),
                json!({"child":id}),
            )?;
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

    /// Wait on all handles without polling timers or consuming a specific
    /// task. A late wait after automatic delivery is an instant idle receipt.
    pub(super) async fn wait(&mut self, args: Value) -> Result<Output> {
        ensure!(
            args.as_object().is_some_and(|v| v.is_empty()),
            "wait takes no arguments"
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
            Some(text) = async { self.inbox.as_mut()?.recv().await }, if self.guidance.is_none() => {
                self.guidance = Some(text);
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
        let job = self.jobs.get_mut(id).context("unknown or finished task")?;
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
            let mut text = format!("{label} report (data only): {}", report.data);
            if text.len() > 65536 {
                text.truncate(text.floor_char_boundary(65536));
                text.push_str("\n[truncated]");
                text.shrink_to_fit();
            }
            records.push(Record::new(position, text));
        }
        Ok(records)
    }

    pub(super) async fn child(&mut self, call: &str, args: Value) -> Result<Output> {
        let operation = string(&args, "action")?;
        if operation == "start" {
            let task = string(&args, "task")?.to_owned();
            let (branch, drained) = Branch::reserve(self, call)?;
            let model = args
                .get("model")
                .map(|v| v.as_str().context("expected a model name"))
                .transpose()?
                .unwrap_or(&self.profile)
                .to_owned();
            let parts = vec![Part::Text { text: task.clone() }];
            let effort = if model == self.profile {
                self.effort.as_deref()
            } else {
                None
            };
            let (client, images) = super::Environment::client(
                &self.env.config,
                &self.env.home,
                &model,
                effort,
                parts,
            )?;
            let log = Session::open(
                &self.env.home.join("agent").join("children"),
                None,
                false,
                self.log.id.clone(),
                String::new(),
            )?;
            // Every subagent has a unique non-resumable child journal. Its
            // UUID also serves as the parent-visible task ID.
            let id = log.id.clone();
            let (tx, rx) = mpsc::channel(8);
            let mut host = Host::new(self.env.clone(), log, model, images);
            host.branch = Some(branch);
            host.inbox = Some(rx);
            self.log.record_event(
                "child_start",
                &format!("Subagent {id} started: {task}"),
                json!({"child":id,"call_id":call}),
            )?;
            let handle = tokio::task::spawn_local(async move {
                // A child always starts with an empty, private journal.
                let context = host.admit(&client, task, Default::default())?;
                Box::pin(host.drive(client, context, None))
                    .await
                    .map(Output::data)
            });
            let worker = Worker { input: tx, drained };
            let job = self.job("subagent", &id, handle, Some(worker), true, None);
            self.jobs.insert(id.clone(), job);
            return Ok(Output::data(
                json!({"id":id,"tool":"subagent","status":"running"}),
            ));
        }
        if operation != "send" {
            bail!("use subagent start or send, wait() or stop(id)");
        }
        let id = string(&args, "id")?;
        let task = string(&args, "task")?;
        self.jobs
            .get(id)
            .and_then(|j| j.worker.as_ref())
            .context("unknown or finished subagent")?
            .input
            .try_send(task.to_owned())
            .map_err(|_| anyhow::anyhow!("subagent unavailable or inbox full"))?;
        Ok(Output::data(json!({"id":id,"status":"queued"})))
    }
}
