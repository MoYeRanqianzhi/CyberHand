//! Inspector settings live on three different objects. Juggler owns
//! most emulation at context scope. A WebKit page proxy lives across
//! navigations but each renderer needs its own copy before it resumes.
use super::{Client, Scope, fields};
use anyhow::{Result, bail};
use serde_json::{Value, json};

impl Client {
    pub(super) async fn emulate_context(
        &self,
        method: &str,
        p: &Value,
        mut options: Value,
    ) -> Result<Value> {
        let ff = self.firefox;
        let native = match method {
            "Emulation.setGeolocationOverride" => {
                if p["latitude"].is_number() {
                    let mut geo = fields(p, &["latitude", "longitude", "accuracy"]);
                    if !ff {
                        // WebCore takes epoch seconds and multiplies by
                        // 1000 for the public GeolocationPosition timestamp.
                        geo["timestamp"] = json!(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)?
                                .as_secs_f64()
                        );
                    }
                    options["geolocation"] = geo;
                } else if ff {
                    options["geolocation"] = Value::Null;
                }
                if ff {
                    "Browser.setGeolocationOverride"
                } else {
                    "Playwright.setGeolocationOverride"
                }
            }
            "Emulation.setLocaleOverride" if !ff => {
                options["languages"] = json!([p["locale"]]);
                "Playwright.setLanguages"
            }
            "Emulation.setLocaleOverride" => {
                options["locale"] = p["locale"].clone();
                "Browser.setLocaleOverride"
            }
            "Emulation.setTimezoneOverride" if ff => {
                options["timezoneId"] = p["timezoneId"].clone();
                "Browser.setTimezoneOverride"
            }
            "Emulation.setUserAgentOverride" if ff => {
                if let Some(platform) = p.get("platform") {
                    let mut data = options.clone();
                    data["platform"] = platform.clone();
                    self.root("Browser.setPlatformOverride", data).await?;
                }
                options["userAgent"] = p["userAgent"].clone();
                "Browser.setUserAgentOverride"
            }
            "Emulation.setTouchEmulationEnabled" if ff => {
                options["hasTouch"] = p["enabled"].clone();
                "Browser.setTouchOverride"
            }
            "Page.setBypassCSP" if ff => {
                options["bypassCSP"] = p["enabled"].clone();
                "Browser.setBypassCSP"
            }
            "Emulation.setScriptExecutionDisabled" if ff => {
                options["javaScriptDisabled"] = p["value"].clone();
                "Browser.setJavaScriptDisabled"
            }
            "Network.emulateNetworkConditions" if ff => {
                options["override"] = json!(if p["offline"] == true {
                    "offline"
                } else {
                    "online"
                });
                "Browser.setOnlineOverride"
            }
            _ => bail!("unsupported inspector context setting: {method}"),
        };
        self.root(native, options).await
    }

    pub(super) async fn restore_webkit_settings(&self, sid: &str, target: &str) -> Result<()> {
        let overrides = self.page(sid, |page| Ok(page.overrides.clone()))?;
        for (method, params) in overrides.values() {
            self.send(Scope::Renderer(sid, target), method, params.clone())
                .await?;
        }
        Ok(())
    }

    // Some inspector commands, such as overrideUserPreference, have a
    // separate value per feature. Store the feature as the replacement
    // key, and keep the exact native payload for provisional renderers.
    pub(super) async fn webkit_override(
        &self,
        sid: &str,
        key: &'static str,
        method: &'static str,
        params: Value,
    ) -> Result<()> {
        self.render(sid, method, params.clone()).await?;
        let provisional = self.page(sid, |page| {
            page.overrides.insert(key, (method, params.clone()));
            Ok(page.provisional.keys().cloned().collect::<Vec<_>>())
        })?;
        for target in provisional {
            if let Err(error) = self
                .send(Scope::Renderer(sid, &target), method, params.clone())
                .await
                && self.state(|s| {
                    s.pages.get(sid).is_some_and(|page| {
                        page.target == target || page.provisional.contains_key(&target)
                    })
                })
            {
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) async fn media(&self, sid: &str, p: &Value) -> Result<Value> {
        // The common representation contains the full active feature
        // set, including changes made one feature at a time. Omission
        // clears a feature on both inspectors.
        let feature = |css: &str| {
            p["features"]
                .as_array()?
                .iter()
                .find(|item| item["name"] == css)?["value"]
                .as_str()
        };
        if self.firefox {
            let mut options = json!({"type":p["media"]});
            for (css, field) in [
                ("prefers-color-scheme", "colorScheme"),
                ("prefers-reduced-motion", "reducedMotion"),
                ("prefers-contrast", "contrast"),
                ("forced-colors", "forcedColors"),
            ] {
                if let Some(value) = feature(css) {
                    options[field] = json!(value);
                }
            }
            return self.render(sid, "Page.setEmulatedMedia", options).await;
        }

        self.webkit_override(sid, "media", "Page.setEmulatedMedia", fields(p, &["media"]))
            .await?;
        for (css, key) in [
            ("prefers-color-scheme", "PrefersColorScheme"),
            ("prefers-reduced-motion", "PrefersReducedMotion"),
            ("prefers-contrast", "PrefersContrast"),
        ] {
            let mut options = json!({"name":key});
            let value = match feature(css) {
                Some("light") => Some("Light"),
                Some("dark") => Some("Dark"),
                Some("reduce") => Some("Reduce"),
                Some("more") => Some("More"),
                Some("no-preference") if key != "PrefersColorScheme" => Some("NoPreference"),
                _ => None,
            };
            if let Some(value) = value {
                options["value"] = json!(value);
            }
            self.webkit_override(sid, key, "Page.overrideUserPreference", options)
                .await?;
        }
        let colors = match feature("forced-colors") {
            Some("active") => json!({"forcedColors":"Active"}),
            Some("none") => json!({"forcedColors":"None"}),
            _ => json!({}),
        };
        self.webkit_override(sid, "colors", "Page.setForcedColors", colors)
            .await?;
        Ok(json!({}))
    }

    pub(super) async fn webkit_emulate(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let (name, params) = match method {
            "Emulation.setScriptExecutionDisabled" => {
                return self
                    .proxy(
                        sid,
                        "Emulation.setJavaScriptEnabled",
                        json!({"enabled":p["value"]!=true}),
                    )
                    .await;
            }
            "Emulation.setUserAgentOverride" => {
                if let Some(platform) = p.get("platform") {
                    self.webkit_override(
                        sid,
                        "platform",
                        "Page.overridePlatform",
                        json!({"value":platform}),
                    )
                    .await?;
                }
                ("Page.overrideUserAgent", json!({"value":p["userAgent"]}))
            }
            "Emulation.setTimezoneOverride" => {
                ("Page.setTimeZone", json!({"timeZone":p["timezoneId"]}))
            }
            "Page.setBypassCSP" => ("Page.setBypassCSP", p.clone()),
            "Network.emulateNetworkConditions" => {
                ("Network.setEmulateOfflineState", fields(p, &["offline"]))
            }
            "Emulation.setTouchEmulationEnabled" => ("Page.setTouchEmulationEnabled", p.clone()),
            _ => bail!("unsupported WebKit page setting: {method}"),
        };
        self.webkit_override(sid, name, name, params).await?;
        if name == "Page.overrideUserAgent" {
            // WebCore keeps a previously read Navigator value for the
            // document lifetime. Only repair stale native getters in live
            // documents. Future documents use the renderer override.
            let source = format!("({})({})", include_str!("user_agent.js"), p["userAgent"]);
            self.run_current(sid, "", &source).await?;
        }
        Ok(json!({}))
    }
}
