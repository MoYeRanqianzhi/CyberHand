//! Turn the runner's bounded event stream into the same test declarations
//! and result identities consumed by a Playwright reporter. The IDE can
//! interleave steps from different workers and request a stop at any point.
use super::super::{
    blob,
    config::Options,
    discover::{self, Group},
    report,
};
use super::{Client, Parameters};
use anyhow::{Result, ensure};
use cyberhand_computer_use::desktop::Cancellation;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};
use uuid::Uuid;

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
    steps: Vec<String>,
    sequence: usize,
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
                    steps: vec![],
                    sequence: 0,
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
                    let id = current.sequence.to_string();
                    current.sequence += 1;
                    let mut step = json!({"id":id,"title":row["title"],"category":row["category"].as_str().unwrap_or("test.step"),"startTime":row["startTime"]});
                    for field in ["params", "subtitle"] {
                        if let Some(value) = row.get(field) {
                            step[field] = value.clone()
                        }
                    }
                    if row["location"].is_object() {
                        step["location"] = blob::location(root, &row["location"])
                    }
                    if let Some(parent) = current.steps.last() {
                        step["parentStepId"] = json!(parent)
                    }
                    current.steps.push(id);
                    events.push(event(
                        "onStepBegin",
                        json!({"testId":key,"resultId":current.id,"step":step}),
                    ));
                }
                "stepEnd" => {
                    let indices = current.attach(key, row, &mut events);
                    let id = current.steps.pop();
                    ensure!(id.is_some(), "step end without a start");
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
        }
    }

    pub async fn begin(&self, options: &Options, groups: &[Group]) -> Result<()> {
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
        let events = self.state.borrow_mut().translate(root, message)?;
        for event in events {
            self.client.event("report", event).await?;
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
