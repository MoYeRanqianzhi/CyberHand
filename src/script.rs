//! A script owns only data and promises. The host installs a fixed list of
//! operations for this invocation and services their requests on its own
//! thread. No desktop lease, model client or filesystem handle enters JS.
pub(crate) mod library;

use anyhow::{Result, anyhow, ensure};
use psychoscript::{HostFunction, HostValue, Limits, ProgramOptions, Returned, Runtime};
use serde_json::{Value, json};
use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot};

/// Parse patterns and candidate URLs with the same WHATWG component
/// rules. The resulting regular expressions and named groups live in
/// the interpreter heap, so no host-side pattern registry outlives a run.
fn url_pattern_parts(input: &str) -> Result<Value> {
    use urlpattern::{RegexSyntax, UrlPatternOptions, quirks};
    ensure!(
        input.len() <= SOURCE_BYTES,
        "URLPattern input exceeds 128 KiB"
    );
    let (value, base, options): (quirks::StringOrInit<'_>, Option<String>, Option<bool>) =
        serde_json::from_str(input)?;
    if let Some(ignore_case) = options {
        let init = quirks::process_construct_pattern_input(value, base.as_deref())?;
        let parsed = quirks::parse_pattern::<quirks::EcmaRegexp>(
            init,
            UrlPatternOptions {
                regex_syntax: RegexSyntax::EcmaScript,
                ignore_case,
            },
        )?;
        Ok(serde_json::to_value(parsed)?)
    } else {
        let Some((candidate, _)) = quirks::process_match_input(value, base.as_deref())? else {
            return Ok(Value::Null);
        };
        Ok(serde_json::to_value(quirks::parse_match_input(candidate))?)
    }
}

pub(crate) const SOURCE_BYTES: usize = 128 << 10;
const CALLS: usize = 4096;
pub(crate) const PENDING: usize = 64;
const WORKFLOW: &str = include_str!("workflow.js");
const FULL_CONFIG: &str = include_str!("cli/testing/config.js");
const SUITE: &str = concat!(
    include_str!("cli/testing/suite.js"),
    "\n",
    include_str!("cli/testing/fixtures.js"),
);
const SUITE_PRELUDE: &str = "const process={env:args.env??{}};const __chTestAPI=__chSuite({browser,request,chromium,firefox,webkit,_electron,_android,expect,selectors,devices,errors},__chBrowserDefaults);const {test,mergeTests,mergeExpects,defineConfig,console}=__chTestAPI;";
const LOCATOR_TEXT: &str = cyberhand_computer_use::browser::Locator::JAVASCRIPT_FORMATTER;
const ARIA_MATCHER: &str = cyberhand_computer_use::browser::AriaOptions::JAVASCRIPT_MATCHER;
const RESOURCES: &str = include_str!("resources.js");
const BROWSER: &str = concat!(
    include_str!("browser/api.js"),
    "\n",
    include_str!("browser/cdp.js"),
    "\n",
    include_str!("browser/electron.js"),
    "\n",
    include_str!("browser/android.js"),
    "\n",
    include_str!("browser/debug.js"),
    "\n",
    include_str!("browser/expect.js"),
    "\n",
    include_str!("browser/snapshots.js"),
    "\n",
    include_str!("browser/events.js"),
    "\n",
    include_str!("browser/request.js"),
    "\n",
    include_str!("browser/handles.js"),
    "\n",
    include_str!("browser/realm.js"),
    "\n",
    include_str!("browser/websocket.js"),
);
const PRELUDE: &str = "const URLPattern=__chURLPatternType();const {Blob,File,FormData,multipart:__chMultipart}=__chFormTypes();const __chBrowserDefaults={};const __chTransports=new Set();const {browser,page,request,chromium,firefox,webkit,_electron,_android,expect,selectors,devices,errors}=__browserAPI(tools.browser,__chDelay,__chBrowserDefaults);const {AbortController,AbortSignal,setTimeout,clearTimeout}=__chAbortTypes();";

/// Workflow identity is captured in Rust closures, never read from JS
/// arguments. A retained method cannot reopen a finished group.
#[derive(Default)]
pub(crate) struct Scope {
    closed: AtomicBool,
    wake: tokio::sync::Notify,
    pending: AtomicUsize,
    pub browser: std::sync::OnceLock<crate::browser::host::Client>,
}

impl Scope {
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

pub(crate) type Reply = oneshot::Sender<Result<Value, Value>>;

/// The name is captured at registration. Arguments can never select a
/// hidden operation, even if a script reassigns a property of `tools`.
pub(crate) struct Call {
    pub name: &'static str,
    pub args: Value,
    pub scope: Option<Arc<Scope>>,
    pub reply: Reply,
}

pub(crate) enum Event {
    Call(Call),
    Done(Result<Value>),
}

/// Lines in the generated test program retain their original newlines.
/// Rewritten bindings also record column boundaries in UTF-16 units,
/// matching the interpreter. Only the host supplies these mappings.
#[derive(Default)]
pub(crate) struct Source {
    pub file: String,
    pub first: u32,
    pub text: String,
    pub columns: Vec<(u32, u32, u32)>,
    // The module linker edits generated columns. Only after reversing
    // those edits can the compiler's source map recover TypeScript sites.
    pub mappings: Vec<(u32, u32, u32, u32)>,
    // Original byte ranges of step expressions in a test module. Unlike
    // execution order these still identify nesting after an await.
    pub steps: Vec<(u32, u32)>,
}

impl Source {
    // The VM reports one-based UTF-16 columns, while the parser stores
    // byte offsets in the original source, including non-BMP characters.
    pub(crate) fn offset(&self, site: &Value) -> Option<usize> {
        let text = &self.text;
        let line = site["line"].as_u64()?.checked_sub(1)? as usize;
        let mut column = site["column"].as_u64()?.checked_sub(1)? as usize;
        let start = if line == 0 {
            0
        } else {
            text.match_indices('\n').nth(line - 1)?.0 + 1
        };
        for (at, ch) in text[start..].char_indices() {
            if column == 0 {
                return Some(start + at);
            }
            if ch == '\n' {
                break;
            }
            column = column.checked_sub(ch.len_utf16())?;
        }
        None
    }

    pub(crate) fn locate(sources: &[Self], line: u32, column: u32) -> (&Self, u32, u32) {
        // The browser prelude occupies the first line. Ordinary run
        // scripts use one source starting at line one with no rewrites.
        let line = line.saturating_sub(1);
        let index = sources
            .partition_point(|s| s.first <= line)
            .saturating_sub(1);
        let source = &sources[index];
        let line = line.saturating_sub(source.first - 1);
        let n = source
            .columns
            .partition_point(|&(l, c, _)| (l, c) <= (line, column));
        let mut column = column;
        if n > 0 {
            let (l, from, to) = source.columns[n - 1];
            if l == line {
                column = to.saturating_add(column - from);
            }
        }
        let n = source
            .mappings
            .partition_point(|&(l, c, _, _)| (l, c) <= (line, column));
        if n > 0 {
            let (l, _, original, offset) = source.mappings[n - 1];
            if l == line {
                return (source, original, offset);
            }
        }
        (source, line, column)
    }
}

/// Count a promise when created, including those the program discards
/// before its first await. A dropped response cannot turn a partial
/// operation into a successful script receipt.
#[derive(Default)]
struct Budget {
    browser_run: uuid::Uuid,
    sources: Arc<[Source]>,
    calls: AtomicUsize,
    // A timed-out test retires the worker after its cleanup. Counters
    // for incomplete calls must not consume the cleanup's own capacity.
    cleanup: AtomicBool,
    phases: [Pending; 2],
    workflows: AtomicUsize,
    transfers: AtomicUsize,
}

#[derive(Default)]
struct Pending {
    calls: AtomicUsize,
    deadlines: AtomicUsize,
}

impl Budget {
    fn phase(&self) -> usize {
        usize::from(self.cleanup.load(Ordering::Acquire))
    }
}

// A large request body or in-memory fixture can cross the browser
// boundary without raising the limit for scripts, selectors, endpoints
// or other tools. Leave room for the host envelope in a 16 MiB IPC frame.
const BROWSER_BYTES: usize = 12 << 20;
const IN_FLIGHT_BYTES: usize = 24 << 20;

fn browser_data(args: &mut Value) -> bool {
    // Only protocol replies can use the large transfer allowance while
    // resuming a transport. Preserve the ordinary cap for all its options.
    if args["_cdpTurn"]["messages"].is_array() {
        let batch = args["_cdpTurn"]["messages"].take();
        let fits = args.to_string().len() <= SOURCE_BYTES;
        args["_cdpTurn"]["messages"] = batch;
        if fits {
            return true;
        }
    }
    let (nested, fields): (bool, &[&str]) = match args["action"].as_str() {
        Some("api-fetch") => (
            true,
            &["data", "dataBase64", "jsonData", "form", "multipart"],
        ),
        Some("api-new" | "context-new") => (true, &["clientCertificates", "storageState"]),
        Some("open") => (false, &["clientCertificates", "storageState"]),
        Some("route-answer") => (
            true,
            &["body", "bodyBase64", "json", "postData", "postDataBase64"],
        ),
        Some("upload" | "drop") => (false, &["payloads"]),
        Some("android-push" | "android-install" | "android-write") => (false, &["base64"]),
        Some("expect-screenshot") => (false, &["expected"]),
        Some("set-content") => (false, &["html"]),
        Some("add-script" | "add-style") => (false, &["content"]),
        Some("state-load") => (false, &["state"]),
        Some("route-from-har") => (false, &["har"]),
        _ => return false,
    };
    // Measure the remaining metadata with the same JSON escaping as the
    // wire. Restore in place to preserve property order in the body.
    let mut saved = Vec::new();
    for field in fields {
        let group = if nested {
            &mut args["options"]
        } else {
            &mut *args
        };
        if let Some(value) = group.get_mut(field) {
            saved.push((field, value.take()));
        }
    }
    let fits = !saved.is_empty() && args.to_string().len() <= SOURCE_BYTES;
    for (field, value) in saved {
        let group = if nested {
            &mut args["options"]
        } else {
            &mut *args
        };
        group[*field] = value;
    }
    fits
}

// A permit spans queueing, the host operation and its reply. Dropping
// a workflow or interrupting the interpreter also frees the reservation.
struct Transfer {
    budget: Arc<Budget>,
    bytes: usize,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.budget
            .transfers
            .fetch_sub(self.bytes, Ordering::Release);
    }
}

impl Budget {
    // A polling assertion can run before the first browser opens. Sleep
    // on the runtime timer without a desktop lease or an IPC round trip.
    // Dropping the interpreter drops the pending timer along with it.
    fn delay(
        self: &Arc<Self>,
        scope: Option<Arc<Scope>>,
        cancel: Option<Arc<tokio::sync::Notify>>,
        deadline: bool,
    ) -> HostValue {
        let budget = self.clone();
        HostFunction::new(move |args, _| {
            let ms = match args.as_slice() {
                // A callback may finish long before its deadline. Give
                // each race its own cancellable timer, with no shared
                // numeric identifiers that another workflow can guess.
                [] if cancel.is_none() => {
                    let signal = Arc::new(tokio::sync::Notify::new());
                    let wait = budget.delay(scope.clone(), Some(signal.clone()), deadline);
                    let stop = HostFunction::new(move |_, _| {
                        signal.notify_one();
                        HostValue::Undefined
                    });
                    return Returned::Now(Ok(HostValue::object([
                        ("wait", wait),
                        ("cancel", stop.into()),
                    ])));
                }
                [HostValue::Number(ms)] if (0.0..=300_000.0).contains(ms) => ms.ceil() as u64,
                _ => return Returned::Now(Err(HostValue::from("invalid polling delay"))),
            };
            // A deadline belongs to the interpreter. A completed script
            // must not have to wait for its unused AbortSignal to fire.
            // Keep the number of these passive timers bounded separately.
            let phase = budget.phase();
            let counter = if deadline {
                &budget.phases[phase].deadlines
            } else {
                &budget.phases[phase].calls
            };
            if counter.load(Ordering::Relaxed) >= PENDING {
                return Returned::Now(Err(HostValue::from("too many pending operations")));
            }
            let scope = scope.clone();
            if let Some(owner) = &scope {
                if owner.closed() {
                    return Returned::Now(Err(HostValue::from("workflow is closed")));
                }
                owner.pending.fetch_add(1, Ordering::Relaxed);
            }
            counter.fetch_add(1, Ordering::Relaxed);
            let budget = budget.clone();
            let cancel = cancel.clone();
            Returned::Pending(Box::pin(async move {
                let timer = async {
                    let sleep = tokio::time::sleep(std::time::Duration::from_millis(ms));
                    if let Some(cancel) = cancel {
                        tokio::select! { _=sleep=>{}, _=cancel.notified()=>{} }
                    } else {
                        sleep.await;
                    }
                };
                let cancelled = if let Some(owner) = scope {
                    // Register before testing the flag so that stop cannot
                    // land between the test and the first poll of the timer.
                    let wake = owner.wake.notified();
                    tokio::pin!(wake);
                    wake.as_mut().enable();
                    if !owner.closed() {
                        tokio::select! {_ = timer=>{}, _ = wake=>{}}
                    }
                    owner.pending.fetch_sub(1, Ordering::Release);
                    owner.closed()
                } else {
                    timer.await;
                    false
                };
                let counter = if deadline {
                    &budget.phases[phase].deadlines
                } else {
                    &budget.phases[phase].calls
                };
                counter.fetch_sub(1, Ordering::Release);
                // Neither success nor rejection may restart a timed-out
                // callback. Hold its continuation until the VM is dropped.
                if phase != budget.phase() {
                    return std::future::pending().await;
                }
                if cancelled {
                    Err(HostValue::from("workflow is closed"))
                } else {
                    Ok(HostValue::Undefined)
                }
            }))
        })
        .into()
    }

    fn function(
        self: &Arc<Self>,
        name: &'static str,
        tx: mpsc::Sender<Call>,
        scope: Option<Arc<Scope>>,
    ) -> HostValue {
        let budget = self.clone();
        HostFunction::new(move |args, call| {
            let fail =
                |message: &str| Returned::Now(Err(HostValue::from(format!("{name}: {message}"))));
            // Closing a group must work even if every tool slot is
            // occupied. Each open handle reserves one control message.
            let control = name == "close";
            let phase = budget.phase();
            if !control && budget.phases[phase].calls.load(Ordering::Relaxed) >= PENDING {
                return fail("at most 64 outstanding calls. Await earlier work first.");
            }
            let mut args = match args.as_slice() {
                [] => json!({}),
                [value @ HostValue::Object(_)] => value.to_json().expect("plain object"),
                _ => return fail("supply one argument object"),
            };
            // A reporter pull and the two synchronous records around an
            // action do not issue additional tools. The worker independently
            // bounds the step journal and validates every event sequence.
            let reporting = name == "report"
                || name == "testRunner"
                    && matches!(args["event"].as_str(), Some("step" | "stepEnd"));
            if !control && !reporting && budget.calls.fetch_add(1, Ordering::Relaxed) >= CALLS {
                return fail("4096 calls per script");
            }
            // The synchronous snapshot matcher suspends this interpreter
            // until the host answers. Only one such payload can be in
            // flight, so larger image bytes cannot fill the tool queue.
            // The test runner holds this one asynchronous reply while
            // the body runs. All other test control is synchronous.
            let watch = name == "testRunner" && args["event"] == "watchBody";
            let snapshot = (name == "browser" && args["action"] == "compare-snapshot")
                || (name == "pageHook" && args.get("base64").is_some());
            let mut transfer = None;
            if snapshot {
                let mut bytes = 0;
                for (key, v) in args.as_object().unwrap() {
                    if matches!(key.as_str(), "base64" | "previous" | "text")
                        && let Some(data) = v.as_str()
                    {
                        if data.len() > 16 << 20 {
                            return fail("snapshot input too large");
                        }
                    } else {
                        bytes += key.len() + v.to_string().len();
                    }
                }
                if bytes > SOURCE_BYTES {
                    return fail("snapshot options exceed 128 KiB");
                }
            } else {
                let bytes = args.to_string().len();
                if bytes > SOURCE_BYTES {
                    if name != "browser" || !browser_data(&mut args) {
                        return fail("arguments exceed 128 KiB");
                    }
                    if bytes > BROWSER_BYTES {
                        return fail("browser data exceeds 12 MiB");
                    }
                    if budget
                        .transfers
                        .try_update(Ordering::AcqRel, Ordering::Relaxed, |used| {
                            (used + bytes <= IN_FLIGHT_BYTES).then_some(used + bytes)
                        })
                        .is_err()
                    {
                        return fail("browser transfers exceed 24 MiB. Await earlier calls first.");
                    }
                    transfer = Some(Transfer {
                        budget: budget.clone(),
                        bytes,
                    });
                }
            }
            if name == "testRunner" && args["event"] == "performBegin" {
                // Capture the real call site before an observation suspends
                // the JS frame. A script cannot select a source range.
                let (line, column) = call.location().unwrap_or_default();
                let (source, line, column) = Source::locate(&budget.sources, line, column);
                args["_site"] = json!({"file":source.file,"line":line,"column":column});
            }
            if name == "browser" {
                // A callback is scoped to this interpreter, including
                // across local IPC calls. Never accept its owner from JS.
                args.as_object_mut().unwrap().remove("_script");
                args.as_object_mut().unwrap().remove("_source");
                // Call::location follows program_lines to the nearest user
                // frame. Never trust a filename, line or run ID from JS.
                let (line, column) = call.location().unwrap_or_default();
                let (source, line, column) = Source::locate(&budget.sources, line, column);
                args["_site"] = json!({"run":budget.browser_run.to_string(),
                    "file":source.file,"line":line,"column":column});
                if args["action"] == "tracing-start" && args["sources"] == true {
                    args["_source"] = json!(source.text);
                }
                let input = args["action"]
                    .as_str()
                    .is_some_and(cyberhand_computer_use::browser::uses_input);
                if args.as_object_mut().unwrap().remove("_yieldInput") == Some(Value::Bool(true))
                    && input
                {
                    args["_cooperative"] = Value::Bool(true);
                }
                if input
                    || args["action"].as_str().is_some_and(|v| {
                        v.starts_with("api-")
                            || v.starts_with("handle-")
                            || v.starts_with("cdp-")
                            || v.starts_with("debugger-")
                            || v.starts_with("tracing-")
                            || v.starts_with("video-")
                    })
                    || args["apiTracing"] == true
                    || args["_handles"] == true
                    || args["_callbacks"] == true
                    || args["_cdp"] == true
                    || args["handler"] == true
                    || matches!(
                        args["action"].as_str(),
                        Some(
                            "route-answer"
                                | "binding-answer"
                                | "expose-binding"
                                | "route-websocket"
                                | "unroute-websocket"
                                | "socket-answer"
                                | "socket-action"
                                | "recording-start"
                                | "recording-read"
                                | "recording-stop"
                                | "pick-locator"
                                | "cancel-pick-locator"
                                | "coverage-start"
                                | "coverage-stop"
                                | "har-start"
                                | "har-stop"
                                | "resume-operation"
                                | "abandon-operation"
                        )
                    )
                {
                    args["_script"] = json!(budget.browser_run.to_string());
                }
            }
            let mut abandoned = false;
            if let Some(scope) = &scope {
                // Close synchronously. A stop issued before yielding must
                // also exclude requests already waiting in the Rust queue.
                if scope.closed() {
                    return fail("workflow is closed");
                }
                if control {
                    scope.closed.store(true, Ordering::Release);
                    scope.wake.notify_waiters();
                    // A fully awaited callback owns no running or queued
                    // work. It can finish while another group's foreground
                    // call still borrows the host, even during a question.
                    abandoned = scope.pending.load(Ordering::Acquire) != 0;
                    if !abandoned && scope.browser.get().is_none() {
                        return Returned::Now(Ok(HostValue::Bool(false)));
                    }
                } else {
                    scope.pending.fetch_add(1, Ordering::Relaxed);
                }
            }
            // Enqueue in JS invocation order. Only the owning host can
            // dispatch, and it polls script completion before queued work.
            let (reply, rx) = oneshot::channel();
            if tx
                .try_send(Call {
                    name,
                    args,
                    reply,
                    scope: scope.clone(),
                })
                .is_err()
            {
                return Returned::Now(Err(HostValue::Interrupt));
            }
            let budget = budget.clone();
            let scope = scope.clone();
            if !control {
                budget.phases[phase].calls.fetch_add(1, Ordering::Relaxed);
            }
            let reply = async move {
                let receipt = rx.await;
                if !watch && phase != budget.phase() {
                    // Dropping an old browser request must not interrupt
                    // the cleanup VM or resume the abandoned JS branch.
                    return std::future::pending().await;
                }
                let receipt = receipt.map_err(|_| HostValue::Interrupt)?;
                drop(transfer);
                if control {
                    return Ok(HostValue::Bool(abandoned));
                }
                budget.phases[phase].calls.fetch_sub(1, Ordering::Relaxed);
                if let Some(scope) = scope {
                    scope.pending.fetch_sub(1, Ordering::Release);
                }
                receipt
                    .as_ref()
                    .map(HostValue::from_json)
                    .map_err(HostValue::from_json)
            };
            if snapshot || !watch && matches!(name, "testRunner" | "report") {
                Returned::Block(Box::pin(reply))
            } else {
                Returned::Pending(Box::pin(reply))
            }
        })
        .into()
    }

    fn methods(
        self: &Arc<Self>,
        tools: &[&'static str],
        tx: &mpsc::Sender<Call>,
        scope: Option<Arc<Scope>>,
    ) -> HostValue {
        HostValue::object(
            tools
                .iter()
                .map(|&name| (name, self.function(name, tx.clone(), scope.clone()))),
        )
    }

    fn workflows(
        self: &Arc<Self>,
        tools: Vec<&'static str>,
        tx: mpsc::Sender<Call>,
        slots: usize,
    ) -> HostValue {
        let budget = self.clone();
        HostFunction::new(move |_, _| {
            if budget.workflows.load(Ordering::Relaxed) >= PENDING {
                return Err(HostValue::from("Await or stop an earlier workflow first."));
            }
            budget.workflows.fetch_add(1, Ordering::Relaxed);
            let group = Arc::new(Scope::default());
            let shared = budget.clone();
            let claimed = AtomicBool::new(false);
            let finished = group.clone();
            // A callback may finish before the main body returns. Count
            // its handle until wait or stop actually receives the result.
            let claim = HostFunction::new(move |_, _| {
                if finished.closed() && !claimed.swap(true, Ordering::Relaxed) {
                    shared.workflows.fetch_sub(1, Ordering::Relaxed);
                }
                HostValue::Undefined
            });
            Ok(HostValue::object([
                ("tools", budget.methods(&tools, &tx, Some(group.clone()))),
                (
                    "agent",
                    budget.function("agent", tx.clone(), Some(group.clone())),
                ),
                ("delay", budget.delay(Some(group.clone()), None, false)),
                ("close", budget.function("close", tx.clone(), Some(group))),
                ("claim", claim.into()),
                // Leave capacity for independent calls and stop messages.
                // Rust still admits each agent against the shared limit.
                ("width", HostValue::from(slots.min(PENDING / 2) as f64)),
            ]))
        })
        .into()
    }
}

pub(crate) struct Script {
    // The host needs this identity even if cancellation drops the
    // interpreter before its first browser reply.
    pub browser_run: uuid::Uuid,
    rx: mpsc::Receiver<Call>,
    budget: Arc<Budget>,
    running: Pin<Box<dyn Future<Output = Result<Value>>>>,
}

impl Script {
    #[cfg(test)]
    pub fn new(code: String, args: Value, tools: Vec<&'static str>) -> Result<Self> {
        Self::with_workflows(code, args, tools, 0)
    }

    pub fn with_workflows(
        code: String,
        args: Value,
        tools: Vec<&'static str>,
        slots: usize,
    ) -> Result<Self> {
        Self::named(code, args, tools, slots, None)
    }

    pub fn named(
        code: String,
        args: Value,
        tools: Vec<&'static str>,
        slots: usize,
        file: Option<&str>,
    ) -> Result<Self> {
        if tools.contains(&"browser")
            && (code.contains("import")
                || code.contains("require")
                || code.contains("using")
                || code.contains("async")
                || code.contains("__dirname")
                || code.contains("__filename")
                || file.is_some_and(|name| {
                    [".ts", ".mts", ".cts", ".tsx", ".jsx"]
                        .iter()
                        .any(|ext| name.ends_with(ext))
                }))
        {
            return Self::modules(code, args, tools, slots, file, None);
        }
        let sources = if tools.contains(&"browser") {
            Arc::from([Source {
                file: file.unwrap_or("run.js").to_owned(),
                first: 1,
                text: code.clone(),
                columns: Vec::new(),
                mappings: Vec::new(),
                steps: Vec::new(),
            }])
        } else {
            Arc::default()
        };
        Self::start(code, args, tools, slots, sources)
    }

    // The CLI can opt into a project root. Inline tools, workflows and
    // browser callbacks have no resolver for files on the host.
    pub fn modules(
        code: String,
        args: Value,
        tools: Vec<&'static str>,
        slots: usize,
        file: Option<&str>,
        root: Option<&std::path::Path>,
    ) -> Result<Self> {
        ensure!(!code.trim().is_empty(), "empty script");
        ensure!(code.len() <= SOURCE_BYTES, "script exceeds 128 KiB");
        let (code, sources) = crate::cli::run_modules(code, file, root)?;
        Self::start(code, args, tools, slots, sources)
    }

    // A suspended page initializer exposes only the browser and its own
    // private reply channel. It cannot manage test workers or other runs.
    pub fn page_hook(code: String, args: Value, sources: Arc<[Source]>) -> Result<Self> {
        Self::start(code, args, vec!["browser", "pageHook"], 0, sources)
    }

    pub fn test_program(code: String, args: Value, sources: Arc<[Source]>) -> Result<Self> {
        Self::start(code, args, vec!["browser", "testRunner"], 0, sources)
    }

    // No browser prelude or worker controls in reporter interpreters.
    // Only the host can advance the event stream or publish its output.
    pub fn reporter(code: String, args: Value, sources: Arc<[Source]>) -> Result<Self> {
        Self::start(code, args, vec!["report"], 0, sources)
    }

    fn start(
        mut code: String,
        args: Value,
        tools: Vec<&'static str>,
        slots: usize,
        sources: Arc<[Source]>,
    ) -> Result<Self> {
        ensure!(!code.trim().is_empty(), "empty script");
        ensure!(code.len() <= SOURCE_BYTES, "script exceeds 128 KiB");
        ensure!(
            args.to_string().len() <= SOURCE_BYTES,
            "args exceed 128 KiB"
        );
        let (tx, rx) = mpsc::channel(PENDING * 2);
        let browser_run = uuid::Uuid::new_v4();
        let budget = Arc::new(Budget {
            browser_run,
            sources,
            ..Budget::default()
        });
        let functions = budget.clone();
        let lines = code.lines().count() as u32;
        let browser = tools.contains(&"browser");
        let testing = tools.contains(&"testRunner") || tools.contains(&"report");
        let hook = tools.contains(&"pageHook");
        let typescript = budget.sources.iter().any(|source| {
            let name = &source.file;
            name.ends_with(".ts") || name.ends_with(".mts") || name.ends_with(".cts")
        });
        if browser {
            // Keep the library outside the user's lexical block. A script
            // can shadow page or browser with a handle to another session.
            code.insert_str(0, "try{\n");
            if testing {
                // Keep the registration library outside the user block.
                // The one-line prefix preserves the browser call sites
                // used by traces, test selection and debugger breakpoints.
                code.insert_str(0, SUITE_PRELUDE);
                code.push_str("\n;return await __chTestAPI.run()\n");
            }
            if hook {
                code.insert_str(0, "const __chTestAPI={chromium,firefox,webkit,_electron,_android,expect,selectors,devices,request,errors};");
            }
            code.insert_str(0, PRELUDE);
            code.push_str("\n}finally{try{expect._finish()}finally{for(const close of __chTransports)await close()}}\n");
            code.push_str(BROWSER);
            code.push('\n');
            code.push_str(LOCATOR_TEXT);
            code.push('\n');
            code.push_str(ARIA_MATCHER);
            if hook {
                code.push('\n');
                code.push_str(include_str!("browser/mcp/init.js"));
            }
            if testing {
                code.push('\n');
                code.push_str(SUITE);
            }
        }
        if testing {
            code.push('\n');
            code.push_str(FULL_CONFIG);
        }
        if browser || testing {
            code.insert_str(0, "__chResourceKeys();");
            code.push('\n');
            code.push_str(RESOURCES);
        }
        if slots > 0 {
            // The helper is a hoisted declaration. Appending it leaves
            // every user line and column unchanged, including line one.
            code.push('\n');
            code.push_str(WORKFLOW);
        }
        let runtime = Runtime::make()
            // Psychoscript moves sustained computation to its worker and
            // suspends while waiting on Rust. Keep the desktop listener
            // responsive even if the program never calls the host.
            .limits(Limits {
                max_source_bytes: Some(
                    SOURCE_BYTES
                        + WORKFLOW.len()
                        + RESOURCES.len()
                        + 24
                        + BROWSER.len()
                        + LOCATOR_TEXT.len()
                        + ARIA_MATCHER.len()
                        + if hook {
                            include_str!("browser/mcp/init.js").len() + 128
                        } else {
                            0
                        }
                        + 1
                        + PRELUDE.len()
                        + if testing {
                            SUITE_PRELUDE.len() + SUITE.len() + FULL_CONFIG.len() + 128
                        } else {
                            128
                        },
                ),
                max_heap_bytes: Some(32 << 20),
                max_output_bytes: Some(4096),
                max_result_bytes: Some(60 << 10),
                max_value_depth: Some(48),
                max_array_length: Some(262_144),
                max_steps: Some(10_000_000),
                slice_ms: Some(1500),
                ..Limits::default()
            })
            .program_lines(1 + u32::from(browser), lines + u32::from(browser))
            .globals(move |_| {
                let mut names = tools.clone();
                if slots > 0 {
                    names.extend(["subagent", "wait", "stop"]);
                }
                let mut globals = vec![
                    ("tools", functions.methods(&names, &tx, None)),
                    ("args", HostValue::from_json(&args)),
                    ("require", HostValue::Undefined),
                ];
                if browser || testing {
                    // The same pure path conversions are available to test
                    // reporters without granting them any browser operations.
                    globals.push((
                        "__chNativePath",
                        HostFunction::new(|args, _| {
                            library::call(&args).map_err(|error| HostValue::from(error.to_string()))
                        })
                        .into(),
                    ));
                }
                if browser {
                    globals.push(("__chDelay", functions.delay(None, None, false)));
                    globals.push(("__chDeadline", functions.delay(None, None, true)));
                    // Match a context's run-to location without making a
                    // browser round trip for every intervening operation.
                    // A pause itself still uses the trusted call site
                    // attached to the tool request by Rust.
                    let sources = functions.sources.clone();
                    globals.push((
                        "__chCallLocation",
                        HostFunction::new(move |args, call| {
                            let (line, column) = call.location().unwrap_or_default();
                            let (source, line, column) = Source::locate(&sources, line, column);
                            let mut site = json!({"file":source.file,"line":line,"column":column});
                            if matches!(args.first(), Some(HostValue::Bool(true)))
                                && let Some(at) = source.offset(&site).map(|n| n as u32)
                            {
                                site["offset"] = json!(at);
                                if let Some((start, end)) = source
                                    .steps
                                    .iter()
                                    .filter(|&&(start, end)| start <= at && at < end)
                                    .min_by_key(|&&(start, end)| end - start)
                                {
                                    site["range"] = json!([start, end]);
                                }
                            }
                            HostValue::from_json(&site)
                        })
                        .into(),
                    ));
                    // Browser response bodies and protocol traces are
                    // contiguous bytes, unlike an array of JS values.
                    // Reserve a zeroed byte buffer within the heap budget
                    // without raising the limit on ordinary JS arrays.
                    globals.push((
                        "__chBrowserBuffer",
                        HostFunction::new(|args, _| {
                            let [HostValue::Number(size)] = args.as_slice() else {
                                return Err(HostValue::from("expected a byte count"));
                            };
                            if !(0.0..=(24 << 20) as f64).contains(size) || size.fract() != 0.0 {
                                return Err(HostValue::from("browser buffer exceeds 24 MiB"));
                            }
                            Ok(HostValue::Buffer(vec![0; *size as usize]))
                        })
                        .into(),
                    ));
                    // Host-side URL parsing is pure. A compiled expression
                    // can be used repeatedly without a tool call per event.
                    globals.push((
                        "__chURLParts",
                        HostFunction::new(|args, _| {
                            let [HostValue::String(input)] = args.as_slice() else {
                                return Err(HostValue::from("expected URLPattern input"));
                            };
                            let input = input
                                .as_str()
                                .ok_or_else(|| HostValue::from("invalid URLPattern text"))?;
                            url_pattern_parts(input)
                                .map(|parts| HostValue::from_json(&parts))
                                .map_err(|error| HostValue::from(error.to_string()))
                        })
                        .into(),
                    ));
                    globals.push((
                        "__chURLGlob",
                        HostFunction::new(|args, _| {
                            let [HostValue::String(input), base, HostValue::Bool(socket)] =
                                args.as_slice()
                            else {
                                return Err(HostValue::from("expected a URL glob"));
                            };
                            let base = match base {
                                HostValue::String(s) => s.as_str(),
                                _ => None,
                            };
                            let glob = input
                                .as_str()
                                .ok_or_else(|| HostValue::from("invalid URL glob"))?;
                            cyberhand_computer_use::browser::url_glob_regex(glob, base, *socket)
                                .map(|regex| HostValue::from(regex.as_str().to_owned()))
                                .map_err(|error| HostValue::from(error.to_string()))
                        })
                        .into(),
                    ));
                    // Synchronous parsing builds a descriptor without
                    // touching a page. A later action resolves it against
                    // the then-current document in the chosen browser.
                    globals.push((
                        "__chBrowserSelector",
                        HostFunction::new(|args, _| {
                            use cyberhand_computer_use::browser::Locator;
                            let [HostValue::String(input)] = args.as_slice() else {
                                return Err(HostValue::from("expected a selector"));
                            };
                            let input = input
                                .as_str()
                                .ok_or_else(|| HostValue::from("invalid selector text"))?;
                            Locator::parse(input)
                                .map(|query| HostValue::from_json(&json!(query)))
                                .map_err(|error| HostValue::from(error.to_string()))
                        })
                        .into(),
                    ));
                    // Only installed channels are discoverable. Repeated
                    // synchronous executablePath calls in a script must
                    // not cause repeated directory scans on the host.
                    let installed = std::sync::OnceLock::new();
                    globals.push((
                        "__chBrowserExecutable",
                        HostFunction::new(move |args, _| {
                            use cyberhand_computer_use::browser::Engine;
                            let [HostValue::String(engine)] = args.as_slice() else {
                                return HostValue::Undefined;
                            };
                            let Some(index) = (match engine.as_str() {
                                Some("chromium") => Some(0),
                                Some("firefox") => Some(1),
                                Some("webkit") => Some(2),
                                _ => None,
                            }) else {
                                return HostValue::Undefined;
                            };
                            let paths = installed.get_or_init(|| {
                                [Engine::Chromium, Engine::Firefox, Engine::WebKit].map(|channel| {
                                    channel
                                        .executable()
                                        .ok()
                                        .and_then(|path| path.into_os_string().into_string().ok())
                                })
                            });
                            paths[index]
                                .clone()
                                .map_or(HostValue::Undefined, HostValue::from)
                        })
                        .into(),
                    ));
                    // Send only names at startup. Materialize the chosen
                    // data locally, without opening a browser, touching
                    // disk or sharing a JS object between workflows.
                    let devices = cyberhand_computer_use::browser::devices();
                    globals.push((
                        "__chDeviceNames",
                        HostValue::from_json(&json!(devices.keys().collect::<Vec<_>>())),
                    ));
                    globals.push((
                        "__chDevice",
                        HostFunction::new(move |args, _| {
                            let [HostValue::String(name)] = args.as_slice() else {
                                return HostValue::Undefined;
                            };
                            name.as_str()
                                .and_then(|key| devices.get(key))
                                .map_or(HostValue::Undefined, |value| {
                                    HostValue::from_json(&json!(value))
                                })
                        })
                        .into(),
                    ));
                    // Browser sessions can outlive an interpreter. Use
                    // this value only for names, never for authorization.
                    globals.push((
                        "__chRun",
                        HostValue::from(functions.browser_run.simple().to_string()),
                    ));
                }
                if slots > 0 {
                    globals.push((
                        "__openWorkflow",
                        functions.workflows(tools.clone(), tx.clone(), slots),
                    ));
                }
                globals
            });
        let runtime_budget = budget.clone();
        let running = Box::pin(async move {
            let budget = runtime_budget;
            let output = runtime
                .execute_async(
                    code.as_str(),
                    &ProgramOptions::default().typescript(typescript),
                )
                .await?;
            let value = output.json().map_err(|error| {
                let site = error
                    .location
                    .map(|(line, col)| {
                        if testing || hook || budget.sources.first().is_some_and(|s| s.first > 1) {
                            let (source, line, col) = Source::locate(&budget.sources, line, col);
                            format!(" at {}:{line}:{col}", source.file)
                        } else {
                            format!(" at {}:{col}", line.saturating_sub(u32::from(browser)))
                        }
                    })
                    .unwrap_or_default();
                let message = error.message_lossy();
                anyhow!(
                    "{}{site}: {}",
                    error.kind,
                    &message[..message.floor_char_boundary(message.len().min(1024))]
                )
            })?;
            ensure!(
                budget.workflows.load(Ordering::Relaxed) == 0,
                "Await handle.wait() or handle.stop() for every workflow before returning."
            );
            ensure!(
                budget.phases[budget.phase()].calls.load(Ordering::Relaxed) == 0,
                "script finished with pending calls. Await each promise and check for partial effects before retrying."
            );
            Ok(value)
        });
        Ok(Self {
            browser_run,
            rx,
            budget,
            running,
        })
    }

    /// Only a suspended test body may hand off to teardown. Synchronous
    /// requests cannot be left waiting for replies, so a queued request
    /// requires the normal hard stop. This worker never runs another case.
    pub fn retire_body(&self) -> bool {
        self.rx.is_empty() && !self.budget.cleanup.swap(true, Ordering::AcqRel)
    }

    /// Dropping this future between polls leaves the interpreter intact.
    /// Dropping the Script itself interrupts it and closes every reply.
    pub async fn next(&mut self) -> Event {
        tokio::select! {
            biased;
            result = &mut self.running => Event::Done(result),
            Some(call) = self.rx.recv() => Event::Call(call),
        }
    }

    /// Already issued sibling requests can share the host's ordinary
    /// scheduler. Waiting for a full group would deadlock sequential JS.
    pub fn queued(&mut self) -> Option<Call> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn evaluate(code: &str) -> Result<Value> {
        let mut script = Script::new(code.into(), json!({"n":3}), vec!["read"])?;
        loop {
            match script.next().await {
                Event::Done(value) => return value,
                Event::Call(call) => {
                    assert_eq!(call.name, "read");
                    let _ = call.reply.send(Ok(call.args));
                }
            }
        }
    }

    async fn workflow(code: &str) -> Result<Value> {
        let mut script = Script::with_workflows(code.into(), json!({"n":3}), vec!["read"], 2)?;
        loop {
            match script.next().await {
                Event::Done(value) => return value,
                Event::Call(call) => {
                    let scope = call.scope.as_ref().expect("scoped operation");
                    let value = if call.name == "close" {
                        assert!(scope.closed());
                        Ok(Value::Null)
                    } else if scope.closed() {
                        Err(json!("closed"))
                    } else {
                        assert!(matches!(call.name, "agent" | "read"));
                        Ok(call.args)
                    };
                    let _ = call.reply.send(value);
                }
            }
        }
    }

    #[tokio::test]
    async fn only_browser_data_can_use_the_transfer_budget() -> Result<()> {
        let mut script = Script::new(r#"
            const data = "m".repeat(200000)
            const post = value => tools.browser({action:"api-fetch",url:"https://test.invalid",options:{data:value}})
            const n = await post(data)
            try {
                await tools.browser({action:"api-fetch",url:data,options:{data}})
            } catch (err) {
                if (String(err).includes("128 KiB")) return [n,await post(data)]
            }
            throw Error("large URL admitted")
        "#.into(), json!({}), vec!["browser"])?;
        loop {
            match script.next().await {
                Event::Done(value) => {
                    assert_eq!(value?, json!([200000, 200000]));
                    return Ok(());
                }
                Event::Call(call) => {
                    assert_eq!(call.args["url"], "https://test.invalid");
                    let n = call.args["options"]["data"].as_str().unwrap().len();
                    let _ = call.reply.send(Ok(json!(n)));
                }
            }
        }
    }

    #[tokio::test]
    async fn assertions_run_without_a_browser_and_retain_soft_failures() -> Result<()> {
        async fn probe(code: &str) -> Result<Value> {
            let mut script = Script::new(code.into(), json!({}), vec!["browser"])?;
            match script.next().await {
                Event::Done(value) => value,
                Event::Call(_) => panic!("an assertion opened a browser"),
            }
        }
        let data=probe(r#"
            const sample={list:[{ok:true,value:123.004}, {ok:true,value:7}], ignored:undefined}
            expect(sample).toHaveProperty("list[0].ok",true)
            expect(sample).toHaveProperty(["list",0,"value"],expect.closeTo(123))
            expect(sample).toMatchObject({list:[{ok:true},{value:7}]})
            expect(sample.list).toEqual(expect.arrayOf(expect.objectContaining({ok:expect.any(Boolean)})))
            expect(sample.list).toEqual(expect.arrayContaining([expect.objectContaining({value:expect.any(Number)})]))
            expect("visible").toEqual(expect.not.stringContaining("hidden"))
            expect({s:"ok",k:3}).toEqual({s:expect.stringMatching(/^ok$/),k:expect.anything()})
            expect({a:undefined}).toEqual({})
            expect({a:undefined}).not.toStrictEqual({})
            expect([1,2]).toBeInstanceOf(Array)
            expect(new Set([1,2])).toEqual(new Set([2,1]))
            expect(new Map([[{a:1},"q"]])).toEqual(new Map([[{a:1},"q"]]))
            const one={},two={}
            for(const obj of [one,two])Object.defineProperty(obj,"self",{enumerable:true,get:()=>obj})
            expect(one).toEqual(two)
            expect(new Date(1)).not.toEqual(new Date(2))
            expect(()=>{throw new TypeError("bad")}).toThrowError(TypeError)
            expect(()=>{throw undefined}).toThrow()
            await expect(Promise.resolve(4)).resolves.not.toBe(5)
            await expect(Promise.reject(new Error("bad"))).rejects.toThrow(/bad/)
            const more=expect.extend({toDivide(n,d){return {pass:n%d===0,message:()=>"divisor"}}})
            more(6).toDivide(2)
            more(5).not.toDivide(2)
            expect([6,5]).toEqual([expect.toDivide(3),more.not.toDivide(2)])
            await expect.soft.poll(()=>6).toDivide(2)
            await expect(()=>Promise.resolve(5)).resolves.toBe(5)
            // A callback with no further wakeups must still honor its
            // own deadline and release the script's host timer.
            let expired=false
            try{await expect.poll(()=>new Promise(()=>{}),{timeout:30}).toBe(1)}
            catch(e){expired=e.matcherResult?.timedOut}
            expect(expired).toBe(true)
            let count=0
            await expect.poll(()=>++count,{timeout:1000,intervals:[10]}).toBe(3)
            let short=0
            await expect.poll(()=>++short,{timeout:100,intervals:[500]}).toBe(2)
            let trials=0
            await expect(async()=>expect(++trials).toBe(3)).toPass({timeout:1000,intervals:[10]})
            let failed=0
            try{await expect.poll(()=>3,{intervals:[10],timeout:30}).toBe(1)}catch(e){failed++}
            try{await expect(Promise.resolve(1)).rejects.toBe(1)}catch(e){failed++}
            try{expect(1,"my check").toBe(2)}catch(e){if(e.message.includes("my check"))failed++}
            return [count,trials,failed]
        "#).await?;
        assert_eq!(data, json!([3, 3, 3]));
        let error = probe(
            r#"
            expect.soft(false,"first").toBeTruthy()
            const soft=expect.configure({soft:true,message:"second"})
            await soft(Promise.resolve(false)).resolves.toBe(true)
            return "unexpected success"
        "#,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("first") && error.contains("second"),
            "{error}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn stopping_a_workflow_interrupts_only_its_own_assertion_timer() -> Result<()> {
        let mut script = Script::with_workflows(
            r#"
            const slow=workflow(async w=>w.expect.poll(()=>false,{intervals:[30000],timeout:60000}).toBe(true))
            let n=0
            const other=workflow(async w=>{
                await w.expect.poll(()=>++n,{intervals:[12]}).toBe(3)
                return n
            })
            await __chDelay(6)
            return [(await slow.stop()).status,await other.wait()]
            "#.into(),json!({}),vec!["browser"],2
        )?;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match script.next().await {
                    Event::Done(value) => {
                        assert_eq!(value?, json!(["cancelled", 3]));
                        return Ok(());
                    }
                    Event::Call(call) => {
                        assert_eq!(call.name, "close");
                        let _ = call.reply.send(Ok(Value::Null));
                    }
                }
            }
        })
        .await?
    }

    #[tokio::test]
    async fn workflow_devices_are_local_even_when_read_before_forking() -> Result<()> {
        let mut script = Script::with_workflows(
            r#"
            devices["iPhone 15"].viewport.width=801
            const first=workflow(async w=>{
                w.devices["iPhone 15"].viewport.width=802
                return w.devices["iPhone 15"].viewport.width
            })
            const second=workflow(async w=>w.devices["iPhone 15"].viewport.width)
            return [Object.keys(devices).length,devices["iPhone 15"].viewport.width,
                await first.wait(),await second.wait(),devices.missing===undefined]
            "#
            .into(),
            json!({}),
            vec!["browser"],
            2,
        )?;
        loop {
            match script.next().await {
                Event::Done(value) => {
                    assert_eq!(value?, json!([207, 801, 802, 393, true]));
                    return Ok(());
                }
                Event::Call(call) => {
                    assert_eq!(call.name, "close");
                    let _ = call.reply.send(Ok(Value::Null));
                }
            }
        }
    }

    #[tokio::test]
    async fn workflow_handles_share_lexical_values_and_preserve_order() -> Result<()> {
        let result = workflow(
            r#"
            let count = 0
            const offset = args.n
            const handle = workflow(async w => {
                const rows = await w.pipeline([4,3,2,1], async (n, i) => {
                    count++
                    return (await w.agent({task: n + offset})).task + i
                }, n => n * 2)
                return w.parallel([() => rows, async () => (await w.tools.read({n:8})).n])
            })
            const one = await handle.wait()
            const two = await handle.wait()
            return [one, two, count]
        "#,
        )
        .await?;
        assert_eq!(
            result,
            json!([[[14, 14, 14, 14], 8], [[14, 14, 14, 14], 8], 4])
        );
        Ok(())
    }

    #[tokio::test]
    async fn workflows_close_on_stop_failure_and_early_return() -> Result<()> {
        assert_eq!(
            workflow(
                r#"
            let saved
            const h = workflow(async w => {
                saved = w.tools.read
                return await w.agent({task:1})
            })
            const cancelled = await h.stop()
            let denied = false
            try { await saved({}) } catch (e) { denied = true }
            return [cancelled.status, (await h.wait()).status, denied]
        "#
            )
            .await?,
            json!(["cancelled", "cancelled", true])
        );
        assert_eq!(
            workflow(
                r#"
            const h = workflow(async w => { throw new Error("test") })
            try { await h.wait() } catch (e) { return e.message }
        "#
            )
            .await?,
            "test"
        );
        let error = workflow("workflow(async w => 7); return 1")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("handle.wait"), "{error}");
        assert_eq!(
            workflow(
                r#"
            const h = workflow(async w => new Promise(() => {}))
            const result = h.wait()
            await h.stop()
            return (await result).status
        "#
            )
            .await?,
            "cancelled"
        );
        let error = workflow(
            r#"
            const h = workflow(async w => { w.agent({task:3}); return "incomplete" })
            return await h.wait()
        "#,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("Await every workflow"),
            "{error}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_full_queue_does_not_starve_workflow_stop() -> Result<()> {
        let value = workflow(
            r#"
            const h = workflow(async w => Promise.all(
                Array.from({length:64}, (_, i) => w.agent({task:i}))
            ))
            return (await h.stop()).status
        "#,
        )
        .await?;
        assert_eq!(value, "cancelled");
        Ok(())
    }

    #[tokio::test]
    async fn only_installed_methods_cross_the_boundary() -> Result<()> {
        let result = evaluate(
            r#"
            const files = await Promise.all([1,2].map(n => tools.read({n:n+args.n})))
            return [files, Object.keys(tools), typeof process, typeof fetch, typeof require]
        "#,
        )
        .await?;
        assert_eq!(
            result,
            json!([[{"n":4},{"n":5}],["read"],"undefined","undefined","undefined"])
        );
        assert!(evaluate("return await tools.run({})").await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn early_return_and_runaway_work_cannot_report_success() {
        let error = evaluate("tools.read({}); return true").await.unwrap_err();
        assert!(error.to_string().contains("pending"), "{error}");
        assert!(evaluate("return 'x'.repeat(65536)").await.is_err());
        assert!(evaluate("while(true){}").await.is_err());
        let err = evaluate("const a = 1;\nreturn unknown(a)")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at 2:"), "{err}");
    }
}
