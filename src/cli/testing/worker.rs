//! An immediate retry keeps its parallel slot. A failed worker, its
//! interpreter, browser pool and controller are retired together.
//! All futures run on the CLI thread, including cancellation cleanup.
use super::{
    config::{Options, RetryStrategy, number},
    discover::{Case, Group},
    report::{Paths, Results},
};
use crate::{
    browser::{Controller, Pool, command},
    script::{Event, Script},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

pub(super) fn deadline(start: Instant, millis: u64) -> Option<Instant> {
    (millis != 0).then(|| start + Duration::from_millis(millis))
}

struct Run<'a> {
    options: &'a Options,
    stream: super::reporter::Stream,
    base: PathBuf,
    temporary: RefCell<Vec<tempfile::TempDir>>,
    next: Cell<usize>,
    isolated: RefCell<Option<Host>>,
    failures: Cell<usize>,
    stop: Notify,
    global: Option<Instant>,
    timed_out: Cell<bool>,
    revisions: RefCell<super::inline::Revisions>,
}

impl Run<'_> {
    fn stopped(&self) -> bool {
        if self.global.is_some_and(|time| time <= Instant::now()) {
            self.timed_out.set(true)
        }
        self.timed_out.get()
            || self.options.ui.as_ref().is_some_and(|ui| ui.stopped())
            || self
                .options
                .mcp
                .as_ref()
                .is_some_and(|server| server.cancel.is_cancelled())
            || self
                .options
                .server
                .as_ref()
                .is_some_and(|server| server.cancel.is_cancelled())
            || self.options.max_failures != 0 && self.failures.get() >= self.options.max_failures
    }
    fn failure(&self) {
        self.failures.set(self.failures.get() + 1);
        if self.stopped() {
            self.stop.notify_waiters()
        }
    }
}

// A fixture with its own timeout suspends the surrounding test or hook.
// Keep wall time for reports, but charge only time in the active slot.
// Splitting those clocks also keeps a debug pause out of every timeout.
struct TimeSlot {
    entered: Instant,
    start: Instant,
    timeout: u64,
    label: Option<String>,
}

impl TimeSlot {
    fn new(timeout: u64, label: Option<String>) -> Self {
        let start = Instant::now();
        Self {
            entered: start,
            start,
            timeout,
            label,
        }
    }
}

struct RunningStep {
    started: Instant,
    timeout: u64,
    end: Option<Instant>,
}

struct Active {
    start: Instant,
    timer: TimeSlot,
    suspended: Vec<TimeSlot>,
    // Parallel steps may finish in any order, including equal titles.
    running: BTreeMap<usize, RunningStep>,
    steps: Vec<Value>,
    // The notification can fire only once. Cleanup that exceeds
    // its own allowance always retires the entire interpreter.
    watch: Option<crate::script::Reply>,
    awaiting_cleanup: bool,
    expired: Option<Value>,
    attachments: Vec<Value>,
    report_bytes: usize,
    paths: Paths,
    review: bool,
    snapshots: Vec<Value>,
    inline_sites: Vec<Value>,
    generation: super::perform::State,
    stdout: Vec<Value>,
    stderr: Vec<Value>,
    log_bytes: usize,
    traces: super::trace::Traces,
}

struct Worker<'a> {
    run: &'a Run<'a>,
    group: &'a Group,
    cases: &'a [Case],
    index: usize,
    slot: usize,
    retry: usize,
    current: Option<Active>,
    rows: Vec<Value>,
    // Selected siblings covered by a failed suite initializer. They
    // share its next attempt, never an independent first attempt.
    blocked: usize,
}

pub(super) fn unexpected(row: &Value) -> bool {
    row["status"] != "skipped" && row["status"] != row["expectedStatus"]
}

impl Active {
    fn timeout_message(&self) -> String {
        let timer = deadline(self.timer.start, self.timer.timeout);
        if let Some((_, id, ms)) = self
            .running
            .iter()
            .filter_map(|(&id, step)| Some((step.end?, id, step.timeout)))
            .min()
            .filter(|(end, _, _)| timer.is_none_or(|t| *end < t))
        {
            let title = self.steps[id]["title"].as_str().unwrap_or_default();
            format!("Step \"{title}\" timed out after {ms} ms")
        } else {
            let label = self.timer.label.as_deref().unwrap_or("Test");
            format!("{label} timed out after {} ms", self.timer.timeout)
        }
    }
}

