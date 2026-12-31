//! Common action dispatch for the CLI and model transports. Choosing an
//! accessibility backend constructs no physical keyboard or mouse device.
use crate::{
    access,
    cursor::Overlay,
    desktop::{Action, Desktop, Display, Region, StopToken},
};
use anyhow::{Result, ensure};
use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard};

// The native read can outlive a cancelled future. Restore visibility on
// cancellation as well as on success or error, before unlocking the UI.
struct HiddenCursor<'a>(Option<MutexGuard<'a, Overlay>>);

impl HiddenCursor<'_> {
    fn restore(&mut self) -> Result<()> {
        if let Some(mut ui) = self.0.take() {
            ui.send(false)?;
        }
        Ok(())
    }
}

impl Drop for HiddenCursor<'_> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub enum Backend {
    Coordinate(Box<Desktop>),
    Accessibility(access::Client),
}
pub struct Operator {
    pub backend: Backend,
    pub ui: Mutex<Overlay>,
    pub annotations: crate::annotation::Board,
    pub annotation_service: Option<std::sync::Arc<std::path::Path>>,
}

// Full screenshots already have the task's display metadata. Only a crop
// needs to replace it, possibly with a rectangle on a different output.
pub(crate) struct Captured {
    pub jpeg: Vec<u8>,
    pub crop: Option<(String, Region)>,
}

impl Operator {
    /// Drain the coalesced feedback for an action batch. An accessibility
    /// backend neither samples nor depends on the system pointer.
    pub fn take_pointer_notice(&self) -> Option<crate::desktop::PointerNotice> {
        self.desktop().ok()?.take_pointer_notice()
    }

    /// A worker may keep this token while a guarded operation is pending.
    /// Checking it does not poll the OS or install a listener.
    pub fn stop_token(&self) -> StopToken {
        match &self.backend {
            Backend::Coordinate(device) => device.stop_token(),
            Backend::Accessibility(client) => client.interrupt.token(),
        }
    }

    /// Guard one operation or an entire model loop. A stop received during
    /// a synchronous native call takes priority even if the work finishes
    /// in the same poll. Both futures drop before the final token check.
    /// A stop returns an error of type [crate::desktop::Takeover]. Otherwise
    /// listener setup errors and the result of the work pass through unchanged.
    pub async fn run_until_stopped<T>(
        &self,
        stop: &crate::config::Stop,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let token = self.stop_token();
        token.check()?;
        guarded(&token, self.monitor(stop), work).await
    }

    /// Low-level task-scoped listener. Prefer [Self::run_until_stopped]
    /// when an operation can complete synchronously with a stop.
    /// A matched sequence returns [crate::desktop::Takeover] as an error.
    /// Other errors indicate a problem setting up or running the listener.
    pub async fn monitor(&self, stop: &crate::config::Stop) -> Result<()> {
        let client = match &self.backend {
            Backend::Coordinate(device) => return device.monitor(stop).await,
            Backend::Accessibility(client) => client,
        };
        client.interrupt.arm();
        Self::listen(stop, client.interrupt.token()).await
    }

    /// A passive listener owns no input device. It can span a change of
    /// task, display or backend without losing a partially matched sequence.
    /// Use a fresh [StopToken] per listener. A matched sequence sets the
    /// token and returns [crate::desktop::Takeover] as an error. Dropping
    /// the future removes the listener without acquiring a desktop lease.
    pub async fn listen(stop: &crate::config::Stop, token: StopToken) -> Result<()> {
        #[cfg(windows)]
        {
            crate::desktop::windows::Keyboard::default()
                .monitor(stop, token)
                .await
        }
        #[cfg(target_os = "macos")]
        {
            crate::desktop::macos::monitor_accessibility(stop, token).await
        }
        #[cfg(target_os = "linux")]
        {
            crate::desktop::linux::monitor_accessibility(stop, token).await
        }
    }

    pub fn desktop(&self) -> Result<&Desktop> {
        match &self.backend {
            Backend::Coordinate(d) => Ok(d),
            _ => anyhow::bail!("coordinate action unavailable in accessibility mode"),
        }
    }
    pub fn controls(&self) -> Result<&access::Client> {
        match &self.backend {
            Backend::Accessibility(a) => Ok(a),
            _ => anyhow::bail!("control ref requires accessibility mode"),
        }
    }
    pub async fn capture(&self) -> Result<Vec<u8>> {
        let d = self.desktop()?;
        let display = d.capture_display();
        self.capture_on(d, display, display.bounds()).await
    }

