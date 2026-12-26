//! A pointer owns its desktop history, accessibility references and color.
//! Both computer tools can reuse it by name. The conversation stays out
//! of the execution model's context and out of the desktop resume index.
use super::{Host, Output};
use crate::{config::Input, exec, session::Session};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::Runtime;
use cyberhand_computer_use::{
    Action, Options, Request, access,
    annotation::{Board, CaptureGuard},
    desktop::{Action as Gesture, InputError, Region},
};
use cyberhand_model_api::REALTIME_FRAME_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use tokio::sync::{Notify, mpsc, oneshot};

// The observation name also identifies its frame count and screen size
// in a tool result, including when compaction separates it from the frames.
pub(super) const LIVE: &str = "live";

/// The two inputs use different wire routes. A text-only worker can
/// operate a control tree, and a live-only worker may have no HTTP
/// endpoint. Expose each working mode without probing the credential store.
pub(super) fn delegation_inputs(config: &crate::config::Config) -> Vec<Input> {
    let Ok((model, effort)) = config.select(None, None) else {
        return Vec::new();
    };
    [Input::Accessibility, Input::Coordinate]
        .into_iter()
        .filter(|&input| {
            let vision = (input == Input::Coordinate).then_some(config.exec.vision);
            model
                .route(input, vision)
                .and_then(|route| cyberhand_model_api::Client::validate_route(model, route, effort))
                .is_ok()
        })
        .collect()
}

/// The capture reader is thread-affine. A slow connection never creates
/// a backlog of old frames. Dropping the request closes the worker queue,
/// and even an in-flight native read has no path to the next request.
pub(super) struct Reader {
    request: mpsc::Sender<(oneshot::Sender<Result<Vec<u8>>>, CaptureGuard)>,
    board: Board,
    service: Option<std::sync::Arc<std::path::Path>>,
}

impl Reader {
    pub(super) async fn primary(computer: &cyberhand_computer_use::Computer) -> Result<Self> {
        Ok(Self::new(
            computer.primary_capture_source().await?,
            computer.annotations().clone(),
            computer.annotation_service().map(Into::into),
        ))
    }

    fn new(
        source: cyberhand_computer_use::desktop::CaptureSource,
        board: Board,
        service: Option<std::sync::Arc<std::path::Path>>,
    ) -> Self {
        let (request, mut work) =
            mpsc::channel::<(oneshot::Sender<Result<Vec<u8>>>, CaptureGuard)>(1);
        tokio::task::spawn_blocking(move || {
            let mut screen = match source.open() {
                Ok(screen) => screen,
                Err(error) => {
                    if let Some((reply, _guard)) = work.blocking_recv() {
                        let _ = reply.send(Err(error));
                    }
                    return;
                }
            };
            let size = screen.size();
            while let Some((reply, guard)) = work.blocking_recv() {
                if reply.is_closed() {
                    break;
                }
                // Only the native read borrows the desktop. Reveal ink
                // before compression, even if the consumer has gone away.
                let pixels = screen.frame();
                drop(guard);
                let frame = pixels
                    .and_then(|pixels| cyberhand_computer_use::desktop::jpeg(pixels, size))
                    .and_then(preview);
                if reply.send(frame).is_err() {
                    break;
                }
            }
        });
        Self {
            request,
            board,
            service,
        }
    }

    pub(super) async fn capture(&self) -> Result<Vec<u8>> {
        let (give, take) = oneshot::channel();
        let guard = self.board.hide_for_capture(self.service.as_deref()).await?;
        self.request
            .send((give, guard))
            .await
            .ok()
            .context("screen capture reader ended")?;
        take.await.context("screen capture cancelled")?
    }
}

fn preview(jpeg: Vec<u8>) -> Result<Vec<u8>> {
    Ok(
        match cyberhand_computer_use::desktop::jpeg_preview(&jpeg, REALTIME_FRAME_BYTES)? {
            std::borrow::Cow::Borrowed(_) => jpeg,
            std::borrow::Cow::Owned(scaled) => scaled,
        },
    )
}

