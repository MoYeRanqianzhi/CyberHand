//! Common action dispatch for the CLI and model transports. Choosing an
//! accessibility backend constructs no physical keyboard or mouse device.
use crate::{
    access,
    cursor::Overlay,
    desktop::{self, Action, Desktop},
};
use anyhow::{Result, ensure};
use serde_json::Value;
use tokio::sync::Mutex;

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
        let d = self.desktop()?;
        let size = d.size();
        // Keep the overlay hidden only for the raw screen read. Encoding and
        // network transmission can run while the pointer remains visible.
        let data = {
            let mut ui = self.ui.lock().await;
            ui.send(true)?;
            let raw = d.pixels();
            ui.send(false)?;
            raw?
        };
        tokio::task::spawn_blocking(move || desktop::jpeg(&data, size)).await?
    }
    pub async fn act(&self, value: Value) -> Result<(String, Value)> {
        match &self.backend {
            Backend::Accessibility(client) => {
                let a: access::Action = serde_json::from_value(value)?;
                let summary = a.summary()?;
                let data = client.act(&a, &mut *self.ui.lock().await).await?;
                Ok((summary, data))
            }
            Backend::Coordinate(d) => {
                let a: Action = serde_json::from_value(value)?;
                a.validate(d.size())?;
                let caption = a.caption();
                let pulse = matches!(
                    a,
                    Action::Click { .. } | Action::Double { .. } | Action::Drag { .. }
                );
                self.ui.lock().await.show(None, &caption, pulse)?;
                d.act(&a).await?;
                if a.at().is_some() {
                    self.ui.lock().await.show(None, &caption, pulse)?;
                }
                Ok((a.summary(), Value::Null))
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
