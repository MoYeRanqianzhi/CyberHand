//! Long-running operations can change while the input stays open. Keep
//! readouts tied to the visible panel, not to the task that opened it.
//! A late event may update a report, never unhide it or focus an editor.
use crate::{
    App, Command, Item, Panel,
    controls::{SelectionIssue, clean},
    wake,
};
use anyhow::Result;
use std::time::{Duration, Instant};
use winit::event_loop::ActiveEventLoop;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Report {
    Status,
    Context,
    Usage,
}

impl Panel {
    pub(super) fn countdown(mut self, active: bool) -> Self {
        if active {
            self.report_at = Some(Instant::now() + Duration::from_secs(1));
        }
        self
    }
}

impl App {
    pub(super) fn last_failure(&self) -> Option<crate::runtime::RequestFailure> {
        self.engine.last_result.as_ref()?.failure
    }

    fn report_panel(&mut self, kind: Report) -> Panel {
        let mut panel = match kind {
            Report::Status => self.status_panel(),
            Report::Context | Report::Usage => self.context_panel(kind == Report::Usage),
        };
        panel.report = Some(kind);
        panel
    }

    pub(super) fn open_report(&mut self, events: &ActiveEventLoop, kind: Report) -> Result<()> {
        if kind != Report::Status {
            self.context.retry_read();
        }
        let panel = self.report_panel(kind);
        self.panel(events, panel)
    }

    pub(super) fn refresh_report(&mut self) {
        let Some(kind) = self.preview.as_ref().and_then(|v| v.panel.report) else {
            return;
        };
        let next = self.report_panel(kind);
        if let Some(view) = &mut self.preview
            && view.panel.refresh_report(next)
        {
            view.window.request_redraw();
        }
    }

    // Everything except a visible countdown is event-driven. In
    // particular, opening /usage must not poll a large journal.
    pub(super) fn report_deadline(&mut self, now: Instant) -> Option<Instant> {
        let view = self.preview.as_ref()?;
        if view.occluded || view.panel.report.is_none() {
            return None;
        }
        let due = view.panel.report_at?;
        if due > now {
            return Some(due);
        }
        self.refresh_report();
        self.preview.as_ref()?.panel.report_at
    }

