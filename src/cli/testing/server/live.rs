//! Turn the runner's bounded event stream into the same test declarations
//! and result identities consumed by a Playwright reporter. The IDE can
//! interleave steps from different workers and request a stop at any point.
use super::super::{
    blob,
    config::Options,
    discover::{self, Group},
    report, reporter,
};
use super::{Client, Parameters};
use anyhow::{Result, ensure};
use cyberhand_computer_use::desktop::Cancellation;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::sync::Mutex;
use uuid::Uuid;

/// Listing and setup return a bounded report in the RPC result. Runs
/// stream each emission through the connection's existing backpressure.
/// The module never sees the socket, request id or event method.
pub(in crate::cli::testing) enum Sink {
    Collect { items: Vec<Value>, bytes: usize },
    Live(Client),
}

impl Sink {
    pub(in crate::cli::testing) async fn emit(&mut self, value: Value) -> Result<()> {
        match self {
            Self::Collect { items, bytes } => {
                *bytes += serde_json::to_vec(&value)?.len() + 1;
                ensure!(
                    *bytes <= 32 << 20 && items.len() < 100_000,
                    "serializer report too large"
                );
                items.push(value);
                Ok(())
            }
            Self::Live(client) => client.event("report", value).await,
        }
    }

    pub(in crate::cli::testing) fn take(&mut self) -> Vec<Value> {
        match self {
            Self::Collect { items, .. } => std::mem::take(items),
            Self::Live(_) => vec![],
        }
    }
}

// The runner owns its options until the last worker exits. Keep the
// interpreter available to the dispatcher for onError, onEnd and onExit
// even if collection failed or the run was interrupted before onBegin.
pub(in crate::cli::testing) type Serializer = Rc<Mutex<reporter::Session>>;

pub(super) async fn finish(
    session: &mut reporter::Session,
    status: &str,
    errors: &[Value],
    elapsed: Duration,
) -> Result<String> {
    for error in errors {
        session.send(json!({"event":"error","error":error})).await?;
    }
    let reply = session
        .send(json!({"event":"end","status":status,
        "duration":elapsed.as_millis(),"startTime":report::start_time(elapsed)}))
        .await?;
    session.send(json!({"event":"exit"})).await?;
    let status = reply
        .get("status")
        .map_or(Some(status), Value::as_str)
        .filter(|s| matches!(*s, "passed" | "failed" | "timedout" | "interrupted"))
        .ok_or_else(|| anyhow::anyhow!("invalid serializer status"))?;
    Ok(status.to_owned())
}

/// Build the same project/file suite hierarchy as discovery, without
/// importing any test sources. Empty projects and files are observable.
pub(super) async fn files(session: &mut reporter::Session, options: &Options) -> Result<()> {
    for project in options.projects.iter().filter(|p| p.included) {
        let paths = discover::project_files(options, project)?;
        for batch in paths.chunks(32).chain(paths.is_empty().then_some(&[][..])) {
            let mut files = Vec::with_capacity(batch.len());
            for path in batch {
                let title = path
                    .strip_prefix(&project.directory)?
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push(json!({"title":title,"file":super::watch::display(path)}));
            }
            session
                .send(json!({"event":"files","project":project.name,"files":files}))
                .await?;
        }
    }
    Ok(())
}

fn event(method: &str, params: Value) -> Value {
    json!({"method":method,"params":params})
}

pub(super) fn configure(options: &Options) -> Value {
    let mut config = blob::configuration(options);
    config["rootDir"] = json!(super::watch::display(&options.root));
    event("onConfigure", json!({"config":config}))
}

pub(super) fn end(status: &str, elapsed: Duration) -> Value {
    event(
        "onEnd",
        json!({"result":{"status":status,"duration":elapsed.as_millis(),"startTime":report::start_time(elapsed)}}),
    )
}

pub(super) fn error(issue: &Value) -> Value {
    event("onError", json!({"error":issue}))
}

