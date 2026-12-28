//! Keep live context settings beside the event pump. A popup's first
//! document may execute before a caller even receives the popup event.
//! Install inherited commands while the renderer is still suspended.
use super::{
    Browser, Engine,
    actions::{number, text},
    events::Target,
    settings::Settings,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// A slot belongs to one browser handle. A compatible checkout with a
// previous page starts with a fresh blank page. The fingerprint decides
// only this convenience, never access to data or a live partition. In
// particular, a parked client need not retain a copy of login state.
#[derive(Default)]
pub(super) struct Reuse {
    pub name: Option<String>,
    fingerprint: u64,
    had_page: bool,
}

impl Reuse {
    pub fn checkout(&self, name: &str, options: &Value) -> Result<(Self, bool)> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        ensure!(
            self.name.is_none(),
            "release the active reusable context first"
        );
        ensure!(options.is_object(), "expected context options");
        let mut hash = DefaultHasher::new();
        reuse_key(options).hash(&mut hash);
        let fingerprint = hash.finish();
        Ok((
            Self {
                name: Some(name.into()),
                fingerprint,
                had_page: false,
            },
            self.had_page && self.fingerprint == fingerprint,
        ))
    }

    pub fn park(&self, name: &str, had_page: bool) -> Result<Self> {
        ensure!(
            self.name.as_deref() == Some(name),
            "not the active reusable context"
        );
        Ok(Self {
            name: None,
            fingerprint: self.fingerprint,
            had_page,
        })
    }

    pub fn closed(&mut self, name: &str) {
        if self.name.as_deref() == Some(name) {
            *self = Self::default();
        }
    }
}

pub(super) fn reuse_key(params: &Value) -> Value {
    let mut value = params.clone();
    let map = value.as_object_mut().unwrap();
    // This comparison can survive a release. Never park a private key
    // or resume an authenticated network partition from a previous run.
    if let Some(entries) = map.remove("clientCertificates")
        && !entries.as_array().is_some_and(Vec::is_empty)
    {
        map.insert("clientCertificates".into(), Value::Bool(true));
    }
    for field in [
        "timeout",
        "colorScheme",
        "forcedColors",
        "reducedMotion",
        "contrast",
        "screen",
        "userAgent",
        "viewport",
        "testIdAttributeName",
    ] {
        map.remove(field);
    }
    map.retain(|name, v| match name.as_str() {
        "selectorEngines" => v.as_array().is_none_or(|a| !a.is_empty()),
        "javaScriptEnabled" => v != true,
        "noDefaultViewport" | "offline" | "hasTouch" | "bypassCSP" | "isMobile"
        | "ignoreHTTPSErrors" | "strictSelectors" | "locateOnlyVisible" => v != false,
        "acceptDownloads" => v != "accept",
        "serviceWorkers" => v != "allow",
        "locale" => v != "en-US",
        _ => true,
    });
    value
}