    async fn capture_on(&self, d: &Desktop, display: &Display, region: Region) -> Result<Vec<u8>> {
        // Only the pointer is hidden. Sample the compositor's visible ink
        // exactly once, including other windows' marks and pinned images.
        // Repainting a second copy here would double translucent coverage.
        let mut ui = self.ui.lock().await;
        ui.send(true)?;
        #[cfg(windows)]
        ui.prepare_capture()?;
        let mut hidden = HiddenCursor(Some(ui));
        let encode = d.capture_jpeg(display, region).await;
        hidden.restore()?;
        encode?.await?
    }
    pub async fn act(&self, value: Value) -> Result<(String, Value)> {
        let action = match self.backend {
            Backend::Accessibility(_) => {
                crate::Action::Accessibility(serde_json::from_value(value)?)
            }
            Backend::Coordinate(_) => crate::Action::Coordinate(serde_json::from_value(value)?),
        };
        let (summary, result, _) = self.perform(action).await?;
        Ok((summary, result))
    }

    // Screenshots are binary, distinct from potentially large control trees.
    // Only a sanitized summary can reach the session log.
    pub(crate) async fn perform(
        &self,
        action: crate::Action,
    ) -> Result<(String, Value, Option<Captured>)> {
        use crate::Action as Op;
        match action {
            Op::ListDisplays | Op::Pointer | Op::Annotate(_) => {
                unreachable!("read-only desktop queries do not open an operator")
            }
            Op::Screenshot => {
                let image = Captured {
                    jpeg: self.capture().await?,
                    crop: None,
                };
                // Only a delivered observation advances the model's view.
                // capture() is also used by a continuous frame producer.
                self.desktop()?.observe_pointer();
                Ok(("screenshot".into(), Value::Null, Some(image)))
            }
            Op::ScreenshotRegion(area) => {
                let d = self.desktop()?;
                let (display, region) = d.resolve_region(area)?;
                let jpeg = self.capture_on(d, &display, region).await?;
                d.observe_pointer();
                let image = Captured {
                    jpeg,
                    crop: Some((display.id, region)),
                };
                Ok(("screenshot".into(), Value::Null, Some(image)))
            }
            Op::Snapshot => Ok(("snapshot".into(), self.observe().await?, None)),
            Op::ListWindows => Ok((
                "list-windows".into(),
                self.controls()?.windows().await?,
                None,
            )),
            Op::Accessibility(a) => {
                let summary = a.summary()?;
                let data = self.controls()?.act(&a, &mut *self.ui.lock().await).await?;
                Ok((summary, data, None))
            }
            Op::Coordinate(a) => {
                let d = self.desktop()?;
                let caption;
                let pulse = matches!(
                    a.gesture()?.0,
                    Action::Click { .. }
                        | Action::Double { .. }
                        | Action::Drag { .. }
                        | Action::Stroke { .. }
                );
                {
                    // An anchored click ring needs the final pointer
                    // location. Do not flash it at the previous target.
                    let mut ui = self.ui.lock().await;
                    caption = a.caption_in(ui.language);
                    let preview = pulse && ui.painter.is_none() && !d.smooth_pointer();
                    ui.show(None, &caption, preview)?;
                }
                d.act(&a).await?;
                if a.at().is_some() {
                    self.ui.lock().await.show(None, &caption, pulse)?;
                }
                Ok((a.summary(), Value::Null, None))
            }
        }
    }
    pub async fn observe(&self) -> Result<Value> {
        {
            let mut ui = self.ui.lock().await;
            let caption = ui.language.text("查看控件", "Inspecting controls");
            ui.show(None, caption, false)?;
        }
        let data = self.controls()?.snapshot().await?;
        ensure!(!data.is_null(), "empty accessibility snapshot");
        Ok(data)
    }
}

pub(crate) async fn guarded<T>(
    token: &StopToken,
    listener: impl Future<Output = Result<()>>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let result = tokio::select! {
        biased;
        stopped = listener => stopped.map(|_| unreachable!()),
        value = work => value,
    };
    token.check()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn synchronous_completion_cannot_hide_a_stop_during_unsubscribe() {
        struct Unsubscribe(StopToken);
        impl Drop for Unsubscribe {
            fn drop(&mut self) {
                self.0.trigger();
            }
        }
        let token = StopToken::default();
        let listener = async {
            let _armed = Unsubscribe(token.clone());
            std::future::pending().await
        };
        let error = guarded(&token, listener, async { Ok(()) })
            .await
            .unwrap_err();
        assert!(error.is::<crate::desktop::Takeover>());
    }
}
