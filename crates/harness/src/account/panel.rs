//! A local picker owns both the visible sign-in challenge and its
//! cancellation sender. No authorization is a standing consent to call.
use super::{AppSettings, Readings, compare, open};
use crate::{
    App, Event, Item, Panel,
    controls::{Command, Controls, SkydiveProfile, clean},
    runtime::runtime,
    settings::Setting,
};
use anyhow::{Context, Result, ensure};
use cyberhand::agent::skydive::account::{self, Prompt, Status, Usage, Window};
use cyberhand_config::{Config, home, read_jsonc};
use std::{path::Path, thread};
use tokio::sync::oneshot;
use winit::event_loop::ActiveEventLoop;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Menu,
    Profiles,
    Select(String),
    Browser,
    Device,
    CopyCode,
    Open,
    Probe,
    ProbeAll,
    ConfirmLogout,
    Logout,
}

pub(crate) struct Wait {
    id: u64,
    _cancel: oneshot::Sender<()>,
    prompt: Option<Prompt>,
    opening: bool,
}

pub(crate) enum Update {
    Prompt(Prompt),
    Opened(bool),
    Copied(bool),
    Finished(Result<Report>),
}

pub(crate) enum Report {
    Current(Status, Option<Usage>),
    Comparison(Readings),
}

fn item(label: &str, action: Action) -> Item {
    Item::new(label, Command::Account(action))
}

fn panel(title: &str, rows: Vec<Item>) -> Panel {
    let mut panel = Panel::choices(title, rows);
    panel.settings = true;
    panel.account = true;
    panel
}

fn window_label<'a>(c: &Controls, window: &Window, fallback: &'a str) -> &'a str {
    if window.trial {
        return c.tr("试用额度", "Trial");
    }
    match window.seconds {
        Some(18_000) => c.tr("5 小时", "5 hours"),
        Some(604_800) => c.tr("每周", "Weekly"),
        _ => fallback,
    }
}

// Summarize only the explicit allowance fields. Provider error messages
// and the account identifiers in a raw response never enter a panel.
fn summary(c: &Controls, reading: &Result<Usage>) -> String {
    let usage = match reading {
        Ok(usage) => usage,
        Err(e) => {
            return match e.to_string().as_str() {
                "Skydive sign-in required" | "Skydive authentication failed" => {
                    c.tr("请登录", "Sign in")
                }
                "Skydive access denied" => c.tr("无权限", "Access denied"),
                "Skydive rate limit reached" => c.tr("用量受限", "Usage limited"),
                "Skydive API key unavailable" => c.tr("缺少密钥", "Missing key"),
                _ => c.tr("检查失败", "Check failed"),
            }
            .into();
        }
    };
    if usage.limited == Some(true) {
        return c.tr("用量受限", "Usage limited").into();
    }
    let mut details = vec![];
    for (name, window) in [("1", &usage.primary), ("2", &usage.secondary)] {
        if let Some(w) = window {
            // The narrow hint column has room for two short readings.
            // Leave the full window labels and reset times to the detail view.
            let label = match (w.trial, w.seconds) {
                (true, _) => c.tr("试用", "Trial"),
                (_, Some(18_000)) => "5h",
                (_, Some(604_800)) => "7d",
                _ => name,
            };
            details.push(format!("{label} {}%", (w.used_percent * 10.).floor() / 10.));
        }
    }
    if details.is_empty() {
        return if usage.limited == Some(false) {
            c.tr("服务可用", "Available").into()
        } else {
            c.tr("未返回额度", "No usage reported").into()
        };
    }
    details.join(" · ")
}

fn profiles(c: &Controls, readings: Option<Readings>) -> Panel {
    let mut rows: Vec<_> = c
        .skydive_profiles
        .keys()
        .map(|id| {
            Item::choice(
                clean(id),
                readings
                    .as_ref()
                    .and_then(|r| r.get(id))
                    .map(|reading| summary(c, reading))
                    .unwrap_or_default(),
                Command::Account(Action::Select(id.clone())),
                c.app.skydive.as_ref() == Some(id),
            )
        })
        .collect();
    if c.skydive_profiles
        .values()
        .filter(|p| p.discovery)
        .nth(1)
        .is_some()
    {
        rows.push(item(
            c.tr("检查全部账号配置的额度", "Check usage for all profiles"),
            Action::ProbeAll,
        ));
    }
    panel(
        if readings.is_some() {
            c.tr("Skydive 账号配置与已用额度", "Skydive profiles and usage")
        } else {
            c.tr("选择 Skydive 账号配置", "Select Skydive profile")
        },
        rows,
    )
}