// Listing files must not evaluate test modules. An empty file is still
// visible to the editor even if no tests have been registered there.
pub(super) fn declarations(options: &Options, groups: Option<&[Group]>) -> Result<Vec<Value>> {
    let mut events = vec![configure(options)];
    for (index, project) in options
        .projects
        .iter()
        .enumerate()
        .filter(|(_, p)| p.included)
    {
        let mut suites = vec![];
        if let Some(groups) = groups {
            for group in groups.iter().filter(|g| g.project == index) {
                for case in &group.cases {
                    blob::add_test(&options.root, &mut suites, &group.describe(case));
                }
            }
        } else {
            for path in discover::project_files(options, project)? {
                let title = path
                    .strip_prefix(&project.directory)?
                    .to_string_lossy()
                    .replace('\\', "/");
                let location = blob::location(&options.root, &json!({"file":path}));
                suites.push(json!({"title":title,"location":location,"entries":[]}));
            }
        }
        events.push(event(
            "onProject",
            json!({"project":blob::project(options,&project.name,suites)}),
        ));
    }
    events.push(event("onBegin", json!({})));
    Ok(events)
}

struct Attempt {
    id: String,
    steps: BTreeSet<String>,
    attachments: Vec<Value>,
}

impl Attempt {
    // Step attachment indexes refer to the live result, so publish each
    // file exactly once, before the first step which references it ends.
    fn attach(&mut self, key: &str, row: &Value, events: &mut Vec<Value>) -> Vec<usize> {
        let start = self.attachments.len();
        let mut indices = Vec::new();
        for value in row["attachments"].as_array().into_iter().flatten() {
            let index = self
                .attachments
                .iter()
                .position(|a| a == value)
                .unwrap_or_else(|| {
                    self.attachments.push(value.clone());
                    self.attachments.len() - 1
                });
            indices.push(index)
        }
        if start < self.attachments.len() {
            events.push(event(
                "onAttach",
                json!({"testId":key,"resultId":self.id,"attachments":&self.attachments[start..]}),
            ));
        }
        indices
    }
}

#[derive(Default)]
struct State {
    active: BTreeMap<String, Attempt>,
    tests: BTreeMap<String, (u64, usize)>,
}

impl State {
    fn translate(&mut self, root: &Path, message: &Value) -> Result<Vec<Value>> {
        let mut events = vec![];
        let kind = message["event"].as_str().unwrap_or_default();
        let key = message["id"].as_str().unwrap_or_default();
        let row = &message["row"];
        // Skipped cases and workers which fail before the body have a
        // result but no explicit begin in the internal stream.
        if kind == "test" || kind == "finish" && !self.active.contains_key(key) {
            let id = Uuid::new_v4().simple().to_string();
            events.push(event("onTestBegin",json!({"testId":key,"result":{"id":id,
                "workerIndex":row["workerIndex"].as_i64().unwrap_or(-1),"parallelIndex":row["parallelIndex"].as_i64().unwrap_or(-1),
                "retry":row["retry"].as_u64().unwrap_or_default(),"startTime":row["startTime"].as_u64().unwrap_or_else(||report::start_time(Duration::ZERO))}})));
            self.active.insert(
                key.to_owned(),
                Attempt {
                    id,
                    steps: BTreeSet::new(),
                    attachments: vec![],
                },
            );
        }
        if matches!(kind, "stdio" | "server") {
            let mut params =
                json!({"type":message["stream"],"data":message["text"],"isBase64":false});
            if let Some(current) = self.active.get(key) {
                params["testId"] = json!(key);
                params["resultId"] = json!(current.id);
            }
            events.push(event("onStdIO", params));
        } else if let Some(current) = self.active.get_mut(key) {
            match kind {
                "step" => {
                    let id = row["id"].as_str().unwrap_or_default();
                    ensure!(
                        !id.is_empty() && current.steps.insert(id.into()),
                        "invalid or duplicate step ID"
                    );
                    let mut step = json!({"id":id,"title":row["title"],"category":row["category"].as_str().unwrap_or("test.step"),"startTime":row["startTime"]});
                    for field in ["params", "subtitle", "group"] {
                        if let Some(value) = row.get(field) {
                            step[field] = value.clone()
                        }
                    }
                    if row["location"].is_object() {
                        step["location"] = blob::location(root, &row["location"])
                    }
                    if let Some(parent) = row["parentStepId"].as_str() {
                        step["parentStepId"] = json!(parent)
                    }
                    events.push(event(
                        "onStepBegin",
                        json!({"testId":key,"resultId":current.id,"step":step}),
                    ));
                }
                "stepEnd" => {
                    let indices = current.attach(key, row, &mut events);
                    let id = row["id"].as_str().unwrap_or_default();
                    ensure!(current.steps.remove(id), "step end without a start");
                    let mut step = json!({"id":id,"duration":row["duration"],"annotations":row["annotations"],"attachments":indices});
                    if let Some(value) = row.get("error") {
                        step["error"] = value.clone()
                    }
                    events.push(event(
                        "onStepEnd",
                        json!({"testId":key,"resultId":current.id,"step":step}),
                    ));
                }
                "finish" => {
                    current.attach(key, row, &mut events);
                    let (timeout, retries) = self.tests[key];
                    let result = json!({"id":current.id,"status":row["status"],"duration":row["duration"],
                        "errors":row["errors"].as_array().cloned().unwrap_or_default(),
                        "annotations":row["annotations"].as_array().cloned().unwrap_or_default()});
                    events.push(event("onTestEnd",json!({"test":{"testId":key,"timeout":timeout,"expectedStatus":row["expectedStatus"],
                        "retries":row["retries"].as_u64().unwrap_or(retries as u64),"annotations":[]},"result":result})));
                    self.active.remove(key);
                }
                _ => {}
            }
        }
        Ok(events)
    }
}