    // The former single tooltip could clip the only hint about a
    // hidden question. Put the answer action first, ahead of diagnostics.
    // `Show` also restores a spoken question or a question behind an
    // older card, whereas restoring the stack alone shows its last page.
    fn status_panel(&self) -> Panel {
        let c = &self.controls;
        let pending = self.pending_question();
        let run = self.engine.run.as_ref();
        let mut rows = Vec::new();
        let title = if self.engine.admission_target().is_some() {
            rows.push(line(
                c.tr("取消准备，保留草稿", "Cancel and keep draft"),
                "Esc",
            ));
            c.tr("正在准备输入", "Preparing input")
        } else if pending {
            let mut action = Item::new(c.tr("回答问题", "Answer question"), Command::Show);
            action.hint = "Enter".into();
            rows.push(action);
            c.tr("等待回答", "Awaiting reply")
        } else {
            c.task(self.input().task)
        };
        if let Some(failure) = self.last_failure() {
            rows.push(line(
                failure.advice(c),
                failure.http_status.map_or_else(
                    || c.tr("上次失败", "Last error").to_owned(),
                    |status| format!("HTTP {status}"),
                ),
            ));
            if let Some(count) = failure.unconfirmed_attachments {
                rows.push(line(
                    c.tr("请按需重新添加附件", "Reattach files if needed"),
                    count.to_string(),
                ));
            }
        }
        if let Some(summary) = self.activity_summary() {
            rows.push(line(summary, c.tr("当前操作", "Activity")));
        }
        let retry = run
            .filter(|r| !r.stopping)
            .and_then(|r| r.control.retry_status());
        if let Some((attempt, delay)) = retry {
            let seconds = delay.as_millis().div_ceil(1000);
            rows.push(line(
                if c.chinese {
                    format!("第 {attempt} 次重试")
                } else {
                    format!("Retry {attempt}")
                },
                format!("{seconds} s"),
            ));
        }
        if self.engine.sharing_desktop() {
            rows.push(line(c.tr("正在共享主屏", "Sharing primary screen"), ""));
        }
        let current = run.and_then(|r| r.control.active_profile());
        if self.channel_pending(current.as_ref()) {
            rows.push(line(
                c.tr("下次任务使用新渠道", "New provider route next task"),
                "",
            ));
        }
        // Until admission, only the input destination is bound. An
        // unset per-input effort can still inherit the model default.
        let bound = c.bound_input.as_ref().filter(|p| p.model != c.selected);
        let active = current
            .as_ref()
            .map(|p| (p.model.as_str(), p.effort.as_deref(), p.speed.as_deref()))
            .or_else(|| bound.map(|p| (p.model.as_str(), p.effort.as_deref(), p.speed.as_deref())));
        let switching = active.is_some_and(|(model, effort, speed)| {
            model != c.selected || effort != c.effective_effort() || speed != c.effective_speed()
        });
        // Leave the wider column for routing identifiers. A new selection
        // is not evidence that the worker has switched providers yet.
        if switching && let Some((model, effort, speed)) = active {
            rows.push(line(clean(model), c.tr("当前模型", "Active model")));
            rows.push(line(
                clean(c.describe_effort(effort)),
                c.tr("当前强度", "Active effort"),
            ));
            if speed.is_some() || c.has_speeds() {
                rows.push(line(
                    c.describe_speed(speed),
                    c.tr("当前速度", "Active speed"),
                ));
            }
        }
        // A removed tier has a direct repair action on its own row.
        // Don't label it as a reasoning failure, or make a valid selection
        // appear to have silently fallen back to the provider default.
        if c.issue == Some(SelectionIssue::Missing) {
            rows.push(repair(
                c.tr("重新选择主模型", "Choose an available model"),
                Command::Models,
            ));
        } else {
            rows.push(line(
                clean(c.current()),
                if switching {
                    c.tr("待切换模型", "Queued model")
                } else {
                    c.tr("模型", "Model")
                },
            ));
            if c.issue == Some(SelectionIssue::Effort) {
                rows.push(repair(
                    c.tr("思考强度已失效，重新选择", "Choose a supported effort"),
                    Command::Efforts,
                ));
            } else {
                rows.push(line(
                    clean(c.describe_effort(c.effective_effort())),
                    if switching {
                        c.tr("待切换强度", "Queued effort")
                    } else {
                        c.tr("思考强度", "Effort")
                    },
                ));
            }
            if c.speed_needs_reset() {
                rows.push(repair(
                    c.tr("速度已失效，重新选择", "Choose a supported speed"),
                    Command::Speeds,
                ));
            } else if c.has_speeds() {
                rows.push(line(
                    c.describe_speed(c.effective_speed()),
                    if switching {
                        c.tr("待切换速度", "Queued speed")
                    } else {
                        c.tr("推理速度", "Inference speed")
                    },
                ));
            }
        }
        for (name, enabled, running) in [
            ("Ultrahand", c.ultrahand(), run.map(|r| r.ultrahand)),
            (
                c.tr("持续模式", "Persistent"),
                c.persistent(),
                run.map(|r| r.persistent),
            ),
        ] {
            let state = match (enabled, running) {
                (true, Some(false)) => c.tr("下次开启", "Next task on"),
                (false, Some(true)) => c.tr("下次关闭", "Next task off"),
                (true, _) => c.tr("已开启", "On"),
                _ => continue,
            };
            rows.push(line(name, state));
        }
        if let Some(id) = &c.app.pinned_session {
            rows.push(line(
                c.tr("固定会话", "Pinned chat"),
                id.chars().take(8).collect::<String>(),
            ));
        }
        if self.reload_later.is_some() {
            rows.push(line(c.tr("空闲后重载", "Reload when idle"), ""));
        }
        let queued = run.map_or(0, |r| r.control.queued_messages());
        if queued != 0 {
            rows.push(line(
                c.tr("排队中的消息", "Queued messages"),
                queued.to_string(),
            ));
        }
        if self.outbox.loading() != 0 {
            rows.push(line(
                c.tr("准备中的消息", "Preparing messages"),
                self.outbox.loading().to_string(),
            ));
        }
        rows.extend(self.recovery_choices());
        if let Some(status) = self.voice_status() {
            rows.push(line(status, ""));
        }
        for service in c.unavailable_services() {
            rows.push(line(service, c.tr("服务不可用", "Unavailable")));
        }
        for shortcut in self
            .shortcuts
            .unavailable
            .iter()
            .filter_map(|key| c.app.shortcut(*key))
        {
            rows.push(line(
                wake::Wake::label(shortcut),
                c.tr("快捷键冲突", "Key conflict"),
            ));
        }
        #[cfg(target_os = "linux")]
        if let Some(access) = &self.engine.wayland_access {
            use cyberhand_computer_use::desktop::WaylandStatus;
            let label = match access.status() {
                WaylandStatus::Pending => c.tr("等待桌面授权", "Awaiting desktop access"),
                WaylandStatus::Direct => c.tr("原生桌面控制", "Native desktop control"),
                WaylandStatus::Shared => c.tr("桌面已授权", "Desktop authorized"),
                WaylandStatus::Unavailable => {
                    c.tr("重启可重新授权桌面", "Restart for desktop access")
                }
            };
            rows.push(line(label, "Wayland"));
        }
        Panel::choices(title, rows).countdown(retry.is_some())
    }
}