impl Worker<'_> {
    // The VM will never deliver a finally block for these steps.
    // Close children first, before any teardown step can begin.
    async fn interrupt_steps(&mut self, stopped: Instant, status: &str, issue: &Value) {
        let Some(case) = &mut self.current else {
            return;
        };
        for (id, step) in std::mem::take(&mut case.running).into_iter().rev() {
            let row = &mut case.steps[id];
            row["duration"] = json!((stopped - step.started).as_millis());
            row["status"] = json!(status);
            row["error"] = issue.clone();
            if let Some(tx) = &self.run.stream {
                let _ = tx
                    .send(json!({"event":"stepEnd","id":self.cases[self.rows.len()].key,"row":row}))
                    .await;
            }
        }
    }

    fn begin(&mut self, p: &Value) -> Result<Value> {
        // A fresh worker may finish a retry and then continue the file.
        // Only serial suites repeat every case at the same retry index.
        ensure!(self.current.is_none(), "overlapping test cases");
        let case = self
            .cases
            .get(self.rows.len())
            .context("unexpected test case")?;
        if !self.rows.is_empty()
            && (case.serial().is_none() || case.serial() != self.cases[0].serial())
        {
            self.retry = 0;
        }
        ensure!(
            p["id"] == case.id() && p["path"] == json!(case.path()),
            "test list changed after collection"
        );
        let options = self.run.options;
        let paths = Paths::new(options, &self.run.base, self.group, case, self.retry)?;
        let mut info = self.group.describe(case);
        info["config"] = options.config.clone();
        info["workerIndex"] = json!(self.index);
        info["parallelIndex"] = json!(self.slot);
        info["retry"] = json!(self.retry);
        info["outputDir"] = json!(options.root.join(&paths.output));
        info["snapshotDir"] = json!(options.root.join(&paths.snapshot));
        info["_snapshotName"] = json!(paths.automatic);
        if let Some(mode) = options
            .mcp
            .as_ref()
            .and_then(|server| server.mode(&case.key))
        {
            info["_checkpoint"] = json!(mode);
        } else if let Some(mode) = options.server.as_ref().and_then(|s| s.checkpoint) {
            info["_editorPause"] = json!(mode);
        }
        self.current = Some(Active {
            start: Instant::now(),
            timer: TimeSlot::new(case.timeout, None),
            suspended: Vec::new(),
            running: BTreeMap::new(),
            steps: vec![],
            watch: None,
            awaiting_cleanup: false,
            expired: None,
            attachments: vec![],
            report_bytes: 0,
            paths,
            review: false,
            snapshots: vec![],
            inline_sites: vec![],
            generation: Default::default(),
            stdout: vec![],
            stderr: vec![],
            log_bytes: 0,
            traces: Default::default(),
        });
        Ok(info)
    }
    fn finish(&mut self, mut row: Value) -> Result<()> {
        let mut active = self.current.take().context("no active test")?;
        super::report::order_steps(&mut active.steps);
        row["steps"] = Value::Array(active.steps);
        if row.get("attachments").is_none() {
            row["attachments"] = Value::Array(active.attachments.clone());
        }
        let elapsed = active.start.elapsed();
        row["duration"] = json!(elapsed.as_millis());
        row["startTime"] = json!(super::report::start_time(elapsed));
        if !active.stdout.is_empty() {
            row["stdout"] = Value::Array(active.stdout)
        }
        if !active.stderr.is_empty() {
            row["stderr"] = Value::Array(active.stderr)
        }

        if active.review {
            row["snapshotReview"] = json!(true)
        }
        if !active.snapshots.is_empty() {
            row["snapshots"] = Value::Array(active.snapshots)
        }
        row["workerIndex"] = json!(self.index);
        row["parallelIndex"] = json!(self.slot);
        row["retry"] = json!(self.retry);
        for error in row
            .get_mut("errors")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            self.group.code.map_error(error);
        }
        for step in row
            .get_mut("steps")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(error) = step.get_mut("error") {
                self.group.code.map_error(error);
            }
        }
        self.blocked = row
            .as_object_mut()
            .unwrap()
            .remove("_blocked")
            .and_then(|count| count.as_u64())
            .unwrap_or(0) as usize;
        ensure!(
            self.blocked < self.cases.len() - self.rows.len(),
            "invalid suite boundary"
        );
        let snapshot = row.as_object_mut().unwrap().remove("_pageSnapshot");
        if let Some(errors) = row["errors"].as_array().filter(|items| !items.is_empty()) {
            let case = &self.cases[self.rows.len()];
            match active.paths.error_context(
                &self.run.options.root,
                self.group,
                case,
                errors,
                snapshot.as_ref().and_then(Value::as_str),
            ) {
                Ok(attachment) => {
                    if row.get("attachments").is_none() {
                        row["attachments"] = json!([]);
                    }
                    row["attachments"]
                        .as_array_mut()
                        .context("invalid test attachments")?
                        .push(attachment);
                }
                // An occupied or unwritable output path cannot replace
                // the original failure or change its retry eligibility.
                Err(error) => row["errorContextFailure"] = json!(error.to_string()),
            }
        }
        active.traces.publish(
            &self.run.options.root,
            &active.paths.output,
            &active.attachments,
            &mut row,
            self.cases[self.rows.len()].title(),
        )?;
        if let Some(ui) = &self.run.options.ui {
            ui.artifacts(&self.cases[self.rows.len()].key, &active.paths.output, &row);
        }
        if let Some(dir) = active.paths.temporary {
            // Each attempt has its own result. A passing retry must
            // not discard the files that explain an earlier failure.
            if self.run.options.preserve_output == super::config::PreserveOutput::FailuresOnly
                && unexpected(&row)
            {
                let _ = dir.keep();
            } else {
                row["outputDiscarded"] = json!(true);
                self.run.temporary.borrow_mut().push(dir);
            }
        }
        self.rows.push(row);
        Ok(())
    }
    // Send events only for transitions accepted by the host. Identity
    // comes from the scheduled case, never from a JS-supplied key.
    async fn control(&mut self, mut p: Value) -> Result<Value> {
        let event = p["event"].as_str().context("missing test event")?;
        if event == "begin" {
            let info = self.begin(&p)?;
            if let Some(tx) = &self.run.stream {
                let _ = tx
                    .send(json!({"event":"test","id":info["testId"],"row":{
                    "workerIndex":self.index,"parallelIndex":self.slot,"retry":self.retry,
                    "startTime":super::report::start_time(Duration::ZERO)}}))
                    .await;
            }
            return Ok(info);
        }
        let current = self.current.as_mut().context("no running test")?;
        match event {
            "trace" => current.traces.configure(&p),
            "unwatchBody" => {
                let watch = current.watch.take().context("test body was not running")?;
                let _ = watch.send(Ok(Value::Null));
            }
            "cleanupBody" => {
                ensure!(
                    current.awaiting_cleanup,
                    "unexpected cleanup acknowledgement"
                );
                current.awaiting_cleanup = false;
            }
            "performBegin" => {
                return current
                    .generation
                    .begin(self.run.options, &self.group.code, p);
            }
            "performPlan" => return Box::pin(current.generation.plan(&p)).await,
            "performEnd" => current.generation.finish(
                self.run.options,
                &self.group.code,
                &mut self.run.revisions.borrow_mut(),
                &p,
            )?,
            "dependencies" => {
                return Ok(json!(super::source::dependencies(
                    p["source"].as_str().context("missing callback")?
                )?));
            }
            "timeout" => current.timer.timeout = number(&p, "timeout", 0)?,
            "slot" => {
                let label = p["label"].as_str().context("missing timer label")?;
                let timer = TimeSlot::new(number(&p, "timeout", 0)?, Some(label.to_owned()));
                current
                    .suspended
                    .push(std::mem::replace(&mut current.timer, timer));
            }
            "slotEnd" => {
                let mut outer = current.suspended.pop().context("no suspended timer")?;
                let now = Instant::now();
                outer.start += now - current.timer.entered;
                let elapsed = now - current.timer.start;
                current.timer = outer;
                return Ok(json!(elapsed.as_millis()));
            }
            "step" | "stepEnd" => {
                // Reserve a live event before changing the journal. If
                // a timeout interrupts backpressure, the journal and
                // the reporter agree on which events were delivered.
                let permit = match &self.run.stream {
                    Some(tx) => tx.reserve().await.ok(),
                    None => None,
                };
                let row = &p["row"];
                let id = row["id"]
                    .as_str()
                    .and_then(|v| v.parse::<usize>().ok())
                    .context("invalid step ID")?;
                current.report_bytes += row.to_string().len();
                ensure!(
                    current.report_bytes <= 16 << 20,
                    "step report exceeds 16 MiB"
                );
                if event == "step" {
                    let timeout = number(&p, "timeout", 0)?;
                    let started = Instant::now();
                    ensure!(id == current.steps.len(), "out-of-order step ID");
                    current.running.insert(
                        id,
                        RunningStep {
                            started,
                            timeout,
                            end: deadline(started, timeout),
                        },
                    );
                    current.steps.push(row.clone());
                } else {
                    current.running.remove(&id).context("no active step")?;
                    current.steps[id] = row.clone();
                }
                if let Some(permit) = permit {
                    let mut message =
                        json!({"event":event,"id":self.cases[self.rows.len()].key,"row":row});
                    if let Some(error) = message["row"].get_mut("error") {
                        self.group.code.map_error(error);
                    }
                    permit.send(message);
                }
            }
            "stdio" => {
                let text = p["text"].as_str().context("invalid test output")?;
                current.log_bytes += text.len();
                ensure!(current.log_bytes <= 1 << 20, "test output exceeds 1 MiB");
                let stream = p["stream"].as_str().context("missing test stream")?;
                let output = match stream {
                    "stdout" => &mut current.stdout,
                    "stderr" => &mut current.stderr,
                    _ => bail!("unknown output stream"),
                };
                output.push(json!({"text":text}));
                if !self.run.options.quiet {
                    super::reporter::print_log(stream, text)
                }
                if let Some(tx) = &self.run.stream {
                    let _=tx.send(json!({"event":"stdio","id":self.cases[self.rows.len()].key,"stream":stream,"text":text})).await;
                }
            }
            "attach" | "outputPath" | "snapshotPath" => {
                let result = current.paths.handle(&self.run.options.root, &p)?;
                if event == "attach" {
                    // Attachments are already published on disk. Keep
                    // their descriptors even if no JS finally runs.
                    current.attachments.push(result.clone());
                    if let Some(id) = p["stepId"].as_str().and_then(|s| s.parse::<usize>().ok())
                        && current.running.contains_key(&id)
                        && let Some(list) = current.steps[id]["attachments"].as_array_mut()
                    {
                        list.push(result.clone());
                    }
                }
                return Ok(result);
            }
            "end" => {
                ensure!(
                    (matches!(p["status"].as_str(), Some("passed" | "failed" | "skipped"))
                        || p["status"] == "timedOut" && current.expired.is_some())
                        && matches!(
                            p["expectedStatus"].as_str(),
                            Some("passed" | "failed" | "skipped")
                        ),
                    "invalid test status"
                );
                p.as_object_mut().unwrap().remove("event");
                self.finish(p)?;
                self.publish_last().await;
            }
            _ => bail!("unknown test event"),
        }
        Ok(Value::Null)
    }
    async fn publish_last(&mut self) {
        let index = self.rows.len() - 1;
        let retries = &self.cases[index].retries;
        let row = &mut self.rows[index];
        if retries.conditional() && unexpected(row) {
            row["retries"] = json!(retries.limit(row));
        }
        if super::report::terminal::enabled(self.run.options) {
            super::report::terminal::attempt(
                self.run.options,
                &self.group.describe(&self.cases[index]),
                row,
            );
        }
        if let Some(tx) = &self.run.stream {
            let _ = tx
                .send(json!({"event":"finish","id":self.cases[index].key,"row":self.rows[index]}))
                .await;
        }
    }

    async fn browser(&mut self, pool: &Pool, owner: &Controller, mut p: Value) -> Result<Value> {
        let current = self
            .current
            .as_mut()
            .context("browser operation outside a test")?;
        let options = self.run.options;
        if p["action"] == "tracing-stop" && p["_deferTrace"] == true {
            // The outcome can still change in teardown. Stage the ZIP
            // privately and add the runner log only once the case ends.
            let prefix = p["_tracePrefix"].take();
            for name in ["path", "filename", "_deferTrace", "_tracePrefix"] {
                p.as_object_mut().unwrap().remove(name);
            }
            p["discard"] = json!(false);
            let data = pool
                .workspace_call(&options.home, owner, Some(&options.root), p)
                .await?;
            let encoded = data["result"]["base64"]
                .as_str()
                .context("missing deferred trace")?;
            current.traces.stage(
                &options.root,
                &current.paths.output,
                &prefix,
                STANDARD.decode(encoded)?,
            )?;
            return Ok(json!({"result":null}));
        }
        if p["action"] == "compare-snapshot" {
            // Awaiting a renderer drops the JS caller frame. Remember
            // its host-observed position before yielding and let a
            // resumed matcher refer only to a position in this case.
            if p["kind"] == "inline-site" {
                let index = current.inline_sites.len();
                current.inline_sites.push(p["_site"].take());
                return Ok(json!({"result":index}));
            }
            if p["kind"] == "inline" {
                let index = p["site"]
                    .as_u64()
                    .context("missing inline snapshot origin")?;
                p["_site"] = current
                    .inline_sites
                    .get_mut(index as usize)
                    .context("unknown inline snapshot origin")?
                    .take();
                let (source, literals) = self.group.code.inline_site(&p)?;
                let result = self
                    .run
                    .revisions
                    .borrow_mut()
                    .record(options, source, literals, &p)?;
                current.review |= result["result"]["review"] == true;
                return Ok(result);
            }
            let name = p["name"].as_str().context("expected a snapshot name")?;
            p["name"] = json!(current.paths.snapshot_path(Path::new(name), &p)?);
            let path = p["name"].clone();
            let step = p["stepId"].as_str().and_then(|id| id.parse::<usize>().ok());
            let mut result = crate::agent::browser::test_snapshot(
                &options.root,
                &current.paths.output,
                p,
                options.update_snapshots,
            )
            .await?;
            let row = &mut result["result"];
            let mut diagnostics = Vec::new();
            for key in ["expected", "previous", "actual", "diff"] {
                let Some(path) = row[key].as_str().map(Path::new) else {
                    continue;
                };
                let mime = cyberhand_computer_use::browser::file_content_type(path);
                diagnostics.push(json!({"name":path.file_name().unwrap().to_str(),
                    "contentType":mime,"path":options.root.join(path)}));
            }
            if !diagnostics.is_empty() {
                if let Some(id) = step.filter(|id| current.running.contains_key(id))
                    && let Some(list) = current.steps[id]["attachments"].as_array_mut()
                {
                    list.extend_from_slice(&diagnostics);
                    row["stepId"] = json!(id);
                }
                current.attachments.extend_from_slice(&diagnostics);
                row["attachments"] = Value::Array(diagnostics);
            }
            current.review |= row["review"] == true;
            if row["created"] == true || row["updated"] == true {
                current
                    .snapshots
                    .push(json!({"path":path,"created":row["created"]==true}));
            }
            return Ok(result);
        }
        browser(options, pool, owner, p).await
    }
    async fn drive(&mut self, pool: &Pool, owner: &Controller, mut script: Script) -> Result<()> {
        let mut idle = Instant::now() + Duration::from_secs(30);
        let mut debug = crate::browser::ipc::test::Session::default();
        loop {
            let local = self.current.as_ref().map_or(Some(idle), |case| {
                // A user may inspect a timed step or a test with its
                // own timeout. The outer run deadline still applies.
                if self.run.options.debug.is_some() {
                    return None;
                }
                deadline(case.timer.start, case.timer.timeout)
                    .into_iter()
                    .chain(case.running.values().filter_map(|step| step.end))
                    .min()
            });
            // A headed page.pause() can also occur without --debug.
            // Suspend just its local budget, never a global deadline,
            // the Stop command, or the timeout of a subsequent call.
            let pausing = Cell::new(false);
            let synchronous = Cell::new(false);
            let global = self.run.global;
            let stop = async {
                if let Some(time) = local
                    && global.is_none_or(|g| time < g)
                {
                    tokio::time::sleep_until(time).await;
                    if !pausing.get() {
                        return;
                    }
                }
                if let Some(time) = global {
                    tokio::time::sleep_until(time).await
                } else {
                    std::future::pending::<()>().await
                }
            };
            let run = self.run;
            ensure!(!run.stopped(), "test run stopped");
            let next = async {
                match debug.during(script.next()).await? {
                    Event::Done(result) => {
                        result?;
                        ensure!(
                            self.current.is_none()
                                && (self.rows.len() == self.cases.len()
                                    || self.rows.last().is_some_and(unexpected)),
                            "test worker exited before reporting all results"
                        );
                        return Ok(true);
                    }
                    Event::Call(call) => {
                        let control = call.name == "testRunner";
                        // No command from the expired body can reach an
                        // external resource during the handoff.
                        if self
                            .current
                            .as_ref()
                            .is_some_and(|case| case.awaiting_cleanup)
                        {
                            ensure!(
                                control && call.args["event"] == "cleanupBody",
                                "test or step timed out"
                            );
                        }
                        if control && call.args["event"] == "watchBody" {
                            let case = self.current.as_mut().context("no active test")?;
                            ensure!(
                                case.watch.is_none() && case.expired.is_none(),
                                "duplicate body timer"
                            );
                            case.watch = Some(call.reply);
                            return Ok(false);
                        }
                        synchronous.set(control || call.args["action"] == "compare-snapshot");
                        let answer = if call.name == "browser" {
                            let pause = (call.args["action"] == "pause").then(Instant::now);
                            pausing.set(pause.is_some());
                            if Box::pin(debug.prepare(
                                run.options.debug.as_ref(),
                                &run.options.home,
                                pool,
                                owner,
                                &call.args,
                            ))
                            .await?
                            {
                                let reply = debug
                                    .during(Box::pin(self.browser(pool, owner, call.args)))
                                    .await?;
                                if let (Some(start), Some(case)) = (pause, &mut self.current) {
                                    let delay = start.elapsed();
                                    case.timer.start += delay;
                                    for end in
                                        case.running.values_mut().filter_map(|s| s.end.as_mut())
                                    {
                                        *end += delay;
                                    }
                                }
                                reply
                            } else {
                                Ok(
                                    json!({"result":null,"tab":call.args["tab"],"browserId":call.args["browserId"]}),
                                )
                            }
                        } else if call.name == "testRunner" && call.args["event"] == "checkpoint" {
                            let current = self.current.as_mut().context("no active case")?;
                            let case = &self.cases[self.rows.len()];
                            let start = Instant::now();
                            pausing.set(true);
                            let result = if let Some(server) = &run.options.server {
                                server.pause(&call.args["errors"]).await
                            } else {
                                let server = run
                                    .options
                                    .mcp
                                    .as_ref()
                                    .context("test inspection is disabled")?;
                                Box::pin(server.pause(
                                    run.options,
                                    pool,
                                    owner,
                                    self.group,
                                    case,
                                    call.args,
                                ))
                                .await
                            };
                            // This pause is between the test body and its
                            // cleanup. Charge neither phase for inspection.
                            let paused = start.elapsed();
                            current.start += paused;
                            current.timer.start += paused;
                            result
                        } else {
                            if call.args["event"] == "end" {
                                debug.close().await;
                            }
                            debug.during(self.control(call.args)).await?
                        };
                        let _ = call
                            .reply
                            .send(answer.map_err(|e| json!({"error":format!("{e:#}")})));
                    }
                }
                Ok(false)
            };
            tokio::select! {
                biased;
                _=run.stop.notified()=>bail!("test run stopped"),
                _=super::ui::interrupted(run.options)=>bail!("test run interrupted"),
                _=stop=>{
                    // Cancellation and global deadlines never extend
                    // execution. A blocked synchronous VM cannot receive
                    // an asynchronous handoff, so it too must stop here.
                    let watch = self.current.as_mut()
                        .filter(|c|!synchronous.get() && c.suspended.is_empty() && !run.stopped())
                        .and_then(|c|c.watch.take()).context("test or step timed out")?;
                    ensure!(script.retire_body(), "test or step timed out");
                    let case=self.current.as_mut().unwrap();
                    let issue=json!({"message":case.timeout_message()});
                    case.awaiting_cleanup=true;
                    case.expired=Some(issue.clone());
                    // Bound a non-yielding VM before it can acknowledge.
                    // The actual teardown installs its own fresh slot.
                    case.timer=TimeSlot::new(1000,Some("Timeout handoff".into()));
                    self.interrupt_steps(Instant::now(),"timedOut",&issue).await;
                    // A cooperative browser command can be parked on a
                    // callback ticket even after the waiting VM has gone.
                    tokio::time::timeout(Duration::from_secs(1),
                        Box::pin(pool.interrupt_body(owner,script.browser_run)))
                        .await.context("test or step timed out")??;
                    let _=watch.send(Ok(issue));
                },
                result=next=>if result?{return Ok(())}
            }
            if self.current.is_some() {
                idle = Instant::now() + Duration::from_secs(30)
            }
        }
    }
    async fn execute(mut self, host: &Host) -> Result<(Vec<Value>, usize)> {
        let pool = &host.pool;
        let owner = &host.owner;
        let ids = self.cases.iter().map(Case::id).collect::<Vec<_>>();
        let program = self
            .group
            .code
            .script(json!({"ids":ids,"env":self.run.options.environment}), "")?;
        let result = Box::pin(self.drive(pool, owner, program)).await;
        // Freeze durations before waiting for browser shutdown.
        let stopped = Instant::now();
        pool.release_all(owner).await;
        let closed = Box::pin(pool.close(owner)).await;
        if let Err(error) = result.and(closed) {
            // A deadline also interrupts a browser call or a non-yielding
            // script. A new interpreter handles any remaining tests.
            let mut message = format!("{error:#}");
            let status = if self.run.stopped() {
                "interrupted"
            } else if message == "test or step timed out" {
                if let Some(case) = &self.current {
                    message = case.timeout_message();
                }
                "timedOut"
            } else {
                "failed"
            };
            let issue = json!({"message":message});
            if self.current.is_some() {
                self.interrupt_steps(stopped, status, &issue).await;
                let mut errors = Vec::new();
                if let Some(first) = self.current.as_mut().and_then(|case| case.expired.take()) {
                    errors.push(first);
                }
                errors.push(issue);
                self.finish(json!({"status":status,"expectedStatus":"passed","errors":errors}))?;
                self.publish_last().await;
            } else if let Some(last) = self.rows.last_mut() {
                last["status"] = json!(status);
                last["expectedStatus"] = json!("passed");
                last["errors"] = json!([issue]);
            } else {
                self.rows.push(json!({"status":status,"expectedStatus":"passed","errors":[issue],"workerIndex":self.index,
                    "parallelIndex":self.slot,"retry":self.retry,"duration":0}));
                self.publish_last().await;
            }
        }
        ensure!(!self.rows.is_empty(), "worker returned no results");
        Ok((self.rows, self.blocked))
    }
}

