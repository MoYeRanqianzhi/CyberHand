//! Presentation and stop handling for one interactive IPC connection. The
//! task log, caller identity, capture buffers and display selection still
//! belong to individual requests.
use crate::{
    Action, Operator, Response, Task, access,
    config::{Input, Stop},
    cursor::Overlay,
    desktop::{StopSource, StopToken, Takeover},
    operator::{self, Backend, Captured},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{fs::File, pin::Pin};

/// Drop the visible pointer before releasing its exclusive lease. A badge
/// over an accessibility target never needs the physical input lease.
struct Presented {
    ui: Overlay,
    lease: Option<File>,
    session: String,
}

struct Listener {
    policy: Stop,
    token: StopToken,
    future: Pin<Box<dyn Future<Output = Result<()>>>>,
}

#[derive(Default)]
pub(crate) struct Connection {
    shown: Option<Presented>,
    listener: Option<Listener>,
}

impl Connection {
    /// Observations with no target must not make a cursor disappear. A
    /// screenshot, on the other hand, needs the live pointer for exclusion.
    pub fn replaces(action: &Action) -> bool {
        !matches!(
            action,
            Action::Pointer
                | Action::ListDisplays
                | Action::ListWindows
                | Action::Snapshot
                | Action::Accessibility(access::Action::Find(_) | access::Action::Read { .. })
        )
    }

    pub fn owns_pointer(&self) -> bool {
        self.shown.as_ref().is_some_and(|p| p.lease.is_some())
    }

    /// Transfer only after validating the next request. An invalid session,
    /// monitor or cursor option must not end the preceding presentation.
    pub fn transfer(&mut self, ui: &mut Overlay, physical: bool, lease: &mut Option<File>) {
        ui.connected();
        if let Some(mut previous) = self.shown.take() {
            let compatible = physical == previous.lease.is_some();
            if physical && compatible {
                *lease = previous.lease.take();
            }
            if compatible && ui.visible() {
                ui.inherit(previous.ui);
            }
        }
    }

    pub fn active(&self) -> bool {
        self.listener.is_some()
    }

    /// Only keep a listener while a visible cursor is owned. In particular
    /// a plain handshake does not subscribe to input or lock the desktop.
    pub fn settle(&mut self, stopped: bool) {
        if stopped || self.listener.is_none() {
            self.shown = None;
        }
        if self.shown.is_none() {
            self.listener = None;
        }
    }

    pub async fn perform(
        &mut self,
        op: &mut Operator,
        policy: &Stop,
        action: Action,
    ) -> Result<(String, Value, Option<Captured>)> {
        if let Some(listener) = &self.listener {
            listener.token.check()?;
        }
        if self.listener.as_ref().is_none_or(|l| l.policy != *policy) {
            let token = StopToken::default();
            let signal = token.clone();
            let config = policy.clone();
            self.listener = Some(Listener {
                policy: policy.clone(),
                token,
                future: Box::pin(async move { Operator::listen(&config, signal).await }),
            });
        }
        let token = self.listener.as_ref().unwrap().token.clone();
        match &mut op.backend {
            Backend::Coordinate(d) => d.share_stop(token.clone()),
            Backend::Accessibility(c) => c.interrupt = StopSource::shared(token.clone()),
        }
        let work = async {
            // The XTEST connection also drains its own events at synchronous
            // input boundaries. Its serials are local to that connection.
            #[cfg(target_os = "linux")]
            if matches!(action, Action::Coordinate(_)) {
                return op.run_until_stopped(policy, op.perform(action)).await;
            }
            op.perform(action).await
        };
        operator::guarded(&token, self.listen(), work).await
    }

    /// The same pinned future observes presses during work and while the
    /// socket is quiet. Poll it before dispatching the next request.
    pub async fn listen(&mut self) -> Result<()> {
        let listener = self.listener.as_mut().expect("active stop listener");
        let result = listener.future.as_mut().await;
        // A completed future must not be polled again, including after a
        // listener setup failure on an otherwise reusable connection.
        self.listener = None;
        result
    }

    pub fn present(&mut self, mut task: Task<'_>, result: Result<()>) -> Result<()> {
        if task.operator.ui.get_mut().retain()? {
            self.shown = Some(Presented {
                ui: task.operator.ui.into_inner(),
                lease: task._lease,
                session: task.session.id.clone(),
            });
        }
        // A rejected gesture can keep an existing pointer visible. Never
        // cache its device, which may have detected an invalid native state.
        result?;
        if let Backend::Coordinate(device) = task.operator.backend {
            *task.owner.idle.borrow_mut() = Some(device);
        }
        Ok(())
    }

    /// Between requests there is no open session writer. Report the last
    /// visible task without reopening it or changing its resume history.
    pub fn end(&mut self, error: anyhow::Error) -> Response {
        let mut info = if error.is::<Takeover>() {
            json!({"status":"handoff","reason":"user_stop","message":Takeover.to_string()})
        } else {
            json!({"status":"error","error":format!("{error:#}")})
        };
        if let Some(mut shown) = self.shown.take() {
            info["session"] = json!(shown.session);
            info["input"] = json!(if shown.lease.is_some() {
                Input::Coordinate
            } else {
                Input::Accessibility
            });
            info["cursor"] = json!(true);
            if let Err(e) = shown.ui.finish() {
                info["cleanup_errors"]["close_cursor"] = json!(format!("{e:#}"));
            }
        }
        self.listener = None;
        Response { info, jpeg: None }
    }
}