pub(super) async fn stream_screen(
    computer: &cyberhand_computer_use::Computer,
    live: &mut cyberhand_model_api::LiveScreen,
) -> Result<()> {
    let reader = Reader::primary(computer).await?;
    live.run(async || reader.capture().await).await
}

/// Use the selected monitor for the entire foreground batch. The terminal
/// screenshot runs under the same lease and stop guard as the actions. A
/// cancelled or failed batch never forwards an earlier image as its result.
async fn live_batch(
    live: cyberhand_model_api::LiveObservation,
    lease: cyberhand_computer_use::Task<'_>,
    actions: Vec<Action>,
    stop: &crate::config::Stop,
    info: &mut Value,
) -> Result<Option<Vec<u8>>> {
    let device = lease.operator.desktop()?;
    let size = device.size();
    let reader = Reader::new(
        device.capture_source().await?,
        lease.operator.annotations.clone(),
        lease.operator.annotation_service.clone(),
    );
    let mut recording = live.begin()?;
    recording.sample(reader.capture().await?).await?;
    let result = {
        let operation = lease.perform_batch(actions, stop, info);
        tokio::pin!(operation);
        loop {
            tokio::select! {
                biased;
                result = &mut operation => break result?,
                sample = async {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    recording.sample(reader.capture().await?).await
                } => sample?,
            }
        }
    };
    drop(reader);
    if let Some(jpeg) = result {
        recording
            .finish(tokio::task::spawn_blocking(move || preview(jpeg)).await??)
            .await?;
        info[LIVE] = json!({"frames":live.frames(), "display_size":size});
    }
    Ok(None)
}

const MAIN: &str = "main";
// A pointer owns a persistent journal, not just an in-flight job. Reuse
// names across turns to keep the checkpoint and file count bounded.
const MAX_POINTERS: usize = 64;

fn valid_name(name: &str) -> bool {
    (1..=48).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// The pin names a conversation, not a desktop session. Fold the last
/// checkpoint and any later allocations in chronological order. A name
/// is never interpreted as a user-supplied desktop UUID or file path.
pub(super) fn pointers(log: &Session) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(checkpoint) = &log.compaction {
        // Published single-pointer checkpoints recorded the main desktop
        // directly. Its allocation may no longer be in the retained tail.
        if let Some(id) = checkpoint.details["desktop"]
            .as_str()
            .filter(|id| crate::session::valid(id))
        {
            map.insert(MAIN.into(), id.into());
        }
        for (name, id) in checkpoint.details["pointers"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if valid_name(name)
                && map.len() < MAX_POINTERS
                && let Some(id) = id.as_str().filter(|id| crate::session::valid(id))
            {
                map.insert(name.clone(), id.to_string());
            }
        }
    }
    for event in log.history.iter().filter(|e| e.role == "desktop") {
        let name = event.details["pointer_id"].as_str().unwrap_or(MAIN);
        if valid_name(name)
            && map.len() < MAX_POINTERS
            && let Some(id) = event.details["desktop"]
                .as_str()
                .filter(|id| crate::session::valid(id))
        {
            map.insert(name.into(), id.into());
        }
    }
    map
}

struct Claim {
    session: String,
    input: Input,
    window: Option<String>,
    focus: bool,
}

impl Claim {
    fn conflicts(&self, other: &Self) -> bool {
        if self.session == other.session {
            return true;
        }
        let physical = |c: &Self| c.input == Input::Coordinate || c.focus;
        if physical(self) && physical(other) {
            return true;
        }
        // Titles are ambiguous. Only distinct native window identities
        // establish independence for operations that can change controls.
        self.input == Input::Accessibility
            && other.input == Input::Accessibility
            && !matches!((&self.window, &other.window), (Some(a), Some(b)) if a != b)
    }
}

/// Shared by the main agent and all its children on the local executor.
/// Reserve before spawning so a newly polled job cannot overtake an
/// earlier conflicting caller. The core still owns cross-process locks.
#[derive(Default)]
pub(super) struct Queue {
    claims: RefCell<Vec<Rc<Claim>>>,
    changed: Notify,
}

