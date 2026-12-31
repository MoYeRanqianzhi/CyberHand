//! A pointer owns its desktop history, accessibility references and color.
//! Both computer tools can reuse it by name. The conversation stays out
//! of the execution model's context and out of the desktop resume index.
use super::{Host, Output};
pub(super) use crate::direct::LIVE;
use crate::{
    config::Input,
    direct::{Delivery, Direct, InvalidAction, actions},
    exec,
    session::Session,
};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::{
    Action, Options, Request, access,
    desktop::{Action as Gesture, InputError},
};
use cyberhand_model_api::REALTIME_FRAME_BYTES;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::{Notify, OwnedRwLockWriteGuard, RwLock, mpsc, oneshot, watch};

/// The capture reader is thread-affine. A slow connection never creates
/// a backlog of old frames. Dropping the request closes the worker queue,
/// and even an in-flight native read has no path to the next request.
pub(super) struct Reader {
    request: mpsc::Sender<oneshot::Sender<Result<Vec<u8>>>>,
}

impl Reader {
    pub(super) async fn primary(computer: &cyberhand_computer_use::Computer) -> Result<Self> {
        Ok(Self::new(computer.primary_capture_source().await?))
    }

    fn new(source: cyberhand_computer_use::desktop::CaptureSource) -> Self {
        let (request, mut work) = mpsc::channel::<oneshot::Sender<Result<Vec<u8>>>>(1);
        tokio::task::spawn_blocking(move || {
            let mut screen = match source.open() {
                Ok(screen) => screen,
                Err(error) => {
                    if let Some(reply) = work.blocking_recv() {
                        let _ = reply.send(Err(error));
                    }
                    return;
                }
            };
            let size = screen.size();
            while let Some(reply) = work.blocking_recv() {
                if reply.is_closed() {
                    break;
                }
                // Live and still observations share the visible desktop.
                // Never blink the annotation windows between video frames.
                let frame = screen
                    .frame()
                    .and_then(|pixels| cyberhand_computer_use::desktop::jpeg(pixels, size))
                    .and_then(preview);
                if reply.send(frame).is_err() {
                    break;
                }
            }
        });
        Self { request }
    }

    pub(super) async fn capture(&self) -> Result<Vec<u8>> {
        let (give, take) = oneshot::channel();
        self.request
            .send(give)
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
    let reader = Reader::new(device.capture_source().await?);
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
pub(super) struct Queue {
    claims: RefCell<Vec<Rc<Claim>>>,
    changed: Notify,
    // A presentation takes the writer side after any in-flight batches
    // have returned their pointer. Independent desktop readers still run
    // together. Tokio's fair queue fences later batches behind the user.
    foreground: Arc<RwLock<()>>,
    // Unlike a boolean, watch versions remember even a question that
    // opened and closed while a child was waiting for its model.
    changes: watch::Sender<()>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            claims: RefCell::default(),
            changed: Notify::new(),
            foreground: Arc::default(),
            changes: watch::channel(()).0,
        }
    }
}

/// Invalidate decisions made both before and during a handover. Notify
/// before dropping the write permit so an old click cannot win the race.
pub(super) struct Handover {
    changes: watch::Sender<()>,
    permit: Option<OwnedRwLockWriteGuard<()>>,
}

impl Drop for Handover {
    fn drop(&mut self) {
        self.changes.send_replace(());
    }
}

struct Reservation {
    queue: Rc<Queue>,
    claim: Rc<Claim>,
    permit: RefCell<Option<tokio::sync::OwnedRwLockReadGuard<()>>>,
}

