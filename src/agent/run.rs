//! Programmatic tool calling for the Harness main agent. Only selected
//! return values cross the model boundary. File access, desktop ordering,
//! user answers and media delivery stay with the ordinary tool host.
use super::{Host, Output, ToolCall, children::Job, desktop, files::string, prompt::Setup, tools};
use crate::script::{Call, Event, PENDING, Reply, Scope, Script};
use anyhow::{Context, Result, ensure};
use cyberhand_agent_core::Runtime;
use cyberhand_model_api::Tool;
use futures_util::future::abortable;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::Arc,
    task::Poll,
};
use uuid::Uuid;

/// Dropping a foreground waiter requests cancellation of its Tokio job.
/// Keep a separate release receipt on the host so the next operation
/// cannot observe a still-held key, button or desktop lease.
pub(super) struct Foreground {
    pub id: String,
    // A desktop job can be cancelled before the dispatcher receives its
    // output. Collect delivery at the job, then read it after drain().
    pub delivery: Rc<Cell<(u64, bool)>>,
    releases: Vec<tokio::sync::oneshot::Receiver<()>>,
}

impl Foreground {
    pub fn track(&mut self) -> tokio::sync::oneshot::Sender<()> {
        let (release, drained) = tokio::sync::oneshot::channel();
        self.releases.push(drained);
        release
    }

    async fn drain(&mut self) {
        while let Some(released) = self.releases.last_mut() {
            let _ = released.await;
            self.releases.pop();
        }
    }
}