pub(in crate::cli::testing) struct Run {
    client: Client,
    state: RefCell<State>,
    pub(in crate::cli::testing) serializer: Option<Serializer>,
    pub cancel: Cancellation,
    pub selected: Option<BTreeSet<String>>,
    pub checkpoint: Option<&'static str>,
}

impl Run {
    pub(super) fn new(client: Client, cancel: Cancellation, params: &Parameters) -> Self {
        let checkpoint = if params.pause_at_end {
            Some("end")
        } else if params.pause_on_error {
            Some("error")
        } else {
            None
        };
        Self {
            client,
            cancel,
            selected: params.test_ids.clone(),
            checkpoint,
            state: RefCell::default(),
            serializer: None,
        }
    }

    pub async fn begin(&self, options: &Options, groups: &[Group]) -> Result<()> {
        if let Some(serializer) = &self.serializer {
            let mut session = serializer.lock().await;
            session
                .load(&options.config, reporter::declarations(groups))
                .await?;
            session.send(json!({"event":"begin"})).await?;
            return Ok(());
        }
        for group in groups {
            for case in &group.cases {
                self.state
                    .borrow_mut()
                    .tests
                    .insert(case.key.clone(), (case.timeout, case.retries.max));
            }
        }
        for item in declarations(options, Some(groups))? {
            self.client.event("report", item).await?;
        }
        Ok(())
    }

    pub async fn event(&self, root: &Path, message: &Value) -> Result<()> {
        if let Some(serializer) = &self.serializer {
            serializer.lock().await.send(message.clone()).await?;
        } else {
            let events = self.state.borrow_mut().translate(root, message)?;
            for event in events {
                self.client.event("report", event).await?;
            }
        }
        if self.client.intercept && matches!(message["event"].as_str(), Some("stdio" | "server")) {
            self.client
                .event(
                    "stdio",
                    json!({"type":message["stream"],"text":message["text"]}),
                )
                .await?;
        }
        Ok(())
    }

    // The editor protocol releases paused tests with stopTests. The
    // worker also observes this token while a transport write is blocked.
    pub async fn pause(&self, errors: &Value) -> Result<Value> {
        self.client
            .event("testPaused", json!({"errors":errors}))
            .await?;
        self.cancel.cancelled().await;
        Ok(Value::Null)
    }
}