fn repair(label: &str, command: Command) -> Item {
    Item {
        hint: "Enter".into(),
        ..Item::new(label, command)
    }
}

pub(super) fn line(label: impl Into<String>, hint: impl Into<String>) -> Item {
    Item {
        label: label.into(),
        hint: hint.into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{controls::TrayGroup, input::Task, settings::Setting};
    use std::fs;

    #[test]
    fn retired_tiers_offer_their_own_repair_and_keep_the_other_choice_visible() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::write(
            home.path().join("models.json"),
            r#"{"providers":{"p":{
            "base_url":"http://127.0.0.1:9/v1","models":[{
                "id":"m","efforts":["high"],"speeds":["fast"]
            }]
        }}}"#,
        )?;
        fs::write(
            home.path().join("config.json"),
            r#"{"agent":{"model":"p/m","effort":"old","speed":"removed"}}"#,
        )?;
        let mut app = App::default();
        for fix_speed_first in [false, true] {
            app.controls.load(home.path())?;
            let mut panel = app.status_panel();
            panel.step(true);
            assert_eq!(panel.accept(), Some(Command::Efforts));
            panel.step(true);
            assert_eq!(panel.accept(), Some(Command::Speeds));

            let speed = Setting::Speed("p/m".into(), Some("fast".into()));
            let effort = Setting::Effort("p/m".into(), Some("high".into()));
            let (first, second) = if fix_speed_first {
                (&speed, &effort)
            } else {
                (&effort, &speed)
            };
            app.controls.select(first, None)?;
            assert!(!app.controls.valid());
            let mut panel = app.status_panel();
            panel.step(true);
            let menu = app.controls.menu(Task::Idle, true);
            let heading = |group| {
                &menu
                    .items
                    .iter()
                    .find(|i| i.group == Some(group))
                    .unwrap()
                    .label
            };
            if fix_speed_first {
                assert_eq!(panel.accept(), Some(Command::Efforts));
                assert_eq!(app.controls.effective_speed(), Some("fast"));
                assert!(
                    heading(TrayGroup::Speeds).contains(app.controls.describe_speed(Some("fast")))
                );
            } else {
                assert_eq!(panel.selected_item().unwrap().label, "high");
                assert_eq!(app.controls.effective_effort(), Some("high"));
                assert!(heading(TrayGroup::Efforts).contains("high"));
                panel.step(true);
                assert_eq!(panel.accept(), Some(Command::Speeds));
            }
            app.controls.select(second, None)?;
            assert!(app.controls.valid());
        }
        Ok(())
    }
}
