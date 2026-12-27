//! A grant is scoped by the browser's native context and URL origin.
//! CDP and Juggler accept context commands before any tab exists. WebKit
//! keeps grants on each page proxy, including across renderer changes.
use super::{Browser, Engine};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use url::Url;

fn permission(engine: Engine, name: &str) -> Result<&'static [&'static str]> {
    Ok(match engine {
        Engine::Firefox => match name {
            "geolocation" => &["geo"],
            "notifications" => &["desktop-notification"],
            "persistent-storage" => &["persistent-storage"],
            "push" => &["push"],
            "screen-wake-lock" => &["screen-wake-lock"],
            "local-network-access" => &["local-network", "loopback-network"],
            _ => bail!("unknown Firefox permission: {name}"),
        },
        Engine::WebKit => match name {
            "geolocation" => &["geolocation"],
            "notifications" => &["notifications"],
            "camera" => &["camera"],
            "microphone" => &["microphone"],
            "clipboard-read" => &["clipboard-read"],
            "screen-wake-lock" => &["screen-wake-lock"],
            _ => bail!("unknown WebKit permission: {name}"),
        },
        _ => match name {
            "geolocation" => &["geolocation"],
            "midi" => &["midi"],
            "notifications" => &["notifications"],
            "camera" => &["videoCapture"],
            "microphone" => &["audioCapture"],
            "background-sync" => &["backgroundSync"],
            "ambient-light-sensor" | "accelerometer" | "gyroscope" | "magnetometer" => &["sensors"],
            "clipboard-read" => &["clipboardReadWrite"],
            "clipboard-write" => &["clipboardSanitizedWrite"],
            "payment-handler" => &["paymentHandler"],
            "midi-sysex" => &["midiSysex"],
            "storage-access" => &["storageAccess"],
            "local-fonts" => &["localFonts"],
            "local-network-access" => &["localNetworkAccess", "localNetwork", "loopbackNetwork"],
            "screen-wake-lock" => &["wakeLockScreen"],
            _ => bail!("unknown Chromium permission: {name}"),
        },
    })
}

fn origin(p: &Value) -> Result<String> {
    let Some(origin) = p.get("origin") else {
        return Ok("*".into());
    };
    let url = Url::parse(origin.as_str().context("expected permission origin URL")?)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "expected HTTP or HTTPS permission origin without credentials"
    );
    Ok(url.origin().ascii_serialization())
}

impl Browser {
    pub(super) async fn permissions(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        ensure!(
            self.extension.is_none(),
            "permission changes require a browser-wide connection"
        );
        let context = if p["contextWide"] == true {
            self.setting_context(tab, p)?
        } else {
            self.page(Some(tab))?.context_id()?
        };
        let engine = self.engine();
        let grant = action == "grant-permissions";
        let origin = origin(p)?;
        let mut names = BTreeSet::new();
        if grant {
            for name in p["permissions"]
                .as_array()
                .context("expected permission list")?
            {
                names.extend(
                    permission(engine, name.as_str().context("expected permission name")?)?
                        .iter()
                        .copied(),
                );
            }
            // The native command replaces the list for this origin. Repeated
            // calls add to it until clearPermissions resets the context.
            self.wire.state(|s| -> Result<()> {
                if let Some(defaults) = s.defaults.get(&context) {
                    if let Some(prior) = defaults.grants.get(&origin) {
                        names.extend(prior)
                    } else {
                        ensure!(defaults.grants.len() < 512, "too many permission origins")
                    }
                }
                Ok(())
            })?;
        }
        let mut params = json!({});
        if grant {
            params["permissions"] = json!(names);
            if origin != "*" || engine.inspector() {
                // Juggler compares URL prefixes. End the authority explicitly
                // so a different host suffix or port cannot share this grant.
                params["origin"] = if engine == Engine::Firefox && origin != "*" {
                    json!(format!("{origin}/"))
                } else {
                    json!(origin)
                };
            }
        }
        let method = if grant {
            "Browser.grantPermissions"
        } else {
            "Browser.resetPermissions"
        };
        if engine != Engine::WebKit {
            if !context.is_empty() {
                params["browserContextId"] = json!(context)
            }
            self.wire.call("", method, params.clone()).await?;
        }
        // Publish the new defaults before enumerating live proxies. A
        // concurrent popup must be covered by exactly one of the paths.
        let pages = self.wire.state(|s| {
            let grants = &mut s.defaults.entry(context.clone()).or_default().grants;
            if grant {
                grants.insert(origin, names);
            } else {
                grants.clear();
            }
            if engine != Engine::WebKit {
                return vec![];
            }
            s.targets
                .iter()
                .filter(|t| {
                    t.info.context == context && t.info.kind == "page" && !t.storage_document
                })
                .map(|t| t.session.clone())
                .collect::<Vec<_>>()
        });
        for sid in pages {
            if let Err(error) = self.wire.call(&sid, method, params.clone()).await
                && self.wire.state(|s| s.find(&sid).is_some())
            {
                return Err(error);
            }
        }
        Ok(Value::Null)
    }
}
