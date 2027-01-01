//! Pinned conversation snapshots and deadline-driven idle compaction.
//! Reading metadata never acquires the journal's writer lock or decodes
//! archived audio. No task, timer or device is needed outside a known window.
use crate::{App, Command, Controls, Event, Panel, audio, controls::AppSettings, runtime};
use anyhow::{Context, Result, ensure};
use cyberhand::agent::{
    compaction,
    interaction::{CompactionState, Metrics},
};
use cyberhand_computer_use::session::Session;
use cyberhand_config::Config;
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use winit::event_loop::ActiveEventLoop;

#[derive(Clone, Copy, Deserialize, serde::Serialize, Debug, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct IdleCompact {
    pub before_minutes: u32,
    pub min_tokens: u64,
    /// Opt in only to short-lived caches. The lead, token threshold and
    /// expiry checks apply even when this exception is enabled.
    pub allow_cache_ttl_under_10_minutes: bool,
}

impl Default for IdleCompact {
    fn default() -> Self {
        Self {
            before_minutes: 5,
            min_tokens: 16_384,
            allow_cache_ttl_under_10_minutes: false,
        }
    }
}

impl IdleCompact {
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.before_minutes > 0 && self.min_tokens > 0,
            "idle_compact.before_minutes and min_tokens must be positive"
        );
        Ok(())
    }

    fn enabled(self, ttl: u32) -> bool {
        ttl >= 10 || self.allow_cache_ttl_under_10_minutes
    }

    pub fn validate_lead(self, ttl: Option<u32>) -> Result<()> {
        if let Some(ttl) = ttl.filter(|&ttl| self.enabled(ttl)) {
            ensure!(
                self.before_minutes < ttl,
                "idle_compact.before_minutes must be less than cache_ttl_minutes"
            );
        }
        Ok(())
    }

    // Keep wall time for the durable receipt and use a monotonic timer
    // only to schedule a wake. A suspended computer can miss the entire
    // window. In that case a stale request must not be sent on resume.
    fn window(self, ttl: u32, tokens: u64, last: u64, now: u64) -> Option<(u64, u64)> {
        if !self.enabled(ttl)
            || self.before_minutes >= ttl
            || self.before_minutes == 0
            || tokens < self.min_tokens
            || last > now
        {
            return None;
        }
        let expires = last.checked_add(u64::from(ttl) * 60_000)?;
        (now < expires).then_some((expires - u64::from(self.before_minutes) * 60_000, expires))
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
pub struct Summary {
    pub latest: Option<Metrics>,
    pub outcome: Option<&'static str>,
    // Only a final handoff at the actual end of the journal is eligible.
    // Even a checkpoint that keeps this handoff in context invalidates it.
    eligible: Option<(u64, u64, String)>,
    pub compacted: bool,
}

impl Summary {
    pub(super) fn read(home: &Path, pin: &str) -> Result<Self> {
        let mut summary = Self::default();
        Session::visit_records(&home.join("agent"), pin, |event| {
            summary.eligible = None;
            match event.role.as_str() {
                // Never show another request's spend after a failure, a
                // process exit, or an interruption before the first reply.
                // Duplex playback interruptions are not terminal events.
                "user" => summary = Self::default(),
                "done" | "handoff" | "failed" | "interrupted"
                    if event.details["playback"] != true =>
                {
                    summary.latest = serde_json::from_value(event.details["run"].clone()).ok();
                    summary.compacted = false;
                    summary.outcome = Some(match event.role.as_str() {
                        "failed" => "failed",
                        "interrupted" => "interrupted",
                        _ => {
                            // A model name can be reused at another URL.
                            // Receipts without an origin remain readable,
                            // but cannot authorize unattended transmission.
                            summary.eligible = event.details["destination_id"]
                                .as_str()
                                .map(|id| (event.id, event.timestamp_ms, id.to_owned()));
                            "completed"
                        }
                    });
                }
                "compaction" => summary.compacted = true,
                _ => {}
            }
        })?;
        Ok(summary)
    }

    fn window(&self, c: &Controls, now: u64) -> Option<(u64, u64, u64)> {
        let (id, last, destination) = self.eligible.as_ref()?;
        let metrics = self.latest.as_ref()?;
        if !c.valid()
            || metrics.model != c.selected
            || metrics.effort.as_deref() != c.effective_effort()
            || metrics.speed.as_deref() != c.effective_speed()
            || destination != c.destination_id()?
        {
            return None;
        }
        let (start, expires) = c.app.idle_compact?.window(
            c.cache_ttl_minutes()?,
            metrics.context_tokens,
            *last,
            now,
        )?;
        Some((*id, start, expires))
    }
}

struct Job {
    id: u64,
    notify: bool,
    cancel: watch::Sender<bool>,
    pending: Option<Command>,
}

#[derive(Default)]
pub struct State {
    generation: u64,
    pin: Option<String>,
    loading: bool,
    read_failed: bool,
    pub summary: Summary,
    pub last: Option<CompactionState>,
    job: Option<Job>,
}

impl State {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel.send_replace(true);
        }
    }

    pub fn stop(&mut self) -> bool {
        self.cancel();
        self.job
            .as_mut()
            .and_then(|job| job.pending.take())
            .is_some()
    }

    // The writer owns the lease until it posts completion. Queue a
    // submission once rather than racing the worker or blocking the UI.
    pub fn preempt(&mut self, command: Command) -> bool {
        if let Some(job) = &mut self.job {
            job.cancel.send_replace(true);
            job.pending.get_or_insert(command);
            true
        } else {
            false
        }
    }

    // Suppress frame-by-frame retries on a broken journal. Explicitly
    // reopening a report is a new request and can retry a repaired file.
    pub(super) fn retry_read(&mut self) {
        if self.read_failed {
            self.pin = None;
            self.read_failed = false;
        }
    }

    pub fn invalidate(&mut self) {
        self.cancel();
        self.generation += 1;
        self.pin = None;
        self.loading = false;
        self.read_failed = false;
        self.summary = Summary::default();
        self.last = None;
    }
}

