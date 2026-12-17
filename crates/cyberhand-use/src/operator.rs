//! Common action dispatch for the CLI and model transports. Choosing an
//! accessibility backend constructs no physical keyboard or mouse device.
use crate::{
    access,
    cursor::Overlay,
    desktop::{self, Action, Desktop},
};
use anyhow::{Result, ensure};
use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};

pub enum Backend {
    Coordinate(Box<Desktop>),
    Accessibility(access::Client),
}
pub struct Operator {
    pub backend: Backend,
    pub ui: Mutex<Overlay>,
}

impl Operator {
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
        // Dropping an IPC request cannot interrupt a running JPEG encoder.
        // Reserve space before obtaining pixels so abandoned clients cannot
        // build an unbounded queue of raw, full-resolution desktop images.
        static SLOTS: Semaphore = Semaphore::const_new(2);
        let permit = SLOTS.acquire().await?;
        let d = self.desktop()?;
        let size = d.size();
        // On a cold capture the UI thread may be loading its fonts for the
        // first time. Overlap that work with encoding the already-read pixels.
        let encode = {
            let mut ui = self.ui.lock().await;
            ui.send(true)?;
            let frame = d.pixels().map(|data| {
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    desktop::jpeg(&data, size)
                })
            });
            ui.send(false)?;
            frame?
        };
        encode.await?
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
    ) -> Result<(String, Value, Option<Vec<u8>>)> {
        use crate::Action as Op;
        match action {
            Op::ListDisplays => unreachable!("display enumeration does not open an operator"),
            Op::Screenshot => Ok((
                "screenshot".into(),
                Value::Null,
                Some(self.capture().await?),
            )),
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
                    a,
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