struct Reservation {
    queue: Rc<Queue>,
    claim: Rc<Claim>,
}

impl Queue {
    fn reserve(self: &Rc<Self>, claim: Claim) -> Reservation {
        let claim = Rc::new(claim);
        self.claims.borrow_mut().push(claim.clone());
        Reservation {
            queue: self.clone(),
            claim,
        }
    }
}

impl Reservation {
    async fn acquire(&self) {
        while self
            .queue
            .claims
            .borrow()
            .iter()
            .take_while(|claim| !Rc::ptr_eq(claim, &self.claim))
            .any(|earlier| earlier.conflicts(&self.claim))
        {
            self.queue.changed.notified().await;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.queue
            .claims
            .borrow_mut()
            .retain(|c| !Rc::ptr_eq(c, &self.claim));
        self.queue.changed.notify_waiters();
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Direct {
    pointer_id: Option<String>,
    background: bool,
    actions: Vec<Value>,
    observe: Option<String>,
    region: Option<Region>,
    display: Option<String>,
    app: Option<String>,
    window_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegate {
    task: String,
    pointer_id: Option<String>,
    #[serde(default)]
    background: bool,
    input: Option<Input>,
    display: Option<String>,
    app: Option<String>,
    window_id: Option<String>,
}

// A malformed gesture never reaches the core's batch validator. Keep
// its position just as we do for a well-formed but out-of-bounds action.
// Serde's underlying error can quote the supplied text or field name.
#[derive(Debug)]
struct InvalidAction(usize, &'static str);

impl std::fmt::Display for InvalidAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Invalid actions[{}]. {} No actions ran.", self.0, self.1)
    }
}

pub(super) fn rejected(error: &anyhow::Error) -> Value {
    let mut result = json!({"status":"rejected","error_code":"desktop_request_rejected",
        "error":super::tools::problem(error),"executed":0});
    if let Some(InvalidAction(index, _)) = error.downcast_ref::<InvalidAction>() {
        result["error_code"] = json!("invalid_action");
        result["failed_index"] = json!(index);
    }
    result
}

fn actions(args: &Direct, images: bool, live: bool) -> Result<Vec<Action>> {
    ensure!(args.actions.len() <= 32, "at most 32 actions");
    let mut ops = Vec::new();
    for (i, a) in args.actions.iter().enumerate() {
        let op = if a.get("ref").is_some() || a["type"] == "find" {
            Action::Accessibility(serde_json::from_value(a.clone()).context(InvalidAction(
                i,
                "Use find or a control ref without coordinates.",
            ))?)
        } else {
            Action::Coordinate(serde_json::from_value(a.clone()).context(InvalidAction(
                i,
                "Check the action type and fields. Use at for pixels or ref for a control.",
            ))?)
        };
        ops.push(op);
    }
    ensure!(
        args.region.is_none() || args.observe.as_deref() == Some("screenshot"),
        "region requires screenshot"
    );
    if let Some(view) = args.observe.as_deref() {
        let observation = match view {
            "screenshot" => {
                ensure!(images, "this model cannot receive images, use snapshot");
                args.region
                    .map(Action::ScreenshotRegion)
                    .unwrap_or(Action::Screenshot)
            }
            LIVE => {
                ensure!(
                    live && !args.background,
                    "live requires foreground computer_use on a main agent with live_video input"
                );
                // Observe-only requests need a real interval between samples.
                if ops.is_empty() {
                    ops.push(Action::Coordinate(Gesture::Wait { ms: 1000 }));
                }
                Action::Screenshot
            }
            "snapshot" => Action::Snapshot,
            "list-windows" => Action::ListWindows,
            "list-displays" | "pointer" if !ops.is_empty() => {
                bail!("Request {view} alone without actions. No actions ran.")
            }
            "list-displays" => Action::ListDisplays,
            "pointer" => Action::Pointer,
            _ => bail!(
                "Unknown observe value. Choose from the listed observations or omit observe for actions only."
            ),
        };
        ops.push(observation);
    }
    ensure!(!ops.is_empty(), "provide actions or observe");
    ensure!(
        ops.iter().all(|a| a.input() == ops[0].input()),
        "use separate calls for accessibility and coordinate operations"
    );
    Ok(ops)
}

// Native and provider errors can contain window text, typed values or HTTP
// bodies. Only typed diagnostics and the core's stage identifiers may cross
// this boundary. A count of completed actions is not a rollback guarantee.
fn failure(error: &anyhow::Error, info: &Value, delegated: bool) -> Output {
    let (code, message) = if let Some(&reason) = error.downcast_ref::<InputError>() {
        (json!(reason), exec::input_failure(reason, true))
    } else if delegated {
        let (code, message) = exec::execution_failure(error);
        (json!(code), message)
    } else {
        let (code, message) = match info["error_code"].as_str() {
            Some("invalid_action") => (
                "invalid_action",
                "Batch validation failed. Check the indicated action, coordinates and limits. No actions ran.",
            ),
            Some("screenshot_failed") => (
                "screenshot_failed",
                "Screenshot failed. Request a new observation without repeating the actions.",
            ),
            Some("accessibility_failed") => (
                "accessibility_failed",
                "Accessibility operation failed. Inspect the target window and refresh the control references before retrying.",
            ),
            Some("input_failed") => (
                "input_failed",
                "Physical input failed. Check the display and verify any partial effects before retrying.",
            ),
            _ => (
                "desktop_failed",
                "Desktop operation failed. Effects may already be visible. Inspect the target before retrying.",
            ),
        };
        (json!(code), message.to_owned())
    };
    let mut failure = json!({"status":"error","error_code":code,"error":message});
    let field = if delegated { "actions" } else { "executed" };
    if let Some(count) = info[field].as_u64() {
        failure["executed"] = json!(count);
    }
    if let Some(index) = info["failed_index"].as_u64() {
        failure["failed_index"] = json!(index);
    }
    if let (Some(w), Some(h)) = (info["width"].as_u64(), info["height"].as_u64()) {
        failure["display_size"] = json!([w, h]);
    }
    Output::data(failure)
}

// Foreground calls, explicit waits and automatic background collection must
// leave the same evidence. Never archive a free-form error or action payload.
pub(super) fn record_failure(receipt: &mut Value, output: &Value) {
    if output.get("error").is_none() {
        return;
    }
    receipt["error_code"] = json!(output["error_code"].as_str().unwrap_or("desktop_failed"));
    if let Some(index) = output["failed_index"].as_u64() {
        receipt["failed_index"] = json!(index);
    }
}

impl Host {
    /// Draw without reserving a pointer. A child has its own log ID even
    /// when several agents work on the same monitor simultaneously.
    pub(super) async fn annotate(&mut self, args: Value) -> Result<Output> {
        let batch = crate::annotations::Batch::parse(args, true)?;
        let env = &self.env;
        let display = match batch.display.as_deref() {
            Some(id) => id.to_owned(),
            None => {
                crate::desktop::displays()?
                    .into_iter()
                    .find(|d| d.primary)
                    .context("Primary display unavailable. Choose an ID from list-displays.")?
                    .id
            }
        };
        let root = env.root.clone();
        let access = env.config.agent.file_access;
        let screenshot = self.screenshot.clone();
        let files = batch.edits.iter().any(|e| e.get("path").is_some());
        let prepare = move || {
            batch.typed(screenshot.as_deref(), |name| {
                super::files::annotation_picture(&root, access, name)
            })
        };
        let edits = if files {
            tokio::task::spawn_blocking(prepare).await??
        } else {
            prepare()?
        };
        self.check()?;
        env.desktop_started.notify_one();
        let result = crate::annotations::apply(
            env.computer.annotations(),
            env.computer.annotation_service(),
            &self.log.id,
            &display,
            edits,
            &env.config.stop,
        )
        .await;
        if result
            .as_ref()
            .is_err_and(|e| e.is::<cyberhand_computer_use::desktop::Takeover>())
        {
            env.stopped.send_replace(true);
            bail!("user_stop");
        }
        self.check()?;
        Ok(Output::data(result?))
    }

    /// A foreground screenshot ends the group so the next desktop call
    /// sees the pending image before it can allocate a pointer or act.
    pub(super) fn desktop(
        &mut self,
        call: &super::ToolCall,
        blocked: Rc<Cell<bool>>,
    ) -> Result<(super::children::Started, bool)> {
        ensure!(
            self.next_media.is_empty()
                && self.answers.is_empty()
                && self
                    .live_observation
                    .as_ref()
                    .is_none_or(|live| live.frames() == 0),
            "inspect pending media before continuing desktop work"
        );
        let delegate = call.name == "computer_exec";
        let (pointer, background);
        let mut options = Options::default();
        let mut batch = vec![];
        let mut task = String::new();
        let mut live = None;
        if delegate {
            let modes = delegation_inputs(&self.env.config);
            ensure!(
                !modes.is_empty(),
                "Execution model unavailable. Use computer_use. No actions ran."
            );
            let d: Delegate = super::tools::decode(
                call,
                "Invalid computer_exec fields. Provide task and use accessibility or coordinate for input. No actions ran.",
            )?;
            pointer = d.pointer_id;
            background = d.background;
            task = d.task;
            ensure!(!task.trim().is_empty(), "task cannot be empty");
            options.input = d.input.unwrap_or(
                if d.app.is_some() || d.window_id.is_some() || !modes.contains(&Input::Coordinate) {
                    Input::Accessibility
                } else {
                    Input::Coordinate
                },
            );
            ensure!(
                modes.contains(&options.input),
                "The execution model does not support this input. Check the computer_exec input choices or use computer_use. No actions ran."
            );
            options.display = d.display;
            options.app = d.app;
            options.window_id = d.window_id;
        } else {
            let direct: Direct = super::tools::decode(
                call,
                "Invalid computer_use fields. Check actions, observe and target. Use {at:[x,y],size:[width,height]} for region. No actions ran.",
            )?;
            batch = actions(&direct, self.images, self.live_observation.is_some())?;
            if direct.observe.as_deref() == Some(LIVE) {
                live = self.live_observation.clone();
            }
            pointer = direct.pointer_id;
            background = direct.background;
            options.input = batch[0].input();
            options.display = direct.display;
            options.app = direct.app;
            options.window_id = direct.window_id;
        }
        // Give model-facing field names and a concrete correction before
        // starting a desktop journal or contacting an execution model. Never
        // pick one of two conflicting targets on the model's behalf.
        if options.input == Input::Accessibility {
            ensure!(
                options.app.is_none() || options.window_id.is_none(),
                "Conflicting window selectors. For an exact window, keep window_id and omit app entirely. No actions ran."
            );
            ensure!(
                options.display.is_none(),
                "Omit display for accessibility. No actions ran."
            );
        } else {
            ensure!(
                options.app.is_none() && options.window_id.is_none(),
                "Only accessibility accepts app or window_id. Use accessibility for a window or omit both for coordinates. No actions ran."
            );
        }
        ensure!(
            options
                .app
                .iter()
                .chain(&options.window_id)
                .all(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')),
            "Use a nonempty app or window_id from list-windows, or omit both. No actions ran."
        );
        ensure!(
            options.display.as_ref().is_none_or(|s| !s.trim().is_empty()
                && s.len() <= 256
                && !s.chars().any(char::is_control)),
            "Use a display ID from list-displays, or omit display. No actions ran."
        );
        let kind = if delegate {
            "computer_exec"
        } else {
            "computer_use"
        };
        let pointer = pointer.unwrap_or_else(|| MAIN.into());
        ensure!(
            valid_name(&pointer),
            "pointer_id must contain 1 to 48 ASCII letters, digits, _ or -"
        );
        if background {
            self.capacity(kind)?;
        }
        let env = self.env.clone();
        let realtime = env.config.models[&self.profile].language_api()?
            == crate::config::LanguageApi::QwenRealtime;
        let query = matches!(batch.as_slice(), [Action::ListDisplays | Action::Pointer]);
        let image = !background
            && matches!(
                batch.last(),
                Some(Action::Screenshot | Action::ScreenshotRegion(_))
            );
        if !query && !self.pointers.contains_key(&pointer) {
            ensure!(
                self.pointers.len() < MAX_POINTERS,
                "this conversation already has {MAX_POINTERS} desktop pointers. Reuse an existing pointer_id"
            );
            let session = Session::open(
                &env.home,
                None,
                false,
                format!("agent:{}", self.log.id),
                String::new(),
            )?;
            self.log.record_event(
                "desktop",
                &format!("Desktop pointer {pointer} created."),
                json!({"desktop":session.id, "pointer_id":pointer}),
            )?;
            self.pointers.insert(pointer.clone(), session.id.clone());
        }
        let session = self.pointers.get(&pointer).cloned();
        let reservation =
            if query {
                None
            } else {
                Some(env.desktop_queue.reserve(Claim {
                    session: session.clone().expect("allocated pointer"),
                    input: options.input,
                    window: options.window_id.clone(),
                    focus:
                        batch.iter().any(|a| {
                            matches!(a, Action::Accessibility(access::Action::Focus { .. }))
                        }),
                }))
            };
        // Own the request state so cancellation drops the real desktop lease
        // before the job receipt. The computer cache survives the operation.
        let work = async move {
            if let Some(reservation) = &reservation {
                reservation.acquire().await;
            }
            ensure!(!env.user_stopped(), "user_stop");
            // Check only after acquiring the reservation. A previous
            // gesture may still be in flight when this job is created.
            // Leave observations and independent semantic actions usable.
            // A live observation can contain a synthetic wait between
            // samples even when the caller requested no input.
            let physical = options.input == Input::Coordinate
                && (delegate || batch.iter().any(|a| {
                    matches!(a, Action::Coordinate(gesture) if !matches!(gesture, Gesture::Wait { .. }))
                }));
            if physical && blocked.get() {
                return Ok(Output::data(json!({"status":"skipped","executed":0,
                    "error_code":"skipped_after_input_failure",
                    "error":"Skipped after an earlier physical input failure. Inspect the target before continuing."})));
            }
            let computer = &env.computer;
            if query {
                let response = computer
                    .execute(Request::new(batch.pop().unwrap(), options)?)
                    .await
                    .into_result()?;
                // A portal may need a screen grant just to report the
                // pointer. Cancelling it stops the enclosing run too.
                if response.user_stopped() {
                    env.stopped.send_replace(true);
                    bail!("user_stop");
                }
                return Ok(Output::data(response.info));
            }
            let delegation = if delegate {
                let (model, effort) = env.config.select(None, None)?;
                let vision = (options.input == Input::Coordinate).then_some(env.config.exec.vision);
                Some(exec::Request::new(
                    model,
                    options.input,
                    vision,
                    effort,
                    &env.home,
                    &task,
                )?)
            } else {
                None
            };
            options.session = session;
            let mut info = json!({});
            let origin = options.resolve()?;
            let lease = computer
                .begin(
                    &options,
                    origin,
                    env.config.cursor.clone(),
                    Some(if delegate { &task } else { "Computer control" }),
                    &mut info,
                )
                .await
                .inspect_err(|e| {
                    // Revocation can race the transfer from an idle
                    // controller to a new task, before it has a receipt.
                    if e.is::<cyberhand_computer_use::desktop::Takeover>() {
                        env.stopped.send_replace(true);
                    }
                })?;
            env.desktop_started.notify_one();
            let result = if let Some(req) = delegation {
                // Keep the native capture and live transport state out of every
                // main-agent and child future when no delegation is in progress.
                Box::pin(req.run(
                    lease,
                    &env.config.stop,
                    exec::StopRecipient::MainAgent,
                    &mut info,
                ))
                .await
                .map(|_| None)
            } else if let Some(live) = live {
                Box::pin(live_batch(live, lease, batch, &env.config.stop, &mut info)).await
            } else {
                // A still screenshot uses the same size-limited image
                // buffer. Keep the crop and full display coordinates exact.
                if realtime
                    && matches!(
                        batch.last(),
                        Some(Action::Screenshot | Action::ScreenshotRegion(_))
                    )
                {
                    info["display_size"] = json!(lease.operator.desktop()?.size());
                }
                match lease
                    .perform_batch(batch, &env.config.stop, &mut info)
                    .await
                {
                    Ok(Some(jpeg)) if realtime => {
                        tokio::task::spawn_blocking(move || preview(jpeg))
                            .await?
                            .map(Some)
                    }
                    result => result,
                }
            };
            if info["reason"] == "user_stop" {
                env.stopped.send_replace(true);
                bail!("user_stop");
            }
            let jpeg = match result {
                Ok(image) => image,
                Err(error) => {
                    if physical {
                        blocked.set(true);
                    }
                    return Ok(failure(&error, &info, delegate));
                }
            };
            Ok(Output {
                data: info,
                media: jpeg
                    .into_iter()
                    .map(super::files::Media::Screenshot)
                    .collect(),
            })
        };
        Ok((
            self.launch(kind, background, (!query).then_some(pointer), work)?,
            image,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_gestures_keep_the_index_without_echoing_private_arguments() -> Result<()> {
        let request: Direct = serde_json::from_value(json!({"actions":[
            {"type":"wait","ms":10},{"type":"click","at":[1,2],"button":"private-value"}
        ]}))?;
        let result = rejected(&actions(&request, true, false).err().unwrap());
        assert_eq!(result["error_code"], "invalid_action");
        assert_eq!(result["failed_index"], 1);
        assert_eq!(result["executed"], 0);
        assert!(!result.to_string().contains("private-value"));
        for view in ["pointer", "list-displays"] {
            let request: Direct = serde_json::from_value(json!({
                "actions":[{"type":"wait","ms":1}], "observe":view
            }))?;
            assert!(actions(&request, true, false).is_err());
        }
        Ok(())
    }

    #[test]
    fn failure_reports_only_known_delivery_and_safe_diagnostics() {
        let error = anyhow::Error::new(InputError::MouseButtonBusy).context("private target");
        let info = json!({"executed":1,"failed_index":1,"width":1280,"height":800});
        let output = failure(&error, &info, false).data;
        assert_eq!(output["error_code"], "mouse_button_busy");
        assert_eq!(output["executed"], 1);
        assert_eq!(output["display_size"], json!([1280, 800]));
        assert!(!output.to_string().contains("private"));
        let mut receipt = json!({});
        record_failure(&mut receipt, &output);
        assert_eq!(
            receipt,
            json!({"error_code":"mouse_button_busy","failed_index":1})
        );

        let opaque = anyhow::anyhow!("private response body");
        let output = failure(&opaque, &json!({}), true).data;
        assert_eq!(output["error_code"], "execution_failed");
        assert!(output.get("executed").is_none());
        assert!(!output.to_string().contains("private"));
        let overflow = anyhow::Error::new(cyberhand_model_api::ContextOverflow)
            .context("private request body");
        let output = failure(&overflow, &json!({"actions":1}), true).data;
        assert_eq!(output["error_code"], "model_request_failed");
        assert_eq!(output["executed"], 1);
        assert!(output["error"].as_str().unwrap().contains("context window"));
        assert!(!output.to_string().contains("private"));
        let info = json!({"error_code":"screenshot_failed","executed":2,"failed_index":2});
        let output = failure(&opaque, &info, false).data;
        assert_eq!(output["executed"], 2);
        assert!(
            output["error"]
                .as_str()
                .unwrap()
                .contains("without repeating")
        );
    }

    #[test]
    fn live_is_foreground_coordinate_only_and_keeps_the_final_observation() -> Result<()> {
        let old: Direct = serde_json::from_value(json!({"observe":"video"}))?;
        assert!(actions(&old, true, true).is_err());
        let mut d: Direct = serde_json::from_value(json!({"observe":"live"}))?;
        assert!(actions(&d, true, false).is_err());
        assert!(matches!(
            actions(&d, false, true)?.as_slice(),
            [Action::Coordinate(_), Action::Screenshot]
        ));
        d.background = true;
        assert!(actions(&d, true, true).is_err());
        d.background = false;
        d.actions.push(json!({"type":"click","ref":"x"}));
        assert!(actions(&d, true, true).is_err());
        d.actions = vec![json!({"type":"wait","ms":100}); 32];
        assert_eq!(actions(&d, true, true)?.len(), 33);
        d.region = Some(Region {
            at: [0, 0],
            size: [20, 20],
        });
        assert!(actions(&d, true, true).is_err());
        Ok(())
    }

    fn claim(session: &str, window: Option<&str>) -> Claim {
        Claim {
            session: session.to_owned(),
            input: if window.is_some() {
                Input::Accessibility
            } else {
                Input::Coordinate
            },
            window: window.map(str::to_owned),
            focus: false,
        }
    }

    #[tokio::test]
    async fn reservations_order_conflicts_and_release_waiters_on_cancellation() {
        let queue = Rc::new(Queue::default());
        let first = queue.reserve(claim("a", Some("one")));
        let other = queue.reserve(claim("b", Some("two")));
        let waiting = queue.reserve(claim("a", Some("three")));
        let behind = queue.reserve(claim("c", Some("three")));
        assert!(futures_util::poll!(Box::pin(first.acquire())).is_ready());
        assert!(futures_util::poll!(Box::pin(other.acquire())).is_ready());
        assert!(futures_util::poll!(Box::pin(waiting.acquire())).is_pending());
        let mut wake = Box::pin(behind.acquire());
        assert!(futures_util::poll!(&mut wake).is_pending());
        drop(waiting);
        assert!(futures_util::poll!(&mut wake).is_ready());
        let same = queue.reserve(claim("d", Some("one")));
        assert!(futures_util::poll!(Box::pin(same.acquire())).is_pending());
        drop(first);
        assert!(futures_util::poll!(Box::pin(same.acquire())).is_ready());
        let mouse = queue.reserve(claim("e", None));
        assert!(futures_util::poll!(Box::pin(mouse.acquire())).is_ready());
        let next = queue.reserve(claim("f", None));
        assert!(futures_util::poll!(Box::pin(next.acquire())).is_pending());
        let focus = queue.reserve(Claim {
            focus: true,
            ..claim("g", Some("four"))
        });
        assert!(futures_util::poll!(Box::pin(focus.acquire())).is_pending());
        drop(next);
        drop(mouse);
        assert!(futures_util::poll!(Box::pin(focus.acquire())).is_ready());
    }

    #[test]
    fn main_pointer_is_preserved_when_only_a_single_desktop_checkpoint_remains() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        let desktop = uuid::Uuid::new_v4().to_string();
        log.record_event(
            "compaction",
            "summary",
            json!({"desktop":desktop, "first_kept_id":log.next_id()}),
        )?;
        let id = log.id.clone();
        drop(log);
        let log = Session::open(home.path(), Some(id), false, String::new(), String::new())?;
        assert_eq!(pointers(&log)[MAIN], desktop);
        Ok(())
    }

    #[test]
    fn named_pointers_survive_compaction_and_resume_without_sharing_refs() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        for name in ["main", "notes", "sheet-2"] {
            log.record_event(
                "desktop",
                "created",
                json!({
                    "pointer_id":name, "desktop":uuid::Uuid::new_v4().to_string()
                }),
            )?;
        }
        let map = pointers(&log);
        assert_eq!(map.len(), 3);
        assert_ne!(map["notes"], map["sheet-2"]);
        log.record_event(
            "compaction",
            "summary",
            json!({"pointers":map,"first_kept_id":log.next_id()}),
        )?;
        let id = log.id.clone();
        drop(log);
        let log = Session::open(home.path(), Some(id), false, String::new(), String::new())?;
        assert_eq!(pointers(&log), map);
        for invalid in ["", "../id", "name with spaces", &"p".repeat(49)] {
            assert!(!valid_name(invalid));
        }
        Ok(())
    }
}
