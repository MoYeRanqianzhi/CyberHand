//! Common action dispatch for the CLI and model transports. Choosing an
//! accessibility backend constructs no physical keyboard or mouse device.
use crate::{
    access,
    cursor::Overlay,
    desktop::{Action, Desktop, Display, Region},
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
}

// Full screenshots already have the task's display metadata. Only a crop
// needs to replace it, possibly with a rectangle on a different output.
pub(crate) struct Captured {
    pub jpeg: Vec<u8>,
    pub crop: Option<(String, Region)>,
}

impl Operator {
    /// Run for the lifetime of a desktop action or a whole model loop.
    /// Accessibility actions share the shortcut without reserving input.
    pub async fn monitor(&self, stop: &crate::config::Stop) -> Result<()> {
        if let Backend::Coordinate(device) = &self.backend {
            return device.monitor(stop).await;
        }
        #[cfg(windows)]
        {
            crate::desktop::windows::Keyboard::default()
                .monitor(stop)
                .await
        }
        #[cfg(target_os = "linux")]
        {
            crate::desktop::linux::monitor_accessibility(stop).await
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
        // Prepare the hidden native pointer while reading the first frame.
        // Painting still waits for the read and overlaps JPEG compression.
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
            Op::ListDisplays | Op::Pointer => {
                unreachable!("read-only desktop queries do not open an operator")
            }
            Op::Screenshot => {
                let image = Captured {
                    jpeg: self.capture().await?,
                    crop: None,
                };
                Ok(("screenshot".into(), Value::Null, Some(image)))
            }
            Op::ScreenshotRegion(area) => {
                let d = self.desktop()?;
                let (display, region) = d.resolve_region(area)?;
                let jpeg = self.capture_on(d, &display, region).await?;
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
                let caption = a.caption();
                let pulse = matches!(
                    a.gesture()?.0,
                    Action::Click { .. }
                        | Action::Double { .. }
                        | Action::Drag { .. }
                        | Action::Stroke { .. }
                );
                self.ui.lock().await.show(None, &caption, pulse)?;
                d.act(&a).await?;
                if a.at().is_some() {
                    self.ui.lock().await.show(None, &caption, pulse)?;
                }
                Ok((a.summary(), Value::Null, None))
            }
        }
    }
    pub async fn observe(&self) -> Result<Value> {
        self.ui.lock().await.show(None, "查看控件", false)?;
        let data = self.controls()?.snapshot().await?;
        ensure!(!data.is_null(), "empty accessibility snapshot");
        Ok(data)
    }
}
