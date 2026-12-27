//! Keep live context settings beside the event pump. A popup's first
//! document may execute before a caller even receives the popup event.
//! Install inherited commands while the renderer is still suspended.
use super::{
    Browser,
    actions::{number, text},
    events::Target,
    settings::Settings,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Defaults {
    commands: BTreeMap<&'static str, Value>,
    scripts: Vec<Value>,
    settings: Settings,
    pub routes: super::route::Routes,
    pub http: Option<super::request::Transport>,
}

const HEADERS: &str = "Network.setExtraHTTPHeaders";
const INIT: &str = "Page.addScriptToEvaluateOnNewDocument";

fn applicable(kind: &str, method: &str) -> bool {
    match kind {
        "page" => true,
        "iframe" => !matches!(
            method,
            "Emulation.setDeviceMetricsOverride" | "Emulation.setTouchEmulationEnabled"
        ),
        "service_worker" | "shared_worker" | "worker" => {
            method.starts_with("Network.") || method == "Emulation.setUserAgentOverride"
        }
        _ => false,
    }
}

impl Defaults {
    pub fn request_options(&self) -> Value {
        let mut options = json!({"extraHTTPHeaders":self.settings.headers,"httpCredentials":self.routes.api_credentials()});
        if let Some(ua) = self.commands.get("Emulation.setUserAgentOverride") {
            options["userAgent"] = ua["userAgent"].clone()
        }
        options
    }
    pub fn inherit(&self, target: &mut Target, enable: &mut impl FnMut(&'static str, Value)) {
        target.settings.media.clone_from(&self.settings.media);
        target.settings.viewport.clone_from(&self.settings.viewport);
        for (&method, params) in &self.commands {
            if applicable(&target.info.kind, method) {
                enable(method, params.clone());
            }
        }
        if self.routes.active()
            && matches!(
                target.info.kind.as_str(),
                "page" | "iframe" | "service_worker"
            )
        {
            target.routes.inherit(&self.routes);
            enable("Fetch.enable", target.routes.enable());
            enable("Network.setCacheDisabled", json!({"cacheDisabled":true}));
        }
        if applicable(&target.info.kind, INIT) {
            for script in &self.scripts {
                enable(INIT, script.clone());
            }
        }
    }
}

// Header names compare case-insensitively. A page may replace one
// context header without losing unrelated defaults on later updates.
fn merge_headers(base: &Value, page: &Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Some(extra) = page.as_object() {
        for (key, value) in extra {
            out.retain(|k, _| !k.eq_ignore_ascii_case(key));
            out.insert(key.clone(), value.clone());
        }
    }
    json!({"headers":out})
}

impl Settings {
    fn configure(&mut self, action: &str, p: &Value) -> Result<Vec<(&'static str, Value)>> {
        let command = match action {
            "add-init-script" => (INIT, json!({"source":text(p,"code")?})),
            "resize" => {
                let w = number(p, "width")?;
                let h = number(p, "height")?;
                let ratio = p["deviceScaleFactor"].as_f64().unwrap_or(1.);
                ensure!(
                    (1.0..=16384.).contains(&w)
                        && (1.0..=16384.).contains(&h)
                        && (0.1..=8.0).contains(&ratio)
                        && w * h * ratio * ratio <= 100_000_000.,
                    "invalid viewport"
                );
                self.viewport = json!({"width":w as i64,"height":h as i64,"deviceScaleFactor":ratio,"mobile":p["isMobile"]==true,
                    "screenWidth":p["screen"]["width"].as_u64().unwrap_or(w as u64),
                    "screenHeight":p["screen"]["height"].as_u64().unwrap_or(h as u64)});
                return Ok(vec![
                    ("Emulation.setDeviceMetricsOverride", self.viewport.clone()),
                    (
                        "Emulation.setTouchEmulationEnabled",
                        json!({"enabled":p["hasTouch"]==true||p["isMobile"]==true}),
                    ),
                ]);
            }
            "emulate-media"
            | "set-media"
            | "clear-media"
            | "set-color-scheme"
            | "clear-color-scheme"
            | "set-reduced-motion"
            | "clear-reduced-motion"
            | "set-forced-colors"
            | "clear-forced-colors"
            | "set-contrast"
            | "clear-contrast" => {
                for (key, field, css) in [
                    ("color-scheme", "colorScheme", "prefers-color-scheme"),
                    ("reduced-motion", "reducedMotion", "prefers-reduced-motion"),
                    ("forced-colors", "forcedColors", "forced-colors"),
                    ("contrast", "contrast", "prefers-contrast"),
                    ("media", "media", "media"),
                ] {
                    if action == format!("clear-{key}") || p.get(field).is_some_and(Value::is_null)
                    {
                        self.media.remove(css);
                    } else if let Some(value) = p[field].as_str().or_else(|| {
                        (action == format!("set-{key}"))
                            .then(|| p["value"].as_str())
                            .flatten()
                    }) {
                        self.media.insert(css.into(), value.into());
                    }
                }
                let features = self
                    .media
                    .iter()
                    .filter(|(k, _)| *k != "media")
                    .map(|(name, value)| json!({"name":name,"value":value}))
                    .collect::<Vec<_>>();
                (
                    "Emulation.setEmulatedMedia",
                    json!({"media":self.media.get("media").map(String::as_str).unwrap_or_default(),"features":features}),
                )
            }
            "set-geolocation" => {
                let lat = number(p, "latitude")?;
                let lon = number(p, "longitude")?;
                let accuracy = p["accuracy"].as_f64().unwrap_or(0.);
                ensure!(
                    (-90.0..=90.).contains(&lat)
                        && (-180.0..=180.).contains(&lon)
                        && accuracy >= 0.,
                    "invalid geolocation"
                );
                (
                    "Emulation.setGeolocationOverride",
                    json!({"latitude":lat,"longitude":lon,"accuracy":accuracy}),
                )
            }
            "clear-geolocation" => ("Emulation.clearGeolocationOverride", json!({})),
            "set-timezone" => (
                "Emulation.setTimezoneOverride",
                json!({"timezoneId":text(p,"timezoneId")?}),
            ),
            "set-locale" => (
                "Emulation.setLocaleOverride",
                json!({"locale":text(p,"locale")?}),
            ),
            "set-user-agent" => {
                let mut params = json!({"userAgent":text(p,"userAgent")?});
                for name in ["acceptLanguage", "platform", "userAgentMetadata"] {
                    if let Some(value) = p.get(name) {
                        params[name] = value.clone()
                    }
                }
                ("Emulation.setUserAgentOverride", params)
            }
            "set-headers" => {
                ensure!(p["headers"].is_object(), "expected HTTP headers object");
                super::route::headers(&p["headers"])?;
                self.headers = p["headers"].clone();
                (HEADERS, json!({"headers":self.headers}))
            }
            "network-state-set" => {
                let state = text(p, "state")?;
                ensure!(
                    matches!(state, "online" | "offline"),
                    "expected online or offline"
                );
                (
                    "Network.emulateNetworkConditions",
                    json!({"offline":state=="offline","latency":p["latency"].as_f64().unwrap_or(0.),
                    "downloadThroughput":p["download"].as_f64().unwrap_or(-1.),"uploadThroughput":p["upload"].as_f64().unwrap_or(-1.)}),
                )
            }
            "bypass-csp" => ("Page.setBypassCSP", json!({"enabled":p["enabled"]==true})),
            "javascript" => (
                "Emulation.setScriptExecutionDisabled",
                json!({"value":p["enabled"]==false}),
            ),
            _ => bail!("unknown browser setting: {action}"),
        };
        Ok(vec![command])
    }
}

impl Browser {
    pub(super) fn setting_context(&self, tab: &str, p: &Value) -> Result<String> {
        if let Some(key) = p["context"].as_str() {
            if !key.is_empty() {
                return self
                    .contexts
                    .get(key)
                    .cloned()
                    .context("unknown browser context");
            }
            return self
                .wire
                .state(|s| {
                    s.targets
                        .iter()
                        .find(|t| {
                            t.info.kind == "page"
                                && !self.contexts.values().any(|id| id == &t.info.context)
                        })
                        .map(|t| t.info.context.clone())
                })
                .context("default browser context unavailable");
        }
        self.page(Some(tab))?.context_id()
    }

    /// Limit context changes to the native ID acquired from this browser.
    /// The first tab is optional, so a script can set defaults before
    /// calling newPage without opening a placeholder tab.
    pub(super) async fn configure(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let wide = p["contextWide"] == true;
        ensure!(
            !wide || self.extension.is_none(),
            "context changes require a browser-wide connection"
        );
        let context = if wide {
            self.setting_context(tab, p)?
        } else {
            self.page(Some(tab))?.context_id()?
        };
        let effects = self.wire.state(|s| -> Result<_> {
            let defaults = s.defaults.entry(context.clone()).or_default();
            let mut calls = Vec::new();
            if wide {
                let commands = defaults.settings.configure(action, p)?;
                for (method, params) in commands {
                    match method {
                        INIT => {
                            ensure!(
                                defaults.scripts.len() < 64
                                    && defaults
                                        .scripts
                                        .iter()
                                        .map(|v| v["source"].as_str().unwrap().len())
                                        .sum::<usize>()
                                        + params["source"].as_str().unwrap().len()
                                        <= 4 << 20,
                                "too many context initialization scripts"
                            );
                            defaults.scripts.push(params.clone());
                        }
                        "Emulation.clearGeolocationOverride" => {
                            defaults.commands.remove("Emulation.setGeolocationOverride");
                        }
                        _ => {
                            defaults.commands.insert(method, params.clone());
                        }
                    }
                    for t in s.targets.iter_mut().filter(|t| {
                        !t.storage_document
                            && t.info.context == context
                            && applicable(&t.info.kind, method)
                    }) {
                        let mut args = params.clone();
                        match method {
                            HEADERS => {
                                args =
                                    merge_headers(&defaults.settings.headers, &t.settings.headers)
                            }
                            "Emulation.setDeviceMetricsOverride" => {
                                t.settings.viewport.clone_from(&defaults.settings.viewport)
                            }
                            "Emulation.setEmulatedMedia" => {
                                t.settings.media.clone_from(&defaults.settings.media)
                            }
                            _ => {}
                        }
                        calls.push((t.session.clone(), method, args));
                    }
                }
            } else {
                let t = s
                    .targets
                    .iter_mut()
                    .find(|t| t.info.id == tab)
                    .context("page closed")?;
                for (method, mut params) in t.settings.configure(action, p)? {
                    if method == HEADERS {
                        params = merge_headers(&defaults.settings.headers, &t.settings.headers)
                    }
                    calls.push((t.session.clone(), method, params));
                }
            }
            Ok(calls)
        })?;
        let mut result = Value::Null;
        for (session, method, params) in effects {
            let reply = self.wire.call(&session, method, params).await?;
            if !wide && method == INIT {
                result = reply
            }
        }
        Ok(result)
    }
}