impl Browser {
    /// Check out the reusable context for this browser. Options use the
    /// same format as [Self::configure_context]. Native IDs escape to the
    /// host, so each checkout receives an entirely new partition and ID.
    /// Only a private channel server can hide and recycle a native ID.
    pub async fn new_context_for_reuse(&mut self, name: &str, options: &Value) -> Result<String> {
        let (lease, restore) = self.reuse.checkout(name, options)?;
        let proxy = options
            .get("proxy")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        let id = self.new_context_with_proxy(name, proxy).await?;
        let opened = async {
            Box::pin(self.configure_context(Some(name), options, true)).await?;
            if restore {
                let selected = self.selected.clone();
                Box::pin(self.new_page(Some(name))).await?;
                self.selected = selected;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(e) = opened {
            let _ = Box::pin(self.close_context(name)).await;
            return Err(e);
        }
        self.reuse = lease;
        Ok(id)
    }

    /// Release an active checkout. Normal contexts and the shared default
    /// cannot be released through this method, even on another controller
    /// with the same session and context names.
    pub async fn disconnect_from_reused_context(&mut self, name: &str) -> Result<()> {
        let id = self.context_id(Some(name))?;
        let parked = self
            .reuse
            .park(name, self.tabs().iter().any(|p| p.context == id))?;
        Box::pin(self.close_context(name)).await?;
        self.reuse = parked;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Defaults {
    // A site can leave data behind after all its tabs close. Track only
    // committed top-level origins, independently for each context.
    pub origins: BTreeSet<String>,
    // A subframe can write to a partition keyed by both its own origin
    // and the embedding site. Top-level storage export intentionally
    // omits these keys, so resetting it cannot establish a clean slate.
    pub partitioned_storage: bool,
    pub pending_sessions: BTreeMap<String, Value>,
    pub grants: BTreeMap<String, BTreeSet<&'static str>>,
    commands: BTreeMap<&'static str, Value>,
    settings: Settings,
    pub routes: super::route::Routes,
    pub http: Option<super::request::Transport>,
}

const HEADERS: &str = "Network.setExtraHTTPHeaders";

// Juggler and WebKit store some overrides on the context itself. A
// repeated page command would both leak a page override to its siblings
// and silently do nothing for a context without pages.
fn native_context(engine: Engine, method: &str) -> bool {
    match method {
        "Emulation.setGeolocationOverride"
        | "Emulation.clearGeolocationOverride"
        | "Emulation.setLocaleOverride" => engine.inspector(),
        "Emulation.setTimezoneOverride"
        | "Emulation.setUserAgentOverride"
        | "Emulation.setTouchEmulationEnabled"
        | "Page.setBypassCSP"
        | "Emulation.setScriptExecutionDisabled"
        | "Network.emulateNetworkConditions" => engine == Engine::Firefox,
        _ => false,
    }
}

fn applicable(engine: Engine, kind: &str, method: &str) -> bool {
    match kind {
        "page" => true,
        "iframe" => !matches!(
            method,
            "Emulation.setDeviceMetricsOverride" | "Emulation.setTouchEmulationEnabled"
        ),
        "service_worker" | "shared_worker" | "worker" => {
            !engine.inspector()
                && method != "Network.setBypassServiceWorker"
                && (method.starts_with("Network.") || method == "Emulation.setUserAgentOverride")
        }
        _ => false,
    }
}

impl Defaults {
    pub fn viewport(&self) -> &Value {
        &self.settings.viewport
    }

    pub fn scripts_disabled(&self) -> bool {
        self.commands
            .get("Emulation.setScriptExecutionDisabled")
            .is_some_and(|v| v["value"] == true)
    }

    pub fn visited(&mut self, origin: String) {
        // One extra entry signals an incomplete index. An export must
        // report that condition rather than silently losing data.
        if self.origins.len() <= super::settings::ORIGIN_LIMIT {
            self.origins.insert(origin);
        }
    }
    pub fn request_options(&self) -> Value {
        let mut options = json!({"extraHTTPHeaders":self.settings.headers,"httpCredentials":self.routes.api_credentials()});
        if let Some(ua) = self.commands.get("Emulation.setUserAgentOverride") {
            options["userAgent"] = ua["userAgent"].clone()
        }
        options
    }
    pub fn inherit(
        &self,
        engine: Engine,
        target: &mut Target,
        enable: &mut impl FnMut(&'static str, Value),
    ) {
        if engine == Engine::WebKit && target.info.kind == "page" {
            for (origin, names) in &self.grants {
                enable(
                    "Browser.grantPermissions",
                    json!({"origin":origin,"permissions":names}),
                );
            }
        }
        target.routes.certificates.offline = self.routes.certificates.offline;
        target.settings.media.clone_from(&self.settings.media);
        target.settings.locale.clone_from(&self.settings.locale);
        target.settings.agent.clone_from(&self.settings.agent);
        target.settings.viewport.clone_from(&self.settings.viewport);
        for (&method, params) in &self.commands {
            if !native_context(engine, method)
                && !(engine == Engine::Firefox && method == "Emulation.setDeviceMetricsOverride")
                && applicable(engine, &target.info.kind, method)
            {
                enable(method, params.clone());
            }
        }
        if (self.routes.active() || self.routes.needs_webkit_auth())
            && matches!(
                target.info.kind.as_str(),
                "page" | "iframe" | "service_worker"
            )
        {
            target.routes.inherit(&self.routes);
            if target.routes.needs_webkit_auth() {
                enable("Inspector.auth", target.routes.webkit_auth());
            }
            if target.routes.active() {
                enable("Fetch.enable", target.routes.enable());
                enable("Network.setCacheDisabled", json!({"cacheDisabled":true}));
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
    fn configure(
        &mut self,
        engine: Engine,
        default_agent: &str,
        action: &str,
        p: &Value,
    ) -> Result<Vec<(&'static str, Value)>> {
        let command = match action {
            "resize" => {
                let w = number(p, "width")?;
                let h = number(p, "height")?;
                ensure!(
                    w.fract() == 0.
                        && h.fract() == 0.
                        && (p["screen"].is_null()
                            || ["width", "height"].iter().all(|&key| p["screen"][key]
                                .as_u64()
                                .is_some_and(|n| (1..=16384).contains(&n)))),
                    "viewport and screen require integer dimensions in 1..=16384"
                );
                // setViewportSize changes dimensions, leaving device
                // scale and the touch policy of the context in place.
                let ratio = p["deviceScaleFactor"]
                    .as_f64()
                    .or_else(|| self.viewport["deviceScaleFactor"].as_f64())
                    .unwrap_or(1.);
                let mobile = p["isMobile"]
                    .as_bool()
                    .unwrap_or(self.viewport["mobile"] == true);
                ensure!(
                    (1.0..=16384.).contains(&w)
                        && (1.0..=16384.).contains(&h)
                        && (0.1..=8.0).contains(&ratio)
                        && w * h * ratio * ratio <= 100_000_000.,
                    "invalid viewport"
                );
                self.viewport = json!({"width":w as i64,"height":h as i64,"deviceScaleFactor":ratio,"mobile":mobile,
                    "screenWidth":p["screen"]["width"].as_u64().unwrap_or(w as u64),
                    "screenHeight":p["screen"]["height"].as_u64().unwrap_or(h as u64)});
                if !engine.inspector() {
                    let portrait = mobile
                        && self.viewport["screenWidth"].as_u64()
                            <= self.viewport["screenHeight"].as_u64();
                    self.viewport["screenOrientation"] = if portrait {
                        json!({"type":"portraitPrimary","angle":0})
                    } else {
                        json!({"type":"landscapePrimary","angle":if mobile {90} else {0}})
                    };
                }
                let mut calls = vec![("Emulation.setDeviceMetricsOverride", self.viewport.clone())];
                if let Some(touch) = p["hasTouch"].as_bool().or_else(|| p["isMobile"].as_bool()) {
                    calls.push((
                        "Emulation.setTouchEmulationEnabled",
                        json!({"enabled":touch}),
                    ));
                }
                return Ok(calls);
            }
            "set-touch" => (
                "Emulation.setTouchEmulationEnabled",
                json!({"enabled":p["hasTouch"].as_bool().context("expected hasTouch")?}),
            ),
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
                        let valid = match field {
                            "colorScheme" => matches!(value, "light" | "dark" | "no-preference"),
                            "reducedMotion" => matches!(value, "no-preference" | "reduce"),
                            "forcedColors" => matches!(value, "active" | "none"),
                            "contrast" => {
                                matches!(value, "no-preference" | "more")
                                    || (engine != Engine::WebKit
                                        && matches!(value, "less" | "custom"))
                            }
                            "media" => matches!(value, "screen" | "print"),
                            _ => unreachable!(),
                        };
                        ensure!(valid, "invalid {field} for {}", engine.family());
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
                let accuracy = if p["accuracy"].is_null() {
                    0.
                } else {
                    number(p, "accuracy")?
                };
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
            // A null position in a context means unavailable. Removing
            // the override altogether can expose the host's location.
            "clear-geolocation" if p["contextWide"] == true => {
                ("Emulation.setGeolocationOverride", json!({}))
            }
            "clear-geolocation" => ("Emulation.clearGeolocationOverride", json!({})),
            "set-timezone" => (
                "Emulation.setTimezoneOverride",
                json!({"timezoneId":text(p,"timezoneId")?}),
            ),
            "set-locale" => {
                let locale = text(p, "locale")?;
                ensure!(
                    !locale.is_empty()
                        && locale.len() <= 128
                        && locale
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    "expected a language tag"
                );
                self.locale = Some(locale.into());
                let mut calls = vec![("Emulation.setLocaleOverride", json!({"locale":locale}))];
                if !engine.inspector() {
                    // CDP handles Intl and navigator.language in
                    // separate commands. Preserve the selected UA.
                    if self.agent.is_null() {
                        self.agent = json!({"userAgent":default_agent})
                    }
                    self.agent["acceptLanguage"] = json!(locale);
                    calls.push(("Emulation.setUserAgentOverride", self.agent.clone()));
                }
                return Ok(calls);
            }
            "set-user-agent" => {
                let mut params = json!({"userAgent":text(p,"userAgent")?});
                super::route::headers(&json!({"User-Agent":p["userAgent"]}))?;
                if !engine.inspector()
                    && let Some(locale) = &self.locale
                {
                    params["acceptLanguage"] = json!(locale)
                }
                for name in ["acceptLanguage", "platform", "userAgentMetadata"] {
                    if let Some(value) = p.get(name) {
                        ensure!(
                            !engine.inspector() || name == "platform",
                            "{} does not support {name} on user agent overrides",
                            engine.family()
                        );
                        params[name] = value.clone()
                    }
                }
                self.agent = params.clone();
                ("Emulation.setUserAgentOverride", params)
            }
            "set-headers" => {
                ensure!(p["headers"].is_object(), "expected HTTP headers object");
                super::route::headers(&p["headers"])?;
                self.headers = p["headers"].clone();
                (HEADERS, json!({"headers":self.headers}))
            }
            "network-state-set" => {
                ensure!(
                    !engine.inspector()
                        || ["latency", "download", "upload"]
                            .iter()
                            .all(|k| p.get(k).is_none()),
                    "bandwidth and latency emulation require Chromium"
                );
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
            "bypass-worker" => ("Network.setBypassServiceWorker", json!({"bypass":true})),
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
    /// Apply context defaults before opening a document, using the
    /// same settings for local, embedded and connected browsers. Set
    /// initialize only on first use to avoid restoring state over a
    /// live sign-in. The caller owns any recording directories.
    pub async fn configure_context(
        &mut self,
        name: Option<&str>,
        ctx: &Value,
        initialize: bool,
    ) -> Result<()> {
        ensure!(ctx.is_object(), "expected context settings");
        ensure!(
            ctx["ignoreHTTPSErrors"] != true,
            "native browser contexts require HTTPS verification. Set clientCertificates with an exact origin and its trusted CA"
        );
        // Attached default profiles grant control over selected pages
        // only. A new tab there needs its own registration, even after
        // the profile's initial storage state has been applied.
        match ctx.get("serviceWorkers").map(Value::as_str) {
            None | Some(Some("allow")) => {}
            Some(Some("block")) => {
                if initialize || (!self.owned() && name.is_none()) {
                    Box::pin(self.block_service_workers(name)).await?;
                }
            }
            _ => bail!("serviceWorkers must be allow or block"),
        }
        if initialize && let Some(rows) = ctx.get("clientCertificates") {
            Box::pin(self.install_certificates(name, rows)).await?;
        }
        if initialize
            && let Some(policy) = ctx
                .get("acceptDownloads")
                .filter(|v| *v != "internal-browser-default")
        {
            let accept = match policy.as_str() {
                Some("accept") => true,
                Some("deny") => false,
                _ => policy.as_bool().context("expected a download policy")?,
            };
            self.download_policy(&self.context_id(name)?, accept)
                .await?;
        }
        let mut operations = Vec::new();
        if initialize && let Some(state) = ctx.get("storageState") {
            operations.push(json!({"action":"state-load","state":state,"merge":true}));
        }
        if initialize && let Some(permissions) = ctx.get("permissions") {
            operations.push(json!({"action":"grant-permissions","permissions":permissions}));
        }
        if let Some(view) = ctx.get("viewport").filter(|v| !v.is_null()) {
            operations.push(json!({"action":"resize","width":view["width"],"height":view["height"],"deviceScaleFactor":ctx["deviceScaleFactor"],
                "isMobile":ctx["isMobile"],"hasTouch":ctx["hasTouch"],"screen":ctx["screen"]}));
        } else if let Some(touch) = ctx.get("hasTouch") {
            operations.push(json!({"action":"set-touch","hasTouch":touch}));
        }
        if ["colorScheme", "contrast", "reducedMotion", "forcedColors"]
            .iter()
            .any(|key| ctx.get(key).is_some())
        {
            operations.push(json!({"action":"emulate-media","colorScheme":ctx["colorScheme"],"contrast":ctx["contrast"],
                "reducedMotion":ctx["reducedMotion"],"forcedColors":ctx["forcedColors"]}));
        }
        for (field, action, name) in [
            ("locale", "set-locale", "locale"),
            ("timezoneId", "set-timezone", "timezoneId"),
            ("extraHTTPHeaders", "set-headers", "headers"),
            ("httpCredentials", "set-http-credentials", "credentials"),
            ("userAgent", "set-user-agent", "userAgent"),
            ("javaScriptEnabled", "javascript", "enabled"),
            ("bypassCSP", "bypass-csp", "enabled"),
        ] {
            if let Some(value) = ctx.get(field) {
                operations.push(json!({"action":action,(name):value}));
            }
        }
        if let Some(geo) = ctx.get("geolocation").filter(|v| !v.is_null()) {
            operations.push(json!({"action":"set-geolocation","latitude":geo["latitude"],"longitude":geo["longitude"],"accuracy":geo["accuracy"]}));
        }
        if ctx["offline"] == true {
            operations.push(json!({"action":"network-state-set","state":"offline"}));
        }
        for mut op in operations {
            if self.owned() || name.is_some() {
                op["contextWide"] = json!(true);
            }
            if let Some(key) = name {
                op["context"] = json!(key)
            }
            Box::pin(self.execute(op)).await?;
        }
        if let Some(value) = ctx.get("recordVideo").filter(|v| !v.is_null()) {
            let mut video: super::VideoOptions = serde_json::from_value(value.clone())?;
            if video.size.is_none()
                && let (Some(w), Some(h)) = (
                    ctx["viewport"]["width"].as_u64(),
                    ctx["viewport"]["height"].as_u64(),
                )
            {
                let scale = (800. / w.max(h) as f64).min(1.);
                video.size = Some(super::VideoSize {
                    width: (w as f64 * scale).round() as u32,
                    height: (h as f64 * scale).round() as u32,
                })
            }
            Box::pin(self.record_video(name, video)).await?;
        }
        Ok(())
    }

    /// Resolve a context name to its current native identity. Opening
    /// a new context with a reused name creates a different identity.
    /// Pair this with the browser ID when indexing external state.
    pub fn context_id(&self, name: Option<&str>) -> Result<String> {
        self.setting_context("", &json!({"context":name.unwrap_or_default()}))
    }

    pub(super) fn setting_context(&self, tab: &str, p: &Value) -> Result<String> {
        if let Some(key) = p["context"].as_str() {
            if !key.is_empty() {
                return self
                    .contexts
                    .get(key)
                    .cloned()
                    .context("unknown browser context");
            }
            if self.guest {
                return self
                    .contexts
                    .get("")
                    .cloned()
                    .context("private connections have no default profile");
            }
            return self
                .wire
                .state(|s| {
                    s.cdp_default.clone().or_else(|| {
                        s.targets
                            .iter()
                            .find(|t| {
                                t.info.kind == "page"
                                    && self.visible_context(s, &t.info.context)
                                    && !self.contexts.values().any(|id| id == &t.info.context)
                            })
                            .map(|t| t.info.context.clone())
                    })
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
                let mut next = defaults.settings.clone();
                let commands = next.configure(s.engine, &s.user_agent, action, p)?;
                if s.engine == Engine::Firefox && action == "resize" {
                    for t in s.targets.iter_mut().filter(|t| {
                        t.info.kind == "page"
                            && t.info.context == context
                            && t.settings.viewport_override
                    }) {
                        calls.push((
                            t.session.clone(),
                            "Emulation.clearDeviceMetricsOverride",
                            defaults.settings.viewport.clone(),
                        ));
                        t.settings.viewport_override = false;
                    }
                }
                defaults.settings = next;
                if action == "network-state-set" {
                    let offline = p["state"] == "offline";
                    defaults.routes.certificates.offline = offline;
                    for t in s.targets.iter_mut().filter(|t| t.info.context == context) {
                        t.routes.certificates.offline = offline;
                    }
                }
                for (method, params) in commands {
                    match method {
                        "Emulation.clearGeolocationOverride" => {
                            defaults.commands.remove("Emulation.setGeolocationOverride");
                        }
                        _ => {
                            defaults.commands.insert(method, params.clone());
                        }
                    }
                    // Juggler applies the context size before the first
                    // document. Its page command instead waits for the
                    // current layout viewport, which can intentionally
                    // differ from the requested mobile viewport.
                    let default_view = s.engine == Engine::Firefox
                        && method == "Emulation.setDeviceMetricsOverride";
                    if default_view || native_context(s.engine, method) {
                        if default_view {
                            for t in s
                                .targets
                                .iter_mut()
                                .filter(|t| t.info.kind == "page" && t.info.context == context)
                            {
                                t.settings.viewport.clone_from(&defaults.settings.viewport);
                            }
                        }
                        // WebKit's provider retains its last coordinates
                        // for new requests after a one-shot native error.
                        // Guard just the affected pages until the next fix.
                        if s.engine == Engine::WebKit
                            && method == "Emulation.setGeolocationOverride"
                        {
                            let guard = "Inspector.positionUnavailable";
                            let unavailable = params["latitude"].is_null();
                            let changed = if unavailable {
                                defaults
                                    .commands
                                    .insert(guard, json!({"enabled":true}))
                                    .is_none()
                            } else {
                                defaults.commands.remove(guard).is_some()
                            };
                            if changed {
                                for t in s.targets.iter().filter(|t| {
                                    t.info.kind == "page"
                                        && !t.storage_document
                                        && t.info.context == context
                                }) {
                                    calls.push((
                                        t.session.clone(),
                                        guard,
                                        json!({"enabled":unavailable}),
                                    ));
                                }
                            }
                        }
                        let mut args = params;
                        if !context.is_empty() {
                            args["browserContextId"] = json!(context)
                        }
                        calls.push((String::new(), method, args));
                        continue;
                    }
                    for t in s.targets.iter_mut().filter(|t| {
                        !t.storage_document
                            && t.info.context == context
                            && applicable(s.engine, &t.info.kind, method)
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
                            "Emulation.setUserAgentOverride" => {
                                t.settings.agent.clone_from(&defaults.settings.agent)
                            }
                            "Emulation.setLocaleOverride" => {
                                t.settings.locale.clone_from(&defaults.settings.locale)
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
                let mut next = t.settings.clone();
                for (method, mut params) in next.configure(s.engine, &s.user_agent, action, p)? {
                    // WebKit accepts an offline command on a renderer
                    // but changes every page sharing its network session.
                    ensure!(
                        !native_context(s.engine, method)
                            && !(s.engine == Engine::WebKit
                                && method == "Network.emulateNetworkConditions"),
                        "{} only supports {action} for a whole context. Use --context-wide",
                        s.engine.family()
                    );
                    if method == HEADERS {
                        params = merge_headers(&defaults.settings.headers, &next.headers)
                    }
                    if s.engine == Engine::Firefox && method == "Emulation.setDeviceMetricsOverride"
                    {
                        next.viewport_override = true;
                    }
                    calls.push((t.session.clone(), method, params));
                }
                if action == "network-state-set" {
                    t.routes.certificates.offline = p["state"] == "offline";
                }
                t.settings = next;
            }
            Ok(calls)
        })?;
        for (session, method, params) in effects {
            self.wire.call(&session, method, params).await?;
        }
        Ok(Value::Null)
    }
}