impl App {
    // An open slash menu and a native tray can outlive a worker. Refresh
    // their commands without taking focus or rebuilding a file picker.
    fn summary_actions(&mut self) {
        self.controls.summary_job = self.context.job.as_ref().map(|job| job.id);
        if let Some(view) = &mut self.preview
            && view.panel.source.is_some()
        {
            view.panel.source = None;
            view.refresh_picker(&self.controls);
            view.window.request_redraw();
        }
        self.sync_tray();
    }

    // A delayed click on an old menu must not stop a different summary,
    // an admitted task or the user's live microphone.
    pub(super) fn cancel_compaction(&self, id: u64) {
        if self.context.job.as_ref().is_some_and(|job| job.id == id) {
            self.context.cancel();
        }
    }

    // The interactive host owns an in-turn summary. Once its journal is
    // released, a separate worker can complete any request still queued.
    pub(super) fn compaction_state(&self) -> Option<CompactionState> {
        if let Some(run) = &self.engine.run {
            run.control.compaction_state()
        } else if self.context.busy() {
            Some(CompactionState::Running)
        } else {
            self.context.last
        }
    }

    pub fn metrics(&self) -> Option<Metrics> {
        match &self.engine.run {
            Some(run) => run.control.metrics(),
            None => self.context.summary.latest.clone(),
        }
    }

    fn inspect_context(&mut self) -> Result<()> {
        let Some(pin) = &self.controls.app.pinned_session else {
            return Ok(());
        };
        if self.context.pin.as_ref() == Some(pin)
            || self.engine.run.is_some()
            || self.context.busy()
        {
            return Ok(());
        }
        // A successful summary invalidates cached journal metadata. Keep
        // its completion receipt when re-reading that same conversation.
        if self.context.pin.is_some() {
            self.context.invalidate();
        }
        self.context.pin = Some(pin.clone());
        self.context.read_failed = true;
        let pin = pin.clone();
        let proxy = self.engine.proxy.clone().context("missing event loop")?;
        let generation = self.context.generation;
        std::thread::Builder::new()
            .name("session-usage".into())
            .spawn(move || {
                let summary = cyberhand_config::home().and_then(|home| Summary::read(&home, &pin));
                let _ = proxy.send_event(Event::Context(generation, summary));
            })?;
        self.context.loading = true;
        self.context.read_failed = false;
        Ok(())
    }

