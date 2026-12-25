//! Keep a presentation across desktop tasks. The task log, caller identity,
//! capture buffers and display selection still belong to individual requests.
//! Only IPC connections need a listener here. An embedded agent already
//! monitors the stop shortcut throughout the enclosing run.
use crate::{
    Action, Operator, Response, Task, access,
    config::{Input, Stop},
    cursor::Overlay,
    desktop::{StopSource, StopToken, Takeover},
    operator::{self, Backend, Captured},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
};

/// Drop the visible pointer before releasing its exclusive lease. A badge
/// over an accessibility target never needs the physical input lease.
struct Presented {
    ui: Overlay,
    lease: Option<Arc<File>>,
    session: String,
}

struct Listener {
    policy: Stop,
    token: StopToken,
    future: Pin<Box<dyn Future<Output = Result<()>>>>,
}

#[derive(Default)]
pub(crate) struct Connection {
    pub cursor: Presentation,
    listener: Option<Listener>,
    pub annotations: Option<(String, tokio::sync::watch::Receiver<()>)>,
}

/// A presentation owns the physical lease only *between* tasks. During an
/// action the task takes both the window and the lease, so a concurrent
/// action must still acquire the normal cross-process lock. The mutex is
/// never held over a native call, a renderer acknowledgement or an await.
#[derive(Default)]
pub(crate) struct Presentation {
    #[cfg(target_os = "linux")]
    pub(crate) grant: tokio::sync::watch::Sender<Option<Arc<crate::desktop::wayland::Session>>>,
    shown: Mutex<Option<Presented>>,
}

impl Presentation {
    // A task borrows an on-demand grant from this slot while operating.
    // A host grant stays here from first use until the run releases its
    // pointer. Releasing it must wake this observer and drop its reference.
    #[cfg(target_os = "linux")]
    pub(crate) async fn revoked(&self) -> Result<()> {
        let mut changes = self.grant.subscribe();
        loop {
            let current = changes.borrow_and_update().clone();
            let Some(session) = current else {
                changes.changed().await?;
                continue;
            };
            tokio::select! {
                biased;
                changed = changes.changed() => changed?,
                closed = session.closed() => return closed,
            }
        }
    }

    pub fn owns_pointer(&self) -> bool {
        self.shown
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|p| p.lease.is_some())
    }

    /// A focus change redirects physical keyboard input. The native worker
    /// can outlive its future, so it borrows the file until the provider is
    /// finished. No second focus or coordinate operation may use it then.
    pub fn focus(pointer: &Weak<Self>) -> Result<Arc<File>> {
        if let Some(pointer) = pointer.upgrade() {
            let shown = pointer.shown.lock().unwrap();
            if let Some(file) = shown.as_ref().and_then(|p| p.lease.as_ref()) {
                ensure!(Arc::strong_count(file) == 1, "coordinate input is busy");
                return Ok(file.clone());
            }
        }
        Ok(Arc::new(crate::session::coordinate_lock()?))
    }

    /// Transfer only after validating the next request. An invalid session,
    /// monitor or cursor option must not end the preceding presentation.
    pub fn transfer(
        &self,
        ui: &mut Overlay,
        physical: bool,
        lease: &mut Option<File>,
    ) -> Result<()> {
        ui.connected();
        let previous = {
            let mut shown = self.shown.lock().unwrap();
            if let Some(file) = shown.as_ref().and_then(|p| p.lease.as_ref()) {
                ensure!(Arc::strong_count(file) == 1, "coordinate input is busy");
            }
            shown.take()
        };
        if let Some(mut previous) = previous {
            let compatible = physical == previous.lease.is_some();
            if physical && compatible {
                // All borrows originate under the mutex above. Once removed
                // from the slot the file is exclusively owned by this task.
                *lease = previous
                    .lease
                    .take()
                    .map(|file| Arc::try_unwrap(file).unwrap());
            }
            if compatible && ui.visible() {
                ui.inherit(previous.ui);
            }
        }
        Ok(())
    }

    pub fn present(&self, mut task: Task<'_>, result: Result<()>) -> Result<()> {
        if task.operator.ui.get_mut().retain()? {
            let shown = Presented {
                ui: task.operator.ui.into_inner(),
                lease: task._lease.map(Arc::new),
                session: task.session.id.clone(),
            };
            let previous = self.shown.lock().unwrap().replace(shown);
            debug_assert!(previous.is_none());
        }
        // A rejected gesture can keep an existing pointer visible. Never
        // cache its device, which may have detected an invalid native state.
        result?;
        if let Backend::Coordinate(device) = task.operator.backend {
            *task.owner.idle.borrow_mut() = device.reusable();
        }
        Ok(())
    }

    pub fn release(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        self.grant.send_replace(None);
        let previous = self.shown.lock().unwrap().take();
        if let Some(mut presented) = previous {
            presented.ui.finish()?;
        }
        Ok(())
    }
}

