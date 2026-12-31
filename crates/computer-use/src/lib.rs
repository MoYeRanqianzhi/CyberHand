//! Model-free desktop operations on Windows, macOS, Linux X11 and Wayland.
//!
//! Keep a [Computer] in the current task to reuse native resources. No model,
//! background process or network endpoint is required for local use.
//!
//! ```no_run
//! use cyberhand_computer_use::{Action, Computer, Options, Request, config};
//!
//! # async fn example() -> anyhow::Result<()> {
//! let computer = Computer::new(config::home()?)?;
//! let request = Request::new(Action::Screenshot, Options::default())?;
//! let frame = computer.execute(request).await.into_result()?;
//! assert!(frame.jpeg.is_some());
//! # Ok(()) }
//! ```
pub mod access;
pub mod annotation;
pub mod browser;
mod command;
mod connected;
pub use cyberhand_config::desktop as config;
pub mod cursor;
pub mod desktop;
pub mod ipc;
pub mod operator;
pub mod screenshot;
pub mod session;
#[cfg(windows)]
pub mod windows_job;

use anyhow::{Context, Result, ensure};
pub use command::{Action, Options, Origin, Request};
use config::{Cursor, DesktopSettings, Detail, Input};
use cursor::Overlay;
use desktop::{Cancellation, Desktop, Takeover};
use operator::{Backend, Operator};
use serde_json::{Value, json};
use session::{GoalIndex, History, Session};
use std::{cell::RefCell, fs::File, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

/// A screenshot stays in memory until its recipient chooses how to deliver it.
/// Metadata remains available on errors, including the task ID after dispatch.
pub struct Response {
    pub info: Value,
    pub jpeg: Option<Vec<u8>>,
}

// Coordinates in screenshots and pointer observations share the same
// physical monitor metadata. The primary need not start at the origin.
fn describe_region(info: &mut Value, id: &str, region: desktop::Region) {
    info["display"] = json!(id);
    info["origin"] = json!(region.at);
    info["width"] = json!(region.size[0]);
    info["height"] = json!(region.size[1]);
}

impl Response {
    /// A change in pointer position can accompany success or a recoverable
    /// input error. Check it before relying on a previous screen or focus.
    pub fn pointer_notice(&self) -> Option<desktop::PointerNotice> {
        serde_json::from_value(self.info.get("pointer_notice")?.clone()).ok()
    }

    /// A user stop ends the current sequence of actions, even if cleanup
    /// also reported an error. A normal model handoff has no such effect.
    /// Discard queued actions and wait for new user instructions.
    pub fn user_stopped(&self) -> bool {
        self.info.get("reason").and_then(Value::as_str) == Some("user_stop")
    }

    /// The embedding host cancelled this request. An action that was
    /// already injected cannot be rolled back. Inspect before retrying.
    pub fn cancelled(&self) -> bool {
        self.info.get("reason").and_then(Value::as_str) == Some("cancelled")
    }

    /// Convert a desktop error to `Err`. An intentional stop is an `Ok`
    /// handoff. Check [Self::user_stopped] before dispatching further work.
    pub fn into_result(self) -> Result<Self> {
        if self.info["status"] == "error" {
            anyhow::bail!(
                "{}",
                self.info["error"]
                    .as_str()
                    .unwrap_or("desktop operation failed")
            );
        }
        Ok(self)
    }
}

// A single observation can share a read lease. A task exposed to a host
// can issue arbitrary later input even if its first action is a screenshot.
enum Work<'a> {
    Single(&'a Action),
    Batch,
    Task(Option<&'a str>),
    Labeled(Option<&'a str>, cursor::Labels),
}

/// By default a controller owns no physical input lease while idle. Only a
/// cleanly completed operation can return a native connection to the cache.
pub struct Computer {
    home: PathBuf,
    idle: RefCell<Option<Box<Desktop>>>,
    #[cfg(target_os = "linux")]
    observer: RefCell<desktop::linux::Observer>,
    #[cfg(target_os = "linux")]
    wayland_access: Option<desktop::WaylandAccess>,
    cursor: cursor::Cache,
    annotations: annotation::Board,
    annotation_service: Option<Arc<std::path::Path>>,
    continuous: Option<Arc<connected::Presentation>>,
    painter: Option<cursor::PointerPainter>,
    goal_index: GoalIndex,
    external_badges: bool,
    // Only the standalone CLI knows how to dispatch the private worker
    // entry point. Never start a copy of an embedding application.
    #[cfg(windows)]
    isolate_capture: bool,
}

impl Computer {
    pub fn new(home: PathBuf) -> Result<Self> {
        ensure!(
            home.is_absolute(),
            "desktop state directory must be absolute"
        );
        Ok(Self {
            home,
            idle: RefCell::new(None),
            #[cfg(target_os = "linux")]
            observer: RefCell::default(),
            #[cfg(target_os = "linux")]
            wayland_access: None,
            cursor: cursor::Cache::default(),
            annotations: annotation::Board::default(),
            annotation_service: None,
            continuous: None,
            painter: None,
            goal_index: GoalIndex::default(),
            external_badges: false,
            #[cfg(windows)]
            isolate_capture: false,
        })
    }

    /// Keep annotations across controller lifetimes, e.g. between turns in
    /// a desktop app. Each conversation still supplies its own isolation.
    pub fn with_annotations(mut self, board: annotation::Board) -> Self {
        self.annotations = board;
        self
    }

    pub fn annotations(&self) -> &annotation::Board {
        &self.annotations
    }

    /// Pair an in-process desktop task with the local CLI's overlay owner.
    /// Ordinary embedded controllers never discover or start a service.
    pub fn with_annotation_service(mut self) -> Self {
        self.annotation_service = Some(Arc::from(self.home.as_path()));
        self
    }

    pub fn annotation_service(&self) -> Option<&std::path::Path> {
        self.annotation_service.as_deref()
    }

    /// Customize only the physical pointer's artwork for this controller.
    /// The callback runs on the overlay thread. Cursor visibility policy
    /// still applies. Desktops without alpha composition use the default
    /// pointer, and accessibility indicators always retain their own color.
    pub fn with_pointer_painter(mut self, painter: cursor::PointerPainter) -> Self {
        self.cursor = cursor::Cache::default();
        self.painter = Some(painter);
        self
    }

    /// Keep the visible physical pointer across [Self::begin] tasks in one
    /// agent run. The first visible task reserves physical input until the
    /// controller is dropped or [Self::release_pointer] is called. A hidden
    /// task releases it on completion. Semantic indicators stay independent.
    ///
    /// The host must listen for cancellation between tasks, for example
    /// with [Self::listen], and drop pending work before releasing the
    /// pointer. [Self::execute] remains a one-shot operation.
    pub fn with_continuous_pointer(mut self) -> Self {
        self.continuous = Some(Arc::default());
        self
    }

    /// Use a Wayland authorization owned by this application instead of
    /// showing dialogs in individual desktop operations. Releasing the
    /// pointer still ends all input leases and readers for this run.
    #[cfg(target_os = "linux")]
    pub fn with_wayland_access(mut self, access: desktop::WaylandAccess) -> Self {
        self.wayland_access = Some(access);
        self
    }

    // Start watching only once this run uses the shared desktop. Text-only
    // conversations can continue when sharing is denied or later stopped.
    // A pointer query can be the first (or only) desktop operation.
    #[cfg(target_os = "linux")]
    async fn host_grant(&self) -> Result<Option<desktop::wayland::Grant>> {
        let Some(access) = &self.wayland_access else {
            return Ok(None);
        };
        ensure!(desktop::is_wayland(), "Wayland desktop changed");
        let grant = access.grant().await?;
        if let desktop::wayland::Grant::Shared(session) = &grant
            && let Some(pointer) = &self.continuous
        {
            pointer.grant.send_if_modified(|current| {
                if current.is_some() {
                    return false;
                }
                *current = Some(session.clone());
                true
            });
        }
        Ok(Some(grant))
    }

    /// Bind a read-only video source to the primary monitor using the host's
    /// existing desktop permission. No pointer reservation, input device or
    /// desktop journal is needed. Open the reader on its capture thread.
    pub async fn primary_capture_source(&self) -> Result<desktop::CaptureSource> {
        let desktop = Desktop::open()?;
        #[cfg(target_os = "linux")]
        if let Some(grant) = self.host_grant().await? {
            desktop
                .wayland()
                .context("Wayland desktop changed")?
                .bind(grant)?;
        }
        desktop.capture_source().await
    }

    /// Listen across tasks, including revocation of an idle Wayland grant.
    /// Use a fresh token for each listener. Individual operations still
    /// need [Operator::run_until_stopped] or [Task::perform_batch].
    pub async fn listen(&self, stop: &config::Stop, token: desktop::StopToken) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(pointer) = &self.continuous
            && desktop::wayland::active()
        {
            let result = tokio::select! {
                closed = pointer.revoked() => closed,
                passive = Operator::listen(stop, token.clone()) => passive,
            };
            if result.as_ref().is_err_and(|e| e.is::<Takeover>()) {
                token.trigger();
            }
            return result;
        }
        Operator::listen(stop, token).await
    }

    /// Restore the system pointer and release a retained lease. This does
    /// not cancel or take input away from a task that is still running.
    pub fn release_pointer(&self) -> Result<()> {
        if let Some(pointer) = &self.continuous {
            pointer.release()?;
        }
        Ok(())
    }

    /// The standalone CLI supplies a short-lived helper for semantic badges
    /// that remain visible after it exits. Embedded applications need no helper.
    pub fn with_cli_badges(mut self) -> Self {
        self.external_badges = true;
        self
    }

    /// Run one operation. Access to the same task or to the physical pointer
    /// is exclusive across processes, even if the caller changes its home.
    pub async fn execute(&self, request: Request) -> Response {
        self.execute_on(request, None, None).await
    }

    /// Execute with a cooperative cancellation signal supplied by the
    /// host. Input waits are interruptible. An in-flight native call can
    /// finish first. Physical stop always wins a simultaneous cancellation.
    pub async fn execute_cancellable(&self, request: Request, host: &Cancellation) -> Response {
        self.execute_on(request, None, Some(host)).await
    }

    async fn execute_on(
        &self,
        request: Request,
        mut connection: Option<&mut connected::Connection>,
        host: Option<&Cancellation>,
    ) -> Response {
        let mut info = json!({"cursor":false});
        let jpeg = match self
            .dispatch(request, &mut info, connection.as_deref_mut(), host)
            .await
        {
            Ok(data) => data,
            // A portal can revoke a connection just as an observation
            // arrives, before a task exists to record the interruption.
            Err(e) if e.is::<Takeover>() => {
                info["status"] = json!("handoff");
                info["reason"] = json!("user_stop");
                info["message"] = json!(Takeover.to_string());
                None
            }
            Err(e) => {
                info["status"] = json!("error");
                info["error"] = json!(format!("{e:#}"));
                if let Some(reason) = e.downcast_ref::<desktop::InputError>() {
                    info["error_code"] = json!(reason);
                }
                None
            }
        };
        if let Some(link) = connection {
            link.settle(info["reason"] == "user_stop");
        }
        Response { info, jpeg }
    }

    async fn dispatch(
        &self,
        request: Request,
        info: &mut Value,
        mut connection: Option<&mut connected::Connection>,
        host: Option<&Cancellation>,
    ) -> Result<Option<Vec<u8>>> {
        request.validate()?;
        if host.is_some_and(Cancellation::is_cancelled) {
            info["status"] = json!("handoff");
            info["reason"] = json!("cancelled");
            info["message"] = json!("Cancelled before desktop dispatch.");
            return Ok(None);
        }
        let Request {
            options,
            action,
            origin,
        } = request;
        // Query the live desktop during an action without reserving input,
        // touching its cursor, or changing what --continue will resume.
        match action {
            Action::Annotate(edits) => {
                // Explicit IDs name a volatile drawing. An agent may own a
                // different log store, or still hold its desktop writer.
                // Never open a path or acquire that writer for an explicit
                // annotation scope. Only new and implicit scopes need the
                // desktop resume index.
                options.validate()?;
                let stop = DesktopSettings::read(&self.home)?.stop;
                let isolation = match options.session {
                    Some(id) => id,
                    None => {
                        let mut session = Session::open_for(
                            &self.home,
                            None,
                            options.resume,
                            origin.caller,
                            origin.directory,
                            History::Header,
                        )?;
                        session.record("direct", "annotate")?;
                        session.id.clone()
                    }
                };
                info["session"] = json!(isolation);
                let stopped = connection
                    .as_ref()
                    .map(|_| self.annotations.stop_events())
                    .transpose()?;
                let data = self
                    .annotations
                    .apply(&isolation, options.display.as_deref(), edits, &stop)
                    .await?;
                if let (Some(link), Some(stopped)) = (connection, stopped)
                    && let Some(visible) = data["visible"].as_bool()
                {
                    link.annotations = visible.then_some((isolation, stopped));
                }
                info["data"] = data;
                info["status"] = json!("ok");
                return Ok(None);
            }
            Action::ListDisplays => {
                options.validate()?;
                ensure!(
                    options.display.is_none(),
                    "list-displays takes no display ID"
                );
                #[cfg(target_os = "linux")]
                let outputs = self.observer.borrow_mut().displays()?;
                #[cfg(any(windows, target_os = "macos"))]
                let outputs = desktop::displays()?;
                info["data"] = json!({"displays": outputs});
                info["status"] = json!("ok");
                return Ok(None);
            }
            Action::Pointer => {
                options.validate()?;
                #[cfg(target_os = "linux")]
                let (mut at, output) = if desktop::wayland::active() {
                    let grant = self.host_grant().await?.or_else(|| {
                        connection
                            .as_ref()
                            .map(|link| &link.cursor)
                            .or(self.continuous.as_deref())
                            .and_then(|p| p.grant.borrow().clone())
                            .map(desktop::wayland::Grant::Shared)
                    });
                    desktop::wayland::query_pointer(grant).await?
                } else {
                    self.observer.borrow_mut().pointer()?
                };
                #[cfg(any(windows, target_os = "macos"))]
                let (mut at, output) = desktop::pointer()?;
                if let Some(id) = options.display.as_deref() {
                    let selected = output
                        .as_ref()
                        .filter(|d| d.id == id)
                        .context("pointer is outside the selected display")?;
                    at = selected.local_point(at)?;
                }
                if let Some(display) = output {
                    describe_region(info, &display.id, display.bounds());
                }
                info["data"] = json!({"at": at});
                info["status"] = json!("ok");
                return Ok(None);
            }
            _ => {}
        }
        let settings = DesktopSettings::read(&self.home)?;
        let replace = connected::Connection::replaces(&action);
        let continuing = connection
            .as_ref()
            .is_some_and(|link| link.cursor.owns_pointer())
            && options.input == Input::Coordinate;
        let previous = if replace || !settings.cursor.visible(false)? {
            connection.as_ref().map(|link| &link.cursor)
        } else {
            None
        };
        let mut task = self
            .begin_with_cursor(
                &options,
                origin,
                settings.cursor,
                Work::Single(&action),
                info,
                previous,
            )
            .await?;
        let watch = matches!(action, Action::Coordinate(_) | Action::Accessibility(_));
        let op = &mut task.operator;
        let keep = replace && op.ui.get_mut().visible();
        let result = if let Some(host) = host {
            // The async branch releases held keys while a gesture sleeps.
            // The same signal reaches synchronous checks in the native
            // backend and any accessibility worker before the next input.
            let token = desktop::StopToken::with_host(host);
            match &mut op.backend {
                Backend::Coordinate(device) => device.share_stop(token.clone()),
                Backend::Accessibility(client) => {
                    client.interrupt = desktop::StopSource::shared(token.clone())
                }
            }
            let result = tokio::select! {
                biased;
                _ = host.cancelled() => Err(Takeover.into()),
                result = async {
                    if watch {
                        op.run_until_stopped(&settings.stop, op.perform(action)).await
                    } else {
                        op.perform(action).await
                    }
                } => result,
            };
            if host.is_cancelled() && !token.user_stopped() {
                task.finish_interruption(
                    info,
                    "cancelled",
                    "Cancelled by the host. The last action may have partially executed.",
                );
                return Ok(None);
            }
            result
        } else if let Some(link) = connection
            .as_deref_mut()
            .filter(|link| keep || link.active())
        {
            link.perform(op, &settings.stop, action).await
        } else if watch {
            op.run_until_stopped(&settings.stop, op.perform(action))
                .await
        } else {
            op.perform(action).await
        };
        let mut jpeg = None;
        let status = match result {
            Ok((summary, data, image)) => {
                if !data.is_null() {
                    info["data"] = data;
                }
                if let Some(image) = image {
                    if let Some((id, region)) = image.crop {
                        describe_region(info, &id, region);
                    }
                    jpeg = Some(image.jpeg);
                }
                task.session.record("direct", &summary)?;
                info["status"] = json!("ok");
                Ok(())
            }
            Err(e) => Err(e),
        };
        let interrupted = status.as_ref().is_err_and(|e| e.is::<Takeover>());
        #[cfg(target_os = "linux")]
        if status.is_ok()
            && let Some(link) = connection.as_ref()
            && let Backend::Coordinate(d) = &op.backend
            && let Some(native) = d.wayland()
        {
            link.cursor.grant.send_replace(native.grant());
        }
        if keep
            && !interrupted
            && (status.is_ok() || continuing)
            && let Some(link) = connection.filter(|link| link.active())
        {
            task.finish_pointer(info);
            link.cursor.present(task, status)?;
        } else {
            task.finish(status, info).await?;
        }
        Ok(jpeg)
    }

    /// Start a guarded task for an action or a longer observation loop. Only
    /// model-driven operations need the full text history of the previous run.
    pub async fn begin<'a>(
        &'a self,
        options: &Options,
        origin: Origin,
        style: Cursor,
        goal: Option<&str>,
        info: &mut Value,
    ) -> Result<Task<'a>> {
        self.begin_task(options, origin, style, Work::Task(goal), info)
            .await
    }

    /// Prepare [Task::perform_batch] with coordinates relative to the
    /// selected display (the primary by default). The returned session is
    /// ready to append receipts, but loads at most the first user goal for
    /// the visible cursor. Use [Self::begin] with a goal for model history.
    pub async fn begin_batch<'a>(
        &'a self,
        options: &Options,
        origin: Origin,
        style: Cursor,
        info: &mut Value,
    ) -> Result<Task<'a>> {
        self.begin_task(options, origin, style, Work::Batch, info)
            .await
    }

    /// Attach a live label source before the first frame. Pass a goal for
    /// the same history as [Self::begin], or None for [Self::begin_batch].
    /// The host can update its cloned handle even while waiting for input.
    pub async fn begin_labeled<'a>(
        &'a self,
        options: &Options,
        origin: Origin,
        style: Cursor,
        goal: Option<&str>,
        labels: cursor::Labels,
        info: &mut Value,
    ) -> Result<Task<'a>> {
        self.begin_task(options, origin, style, Work::Labeled(goal, labels), info)
            .await
    }

    async fn begin_task<'a>(
        &'a self,
        options: &Options,
        origin: Origin,
        style: Cursor,
        work: Work<'_>,
        info: &mut Value,
    ) -> Result<Task<'a>> {
        let pointer = self
            .continuous
            .as_deref()
            .filter(|_| options.input == Input::Coordinate);
        let mut task = self
            .begin_with_cursor(options, origin, style, work, info, pointer)
            .await?;
        task.continuation = pointer;
        Ok(task)
    }

    async fn begin_with_cursor<'a>(
        &'a self,
        options: &Options,
        origin: Origin,
        mut style: Cursor,
        work: Work<'_>,
        info: &mut Value,
        previous: Option<&connected::Presentation>,
    ) -> Result<Task<'a>> {
        options.validate()?;
        let visible = style.visible(options.no_cursor)?;
        // Only the compositor can place a global cursor on Wayland.
        // Refuse a required overlay instead of silently disabling it.
        #[cfg(target_os = "linux")]
        let visible = if desktop::wayland::active() {
            ensure!(
                !style.required,
                "cursor.required needs an overlay unavailable on Wayland"
            );
            false
        } else {
            visible
        };
        let (goal, shared) = match work {
            Work::Task(goal) => (goal, false),
            Work::Labeled(goal, _) => (Some(goal.unwrap_or("Computer control")), false),
            Work::Batch => (Some("Computer control"), false),
            Work::Single(Action::Screenshot | Action::ScreenshotRegion(_)) => (None, !visible),
            Work::Single(_) => (None, false),
        };
        if let Some(detail) = options.cursor_detail {
            style.detail = detail;
        }
        let physical = options.input == Input::Coordinate;
        let requested = options
            .cursor_color
            .as_deref()
            .map(cursor::parse_color)
            .transpose()?;
        // A still-open startup dialog must not reserve the physical
        // pointer or a session writer while waiting for the user.
        #[cfg(target_os = "linux")]
        let authorized = if physical {
            self.host_grant().await?
        } else {
            None
        };
        // A visible capture presents the physical pointer after reading
        // pixels and must own it exclusively. Never downgrade an inherited
        // lease, even on the final hidden action of a connection.
        let mut lease = if physical && !previous.as_ref().is_some_and(|link| link.owns_pointer()) {
            Some(if shared {
                session::observation_lock()?
            } else {
                session::coordinate_lock()?
            })
        } else {
            None
        };
        // A batch needs the same display and overlay as a model task,
        // but replaying the growing journal for each batch is quadratic.
        let load = if matches!(work, Work::Task(Some(_)) | Work::Labeled(Some(_), _)) {
            History::All
        } else if visible && matches!(style.detail, Detail::Title | Detail::Summary) {
            History::FirstGoal(&self.goal_index)
        } else {
            History::Header
        };
        let session = Session::open_for(
            &self.home,
            options.session.clone(),
            options.resume,
            origin.caller,
            origin.directory,
            load,
        )?;
        info["session"] = json!(session.id);
        info["input"] = json!(options.input);
        let backend = if physical {
            let cached = self.idle.borrow_mut().take();
            let mut device = match cached.and_then(|mut d| d.refresh().ok().map(|_| d)) {
                Some(d) => d,
                _ => Box::new(Desktop::open()?),
            };
            // A resident connection is reusable across clients with
            // different policies. Resolve the override for every request.
            device.set_smooth_pointer(options.smooth_pointer.unwrap_or(style.smooth));
            // An idle backend may last longer than a desktop journal, and
            // the next request need not belong to the preceding client.
            device.restore_pointer(session.pointer_anchor());
            #[cfg(windows)]
            {
                device.isolate_capture = self.isolate_capture;
            }
            if let Some(id) = &options.display {
                device.select_display(id)?;
            } else if goal.is_some() {
                device.select_primary();
            }
            #[cfg(target_os = "linux")]
            if let Some(native) = device.wayland() {
                if let Some(grant) = authorized {
                    native.bind(grant)?;
                } else if let Some(previous) = previous {
                    native.resume(previous.grant.send_replace(None))?;
                }
            }
            let display = device.capture_display();
            describe_region(info, &display.id, display.bounds());
            Backend::Coordinate(device)
        } else {
            let mut client = access::Client::new(
                &self.home,
                &session.id,
                options.app.as_deref(),
                options.window_id.as_deref(),
            )
            .await?;
            if let Some(pointer) = &self.continuous {
                client.pointer = Arc::downgrade(pointer);
            }
            Backend::Accessibility(client)
        };
        let color = if physical || !visible && requested.is_none() {
            0
        } else {
            cursor::assign(&self.home, &session.id, requested).await?
        };
        let mut ui = Overlay::new(
            &self.home,
            &session.id,
            options.input,
            &style,
            visible,
            color,
            session.goal(goal.unwrap_or_default()),
        )?;
        if self.external_badges && !physical {
            ui.use_cli_helper();
        }
        if let Some(previous) = previous {
            previous.transfer(&mut ui, physical, &mut lease)?;
        }
        if physical && visible {
            ui.painter = self.painter;
            if goal.is_some() {
                ui.observe()?;
            }
        }
        if !self.external_badges {
            ui.reuse(&self.cursor);
        }
        if let Work::Labeled(_, labels) = work {
            // Bind only after inheriting a retained window's wake event.
            // The previous agent or pointer keeps no authority over text
            // on this fresh view, even when the native surface is reused.
            ui.subscribe(&labels);
        }
        if goal.is_some() {
            ui.show(None, ui.language.text("准备操作", "Preparing"), false)?;
        }
        info["cursor"] = json!(visible);
        if visible {
            info["cursor_color"] = json!(format!("#{color:06x}"));
        }
        Ok(Task {
            operator: Operator {
                backend,
                annotations: self.annotations.clone(),
                annotation_service: self.annotation_service.clone(),
                ui: Mutex::new(ui),
            },
            session,
            owner: self,
            continuation: None,
            _lease: lease,
        })
    }
}