    pub fn context_loaded(&mut self, id: u64, summary: Result<Summary>) {
        if self.context.generation == id && self.context.pin == self.controls.app.pinned_session {
            self.context.loading = false;
            self.context.read_failed = summary.is_err();
            self.context.summary = summary.unwrap_or_default();
            self.refresh_report();
        }
    }

    pub(super) fn context_panel(&mut self, usage: bool) -> Panel {
        let failed = self.inspect_context().is_err() || self.context.read_failed;
        let c = &self.controls;
        if self.engine.run.is_none() && (failed || self.context.loading) {
            let title = if failed {
                c.tr("无法读取会话", "Cannot read conversation")
            } else {
                c.tr("正在读取会话", "Reading conversation")
            };
            return Panel::choices(title, Vec::new());
        }
        let Some(m) = self.metrics() else {
            return Panel::choices(c.tr("暂无用量记录", "No usage recorded yet"), Vec::new());
        };
        let mut countdown = false;
        let number = |n: u64| n.to_string();
        let mut lines = vec![
            crate::reports::line(crate::controls::clean(&m.model), c.tr("模型", "Model")),
            crate::reports::line(
                crate::controls::clean(c.describe_effort(m.effort.as_deref())),
                c.tr("思考强度", "Effort"),
            ),
        ];
        if let Some(speed) = m.speed.as_deref() {
            lines.push(crate::reports::line(
                c.describe_speed(Some(speed)),
                c.tr("请求速度", "Requested speed"),
            ));
        }
        if let Some(tier) = m.reported_tier.as_deref() {
            // Show the wire identifier so "priority" and a silent
            // fallback to "default" are distinguishable in /usage.
            lines.push(crate::reports::line(
                crate::controls::clean(tier),
                c.tr("服务回报", "Reported tier"),
            ));
        }
        let mut add = |zh, en, value: String| {
            lines.push(crate::reports::line(c.tr(zh, en), value));
        };
        if usage {
            let u = m.usage;
            add("输入", "Input", number(u.input_tokens));
            add("输出", "Output", number(u.output_tokens));
            let hits = if u.input_tokens == 0 {
                "—".into()
            } else {
                format!(
                    "{}    {:.1}%",
                    u.cached_input_tokens,
                    100. * u.cached_input_tokens as f64 / u.input_tokens as f64
                )
            };
            add("缓存命中", "Cached input", hits);
            add("写入缓存", "Cache writes", number(u.cache_write_tokens));
            if u.web_search_requests > 0 {
                add(
                    "服务端搜索",
                    "Hosted searches",
                    number(u.web_search_requests),
                );
            }
            if u.web_fetch_requests > 0 {
                add("服务端抓取", "Hosted fetches", number(u.web_fetch_requests));
            }
            add("推理轮数", "Turns", m.turns.to_string());
            add("重试", "Retries", m.retries.to_string());
            add("压缩", "Compactions", m.compactions.to_string());
        } else {
            let label = if m.estimated { "≈" } else { "" };
            add(
                "最近上下文",
                "Last context",
                format!("{label}{} tokens", m.context_tokens),
            );
            if m.model == c.selected {
                if let Some(size) = c.context_window() {
                    add("上下文窗口", "Context window", format!("{size} tokens"));
                }
                if let Some(ttl) = c.cache_ttl_minutes() {
                    add("缓存时长", "Cache lifetime", format!("{ttl} min"));
                }
            }
            let now = wall_ms();
            let state = self.compaction_state();
            let status = if state == Some(CompactionState::Queued) {
                c.tr("已排队", "Queued").into()
            } else if state == Some(CompactionState::Running) {
                c.tr("正在压缩", "Compacting").into()
            } else if state == Some(CompactionState::Failed) {
                c.tr("压缩失败", "Failed").into()
            } else if state == Some(CompactionState::Cancelled) {
                c.tr("已取消", "Cancelled").into()
            } else if state == Some(CompactionState::Unchanged) {
                c.tr("无变化", "Unchanged").into()
            } else if state == Some(CompactionState::Completed)
                || (self.engine.run.is_none() && self.context.summary.compacted)
            {
                c.tr("已压缩", "Compacted").into()
            } else if self.engine.run.is_none()
                && let Some((_, start, _)) = self.context.summary.window(c, now)
            {
                countdown = true;
                format!("{} s", start.saturating_sub(now).div_ceil(1000))
            } else {
                c.tr("未安排", "Not scheduled").into()
            };
            add("会话压缩", "Compaction", status);
        }
        let title = if self.engine.run.is_some() {
            c.tr("当前请求", "Current request")
        } else {
            match self.context.summary.outcome {
                Some("interrupted") => c.tr("最近停止的请求", "Last request stopped"),
                Some("failed") => c.tr("最近失败的请求", "Last request failed"),
                _ => c.tr("最近完成的请求", "Last completed request"),
            }
        };
        Panel::choices(title, lines).countdown(countdown)
    }