// Workers and global hooks have the same browser authority. Snapshot
// names are mapped by the worker before dispatch and unavailable to hooks.
pub(super) async fn browser(
    options: &Options,
    pool: &Pool,
    owner: &Controller,
    p: Value,
) -> Result<Value> {
    let bytes = command::return_contents(&p);
    let value = pool
        .workspace_call(&options.home, owner, Some(&options.root), p)
        .await?;
    ensure!(
        command::within_result_limit(&value, bytes),
        "narrow the result of the browser command"
    );
    Ok(value)
}

pub(super) fn outcome(attempts: &[Value]) -> &'static str {
    let Some(last) = attempts.last() else {
        return "skipped";
    };
    if matches!(last["status"].as_str(), Some("skipped" | "interrupted")) {
        return "skipped";
    }
    if unexpected(last) {
        return "unexpected";
    }
    if attempts.iter().any(unexpected) {
        "flaky"
    } else {
        "expected"
    }
}

fn describe(group: &Group, attempts: Vec<Vec<Value>>) -> Vec<Value> {
    group
        .cases
        .iter()
        .zip(attempts)
        .map(|(case, mut rows)| {
            let mut item = group.describe(case);
            // A successful retry keeps the previous failure's limit.
            // Persist it per attempt so blob replay and live reporters
            // observe the same changes when an error changes.
            if case.retries.conditional() {
                for row in &mut rows {
                    if let Some(limit) = row.get("retries") {
                        item["retries"] = limit.clone();
                    } else {
                        row["retries"] = item["retries"].clone();
                    }
                }
            }
            item["outcome"] = json!(outcome(&rows));
            item["results"] = Value::Array(rows);
            item
        })
        .collect()
}