/// Drop order matters on cancellation. The UI and held buttons must be
/// released before any other process can acquire the physical lease.
pub struct Task<'a> {
    pub operator: Operator,
    pub session: Session,
    owner: &'a Computer,
    continuation: Option<&'a connected::Presentation>,
    _lease: Option<File>,
}

impl Task<'_> {
    fn finish_pointer(&self, info: &mut Value) {
        if let Backend::Coordinate(device) = &self.operator.backend {
            if let Some(notice) = device.final_pointer_notice() {
                info["pointer_notice"] = notice.receipt();
            }
            // Input is already delivered. A cache write failure must never
            // make the caller retry a completed click.
            if device.pointer_changed()
                && self
                    .session
                    .remember_pointer(device.pointer_anchor())
                    .is_err()
            {
                info["cleanup_errors"]["pointer_cache"] =
                    json!("Could not save the pointer observation.");
            }
        }
    }

    /// Execute an ordered batch under one input lease and one continuous stop
    /// listener. Validate the whole batch before the first side effect. A
    /// caller must inspect the stop receipt and any partial delivery count.
    /// Only the last operation can return an image. Coordinates are relative
    /// to the selected output, as for a model-driven observation loop.
    /// A rejected or failed operation has a zero-based `failed_index`.
    /// `executed` counts completed operations, not partial input events.
    pub async fn perform_batch(
        mut self,
        actions: Vec<Action>,
        stop: &config::Stop,
        info: &mut Value,
    ) -> Result<Option<Vec<u8>>> {
        ensure!(
            (1..=33).contains(&actions.len()),
            "expected up to 32 actions and an observation"
        );
        info["executed"] = serde_json::json!(0);
        let mut jpeg = None;
        // A bad tail rejects the whole batch. Its index cannot be inferred
        // from the zero completed actions, unlike an in-flight failure.
        let mut pending = None;
        let op = &self.operator;
        let result = op
            .run_until_stopped(stop, async {
                for (i, action) in actions.iter().enumerate() {
                    pending = Some((i, "invalid_action"));
                    ensure!(
                        i < 32
                            || matches!(
                                action,
                                Action::Screenshot
                                    | Action::ScreenshotRegion(_)
                                    | Action::Snapshot
                                    | Action::ListWindows
                            ),
                        "too many actions"
                    );
                    match action {
                        Action::Coordinate(a) => {
                            let device = op.desktop()?;
                            ensure!(
                                device.local_coordinates(),
                                "batch requires a selected display"
                            );
                            a.validate(device.size())?;
                            device.validate_keys(a)?;
                        }
                        Action::Accessibility(a) => {
                            op.controls()?;
                            a.summary()?;
                        }
                        Action::Snapshot | Action::ListWindows => {
                            op.controls()?;
                        }
                        Action::Screenshot | Action::ScreenshotRegion(_) => {
                            let device = op.desktop()?;
                            ensure!(i + 1 == actions.len(), "image must be last");
                            if let Action::ScreenshotRegion(area) = action {
                                device.resolve_region(*area)?;
                            }
                        }
                        Action::ListDisplays | Action::Pointer | Action::Annotate(_) => {
                            anyhow::bail!("use a standalone desktop query")
                        }
                    }
                }
                pending = None;
                let mut results = Vec::new();
                for (index, action) in actions.into_iter().enumerate() {
                    // Let the biased guard observe a stop even if the entire
                    // preceding native operation completed synchronously.
                    tokio::task::yield_now().await;
                    op.stop_token().check()?;
                    let stage = match &action {
                        Action::Coordinate(_) => "input_failed",
                        Action::Screenshot | Action::ScreenshotRegion(_) => "screenshot_failed",
                        Action::Accessibility(_) | Action::Snapshot | Action::ListWindows => {
                            "accessibility_failed"
                        }
                        Action::ListDisplays | Action::Pointer | Action::Annotate(_) => {
                            unreachable!("validated above")
                        }
                    };
                    pending = Some((index, stage));
                    let (summary, data, image) = op.perform(action).await?;
                    pending = None;
                    info["executed"] = serde_json::json!(index + 1);
                    self.session.record("direct", &summary)?;
                    if !data.is_null() {
                        results.push(data);
                    }
                    if let Some(image) = image {
                        if let Some((display, region)) = image.crop {
                            describe_region(info, &display, region);
                        }
                        jpeg = Some(image.jpeg);
                    }
                }
                info["data"] = Value::Array(results);
                info["status"] = serde_json::json!("ok");
                Ok(())
            })
            .await;
        // A stop can win the guard on the same poll as a native error.
        // Only publish the operation failure after the stop check.
        if let Err(error) = &result
            && !error.is::<Takeover>()
            && let Some((index, stage)) = pending
        {
            info["failed_index"] = json!(index);
            info["error_code"] = match error.downcast_ref::<desktop::InputError>() {
                Some(reason) => json!(reason),
                None => json!(stage),
            };
        }
        self.finish(result, info).await?;
        if info["reason"] == "user_stop" {
            jpeg = None;
        }
        Ok(jpeg)
    }

    /// Stop input and release the desktop before any report to a model.
    /// The surviving session has no UI capabilities. Cleanup failures are
    /// secondary to the stop receipt and appear in its `cleanup_errors`.
    pub fn interrupt(self, info: &mut Value) -> Session {
        self.finish_interruption(info, "user_stop", &Takeover.to_string())
    }

    fn finish_interruption(mut self, info: &mut Value, reason: &str, message: &str) -> Session {
        info["status"] = json!("handoff");
        info["reason"] = json!(reason);
        info["message"] = json!(message);
        if let Backend::Coordinate(device) = &self.operator.backend {
            device.report_releases(info);
            // A new user instruction after a stop has no old target.
            let _ = self.session.remember_pointer(None);
        }
        let cursor = self.operator.ui.get_mut();
        // An ordinary semantic badge can linger after a successful action.
        // Clear its target and still close the worker if the update failed.
        if matches!(self.operator.backend, Backend::Accessibility(_))
            && let Err(error) = cursor.show(None, "", false)
        {
            info["cleanup_errors"]["hide_cursor"] = json!(format!("{error:#}"));
        }
        if let Err(error) = cursor.finish() {
            info["cleanup_errors"]["close_cursor"] = json!(format!("{error:#}"));
        }
        // A stalled session store must not keep the desktop reserved.
        drop(self.operator);
        drop(self._lease);
        if let Err(error) = self.session.record("interrupted", message) {
            info["cleanup_errors"]["session"] = json!(format!("{error:#}"));
        }
        self.session
    }

    /// Finish the task, retaining only an opted-in visible pointer and its
    /// input lease between operations. A [desktop::Takeover]
    /// becomes a `user_stop` handoff in `info` and returns `Ok(())`. Check the
    /// reason before scheduling more work. Other failures return `Err`.
    pub async fn finish(mut self, result: Result<()>, info: &mut Value) -> Result<()> {
        if result.as_ref().err().is_some_and(|e| e.is::<Takeover>()) {
            drop(self.interrupt(info));
            return Ok(());
        }
        self.finish_pointer(info);
        if let Some(pointer) = self.continuation
            && self.operator.ui.get_mut().visible()
        {
            return pointer.present(self, result);
        }
        // Keep an on-demand grant only across successful tasks in this
        // run. Host grants already have their own independent lifetime.
        #[cfg(target_os = "linux")]
        if result.is_ok()
            && self.owner.wayland_access.is_none()
            && let Some(pointer) = self.continuation
            && let Backend::Coordinate(device) = &self.operator.backend
            && let Some(native) = device.wayland()
        {
            pointer.grant.send_replace(native.grant());
        }
        let ui = self.operator.ui.get_mut();
        // A handoff or failed operation ends the burst. Destroy its window
        // before returning control, even when the controller remains alive.
        if self.owner.external_badges || result.is_err() {
            ui.finish()
        } else {
            ui.park(&self.owner.cursor)
        }
        .context("cannot close agent cursor")?;
        result?;
        if let Backend::Coordinate(device) = self.operator.backend {
            *self.owner.idle.borrow_mut() = device.reusable();
        }
        Ok(())
    }
}