    pub fn idle_deadline(&mut self, now: Instant) -> Option<Instant> {
        if self.context.busy()
            || self.engine.preparing
            || self.engine.run.is_some()
            || !self.controls.valid()
            || self.controls.app.idle_compact.is_none()
            || self.engine.dictation.is_some()
            || self.input().device_state() != audio::State::Off
            || self.delivery.as_ref().is_some_and(|v| v.waiting())
        {
            return None;
        }
        if self.inspect_context().is_err() {
            return None;
        }
        let wall = wall_ms();
        let (last_event, start, expires) = self.context.summary.window(&self.controls, wall)?;
        if start > wall {
            return now.checked_add(Duration::from_millis(start - wall));
        }
        // Consume the deadline even on a failure. The transport already
        // retries transient errors. An event loop must not retry at frame rate.
        self.context.summary.eligible = None;
        if self
            .start_compaction(
                compaction::Request::Idle { last_event },
                Some(expires),
                false,
            )
            .is_err()
        {
            self.context.last = Some(CompactionState::Failed);
            eprintln!("Cannot start idle compaction");
        }
        None
    }

    pub fn compact(&mut self, events: &ActiveEventLoop, focus: Option<String>) -> Result<()> {
        let c = &self.controls;
        if self.context.busy() {
            return self.panel(
                events,
                Panel::notice(c.tr("正在压缩会话", "Compacting conversation")),
            );
        }
        if let Some(run) = &self.engine.run {
            let queued = run.control.compact(focus).is_ok();
            let notice = if queued {
                c.tr(
                    "将在下一轮推理前压缩",
                    "Compaction queued for the next turn",
                )
            } else {
                c.tr("暂时无法安排压缩", "Cannot queue compaction now")
            };
            return self.panel(events, Panel::notice(notice));
        }
        if c.app.pinned_session.is_none() || c.selected.is_empty() || !c.valid() {
            return self.panel(
                events,
                Panel::notice(c.selection_notice().unwrap_or_else(|| {
                    c.tr("请先选择模型和会话", "Select a model and a conversation")
                })),
            );
        }
        if self
            .start_compaction(compaction::Request::Manual(focus), None, true)
            .is_err()
        {
            return self.panel(
                events,
                Panel::notice(
                    self.controls
                        .tr("无法开始压缩", "Could not start compaction"),
                ),
            );
        }
        self.panel(
            events,
            Panel::notice(self.controls.tr("正在压缩会话", "Compacting conversation")),
        )
    }

    pub(super) fn start_compaction(
        &mut self,
        request: compaction::Request,
        expires: Option<u64>,
        notify: bool,
    ) -> Result<()> {
        ensure!(
            self.controls.valid(),
            "check /model, /effort and /speed first"
        );
        self.start_compaction_for(request, expires, notify, self.controls.chosen_input())
    }