// Each queued retry covers exactly the failing case, or its complete
// serial suite. Indices refer to the immutable, filtered file group so
// a retry can never change the order or identity of the final report.
#[derive(Clone, Copy)]
struct Job {
    group: usize,
    start: usize,
    end: usize,
    retry: usize,
}

struct Batch {
    rows: Vec<Vec<Value>>,
    later: Vec<Job>,
}

// Isolated retries can reuse one idle worker across files in the same
// project. Each file still uses a fresh interpreter and closes its
// browser state. A failure permanently retires this worker identity.
struct Host {
    index: usize,
    project: usize,
    owner: Controller,
    pool: Pool,
}

async fn execute(run: &Run<'_>, group: &Group, slot: usize, job: Job) -> Result<Batch> {
    let cases = &group.cases[job.start..job.end];
    let mut attempts = vec![vec![]; cases.len()];
    let mut later = Vec::new();
    let mut offset = 0;
    let mut retry = job.retry;
    let strategy = run.options.retry_strategy;
    let isolated = strategy == RetryStrategy::Isolated && job.retry > 0;
    while offset < cases.len() && !run.stopped() {
        if cases[offset].skip().is_some() {
            let row =
                json!({"status":"skipped","expectedStatus":"skipped","retry":retry,"duration":0});
            if super::report::terminal::enabled(run.options) {
                super::report::terminal::attempt(
                    run.options,
                    &group.describe(&cases[offset]),
                    &row,
                );
            }
            if let Some(tx) = &run.stream {
                let _ = tx
                    .send(json!({"event":"finish","id":cases[offset].key,"row":row}))
                    .await;
            }
            attempts[offset].push(row);
            offset += 1;
            continue;
        }
        let host = if isolated {
            run.isolated.borrow_mut().take()
        } else {
            None
        }
        .filter(|h| h.project == group.project)
        .unwrap_or_else(|| {
            let index = run.next.get();
            run.next.set(index + 1);
            Host {
                index,
                project: group.project,
                pool: Pool::default(),
                owner: Controller::new("test", &uuid::Uuid::new_v4().to_string()),
            }
        });
        let worker = Worker {
            run,
            group,
            cases: &cases[offset..],
            index: host.index,
            slot,
            retry,
            current: None,
            rows: vec![],
            blocked: 0,
        };
        let (rows, blocked) = Box::pin(worker.execute(&host)).await?;
        let failed = rows.last().is_some_and(unexpected);
        for row in rows {
            attempts[offset].push(row);
            offset += 1;
        }
        if !failed || run.stopped() {
            if isolated && !failed {
                *run.isolated.borrow_mut() = Some(host)
            }
            continue;
        }
        let failure = offset - 1;
        let case = &cases[failure];
        let row = attempts[failure].last().unwrap();
        retry = row["retry"].as_u64().unwrap_or(0) as usize;
        let serial = case.serial();
        let mut first = failure;
        if serial.is_some() {
            while first > 0 && cases[first - 1].serial() == serial {
                first -= 1
            }
            while offset < cases.len() && cases[offset].serial() == serial {
                offset += 1
            }
        }
        // Nested serial groups and setup failures may overlap. Both
        // bounds refer to the original selection, before retry filtering.
        offset = offset.max(failure + 1 + blocked);
        if retry >= case.retries.limit(row) || row["snapshotReview"] == true {
            run.failure();
        } else if strategy == RetryStrategy::Immediate {
            offset = first;
            retry += 1;
            continue;
        } else {
            // Keep unattempted cases in their original position, before
            // any retries. A further failure appends another round.
            later.push(Job {
                group: job.group,
                start: job.start + first,
                end: job.start + offset,
                retry: retry + 1,
            });
        }
        retry = 0;
    }
    Ok(Batch {
        rows: attempts,
        later,
    })
}

