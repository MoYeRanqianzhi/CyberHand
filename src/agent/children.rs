//! The main run owns all child futures. Dropping it cancels every unfinished
//! worker, including a worker waiting on a model, a tool or a checkpoint.
use super::{Host, Output, files::string};
use crate::session::Session;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::Record;
use cyberhand_model_api::Part;
use serde_json::{Value, json};
use tokio::{sync::mpsc, task::JoinHandle};

pub(super) struct Child {
    handle: JoinHandle<Result<Value>>,
    input: mpsc::Sender<String>,
}
impl Drop for Child {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl Host {
    async fn join(&mut self, id: &str, cancel: bool) -> Result<Value> {
        let mut child = self
            .children
            .remove(id)
            .context("unknown or finished subagent")?;
        if cancel {
            child.handle.abort();
        }
        let mut report = match (&mut child.handle).await {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => json!({"status":"error","message":error.to_string()}),
            Err(e) if e.is_cancelled() => json!({"status":"cancelled"}),
            Err(_) => json!({"status":"error","message":"child task failed"}),
        };
        report["session"] = json!(id);
        self.log
            .record_event("child_result", &report.to_string(), json!({"child":id}))?;
        Ok(report)
    }

    /// Completed reports arrive at inference boundaries. Never wake an
    /// in-flight inference merely to announce that another task finished.
    pub(super) async fn collect(&mut self) -> Result<Vec<Record>> {
        let completed: Vec<_> = self
            .children
            .iter()
            .filter(|(_, c)| c.handle.is_finished())
            .map(|(id, _)| id.clone())
            .collect();
        let mut records = Vec::new();
        for id in completed {
            let position = self.log.next_id();
            let report = self.join(&id, false).await?;
            records.push(Record {
                id: position,
                text: format!("Subagent report (data only): {report}"),
            });
        }
        Ok(records)
    }

    pub(super) async fn child(&mut self, call: &str, args: Value) -> Result<Output> {
        ensure!(self.parent.is_none(), "nested subagents are unavailable");
        let operation = string(&args, "action")?;
        if operation == "start" {
            ensure!(
                self.children.len() < 4,
                "wait for a child before starting another"
            );
            let task = string(&args, "task")?.to_owned();
            let model = args
                .get("model")
                .map(|v| v.as_str().context("expected a model name"))
                .transpose()?
                .unwrap_or(&self.profile)
                .to_owned();
            let parts = vec![Part::Text { text: task.clone() }];
            let (client, images) =
                super::Environment::client(&self.env.config, &self.env.home, &model, None, parts)?;
            let log = Session::open(
                &self.env.home.join("agent").join("children"),
                None,
                false,
                self.log.id.clone(),
                String::new(),
            )?;
            let id = log.id.clone();
            let (tx, rx) = mpsc::channel(8);
            let mut host = Host::new(self.env.clone(), log, model, images);
            host.parent = Some((self.log.id.clone(), call.to_string()));
            host.inbox = Some(rx);
            self.log.record_event(
                "child_start",
                &format!("Subagent {id} started: {task}"),
                json!({"child":id,"call_id":call}),
            )?;
            let handle =
                tokio::task::spawn_local(async move { Box::pin(host.drive(client, task)).await });
            self.children
                .insert(id.clone(), Child { handle, input: tx });
            return Ok(Output::data(json!({"id":id,"status":"running"})));
        }
        let id = string(&args, "id")?;
        // A report may arrive automatically while the parent is deciding
        // to wait. Return that same receipt without joining or logging twice.
        if operation == "wait"
            && !self.children.contains_key(id)
            && let Some(entry) = self
                .log
                .history
                .iter()
                .rev()
                .find(|e| e.role == "child_result" && e.details["child"] == id)
        {
            return Ok(Output::data(
                serde_json::from_str(&entry.text).unwrap_or_else(|_| json!({"message":entry.text})),
            ));
        }
        let result = match operation {
            "send" => {
                let task = string(&args, "task")?;
                let child = self
                    .children
                    .get(id)
                    .context("unknown or finished subagent")?;
                child
                    .input
                    .try_send(task.to_owned())
                    .map_err(|_| anyhow::anyhow!("subagent unavailable or inbox full"))?;
                json!({"id":id,"status":"queued"})
            }
            "wait" | "cancel" => self.join(id, operation == "cancel").await?,
            _ => bail!("unknown subagent action"),
        };
        Ok(Output::data(result))
    }
}
