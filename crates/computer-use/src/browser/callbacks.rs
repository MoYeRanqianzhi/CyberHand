//! Browser commands can suspend on a request that only the script can
//! answer. Park the original Rust future and return a one-use ticket to
//! the interpreter. The next step resumes that same future, so input and
//! navigation are never replayed. No detached command runs between steps.
use super::{Browser, actions::text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{collections::BTreeMap, future::Future, pin::Pin};
use tokio::sync::Notify;
use uuid::Uuid;

pub(super) fn run_id(p: &Value) -> Result<Uuid> {
    Uuid::parse_str(text(p, "_script")?).context("invalid browser callback owner")
}

// A check is a rendezvous at a safe retry point. Each command owns
// its pair of signals. A nested click in the handler runs on a fresh
// view, so it cannot wake the outer action or re-enter the same handler.
#[derive(Default)]
pub(super) struct LocatorChecks {
    pub(super) requested: Notify,
    pub(super) resume: Notify,
    retired: AtomicBool,
}

impl Browser {
    pub(super) async fn check_locators(&self) {
        if let Some(checks) = &self.locator_checks
            && !checks.retired.load(Ordering::Acquire)
        {
            checks.requested.notify_one();
            checks.resume.notified().await;
        }
    }
}

struct Pending {
    run: Uuid,
    input_tab: Option<String>,
    // Aborting one raw protocol call cannot retire sibling sessions,
    // routes or locators owned by the same script.
    cdp: bool,
    // A timer handoff has no unanswered callback to unwind.
    yielded: bool,
    // Only prompts that opened during this action on its own page
    // can interrupt it. A pre-existing prompt may belong to the user.
    dialogs: Option<(String, u64)>,
    yield_after: Option<std::time::Duration>,
    checks: Option<Arc<LocatorChecks>>,
    checking: bool,
    frame: Option<Uuid>,
    browser: String,
    future: Pin<Box<dyn Future<Output = Result<Value>> + Send>>,
}

/// Pending page operations for one browser. The host must call
/// [Self::release] when a script stops or its channel is disconnected.
#[derive(Default)]
pub struct ScriptCommands {
    pending: BTreeMap<Uuid, Pending>,
    // A global host stop also covers completed commands with live
    // handles. Other channel clients share the wire but have separate
    // lifetimes and must keep their own callbacks and handles.
    runs: std::collections::BTreeSet<Uuid>,
}

impl ScriptCommands {
    /// Cancel pending gestures before returning one page to a person.
    /// Dropping the future releases a half-finished click or chord.
    /// Evaluations, network requests and sibling pages keep their waits.
    pub fn interrupt_input(&mut self, browser: &Browser, tab: &str) {
        self.cancel_where(browser, |work| work.input_tab.as_deref() == Some(tab));
    }

    /// Discard an interrupted operation without losing the contexts or
    /// element handles needed by teardown. An unanswered page callback
    /// requires the same full unwind as abandoning that operation.
    pub fn interrupt_run(&mut self, browser: &Browser, run: Uuid) {
        if self.pending.values().any(|p| {
            p.browser == browser.id() && p.run == run && !p.checking && !p.cdp && !p.yielded
        }) {
            self.release(browser, Some(run));
            return;
        }
        self.cancel_where(browser, |p| p.run == run);
        let mut effects = Vec::new();
        browser.wire.state(|s| {
            for target in &mut s.targets {
                target
                    .input
                    .release(&target.session, browser.id(), true, Some(run), &mut effects);
            }
        });
        browser.wire.release_all(effects);
    }

    fn cancel_where(&mut self, browser: &Browser, cancel: impl Fn(&Pending) -> bool) {
        self.pending.retain(|_, work| {
            if work.browser != browser.id() || !cancel(work) {
                return true;
            }
            if let Some(frame) = work.frame {
                browser.wire.state(|s| {
                    for t in &mut s.targets {
                        t.frame_done(frame)
                    }
                });
            }
            false
        });
    }

    /// Stop all suspended actions for the specified run, or all scripts
    /// if the entire controller is being retired. Leave static rules alone.
    pub fn release(&mut self, browser: &Browser, run: Option<Uuid>) {
        if let Some(id) = run {
            self.runs.remove(&id);
        } else if browser.is_bound() {
            for id in std::mem::take(&mut self.runs) {
                self.release(browser, Some(id));
            }
            return;
        } else {
            self.runs.clear();
        }
        self.pending
            .retain(|_, p| run.is_some_and(|id| p.run != id));
        let (effects, wake) = browser.wire.state(|s| {
            for defaults in s.defaults.values_mut() {
                defaults.routes.release("", run);
            }
            let mut cleanup = s.release_bindings(run);
            let wake = browser.guest && run.is_some_and(|id| s.detach_routes(id, &mut cleanup));
            cleanup.extend(s.sessions.release(run));
            s.traces.retain(|_, trace| trace.retain(run));
            s.hars.release(run);
            cleanup.extend(s.targets.iter_mut().flat_map(|t| {
                let mut effects = t.routes.release(&t.session, run);
                t.input
                    .release(&t.session, browser.id(), true, run, &mut effects);
                if t.dialog_owner
                    .is_some_and(|owner| run.is_none_or(|id| id == owner))
                    && let Some(dialog) = &t.dialog
                {
                    effects.push((
                        t.session.clone(),
                        "Page.handleJavaScriptDialog",
                        json!({"accept":dialog["type"]=="beforeunload"}),
                    ));
                    t.dialog_owner = None;
                }
                t.cancel_video(run, &mut effects);
                t.coverage.release(&t.session, run, &mut effects);
                effects.extend(t.handles.release(&t.session, run));
                effects
            }));
            (cleanup, wake)
        });
        browser.wire.release_all(effects);
        if wake {
            browser.wire.wake();
        }
    }

    /// Service an operation for a script. The embedding host supplies a
    /// run identity. A callback reply always names the same browser.
    pub async fn execute(&mut self, browser: &mut Browser, p: Value) -> Result<Value> {
        let action = text(&p, "action")?;
        let run = run_id(&p)?;
        self.runs.insert(run);
        let mut work = if matches!(action, "resume-operation" | "abandon-operation") {
            let id = Uuid::parse_str(text(&p, "continuation")?)?;
            ensure!(
                self.pending
                    .get(&id)
                    .is_some_and(|w| w.run == run && w.browser == browser.id),
                "expired browser continuation"
            );
            let mut work = self.pending.remove(&id).unwrap();
            if let Some(id) = work.frame.take() {
                browser.wire.state(|s| {
                    for t in &mut s.targets {
                        t.frame_done(id)
                    }
                });
            }
            if action == "abandon-operation" {
                // A locator check and a cancelled CDP call have no
                // outstanding route to answer. Drop only that operation
                // and keep sibling actions, bindings and handles alive.
                if !work.checking && !work.cdp && !work.yielded {
                    self.release(browser, Some(run));
                }
                return Ok(json!({"browserId":browser.id,"result":null}));
            }
            work.yielded = false;
            if work.checking {
                let checks = work.checks.as_ref().unwrap();
                if p["_locatorChecks"] != true {
                    checks.retired.store(true, Ordering::Release);
                }
                checks.resume.notify_one();
                work.checking = false;
            }
            work
        } else {
            // Only page operations can be suspended. Context and target
            // ownership always stays with the real browser.
            // A sibling promise may resolve a predicate, advance the
            // page clock or abort an evaluation. Yield even when the
            // renderer has no event to report and its clock is real.
            // Picking waits on trusted page input. A sibling promise
            // must still be able to cancel it, close the page or select.
            let cooperative = action == "pick-locator"
                || p["_cdp"] == true
                || action == "cdp-send"
                || p["_cooperative"] == true;
            if (p["_callbacks"] != true && !cooperative)
                || matches!(
                    action,
                    "context-new"
                        | "context-close"
                        | "tab-new"
                        | "tab-select"
                        | "tab-close"
                        | "route-answer"
                        | "recording-start"
                        | "recording-read"
                        | "recording-stop"
                        | "show-recorder"
                        | "close-recorder"
                        | "cdp-events"
                        | "cdp-new"
                        | "cdp-detach"
                        | "cdp-tracing-start"
                        | "cdp-tracing-stop"
                        | "cdp-tracing-read"
                        | "binding-answer"
                        | "expose-binding"
                        | "route-websocket"
                        | "video-start"
                        // The host commits the chosen file on this reply.
                        // Deliver any queued callback separately beforehand.
                        | "video-drain"
                        | "video-stop"
                        | "har-start"
                        | "har-stop"
                        | "page-video-save"
                        | "page-video-delete"
                        | "page-video-path"
                        | "remove-init-script"
                        | "unroute"
                        | "route"
                )
            {
                return browser.execute(p).await;
            }
            ensure!(
                self.pending.len() < 32,
                "too many suspended page operations"
            );
            let checks = (p["_locatorChecks"] == true && p["force"] != true)
                .then(|| Arc::new(LocatorChecks::default()));
            let mut view = browser.view();
            view.locator_checks = checks.clone();
            Pending {
                run,
                input_tab: super::actions::uses_input(action)
                    .then(|| p["tab"].as_str().unwrap_or(&browser.selected).to_owned()),
                cdp: action == "cdp-send",
                yielded: false,
                dialogs: (p["_dialogs"] == true).then(|| {
                    (
                        p["tab"].as_str().unwrap_or(&browser.selected).to_owned(),
                        browser.wire.state(|s| s.sequence),
                    )
                }),
                // A human may keep the picker open for minutes. Bound
                // continuation traffic while still letting a click or
                // cancellation from the same interpreter get through.
                yield_after: cooperative.then(|| {
                    std::time::Duration::from_millis(if action == "pick-locator" {
                        125
                    } else {
                        20
                    })
                }),
                checks,
                checking: false,
                frame: None,
                browser: browser.id.clone(),
                future: Box::pin(async move { view.execute(p).await }),
            }
        };
        tokio::select! {
            biased;
            // alert/confirm/prompt can block Runtime.evaluate itself.
            // Pause that future, deliver the prompt exactly once and
            // resume it after the handler. Other tabs stay independent.
            dialog=async {
                let Some((tab,after))=&work.dialogs else {return std::future::pending().await};
                browser.wire.wait(|s| {
                    let t=s.targets.iter().find(|t|t.info.id==*tab && t.dialog_owner.is_none())?;
                    let dialog=t.dialog.as_ref()?;
                    (dialog["identifier"].as_u64()?>*after).then(||(tab.clone(),dialog.clone()))
                }).await
            }=>{
                let (tab,dialog)=dialog?;
                let claimed=browser.wire.state(|s|{
                    let Some(t)=s.targets.iter_mut().find(|t|t.info.id==tab && t.dialog.as_ref()==Some(&dialog)) else{return false};
                    t.dialog_owner=Some(run);
                    true
                });
                let key=Uuid::new_v4();
                // An explicit waitForEvent consumer may answer the
                // prompt from a different promise in this same script.
                if claimed {
                    work.yield_after=Some(std::time::Duration::from_millis(20));
                }
                self.pending.insert(key,work);
                let mut reply=json!({"browserId":browser.id,"tab":tab,"continuation":key.to_string()});
                if claimed{
                    reply["callback"]=json!({"kind":"dialog","tab":tab,"dialog":dialog});
                }
                Ok(reply)
            }
            ready=browser.wire.wait(|s|(s.calls.waiting(run) || s.targets.iter().any(|t|t.routes.waiting(run))).then_some(()))=>{
                ready?;
                let mut task=browser.wire.state(|s|s.calls.take(run).or_else(||s.targets.iter_mut().find_map(|t|{
                    let mut task=t.routes.take(run,&t.info.id)?;
                    // The first fetch can race the registration event.
                    // Its worker identity travels with the route so that
                    // observing a request never invents a page.
                    if t.info.kind=="service_worker"{
                        task["serviceWorker"]=json!(t.info);
                    }
                    Some(task)
                }))).context("paused browser callback disappeared")?;
                if task.get("serviceWorker").is_none() && let Some(tab)=task["tab"].as_str(){
                    task["realms"]=browser.realm_data(tab);
                }
                let key=Uuid::new_v4();
                self.pending.insert(key,work);
                Ok(json!({"browserId":browser.id,"tab":task["tab"],"callback":task,"continuation":key.to_string()}))
            }
            result=&mut work.future=>result,
            _=async {
                match &work.checks {
                    Some(checks)=>checks.requested.notified().await,
                    None=>std::future::pending().await,
                }
            }=>{
                let key=Uuid::new_v4();
                work.checking=true;
                self.pending.insert(key,work);
                Ok(json!({"browserId":browser.id,"locatorCheck":true,"continuation":key.to_string()}))
            }
            _=tokio::time::sleep(work.yield_after.unwrap_or_default()), if work.yield_after.is_some()=>{
                work.yielded=true;
                let key=Uuid::new_v4();
                self.pending.insert(key,work);
                Ok(json!({"browserId":browser.id,"continuation":key.to_string()}))
            }
            ready=browser.wire.wait(|s|s.targets.iter().any(|t|t.frame_waiting(run)).then_some(()))=>{
                ready?;
                let (id,task)=browser.wire.state(|s|s.targets.iter_mut().find_map(|t|t.take_frame(run))).context("screencast was stopped")?;
                let key=Uuid::new_v4();
                work.frame=Some(id);
                self.pending.insert(key,work);
                Ok(json!({"browserId":browser.id,"tab":task["tab"],"callback":task,"continuation":key.to_string()}))
            }
        }
    }
}