fn allowance(c: &Controls, usage: &Usage) -> Vec<Item> {
    let mut rows = vec![];
    let status = match usage.limited {
        Some(true) => c.tr("当前用量受限", "Usage limited"),
        Some(false) => c.tr("服务可用", "Service available"),
        None => c.tr("未返回限额状态", "Limit status unavailable"),
    };
    rows.push(Item {
        label: status.into(),
        hint: usage.credits.map_or_else(String::new, |value| {
            format!("{} {value:.2}", c.tr("余额", "Credits"))
        }),
        ..Item::default()
    });
    for (label, window) in [
        (c.tr("主额度", "Primary"), &usage.primary),
        (c.tr("次额度", "Secondary"), &usage.secondary),
    ] {
        if let Some(w) = window {
            let label = window_label(c, w, label);
            let reset = w.reset_after_seconds.or_else(|| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_secs();
                Some(w.reset_at?.saturating_sub(now))
            });
            rows.push(Item {
                label: format!("{label}   {:.1}% {}", w.used_percent, c.tr("已用", "used")),
                hint: reset.map_or_else(String::new, |seconds| {
                    format!(
                        "{} {}m",
                        c.tr("重置倒计时", "Resets in"),
                        seconds.div_ceil(60)
                    )
                }),
                ..Item::default()
            });
        }
    }
    rows
}

fn menu(c: &Controls, state: Status, usage: Option<Usage>) -> Panel {
    let Some(profile) = c.skydive() else {
        return profiles(c, None);
    };
    let label = match state {
        Status::Anonymous => c.tr("未配置凭据", "No credential"),
        Status::Environment => c.tr("已配置密钥", "Key configured"),
        Status::MissingKey => c.tr("缺少密钥", "Missing key"),
        Status::SignedOut => c.tr("未登录", "Signed out"),
        Status::SignedIn => c.tr("已登录", "Signed in"),
        Status::RefreshDue => c.tr("下次连接时续期", "Refresh on next connection"),
        Status::Expired => c.tr("登录已过期", "Sign-in expired"),
    };
    let mut rows = vec![];
    let oauth = profile.oauth.is_some();
    let signed_in = matches!(state, Status::SignedIn | Status::RefreshDue);
    if profile.discovery && (signed_in || !oauth) {
        rows.push(item(
            c.tr("检查权限和额度", "Check access and usage"),
            Action::Probe,
        ));
    }
    if let Some(usage) = usage {
        rows.extend(allowance(c, &usage));
    }
    if oauth {
        rows.push(item(
            if signed_in {
                c.tr("重新登录", "Sign in again")
            } else {
                c.tr("在浏览器中登录", "Sign in through browser")
            },
            Action::Browser,
        ));
        rows.push(item(
            c.tr("用设备码登录", "Sign in with device code"),
            Action::Device,
        ));
    }
    if c.skydive_profiles.len() > 1 {
        rows.push(Item {
            hint: c.tr("下次通话沿用记忆", "Keeps call history").into(),
            ..item(c.tr("切换账号配置", "Switch profile"), Action::Profiles)
        });
    }
    if oauth && state != Status::SignedOut {
        rows.push(item(c.tr("退出登录", "Sign out"), Action::ConfirmLogout));
    }
    rows.push(Item::new(c.tr("关闭", "Close"), Command::Cancel));
    panel(
        &format!("Skydive    {label}    {}", clean(&profile.route.profile)),
        rows,
    )
}

// Verify the configuration the user actually saw before writing just
// the Skydive choice. A concurrent edit wins. Never replace the ordinary
// language model, change the pinned chat or discard a paused draft.
fn select(c: &mut Controls, root: &Path, id: String) -> Result<()> {
    let config = Config::read(root)?;
    let mut app: AppSettings = read_jsonc(root, "app")?;
    let previous = app.skydive.replace(id.clone());
    let profile = c
        .skydive_profiles
        .get(&id)
        .context("Skydive profile changed, reload settings")?;
    ensure!(
        previous == c.app.skydive
            && SkydiveProfile::selected(root, &app, &config)?.as_ref() == Some(profile),
        "Skydive profile changed, reload settings"
    );
    Setting::Skydive {
        previous,
        id: id.clone(),
    }
    .save(root)?;
    c.app.skydive = Some(id);
    Ok(())
}