/// A closed list is shared by the schema and interpreter. Registering
/// another model tool never grants scripts an implicit capability.
fn methods(setup: &Setup<'_>) -> Vec<&'static str> {
    let mut names = vec![
        "computer_use",
        "browser",
        "annotate",
        "read",
        "write",
        "edit",
        "webfetch",
    ];
    if setup.external_search() {
        names.push("websearch");
    }
    if !desktop::delegation_inputs(setup.config).is_empty() {
        names.push("computer_exec");
    }
    if let Some(speech) = setup.speech {
        names.push("show");
        if speech {
            names.push("speak");
        }
    }
    names
}

pub(super) fn tool(setup: &Setup<'_>) -> Tool {
    let slots = setup.config.agent.max_subagents;
    let agents = if slots == 0 {
        String::new()
    } else {
        format!(
            " For one child use const {{id}} = await tools.subagent({{action:'start',task}}), optionally await tools.subagent({{action:'send',id,task}}), then await tools.wait({{id}}) or tools.stop({{id}}). Only IDs started here work. For batches use const h = workflow(async w => w.pipeline(args.items, task => w.agent({{task}}), r => r.status === 'done' ? r.message : r.status)); return await h.wait(). w.agent accepts task, optional resume and model. It queues for one of {slots} shared slots and returns a report. Check status before using message or resuming session. Branch on results. Use w.tools for operations that must stop with the group. Outer tools stay independent. w.parallel([fn,fn]) and w.pipeline preserve input order. Await h.wait() or h.stop() on every handle within this run."
        )
    };
    Tool {
        name: "run".into(),
        description: format!(
            "Run JavaScript with top-level await. Call await tools.NAME({{...}}) with the listed tool's arguments. Foreground methods are {}. Omit background and live. Use await browser.open({{url:args.url}}), await page.getByRole('button',{{name:'Save'}}).click(), await expect(page).toHaveTitle('Saved') or browser.session(name) for a separate browser. A workflow's w.browser and w.page own disposable sessions. Return compact JSON after filtering results, e.g. return (await tools.read({{path:args.path}})).text.length. Only the return value and receipt reach you as tool output. Media still goes to the next model turn. Foreground errors reject the promise. Await all calls. Imports use only the embedded Playwright API. No local modules or direct system access.{agents}",
            methods(setup).join(", ")
        ),
        parameters: json!({
            "type":"object","additionalProperties":false,"required":["code"],
            "properties":{
                "code":{"type":"string","description":"JavaScript body up to 128 KiB. Explicitly return a JSON value up to 60 KiB."},
                "args":{"type":"object","description":"Optional JSON object exposed as args. Pass data here instead of splicing it into code."}
            }
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    code: String,
    #[serde(default)]
    args: serde_json::Map<String, Value>,
}

struct Run {
    id: String,
    blocked: Rc<Cell<bool>>,
    calls: usize,
    children: BTreeMap<String, Child>,
    // A foreground tool may be borrowing the journal when another
    // branch finishes. Hold only its metadata until the next safe write.
    records: Vec<Value>,
}

struct Child {
    job: Job,
    scope: Option<Arc<Scope>>,
    waiter: Option<Reply>,
    stopper: Option<Reply>,
}

// Preserve the single foreground queue without borrowing the parent
// journal during I/O or a user question. A sibling workflow may need a
// second child to decide whether to stop this work.
struct Pending {
    scope: Option<Arc<Scope>>,
    calls: Vec<ToolCall>,
    replies: Vec<Reply>,
    // Presentations keep their channels on Interaction. All other tools
    // retain the same future across polls to avoid replaying any effects.
    work: Option<tools::Work>,
}

fn same_group(a: &Option<Arc<Scope>>, b: &Option<Arc<Scope>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn cancelled() -> Value {
    json!({"status":"cancelled","message":"Workflow stopped. Check partial effects before retrying."})
}

impl Host {
    pub(super) async fn script(
        &mut self,
        call: &ToolCall,
        blocked: Rc<Cell<bool>>,
    ) -> Result<Output> {
        let setup = self.setup();
        ensure!(
            setup.scripts,
            "Tool unavailable in this session. Choose a listed tool."
        );
        let input: Input = tools::decode(call, "Supply JavaScript code and optional args object.")?;
        let script = Script::with_workflows(
            input.code,
            Value::Object(input.args),
            methods(&setup),
            setup.config.agent.max_subagents,
        )?;
        let mut run = Run {
            id: Uuid::new_v4().to_string(),
            blocked,
            calls: 0,
            children: BTreeMap::new(),
            records: Vec::new(),
        };
        let registry = self.env.registry.clone().expect("interactive host");
        let id = run.id.clone();
        self.script_context = Some(Foreground {
            id: id.clone(),
            delivery: Default::default(),
            releases: Vec::new(),
        });
        let browser_run = script.browser_run;
        let (running, handle) = abortable(run.drive(self, script));
        let _registration = registry.script(&id, handle);
        let result = running.await;
        // This cleanup lives outside the abortable future. An editor stop,
        // an exception and an abandoned promise all release the same jobs.
        let abandoned = !run.children.is_empty();
        run.cancel(None).await;
        self.browser.release_script(browser_run).await;
        self.script_context.as_mut().unwrap().drain().await;
        let recorded = run.flush(self);
        let (executed, partial) = self.script_context.take().unwrap().delivery.get();
        recorded?;
        self.interrupted_presentation()?;
        self.check()?;
        let mut receipt = json!({"tool":"run","id":run.id,"calls":run.calls,"executed":executed});
        if partial {
            receipt["partial"] = json!(true);
        }
        match result {
            Ok(Ok(_)) if abandoned => {
                receipt["status"] = json!("error");
                receipt["error"] = json!(
                    "Unclaimed subagents stopped. Await tools.wait({id}) or tools.stop({id}) before returning."
                );
            }
            Ok(Ok(value)) => {
                receipt["status"] = json!("ok");
                receipt["result"] = value;
            }
            Ok(Err(error)) => {
                receipt["status"] = json!("error");
                receipt["error"] = json!(tools::problem(&error));
            }
            Err(_) => {
                receipt["status"] = json!("cancelled");
                receipt["message"] =
                    json!("Stopped. Verify partial effects before repeating actions.");
            }
        }
        Ok(Output::data(receipt))
    }
}

impl Run {
    fn flush(&mut self, host: &mut Host) -> Result<()> {
        for record in self.records.drain(..) {
            host.record_child(&record)?;
        }
        Ok(())
    }

    /// Only poll children whose results have an owner. A manually
    /// launched task keeps its one receipt until wait or stop claims it.
    /// Each child still releases its concurrency slot as soon as it exits.
    async fn completed(&mut self) {
        // The table is bounded. Register each handle directly with the
        // same waker instead of allocating a new future list for every
        // competing tool call. Job retains the drain and join state.
        let (id, output) = std::future::poll_fn(|cx| {
            for (id, child) in &mut self.children {
                if (child.waiter.is_some() || child.stopper.is_some())
                    && let Poll::Ready(out) = std::pin::pin!(child.job.child_report(id)).poll(cx)
                {
                    return Poll::Ready((id.clone(), out));
                }
            }
            Poll::Pending
        })
        .await;
        self.deliver(&id, output);
    }

    fn deliver(&mut self, id: &str, output: Output) {
        let child = self.children.remove(id).expect("owned script child");
        let data = output.data;
        self.records.push(json!({
            "id":id,"session":data["session"],"status":data["status"],"sources":data["sources"]
        }));
        // An explicit stop can race an earlier wait for this child.
        // Both receive the single joined outcome.
        if let Some(stop) = child.stopper {
            let _ = stop.send(Ok(data.clone()));
        }
        if let Some(reply) = child.waiter {
            let _ = reply.send(if child.scope.is_some_and(|s| s.closed()) {
                Err(cancelled())
            } else {
                Ok(data)
            });
        }
    }

    /// Signal every matching branch before joining any of them. Each join
    /// includes descendants and can itself be interrupted by a run stop.
    async fn cancel(&mut self, group: Option<&Arc<Scope>>) {
        let mut ids = Vec::new();
        for (id, child) in &self.children {
            if group.is_none_or(|g| child.scope.as_ref().is_some_and(|s| Arc::ptr_eq(s, g))) {
                child.job.cancel();
                ids.push(id.clone());
            }
        }
        for id in ids {
            let child = self.children.get_mut(&id).unwrap();
            let output = child.job.child_report(&id).await;
            self.deliver(&id, output);
        }
    }

    fn start(&mut self, host: &mut Host, call: &mut Call) -> Result<(String, Job, Output)> {
        if call.name == "agent" {
            ensure!(
                call.args.get("action").is_none(),
                "w.agent takes task, optional model and resume."
            );
            call.args["action"] = json!("start");
        }
        if let Some(session) = call.args["resume"].as_str() {
            ensure!(
                !self
                    .children
                    .values()
                    .any(|c| c.job.session() == Some(session)),
                "Collect the running subagent's report before resuming its session."
            );
        }
        // Limit retained unclaimed reports even if workers finish faster
        // than the script issues new starts.
        ensure!(
            self.children.len() < PENDING,
            "Await earlier subagents before starting more."
        );
        host.start_child(&format!("{}-{}", self.id, self.calls), &call.args)
    }

    fn launch(&mut self, host: &mut Host, mut call: Call) {
        self.calls += 1;
        match self.start(host, &mut call) {
            Ok((id, job, receipt)) => {
                let waiter = if call.name == "agent" {
                    Some(call.reply)
                } else {
                    let _ = call.reply.send(Ok(receipt.data));
                    None
                };
                self.children.insert(
                    id,
                    Child {
                        job,
                        scope: call.scope,
                        waiter,
                        stopper: None,
                    },
                );
            }
            Err(e) => {
                let _ = call.reply.send(Err(json!({"error":tools::problem(&e)})));
            }
        }
    }

    fn control(&mut self, call: Call) {
        self.calls += 1;
        // Task ids alone confer no access to siblings, other workflows
        // or background children started outside this invocation.
        let target = string(&call.args, "id").and_then(|id| {
            let child = self
                .children
                .get_mut(id)
                .filter(|c| c.scope.is_none())
                .context("Use a task id from tools.subagent in this run.")?;
            ensure!(
                call.name == "subagent" || call.args.as_object().unwrap().len() == 1,
                "wait and stop take only id."
            );
            Ok((id, child))
        });
        let result = match target {
            Ok((id, child)) if call.name == "subagent" => child.job.guide(id, &call.args),
            Ok((_, child)) if call.name == "wait" && child.waiter.is_none() => {
                child.waiter = Some(call.reply);
                return;
            }
            Ok((_, child)) if call.name == "stop" && child.stopper.is_none() => {
                child.job.cancel();
                child.stopper = Some(call.reply);
                return;
            }
            Ok(_) => Err(anyhow::anyhow!("Already waiting for this task.")),
            Err(e) => Err(e),
        };
        let _ = call.reply.send(
            result
                .map(|out| out.data)
                .map_err(|e| json!({"error":tools::problem(&e)})),
        );
    }

    /// A close acknowledges only its own group. In particular a group
    /// with a queued worker must not wait for an unrelated slot to free.
    async fn close(
        &mut self,
        call: Call,
        queue: &mut VecDeque<Call>,
        waiting: &mut VecDeque<Call>,
    ) {
        let scope = call.scope.as_ref().expect("workflow");
        self.cancel(Some(scope)).await;
        if let Some(client) = scope.browser.get() {
            client.release(true).await;
        }
        for pending in [queue, waiting] {
            for _ in 0..pending.len() {
                let item = pending.pop_front().unwrap();
                if same_group(&call.scope, &item.scope) {
                    let _ = item.reply.send(Err(cancelled()));
                } else {
                    pending.push_back(item);
                }
            }
        }
        let _ = call.reply.send(Ok(Value::Null));
    }

    async fn drive(&mut self, host: &mut Host, mut script: Script) -> Result<Value> {
        let env = host.env.clone();
        let mut queue = VecDeque::<Call>::new();
        let mut waiting = VecDeque::<Call>::new();
        let mut pending: Option<Pending> = None;
        let launch =
            |c: &Call| c.name == "agent" || (c.name == "subagent" && c.args["action"] != "send");
        let control = |c: &Call| matches!(c.name, "agent" | "subagent" | "wait" | "stop" | "close");
        let present = |c: &Call| matches!(c.name, "show" | "speak");
        loop {
            tokio::task::yield_now().await;
            host.check()?;
            self.flush(host)?;
            // No descendants queue for a slot. Only a main script can
            // defer an agent, so every running branch can still finish.
            if let Some(ready) = waiting.pop_front_if(|call| {
                call.scope.as_ref().unwrap().closed()
                    || env.active_subagents.get() < env.config.agent.max_subagents
            }) {
                queue.push_front(ready);
            }
            if pending
                .as_ref()
                .and_then(|p| p.scope.as_ref())
                .is_some_and(|s| s.closed())
            {
                let p = pending.take().unwrap();
                if let Some(jobs) = p.work {
                    drop(jobs);
                    host.script_context.as_mut().unwrap().drain().await;
                } else {
                    host.interrupted_presentation()?;
                }
                for reply in p.replies {
                    let _ = reply.send(Err(cancelled()));
                }
            }
            if queue.is_empty() || pending.is_some() && !queue.iter().any(control) {
                tokio::select! {
                    biased;
                    event = script.next() => match event {
                        Event::Done(value) => return value,
                        Event::Call(call) => queue.push_back(call),
                    },
                    _ = self.completed() => (),
                    _ = env.subagent_available.notified(), if !waiting.is_empty() => (),
                    values = async {
                        let p = pending.as_mut().unwrap();
                        match &mut p.work {
                            Some(jobs) => jobs.await,
                            None => Ok(host.dispatch_presentation(&p.calls).await),
                        }
                    }, if pending.is_some() => {
                        let mut p = pending.take().unwrap();
                        let mut values = values?;
                        host.script_context.as_mut().unwrap().drain().await;
                        host.finish_tools(&p.calls, &mut values).await?;
                        p.respond(values);
                        // A screenshot or a different kind of operation
                        // ends one group. Recheck the scope before starting
                        // the suffix with the updated media and input state.
                        if !p.calls.is_empty() {
                            if p.scope.as_ref().is_some_and(|s| s.closed()) {
                                for reply in p.replies {
                                    let _ = reply.send(Err(cancelled()));
                                }
                            } else {
                                p.work = host.begin_tools(&p.calls, self.blocked.clone(),p.scope.as_deref());
                                pending = Some(p);
                            }
                        }
                    }
                }
                continue;
            }
            queue.extend(std::iter::from_fn(|| script.queued()));
            // Service sibling launches and control messages ahead of
            // foreground work, which can include waiting for a person.
            // Sequential awaits still impose their own happens-before.
            let first = queue
                .remove(queue.iter().position(control).unwrap_or(0))
                .unwrap();
            if first.name == "close" {
                self.close(first, &mut queue, &mut waiting).await;
                continue;
            }
            if first.scope.as_ref().is_some_and(|s| s.closed()) {
                let _ = first.reply.send(Err(cancelled()));
                continue;
            }
            if control(&first) {
                if first.name == "agent"
                    && env.active_subagents.get() >= env.config.agent.max_subagents
                {
                    waiting.push_back(first);
                } else if launch(&first) {
                    self.launch(host, first);
                } else {
                    self.control(first);
                }
                continue;
            };
            let scope = first.scope.clone();
            let mut group = vec![first];
            if present(&group[0]) {
                if let Some(partner) = queue.pop_front_if(|c| {
                    same_group(&scope, &c.scope) && host.pair_presentation(group[0].name, c.name)
                }) {
                    group.push(partner);
                }
            } else {
                while group.len() < 4
                    && let Some(next) = queue.pop_front_if(|c| {
                        !control(c) && !present(c) && same_group(&scope, &c.scope)
                    })
                {
                    group.push(next);
                }
            }
            let (calls, replies) = self.batch(group);
            if !calls.is_empty() {
                pending = Some(Pending {
                    work: host.begin_tools(&calls, self.blocked.clone(), scope.as_deref()),
                    scope,
                    calls,
                    replies,
                });
            }
        }
    }

    fn batch(&mut self, group: Vec<Call>) -> (Vec<ToolCall>, Vec<Reply>) {
        let mut batch = Vec::new();
        let mut replies = Vec::new();
        for call in group {
            if matches!(call.name, "computer_use" | "computer_exec")
                && (call.args["background"] == true || call.args["observe"] == desktop::LIVE)
            {
                let _ = call.reply.send(Err(json!(
                    "Use a foreground desktop call without live in a script."
                )));
                continue;
            }
            self.calls += 1;
            batch.push(ToolCall {
                id: format!("{}-{}", self.id, self.calls),
                name: call.name.to_owned(),
                arguments: call.args.to_string(),
            });
            replies.push(call.reply);
        }
        (batch, replies)
    }
}

impl Pending {
    // Responses are transient, including errors. Deliver media via
    // the normal model channel, never as unbounded JS byte arrays.
    fn respond(&mut self, values: Vec<Result<Output>>) {
        let n = values.len();
        debug_assert!(n > 0);
        for ((value, call), reply) in values
            .into_iter()
            .zip(self.calls.drain(..n))
            .zip(self.replies.drain(..n))
        {
            let data = match value {
                Ok(output) => output.data,
                Err(error) if matches!(call.name.as_str(), "computer_use" | "computer_exec") => {
                    desktop::rejected(&error)
                }
                Err(error) => json!({"error": tools::problem(&error)}),
            };
            let _ = reply.send(
                if data.get("error").is_some() || data["status"] == "cancelled" {
                    Err(data)
                } else {
                    Ok(data)
                },
            );
        }
    }
}