    // A fresh request uses the picker. A queued request released by
    // handoff instead inherits the worker that accepted it. Picking
    // another provider must never redirect a pending summary to it.
    pub(super) fn start_compaction_for(
        &mut self,
        request: compaction::Request,
        expires: Option<u64>,
        notify: bool,
        origin: crate::controls::InputProfile,
    ) -> Result<()> {
        let proxy = self.engine.proxy.clone().context("missing event loop")?;
        let pin = self
            .controls
            .app
            .pinned_session
            .clone()
            .context("missing pin")?;
        let model = origin.model;
        let effort = origin.effort;
        let speed = origin.speed;
        let loaded = origin.loaded;
        let policy = self.controls.app.idle_compact;
        let ultrahand = origin.ultrahand;
        // Compare saved choices with the saved snapshot, never with a
        // temporary model or effort chosen for just this desktop session.
        let saved_model = self.controls.app.model.clone();
        let saved_effort = self.controls.app.efforts.get(&model).cloned();
        let saved_speed = self.controls.app.speeds.get(&model).cloned();
        let conversation = self.engine.conversation.clone();
        let (cancel, mut rx) = watch::channel(false);
        let consent = rx.clone();
        self.engine.sequence += 1;
        let id = self.engine.sequence;
        let worker = std::thread::Builder::new()
            .name("session-compaction".into())
            .stack_size(8 << 20);
        worker.spawn(move || {
            let execute = || -> Result<bool> {
                let home = cyberhand_config::home()?;
                let mut config = loaded.for_turn(&home, &model)?;
                config.agent.model.clone_from(&model);
                config.agent.effort = effort;
                config.agent.speed = speed;
                config.agent.ultrahand = ultrahand;
                // An out-of-band summary has no user task or hosted clock.
                config.agent.persistent = false;
                // Manual and idle compaction may precede the next user
                // message. Carry only the activation into the checkpoint.
                let user_voice = match config.models.get(&model) {
                    Some(m) if crate::user_voice::Destination::for_model(m).is_some() => {
                        crate::user_voice::active_id(&home)?
                    }
                    _ => None,
                };
                let guard = || {
                    ensure!(
                        !*consent.borrow() && consent.has_changed().is_ok(),
                        "compaction cancelled"
                    );
                    ensure!(
                        expires.is_none_or(|deadline| wall_ms() < deadline),
                        "cache window ended"
                    );
                    let app: AppSettings = cyberhand_config::read_jsonc(&home, "app")?;
                    // The worker may have waited on a slow summary. Recheck
                    // consent at the journal boundary as well as before
                    // dispatch, so a retired route cannot publish a checkpoint.
                    loaded.check(&Config::read(&home)?, &model)?;
                    ensure!(
                        app.pinned_session.as_ref() == Some(&pin),
                        "pinned session changed"
                    );
                    if expires.is_some() {
                        ensure!(
                            app.idle_compact == policy
                                && app.model == saved_model
                                && app.efforts.get(&model) == saved_effort.as_ref()
                                && app.speeds.get(&model) == saved_speed.as_ref(),
                            "idle compaction settings changed"
                        );
                    }
                    Ok(())
                };
                runtime::runtime()?.block_on(async {
                    let summary = compaction::run(
                        &home,
                        &config,
                        &pin,
                        request,
                        &conversation,
                        user_voice,
                        guard,
                    );
                    tokio::select! {
                        biased;
                        _ = rx.changed() => Ok(false),
                        _ = async {
                            if let Some(end) = expires {
                                let remaining = end.saturating_sub(wall_ms());
                                tokio::time::sleep(Duration::from_millis(remaining)).await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => Ok(false),
                        result = summary => result,
                    }
                })
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(execute))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("compaction worker failed")));
            let _ = proxy.send_event(Event::Compacted(id, result));
        })?;
        self.context.job = Some(Job {
            id,
            notify,
            cancel,
            pending: None,
        });
        self.summary_actions();
        Ok(())
    }