async fn work(
    action: Action,
    targets: Vec<SkydiveProfile>,
    send: impl Fn(Update) -> Result<()>,
) -> Result<Report> {
    let root = home()?;
    let config = Config::read(&root)?;
    if action == Action::ProbeAll {
        // Check the complete displayed set before the first network call.
        // Newly added or redirected destinations require a local reload.
        let displayed = targets.iter().map(|p| &p.route.profile);
        let current = config.models.iter().filter_map(|(id, model)| {
            SkydiveProfile::for_model(&root, id, model).filter(|p| p.discovery)
        });
        ensure!(
            current.eq(targets.iter().cloned()),
            "Skydive profiles changed, reload settings"
        );
        let rows = compare(&root, displayed.map(|id| (id, &config.models[id]))).await;
        return Ok(Report::Comparison(rows));
    }
    let [profile] = targets.as_slice() else {
        anyhow::bail!("missing Skydive profile");
    };
    let app: AppSettings = read_jsonc(&root, "app")?;
    ensure!(
        SkydiveProfile::selected(&root, &app, &config)?.as_ref() == Some(profile),
        "Skydive profile changed, reload settings"
    );
    let model = &config.models[&profile.route.profile];
    let mut usage = None;
    match action {
        Action::Menu => {}
        Action::Browser | Action::Device => {
            account::login(&root, model, action == Action::Device, |prompt| {
                if let Prompt::Browser { url, .. } = &prompt
                    && !open(url)
                {
                    return Ok(false);
                }
                send(Update::Prompt(prompt))?;
                Ok(true)
            })
            .await?;
        }
        Action::Probe => usage = Some(account::probe(&root, model).await?),
        Action::Logout => account::logout(&root, model).await?,
        _ => unreachable!("local account menu selection"),
    }
    Ok(Report::Current(account::status(&root, model)?, usage))
}

impl App {
    fn challenge_action(&mut self, events: &ActiveEventLoop, action: Action) -> Result<()> {
        let Some(v) = &mut self.preview else {
            return Ok(());
        };
        let Some(wait) = v.panel.account_wait.as_mut() else {
            return Ok(());
        };
        let id = wait.id;
        let url = match wait.prompt.as_ref() {
            Some(Prompt::Device { user_code, .. }) if action == Action::CopyCode => {
                let ok = self.clipboard.copy(&v.window, user_code).is_ok();
                return self.account_event(events, id, Update::Copied(ok));
            }
            Some(Prompt::Device {
                verification_uri, ..
            }) => verification_uri,
            Some(Prompt::Browser { url, .. }) => url,
            None => return Ok(()),
        };
        if wait.opening || action != Action::Open {
            return Ok(());
        }
        let url = url.clone();
        let proxy = self
            .engine
            .proxy
            .clone()
            .context("missing desktop event loop")?;
        wait.opening = true;
        // An OS chooser can block. Allow at most one pending launch and
        // leave the keyboard, including Esc, available to the user.
        if thread::Builder::new()
            .name("skydive-browser".into())
            .spawn(move || {
                let _ = proxy.send_event(Event::Account(id, Update::Opened(open(&url))));
            })
            .is_err()
        {
            return self.account_event(events, id, Update::Opened(false));
        }
        Ok(())
    }