impl Queue {
    pub(super) fn observation(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    pub(super) async fn hand_to_user(&self) -> Handover {
        let mut handover = Handover {
            changes: self.changes.clone(),
            permit: None,
        };
        // Wake delegations that are waiting for a remote model. Acquiring
        // the writer first would make the question wait for that network.
        self.changes.send_replace(());
        handover.permit = Some(self.foreground.clone().write_owned().await);
        handover
    }

    fn reserve(self: &Rc<Self>, claim: Claim) -> Reservation {
        let claim = Rc::new(claim);
        self.claims.borrow_mut().push(claim.clone());
        Reservation {
            queue: self.clone(),
            permit: RefCell::default(),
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
        // Wait for competing jobs before taking the permit. Otherwise
        // a queue of commands on one pointer could delay the question
        // until the entire backlog had executed. A delegated exec may
        // issue Focus later even when it starts with an observation.
        let permit = self.queue.foreground.clone().read_owned().await;
        self.permit.replace(Some(permit));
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

pub(super) fn rejected(error: &anyhow::Error) -> Value {
    let mut result = json!({"status":"rejected","error_code":"desktop_request_rejected",
        "error":super::tools::problem(error),"executed":0});
    if let Some(action) = error.downcast_ref::<InvalidAction>() {
        result["error_code"] = json!("invalid_action");
        result["failed_index"] = json!(action.0);
    }
    result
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
    // Regenerate the message from the bounded native fields. In particular,
    // a transport or window cannot supply extra text through this path.
    if let Some(notice) = info.get("pointer_notice")
        && let Ok(notice) =
            serde_json::from_value::<cyberhand_computer_use::desktop::PointerNotice>(notice.clone())
    {
        failure["pointer_notice"] = notice.receipt();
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
    pub(super) fn annotate(
        &self,
        args: Result<Value>,
    ) -> impl Future<Output = Result<Output>> + use<> {
        let env = self.env.clone();
        let session = self.log.id.clone();
        let screenshot = self.screenshot.clone();
        async move {
            let batch = crate::annotations::Batch::parse(args?, true)?;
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
            ensure!(!env.user_stopped(), "user_stop");
            env.desktop_started.notify_one();
            let result = crate::annotations::apply(
                env.computer.annotations(),
                env.computer.annotation_service(),
                &session,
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
            ensure!(!env.user_stopped(), "user_stop");
            Ok(Output::data(result?))
        }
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
        let (pointer, background, cursor_name, cursor_summary);
        let mut options;
        let mut batch = vec![];
        let mut task = String::new();
        let mut live = None;
        if delegate {
            let modes = exec::delegation::inputs(&self.env.config);
            ensure!(
                !modes.is_empty(),
                "Execution model unavailable. Use computer_use. No actions ran."
            );
            let d: exec::delegation::Delegate = super::tools::decode(
                call,
                "Invalid computer_exec fields. Provide task and use accessibility or coordinate for input. No actions ran.",
            )?;
            options = d.options(&modes)?;
            pointer = d.pointer_id;
            background = d.background;
            cursor_name = d.cursor_name;
            cursor_summary = d.cursor_summary;
            task = d.task;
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
            cursor_name = direct.cursor_name;
            cursor_summary = direct.cursor_summary;
            options = Options {
                input: batch[0].input(),
                display: direct.display,
                app: direct.app,
                window_id: direct.window_id,
                ..Default::default()
            };
            crate::direct::validate_target(&options)?;
        }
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
        // Snapshot the model's observation, not just job admission. A
        // child may still be deciding while the parent asks its question.
        let observation = self.desktop_observation.clone();
        let progress = self.script_context.as_ref().map(|run| run.delivery.clone());
        let activity = self.naming.live.clone();
        let label_id = pointer.clone();
        let work = async move {
            // An occupied pointer may be held by a long background
            // delegation. Track the wait without claiming a second active
            // gesture. Detached jobs own their badge, never the tray.
            let working = match (&reservation, background) {
                (Some(slot), false) => Some(activity.desktop_work(kind, slot.acquire()).await),
                (None, false) => Some(activity.working(kind)),
                (Some(slot), true) => {
                    slot.acquire().await;
                    None
                }
                (None, true) => None,
            };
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
            if (delegate || physical || reservation.as_ref().is_some_and(|r| r.claim.focus))
                && observation.has_changed().unwrap_or(true)
            {
                // Only fresh observations, waits and operations bound to
                // verified semantic targets can safely cross a question.
                // An IPC answer may leave a different application focused.
                return Ok(Output::data(json!({
                    "status":"skipped", "executed":0, "error_code":"desktop_changed",
                    "error":"The desktop was handed to the user. Observe the current target before sending input."
                })));
            }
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
                Some(exec::Request::delegated(
                    &env.config,
                    options.input,
                    &env.home,
                    &task,
                )?)
            } else {
                None
            };
            options.session = session;
            let mut info = json!({});
            let origin = options.resolve()?;
            let style = env.config.cursor.clone();
            // Publish only after validation and after the previous owner of
            // this pointer has released it. A queued job must not relabel
            // the active gesture. Queries above never create a cursor.
            let opening =
                activity.open(&label_id, cursor_name.as_deref(), cursor_summary.as_deref());
            let lease = computer
                .begin_labeled(
                    &options,
                    origin,
                    style,
                    delegate.then_some(task.as_str()),
                    opening.labels(),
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
            let step = opening.activate(options.input == Input::Coordinate);
            env.desktop_started.notify_one();
            // Physical jobs hold an exclusive reservation. Arm the latch
            // before the first possible effect, so cancellation at an
            // await also blocks the next gesture from the same turn.
            if physical {
                blocked.set(true);
            }
            let delivery = Delivery {
                info: &mut info,
                report: |count, partial| {
                    if let Some(progress) = &progress {
                        let (previous, uncertain) = progress.get();
                        progress.set((previous + count, uncertain || partial));
                    }
                },
            };
            let result = if let Some(req) = delegation {
                // Keep the native capture and live transport state out of every
                // main-agent and child future when no delegation is in progress.
                let worker = step.worker();
                if let Some(working) = &working {
                    working.follow(&worker);
                }
                Box::pin(req.with_activity(worker).until_question(observation).run(
                    lease,
                    &env.config.stop,
                    exec::StopRecipient::MainAgent,
                    delivery.info,
                ))
                .await
                .map(|_| None)
            } else if let Some(live) = live {
                Box::pin(live_batch(
                    live,
                    lease,
                    batch,
                    &env.config.stop,
                    delivery.info,
                ))
                .await
            } else {
                // A still screenshot uses the same size-limited image
                // buffer. Keep the crop and full display coordinates exact.
                if realtime
                    && matches!(
                        batch.last(),
                        Some(Action::Screenshot | Action::ScreenshotRegion(_))
                    )
                {
                    delivery.info["display_size"] = json!(lease.operator.desktop()?.size());
                }
                match lease
                    .perform_batch(batch, &env.config.stop, delivery.info)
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
            drop(delivery);
            if info["reason"] == "user_stop" {
                env.stopped.send_replace(true);
                bail!("user_stop");
            }
            let jpeg = match result {
                Ok(image) => {
                    if physical {
                        blocked.set(false);
                    }
                    image
                }
                Err(error) => return Ok(failure(&error, &info, delegate)),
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
    use cyberhand_computer_use::desktop::Region;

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

        let pointer = anyhow::Error::new(InputError::PointerUnreachable).context("private window");
        let info = json!({"executed":2, "failed_index":2, "pointer_notice":{
            "kind":"target_missed", "target":[2942,1408], "actual":[2606,193],
            "message":"private input", "window":"private name"
        }});
        let output = failure(&pointer, &info, false).data;
        assert_eq!(output["error_code"], "pointer_unreachable");
        assert_eq!(output["pointer_notice"]["actual"], json!([2606, 193]));
        assert_eq!(output["pointer_notice"]["target"], json!([2942, 1408]));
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
    async fn a_question_drains_only_active_batches_and_holds_every_new_pointer() {
        let queue = Rc::new(Queue::default());
        let old = queue.observation();
        let active = queue.reserve(claim("child", None));
        active.acquire().await;
        let queued = queue.reserve(claim("next", None));
        let mut next = Box::pin(queued.acquire());
        assert!(futures_util::poll!(&mut next).is_pending());
        let mut user = Box::pin(queue.hand_to_user());
        assert!(futures_util::poll!(&mut user).is_pending());
        let semantic = queue.reserve(claim("other", Some("separate")));
        let mut later = Box::pin(semantic.acquire());
        assert!(futures_util::poll!(&mut later).is_pending());
        drop(active);
        let guard = user.await;
        let during = queue.observation();
        assert!(old.has_changed().unwrap());
        assert!(futures_util::poll!(&mut next).is_pending());
        assert!(futures_util::poll!(&mut later).is_pending());
        drop(guard);
        next.await;
        later.await;
        assert!(during.has_changed().unwrap());
        assert!(!queue.observation().has_changed().unwrap());
        // Abandoning a question before it can open must not strand the
        // next caller, even if the old batches are still in progress.
        let mut cancelled = Box::pin(queue.hand_to_user());
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        drop(cancelled);
        let free = queue.reserve(claim("free", Some("window")));
        assert!(futures_util::poll!(Box::pin(free.acquire())).is_ready());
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