impl Connection {
    /// Observations with no target must not make a cursor disappear. A
    /// screenshot, on the other hand, needs the live pointer for exclusion.
    pub fn replaces(action: &Action) -> bool {
        !matches!(
            action,
            Action::Pointer
                | Action::Annotate(_)
                | Action::ListDisplays
                | Action::ListWindows
                | Action::Snapshot
                | Action::Accessibility(access::Action::Find(_) | access::Action::Read { .. })
        )
    }

    pub fn active(&self) -> bool {
        self.listener.is_some()
    }

    /// Only keep a listener while a visible cursor is owned. In particular
    /// a plain handshake does not subscribe to input or lock the desktop.
    pub fn settle(&mut self, stopped: bool) {
        let shown = self.cursor.shown.get_mut().unwrap();
        if stopped || self.listener.is_none() {
            *shown = None;
        }
        if shown.is_none() {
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

    /// A Wayland grant has no overlay or passive keyboard listener. Its
    /// owner must still see revocation before submitting another action.
    /// A plain connection with neither resource waits only for IPC input.
    pub async fn idle(&mut self) -> Result<()> {
        // Keep the subscription in the connection across cancelled waits.
        // A new request repeatedly cancels this future while the pipe lives.
        let Some((_, stopped)) = &self.annotations else {
            return self.wait_pointer().await;
        };
        let mut stopped = stopped.clone();
        tokio::select! {
            biased;
            end = stopped.changed() => {
                end?;
                Err(Takeover.into())
            }
            result = self.wait_pointer() => result,
        }
    }

    async fn wait_pointer(&mut self) -> Result<()> {
        #[cfg(target_os = "linux")]
        let grant = self.cursor.grant.borrow().clone();
        #[cfg(target_os = "linux")]
        if let Some(session) = grant {
            return session.closed().await;
        }
        if self.active() {
            self.listen().await
        } else {
            std::future::pending().await
        }
    }

    /// The same pinned future observes presses during work and while the
    /// socket is quiet. Poll it before dispatching the next request.
    async fn listen(&mut self) -> Result<()> {
        let listener = self.listener.as_mut().expect("active stop listener");
        let result = listener.future.as_mut().await;
        // A completed future must not be polled again, including after a
        // listener setup failure on an otherwise reusable connection.
        self.listener = None;
        result
    }

    /// Between requests there is no open session writer. Report the last
    /// visible task without reopening it or changing its resume history.
    pub fn end(&mut self, error: anyhow::Error) -> Response {
        let mut info = if error.is::<Takeover>() {
            json!({"status":"handoff","reason":"user_stop","message":Takeover.to_string()})
        } else {
            json!({"status":"error","error":format!("{error:#}")})
        };
        if let Some(mut shown) = self.cursor.shown.get_mut().unwrap().take() {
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
        } else if let Some((session, _)) = self.annotations.take() {
            info["session"] = json!(session);
            info["cursor"] = json!(false);
        }
        self.listener = None;
        Response { info, jpeg: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Cursor, session::lock};

    #[test]
    fn outstanding_focus_excludes_input_even_after_the_pointer_is_released() -> Result<()> {
        // Model a provider that has accepted a focus request but has not
        // returned when the host cancels its future. Use a private file so
        // this test neither reserves system input nor opens a window.
        let home = tempfile::tempdir()?;
        std::fs::create_dir(home.path().join("sessions"))?;
        let path = home.path().join("exclusive");
        let session = uuid::Uuid::new_v4().to_string();
        let overlay = || {
            Overlay::new(
                home.path(),
                &session,
                Input::Coordinate,
                &Cursor::default(),
                false,
                0,
                "",
            )
        };
        let cursor = Arc::new(Presentation::default());
        *cursor.shown.lock().unwrap() = Some(Presented {
            ui: overlay()?,
            lease: Some(Arc::new(lock(&path, "busy")?)),
            session: session.clone(),
        });
        let pointer = Arc::downgrade(&cursor);
        let focus = Presentation::focus(&pointer)?;
        assert!(Presentation::focus(&pointer).is_err());
        assert!(cursor.transfer(&mut overlay()?, true, &mut None).is_err());
        assert!(cursor.owns_pointer());
        cursor.release()?;
        assert!(!cursor.owns_pointer());
        assert!(lock(&path, "busy").is_err());
        drop(focus);
        let _released = lock(&path, "still busy")?;
        Ok(())
    }
}