    pub(crate) fn account_action(
        &mut self,
        events: &ActiveEventLoop,
        action: Action,
    ) -> Result<()> {
        if self.engine.run.is_some()
            || self.context.busy()
            || self.pending_question()
            || self.replaying()
            || self.engine.dictation.is_some()
            || self.input().device_state() != crate::audio::State::Off
            || self.selecting
            || self.pasting.is_some()
            || self.encoding_snip
        {
            return self.panel(
                events,
                Panel::notice(self.controls.tr(
                    "请先结束当前任务或录音",
                    "Finish the task or recording first",
                )),
            );
        }
        if matches!(action, Action::Open | Action::CopyCode) {
            return self.challenge_action(events, action);
        }
        self.clear_listener();
        let action = match action {
            Action::Select(id) => {
                if let Err(error) = home().and_then(|root| select(&mut self.controls, &root, id)) {
                    return self.skydive_problem(events, error);
                }
                self.sync_tray();
                Action::Menu
            }
            other => other,
        };
        let c = &self.controls;
        if action == Action::Profiles || (action != Action::ProbeAll && c.skydive().is_none()) {
            return self.panel(events, profiles(c, None));
        }
        if action == Action::ConfirmLogout {
            return self.panel(
                events,
                panel(
                    c.tr(
                        "退出本机登录？通话记忆会保留",
                        "Sign out on this device? Call history stays here",
                    ),
                    vec![
                        item(c.tr("取消", "Cancel"), Action::Menu),
                        item(c.tr("退出登录", "Sign out"), Action::Logout),
                    ],
                ),
            );
        }
        let targets = if action == Action::ProbeAll {
            c.skydive_profiles
                .values()
                .filter(|p| p.discovery)
                .cloned()
                .collect()
        } else {
            vec![c.skydive().context("missing Skydive profile")?.clone()]
        };
        let proxy = self
            .engine
            .proxy
            .clone()
            .context("missing desktop event loop")?;
        self.engine.sequence += 1;
        let id = self.engine.sequence;
        let (tx, cancel) = oneshot::channel();
        let mut progress = panel(
            c.tr("正在读取 Skydive 账号", "Checking Skydive account"),
            vec![Item::new(c.tr("取消", "Cancel"), Command::Cancel)],
        );
        progress.account_wait = Some(Wait {
            id,
            _cancel: tx,
            prompt: None,
            opening: false,
        });
        self.panel(events, progress)?;
        let task = thread::Builder::new()
            .name("skydive-account".into())
            .spawn(move || {
                let send = |message| {
                    proxy
                        .send_event(Event::Account(id, message))
                        .map_err(|_| anyhow::anyhow!("editor closed"))
                };
                let result = runtime().and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            biased;
                            _=cancel=>anyhow::bail!("Skydive sign-in cancelled"),
                            result=Box::pin(work(action,targets,&send))=>result,
                        }
                    })
                });
                let _ = send(Update::Finished(result));
            });
        if let Err(error) = task {
            return self.skydive_problem(events, error.into());
        }
        Ok(())
    }

    pub(crate) fn account_event(
        &mut self,
        events: &ActiveEventLoop,
        id: u64,
        update: Update,
    ) -> Result<()> {
        let Some(v) = &mut self.preview else {
            return Ok(());
        };
        let Some(wait) = v.panel.account_wait.as_mut().filter(|wait| wait.id == id) else {
            // Late completions must not reopen a dismissed panel or
            // replace a newer account selection with stale information.
            return Ok(());
        };
        let c = &self.controls;
        let notice = match update {
            Update::Prompt(prompt) => {
                wait.prompt = Some(prompt);
                ""
            }
            Update::Opened(ok) => {
                wait.opening = false;
                if ok {
                    c.tr("已请求打开浏览器", "Browser requested")
                } else {
                    c.tr("无法打开浏览器", "Browser unavailable")
                }
            }
            Update::Copied(true) => c.tr("已复制", "Copied"),
            Update::Copied(false) => c.tr("复制失败", "Copy failed"),
            Update::Finished(Ok(Report::Comparison(readings))) => {
                return self.panel(events, profiles(c, Some(readings)));
            }
            Update::Finished(Ok(Report::Current(state, usage))) => {
                return self.panel(events, menu(c, state, usage));
            }
            Update::Finished(Err(error)) => return self.skydive_problem(events, error),
        };
        // The challenge is never part of a command, accelerator or
        // remote status. Only an explicit local choice can copy the short
        // code. The private device credential stays in the OAuth worker.
        let mut rows = vec![];
        let title = match wait.prompt.as_ref() {
            Some(Prompt::Browser { .. }) => c
                .tr("请在浏览器中完成登录", "Finish sign-in in your browser")
                .to_owned(),
            Some(Prompt::Device {
                verification_uri,
                user_code,
            }) => {
                rows.push(item(c.tr("复制设备码", "Copy code"), Action::CopyCode));
                rows.push(Item {
                    label: verification_uri.to_string(),
                    ..Item::default()
                });
                format!("{}   {user_code}", c.tr("设备码", "Device code"))
            }
            None => return Ok(()),
        };
        rows.insert(0, item(c.tr("打开浏览器", "Open browser"), Action::Open));
        rows.push(Item::new(c.tr("取消", "Cancel"), Command::Cancel));
        let mut next = panel(&format!("{title}   {notice}"), rows);
        next.account_wait = v.panel.account_wait.take();
        self.panel(events, next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Task;
    use serde_json::json;
    use std::fs;

    #[test]
    fn skydive_account_picker_binds_the_profile_and_preserves_the_editor_settings() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let model = |id: &str| {
            json!({
                "id":id, "type":"skydive", "input":["text","live_video","live_audio"],"output":["text","live_audio"],
                "skydive_backend_url":"https://service.invalid", "skydive_oauth":{"issuer":"https://issuer.invalid","client_id":"native"}
            })
        };
        let mut catalog = json!({"providers":{"lab":{"models":[model("work"),model("personal")]}}});
        let models = root.join("models.json");
        let app = root.join("app.jsonc");
        fs::write(&models, catalog.to_string())?;
        fs::write(
            &app,
            "{\n // preserve my choices\n \"smooth_pointer\": false\n}\n",
        )?;
        let mut c = Controls::default();
        c.load(root)?;
        assert_eq!(
            Panel::query(&c, Task::Idle, "skydive account").accept(),
            Some(Command::Account(Action::Menu))
        );
        assert!(
            Panel::query(&c, Task::Running, "skydive account")
                .accept()
                .is_none()
        );
        assert!(!matches!(
            Panel::query(&c, Task::Idle, "skydive acc").accept(),
            Some(Command::Call(_))
        ));
        assert!(c.skydive().is_none());
        let mut choices = profiles(&c, None);
        choices.step(false);
        assert_eq!(choices.accept(), Some(Command::Account(Action::ProbeAll)));
        // A per-profile outage cannot change the user's selected model
        // or place the server's free-form diagnostic in a menu row.
        let failed = Err(anyhow::anyhow!("remote private diagnostic"));
        assert!(!summary(&c, &failed).contains("private"));
        let trial = Ok(Usage {
            limited: Some(false),
            primary: Some(Window {
                used_percent: 26.5,
                seconds: None,
                reset_at: None,
                reset_after_seconds: None,
                trial: true,
            }),
            secondary: None,
            credits: None,
        });
        assert!(summary(&c, &trial).contains("26.5%"));
        let readings =
            Readings::from([("lab/personal".into(), failed), ("lab/work".into(), trial)]);
        let mut choices = profiles(&c, Some(readings));
        choices.step(true);
        assert_eq!(
            choices.accept(),
            Some(Command::Account(Action::Select("lab/work".into())))
        );
        assert!(c.app.skydive.is_none());
        assert!(
            c.menu(Task::Idle, true)
                .items
                .iter()
                .any(|item| item.command == Some(Command::Account(Action::Menu)))
        );
        select(&mut c, root, "lab/work".into())?;
        assert!(c.selected.is_empty() && c.app.pinned_session.is_none());
        assert!(fs::read_to_string(&app)?.contains("// preserve my choices"));
        assert_eq!(
            read_jsonc::<AppSettings>(root, "app")?.skydive,
            c.app.skydive
        );
        let signed_out = menu(&c, Status::SignedOut, None);
        assert!(signed_out.settings && signed_out.account);
        assert_eq!(signed_out.accept(), Some(Command::Account(Action::Browser)));
        let signed_in = menu(&c, Status::SignedIn, None);
        assert_eq!(signed_in.accept(), Some(Command::Account(Action::Probe)));
        let active = c.skydive().unwrap().clone();
        // Same URL and ID, different client or different operation.
        catalog["providers"]["lab"]["models"][1]["skydive_oauth"]["client_id"] =
            "replacement".into();
        fs::write(&models, catalog.to_string())?;
        assert!(select(&mut c, root, "lab/personal".into()).is_err());
        assert!(c.skydive() == Some(&active));
        let entry = &mut catalog["providers"]["lab"]["models"][0];
        entry["skydive_url"] = entry
            .as_object_mut()
            .unwrap()
            .remove("skydive_backend_url")
            .unwrap();
        fs::write(&models, catalog.to_string())?;
        assert!(
            SkydiveProfile::selected(root, &c.app, &Config::read(root)?)?.as_ref() != Some(&active)
        );
        c.load(root)?;
        fs::write(&app, "{}")?;
        assert!(select(&mut c, root, "lab/personal".into()).is_err());
        assert_eq!(fs::read_to_string(&app)?, "{}");
        Ok(())
    }

    #[test]
    fn skydive_account_wait_ends_with_the_panel() {
        let (keep, mut cancelled) = oneshot::channel();
        let mut loading = panel("waiting", vec![]);
        loading.account_wait = Some(Wait {
            id: 1,
            _cancel: keep,
            prompt: None,
            opening: false,
        });
        let mut challenge = panel("verify", vec![]);
        challenge.account_wait = loading.account_wait.take();
        drop(loading);
        assert!(matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        drop(challenge);
        assert!(matches!(
            cancelled.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
    }
}