pub(super) async fn run(
    options: &Options,
    groups: Vec<Group>,
    start: Instant,
    blocked: bool,
    stream: super::reporter::Stream,
) -> Result<Results> {
    let run = Run {
        options,
        stream,
        base: options
            .output
            .join(uuid::Uuid::new_v4().simple().to_string()),
        temporary: RefCell::default(),
        next: Cell::new(0),
        isolated: RefCell::default(),
        failures: Cell::new(0),
        stop: Notify::new(),
        global: deadline(start, options.global_timeout),
        timed_out: Cell::new(false),
        revisions: RefCell::default(),
    };
    let mut pending = VecDeque::new();
    let mut history = Vec::new();
    let mut results = BTreeMap::new();
    let mut available = (0..options.workers).collect::<BTreeSet<_>>();
    let mut active = vec![0usize; options.projects.len()];
    let mut remaining = active.clone();
    let mut failed = vec![false; active.len()];
    let mut outstanding = vec![1usize; groups.len()];
    for (index, group) in groups.iter().enumerate() {
        remaining[group.project] += 1;
        history.push(vec![vec![]; group.cases.len()]);
        pending.push_back(Job {
            group: index,
            start: 0,
            end: group.cases.len(),
            retry: 0,
        });
    }
    let mut running = FuturesUnordered::new();
    // A group starts only after every requested resource is free.
    // Waiting here consumes neither a worker slot nor a test timeout.
    // Names span projects, but only within this runner invocation.
    const EXCLUSIVE: &str = "-exclusive-";
    let locks = groups.iter().map(Group::locks).collect::<Vec<_>>();
    let mut held = BTreeSet::<&str>::new();
    let isolated = |job: &Job| options.retry_strategy == RetryStrategy::Isolated && job.retry != 0;
    // Allocate actual free slots rather than deriving indices from queue
    // positions. Two overlapping groups can never share a parallelIndex.
    while !pending.is_empty() || !running.is_empty() {
        while !available.is_empty() && !held.contains(EXCLUSIVE) {
            let Some(position) = pending.iter().position(|job| {
                let idx = job.group;
                let id = groups[idx].project;
                let project = &options.projects[id];
                active[id] < project.workers
                    && (running.is_empty() || !isolated(job) && !locks[idx].contains(EXCLUSIVE))
                    && held.is_disjoint(&locks[idx])
                    && project.dependencies.iter().all(|&dep| remaining[dep] == 0)
            }) else {
                break;
            };
            let job = pending.remove(position).unwrap();
            let index = job.group;
            let group = &groups[index];
            let id = group.project;
            let project = &options.projects[id];
            if blocked
                || run.stopped()
                || !project.teardown && project.dependencies.iter().any(|&dep| failed[dep])
            {
                failed[id] = true;
                outstanding[index] -= 1;
                if outstanding[index] == 0 {
                    remaining[id] -= 1;
                    results.insert(index, describe(group, std::mem::take(&mut history[index])));
                }
                continue;
            }
            held.extend(locks[index].iter().copied());
            if isolated(&job) {
                held.insert(EXCLUSIVE);
            }
            let slot = available.pop_first().unwrap();
            active[id] += 1;
            let shared = &run;
            running.push(async move { (job, slot, execute(shared, group, slot, job).await) });
        }
        if running.is_empty() {
            ensure!(pending.is_empty(), "circular project execution order");
            break;
        }
        let (job, slot, output) = running.next().await.unwrap();
        let output = output?;
        let index = job.group;
        let id = groups[index].project;
        available.insert(slot);
        for name in &locks[index] {
            held.remove(name);
        }
        if isolated(&job) {
            held.remove(EXCLUSIVE);
        }
        active[id] -= 1;
        for (target, rows) in history[index][job.start..job.end]
            .iter_mut()
            .zip(output.rows)
        {
            target.extend(rows)
        }
        // Downstream projects must wait for the final outcome of every
        // retry. A recovered attempt only blocks when failOnFlakyTests applies.
        outstanding[index] = outstanding[index] - 1 + output.later.len();
        pending.extend(output.later);
        if outstanding[index] != 0 {
            continue;
        }
        let output = describe(&groups[index], std::mem::take(&mut history[index]));
        super::report::terminal::dots(options, &output);
        remaining[id] -= 1;
        failed[id] |= output.iter().any(|row| {
            row["outcome"] == "unexpected" || options.fail_flaky && row["outcome"] == "flaky"
        });
        results.insert(index, output);
    }

    drop(running);
    Ok(Results {
        revisions: run.revisions.into_inner(),
        base: run.base,
        temporary: run.temporary.into_inner(),
        tests: results.into_values().flatten().collect(),
        timed_out: run.timed_out.get(),
        errors: vec![],
    })
}