    pub fn compact_finished(
        &mut self,
        events: &ActiveEventLoop,
        id: u64,
        result: Result<bool>,
    ) -> Result<()> {
        if self.context.job.as_ref().is_none_or(|job| job.id != id) {
            return Ok(());
        }
        let job = self.context.job.take().unwrap();
        let cancelled = *job.cancel.borrow();
        // A committed append wins even if a cancellation raced the reply.
        // A later unchanged or cancelled request must not look successful
        // just because an older checkpoint still exists in the journal.
        self.context.last = Some(match result {
            Ok(true) => {
                self.context.invalidate();
                CompactionState::Completed
            }
            _ if cancelled => CompactionState::Cancelled,
            Ok(false) => CompactionState::Unchanged,
            Err(_) => CompactionState::Failed,
        });
        // Publish the completed state and any invalidation together.
        // An open /context can now read the committed checkpoint once.
        self.summary_actions();
        if let Some(command) = job.pending {
            self.engine.preparing = false;
            return self.execute(events, command);
        }
        if !cancelled
            && job.notify
            && self.preview.as_ref().is_some_and(|v| {
                v.showcase.is_none() && (!v.panel.active() || v.panel.expires.is_some())
            })
        {
            let c = &self.controls;
            let label = match result {
                Ok(true) => c.tr(
                    "会话已压缩，原始记录已保留",
                    "Compacted. Original history retained",
                ),
                Ok(false) => c.tr("没有可压缩的历史", "No history to compact"),
                Err(ref e) if e.is::<crate::controls::ReloadRequired>() => c.tr(
                    "模型设置已变更，请用 /reload 重读",
                    "Model settings changed. Use /reload",
                ),
                Err(_) => c.tr(
                    "压缩失败，未替换上下文",
                    "Compaction failed. Context unchanged",
                ),
            };
            self.panel(events, Panel::notice(label))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_targets_only_the_summary_that_created_the_menu() {
        let mut app = App::default();
        let (cancel, rx) = watch::channel(false);
        app.context.job = Some(Job {
            id: 42,
            notify: true,
            cancel,
            pending: None,
        });
        app.summary_actions();
        for task in [crate::Task::Idle, crate::Task::Stopped] {
            let query = |line| Panel::query(&app.controls, task, line).accept();
            assert_eq!(query("stop"), Some(Command::CancelCompaction(42)));
            assert_eq!(query("stop typo"), None);
            assert!(
                app.controls
                    .menu(task, true)
                    .items
                    .iter()
                    .any(|item| { item.command == Some(Command::CancelCompaction(42)) })
            );
        }
        app.cancel_compaction(41);
        assert!(!*rx.borrow());
        app.cancel_compaction(42);
        assert!(*rx.borrow());
        app.context.job = None;
        app.summary_actions();
        assert_eq!(
            Panel::query(&app.controls, crate::Task::Idle, "stop").accept(),
            None
        );
    }

    #[test]
    fn the_first_submission_preempts_a_summary_and_stop_revokes_it() {
        let (cancel, rx) = watch::channel(false);
        let mut state = State {
            job: Some(Job {
                id: 1,
                notify: false,
                cancel,
                pending: None,
            }),
            ..Default::default()
        };
        assert!(state.preempt(Command::Continue));
        assert!(*rx.borrow());
        assert!(state.preempt(Command::Submit(crate::Action::Send)));
        assert_eq!(state.job.as_ref().unwrap().pending, Some(Command::Continue));
        assert!(state.stop());
        assert!(!state.stop());
    }

    #[test]
    fn short_lifetime_requires_explicit_consent_and_always_checks_the_lead() -> Result<()> {
        let defaults: IdleCompact = serde_json::from_str("{}")?;
        assert_eq!(defaults, IdleCompact::default());
        assert!(defaults.window(9, 50_000, 0, 240_000).is_none());
        assert!(defaults.window(10, 16_383, 0, 300_000).is_none());
        assert_eq!(
            defaults.window(10, 16_384, 0, 300_000),
            Some((300_000, 600_000))
        );
        assert!(defaults.window(10, 50_000, 0, 600_000).is_none());
        assert!(defaults.window(10, 50_000, 10, 1).is_none());
        assert!(defaults.window(10, 50_000, u64::MAX, u64::MAX).is_none());
        let short: IdleCompact = serde_json::from_str(
            r#"{"allow_cache_ttl_under_10_minutes":true, "before_minutes":2}"#,
        )?;
        assert!(short.validate_lead(Some(2)).is_err());
        assert!(short.validate_lead(Some(1)).is_err());
        assert_eq!(
            short.window(5, 20_000, 0, 299_999),
            Some((180_000, 300_000))
        );
        assert!(short.window(5, 20_000, 0, 300_000).is_none());
        assert!(short.window(5, 1, 0, 299_999).is_none());
        assert!(serde_json::from_str::<IdleCompact>(r#"{"force":true}"#).is_err());
        Ok(())
    }

    #[test]
    fn model_selection_validates_an_opted_in_short_cache_before_applying_it() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        std::fs::write(
            root.join("models.json"),
            r#"{"providers":{"p":{"base_url":"http://127.0.0.1:9/v1","models":[{"id":"m","cache_ttl_minutes":5}]}}}"#,
        )?;
        let app = root.join("app.jsonc");
        std::fs::write(&app, r#"{"model":"p/m","idle_compact":{}}"#)?;
        let mut controls = Controls::default();
        controls.load(root)?;
        let ttl = controls.cache_ttl_minutes().unwrap();
        assert!(!controls.app.idle_compact.unwrap().enabled(ttl));
        // The default lead is the entire lifetime. Opting in to short
        // caches must not schedule immediate work or poison a valid reload.
        std::fs::write(
            &app,
            r#"{"model":"p/m","idle_compact":{"allow_cache_ttl_under_10_minutes":true}}"#,
        )?;
        assert!(controls.load(root).is_err());
        assert!(!controls.app.idle_compact.unwrap().enabled(ttl));
        std::fs::write(
            &app,
            r#"{"model":"p/m","idle_compact":{"allow_cache_ttl_under_10_minutes":true,"before_minutes":2}}"#,
        )?;
        controls.load(root)?;
        let policy = controls.app.idle_compact.unwrap();
        assert_eq!(policy.window(ttl, 16_384, 0, 0), Some((180_000, 300_000)));
        Ok(())
    }

    #[test]
    fn journal_tail_invalidates_idle_work_even_when_a_checkpoint_keeps_recent_turns() -> Result<()>
    {
        let home = tempfile::tempdir()?;
        let root = home.path();
        std::fs::write(
            root.join("models.json"),
            r#"{"providers":{"p":{"base_url":"http://127.0.0.1:9/v1","models":[{"id":"m","cache_ttl_minutes":30}]}}}"#,
        )?;
        let mut log = Session::open(
            &root.join("agent"),
            None,
            false,
            String::new(),
            String::new(),
        )?;
        std::fs::write(
            root.join("app.json"),
            serde_json::json!({"pinned_session":log.id,"model":"p/m","idle_compact":{}})
                .to_string(),
        )?;
        let mut c = Controls::default();
        c.load(root)?;
        let metrics = Metrics {
            model: "p/m".into(),
            context_tokens: 50_000,
            ..Default::default()
        };
        log.record("user", "goal")?;
        log.record_event("done", "finished", serde_json::json!({"run":metrics}))?;
        assert!(Summary::read(root, &log.id)?.window(&c, 0).is_none());
        let done = log.next_id();
        log.record_event(
            "done",
            "finished",
            serde_json::json!({
                "run":metrics, "destination_id":c.destination_id()
            }),
        )?;
        let summary = Summary::read(root, &log.id)?;
        let time = log.history.last().unwrap().timestamp_ms;
        assert_eq!(
            summary.window(&c, time),
            Some((done, time + 1_500_000, time + 1_800_000))
        );
        c.level = Some("changed".into());
        assert!(summary.window(&c, time).is_none());
        c.level = None;
        // A provider edit can keep the name and effort unchanged. Even
        // a newly loaded catalog must not revive the old cache timer.
        std::fs::write(
            root.join("models.json"),
            r#"{"providers":{"p":{"base_url":"http://127.0.0.1:8/v1","models":[{"id":"m","cache_ttl_minutes":30}]}}}"#,
        )?;
        c.load(root)?;
        assert!(summary.window(&c, time).is_none());
        log.record_event(
            "compaction",
            "summary",
            serde_json::json!({"first_kept_id":done}),
        )?;
        let summary = Summary::read(root, &log.id)?;
        assert!(summary.compacted);
        assert!(summary.window(&c, time).is_none());
        assert_eq!(summary.latest.unwrap().context_tokens, 50_000);
        for role in ["failed", "interrupted"] {
            log.record("user", "next request")?;
            assert!(Summary::read(root, &log.id)?.latest.is_none());
            let failed = Metrics {
                context_tokens: 41_234,
                retries: 3,
                ..metrics.clone()
            };
            log.record_event(role, "incomplete", serde_json::json!({"run":failed}))?;
            let summary = Summary::read(root, &log.id)?;
            assert_eq!(summary.outcome, Some(role));
            assert!(summary.window(&c, time).is_none());
            assert!(!summary.compacted);
            assert_eq!(summary.latest.as_ref().unwrap().context_tokens, 41_234);
            assert_eq!(summary.latest.unwrap().retries, 3);
        }
        Ok(())
    }
}
