//! Device metrics describe CSS pixels. The available viewport can be
//! smaller than the screen or rotated independently of it. Device data
//! is compiled in, requires no browser discovery and carries no profile
//! state. See LICENSE.devices for the data source and terms.
use super::{Browser, Engine};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, sync::LazyLock};

/// A CSS viewport or screen, before applying the device pixel ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

/// A reusable environment description. The recommended browser is
/// informational. Applying a device never changes the running engine.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub user_agent: String,
    pub viewport: Viewport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<Viewport>,
    pub device_scale_factor: f64,
    pub is_mobile: bool,
    pub has_touch: bool,
    pub default_browser_type: Engine,
}

/// Device names include orientation where the catalog defines one.
/// Clone an entry to customize it without affecting another controller.
pub fn devices() -> &'static BTreeMap<String, Device> {
    static TABLE: LazyLock<BTreeMap<String, Device>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("devices.json")).expect("built-in device descriptors")
    });
    &TABLE
}

impl Browser {
    /// Apply screen, viewport, input and user agent defaults to one owned
    /// context. For consistent initial document state, apply before the
    /// first navigation. A named context can still have zero pages.
    pub async fn emulate_device(&self, context: Option<&str>, device: &Device) -> Result<()> {
        ensure!(self.owned(), "device emulation requires an owned browser");
        let name = context.unwrap_or_default();
        super::route::headers(&json!({"User-Agent":device.user_agent}))?;
        self.configure(
            self.selected(),
            "resize",
            &json!({
                "contextWide":true, "context":name,
                "width":device.viewport.width, "height":device.viewport.height,
                "screen":device.screen, "deviceScaleFactor":device.device_scale_factor,
                "isMobile":device.is_mobile, "hasTouch":device.has_touch
            }),
        )
        .await?;
        self.configure(
            self.selected(),
            "set-user-agent",
            &json!({
                "contextWide":true, "context":name, "userAgent":device.user_agent
            }),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn catalog_has_separate_viewports_and_screens() {
    let entries = devices();
    assert_eq!(entries.len(), 207);
    for (name, entry) in entries {
        assert!(
            entry.viewport.width > 0 && entry.viewport.height > 0,
            "{name}"
        );
        assert!(
            entry.device_scale_factor > 0. && !entry.user_agent.is_empty(),
            "{name}"
        );
    }
    let phone = &entries["iPhone 15"];
    assert_eq!(phone.screen.unwrap().height, 852);
    assert_eq!(phone.viewport.height, 659);
    assert_eq!(phone.default_browser_type, Engine::WebKit);
    assert!(entries["iPhone 15 landscape"].viewport.width > phone.viewport.width);
    assert_eq!(entries["Pixel 7"].device_scale_factor, 2.625);
}
