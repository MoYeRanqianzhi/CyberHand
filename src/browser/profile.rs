//! Reusable settings and persisted browser data have different lifetimes.
//! Reading the same configuration twice should start two isolated browsers
//! unless its author explicitly asked to reopen the same data directory.
use super::{Access, Browser, Controller, Engine, Launch};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct Profile {
    pub launch: Launch,
    pub idle_timeout: u64,
    pub name: Option<String>,
    context: Value,
}

impl Profile {
    pub fn base_url(&self) -> Option<&str> {
        self.context["baseURL"].as_str()
    }
    pub fn parse(
        home: &Path,
        owner: &Controller,
        name: &str,
        p: &Value,
        access: Access,
    ) -> Result<Self> {
        let direct = access == Access::Direct;
        if !direct {
            for key in [
                "executable",
                "executablePath",
                "profile",
                "userDataDir",
                "extensions",
                "config",
                "configuration",
                "persistent",
                "profileDirName",
                "cdp",
                "endpoint",
                "proxy",
                "closeTabsOnDisconnect",
                "resumeSession",
            ] {
                ensure!(
                    p.get(key).is_none(),
                    "{key} requires explicit host configuration"
                )
            }
        }
        let mut preset_data;
        let defaults = if let Some(preset) = p.get("preset") {
            ensure!(p.get("configuration").is_none(), "choose preset or config");
            let key = preset.as_str().context("expected preset name")?;
            ensure!(
                !key.trim().is_empty() && key.len() <= 80 && !key.chars().any(char::is_control),
                "invalid browser preset name"
            );
            // The only source of named settings is the host's private
            // catalog. A model-supplied string never becomes a path.
            let mut catalog: Value = crate::config::read_jsonc(home, "browser")?;
            preset_data = catalog["presets"]
                .get_mut(key)
                .context("unknown browser preset")?
                .take();
            ensure!(preset_data.is_object(), "invalid browser preset");
            super::command::resolve_files(home, &mut preset_data)?;
            &preset_data
        } else {
            &p["configuration"]
        };
        ensure!(
            defaults.is_null() || defaults.is_object(),
            "configuration must be an object"
        );
        let option = |key: &str| p.get(key).or_else(|| defaults.get(key));
        let launch_options = defaults["browser"]
            .get("launchOptions")
            .unwrap_or(&defaults["launchOptions"]);
        ensure!(
            launch_options.is_null() || launch_options.is_object(),
            "launchOptions must be an object"
        );
        let find = |key: &str| option(key).or_else(|| launch_options.get(key));
        let browser = p
            .get("browser")
            .or_else(|| find("channel"))
            .or_else(|| defaults.get("browser").filter(|v| v.is_string()))
            .or_else(|| defaults["browser"].get("browserName"))
            .or_else(|| defaults.get("browserName"));
        let browser: Engine =
            serde_json::from_value(browser.cloned().unwrap_or(json!("chromium")))?;
        for field in [
            "headed",
            "webmcp",
            "headless",
            "isolated",
            "persistent",
            "mobile",
            "isMobile",
            "hasTouch",
            "offline",
        ] {
            ensure!(
                find(field).is_none_or(Value::is_boolean),
                "{field} must be a boolean"
            );
        }
        let read_path = |value: &Value| -> Result<PathBuf> {
            let path = PathBuf::from(value.as_str().context("expected absolute browser path")?);
            ensure!(path.is_absolute(), "expected absolute browser path");
            Ok(path)
        };
        let isolated = option("isolated")
            .or_else(|| defaults["browser"].get("isolated"))
            .map(|v| v.as_bool().context("isolated must be a boolean"))
            .transpose()?;
        let profile = if let Some(dir) = find("profile")
            .or_else(|| find("userDataDir"))
            .or_else(|| defaults["browser"].get("userDataDir"))
        {
            Some(read_path(dir)?)
        } else if option("persistent") == Some(&json!(true)) || isolated == Some(false) {
            ensure!(
                direct || p.get("isolated").is_none(),
                "persistent data requires explicit host configuration"
            );
            // Two named environments can be opened in turn using the
            // same logical session. Keep their saved sign-ins separate.
            let mut scope = format!("{}\0{name}", owner.key);
            if let Some(preset) = p["preset"].as_str() {
                scope.push('\0');
                scope.push_str(preset);
            }
            let key = format!("{:x}", Sha256::digest(scope));
            Some(home.join("browser/profiles").join(key))
        } else {
            None
        };
        ensure!(
            isolated != Some(true) || profile.is_none(),
            "isolated conflicts with a persistent profile"
        );
        let launch = Launch {
            browser,
            webmcp: find("webmcp") == Some(&Value::Bool(true))
                || launch_options["args"]
                    .as_array()
                    .is_some_and(|flags| flags.iter().any(|arg| arg == "--enable-features=WebMCP")),
            profile,
            executable: find("executable")
                .or_else(|| find("executablePath"))
                .map(read_path)
                .transpose()?,
            headed: find("headed")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| find("headless") == Some(&json!(false))),
            proxy: find("proxy")
                .and_then(|v| v.as_str().or_else(|| v["server"].as_str()))
                .map(String::from),
            extensions: find("extensions")
                .map(|v| {
                    v.as_array()
                        .context("expected extension paths")?
                        .iter()
                        .map(read_path)
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?
                .unwrap_or_default(),
        };
        let idle_timeout = option("idleTimeout")
            .map(|n| n.as_u64().context("expected idleTimeout in milliseconds"))
            .transpose()?
            .unwrap_or(30 * 60_000);
        ensure!(
            idle_timeout <= 604_800_000,
            "use at most seven days for idleTimeout, or 0 for unlimited"
        );
        let mut context = defaults["browser"]
            .get("contextOptions")
            .or_else(|| defaults.get("contextOptions"))
            .cloned()
            .unwrap_or(json!({}));
        ensure!(context.is_object(), "contextOptions must be an object");
        if let Some(device) = option("device")
            .and_then(Value::as_str)
            .or_else(|| (option("mobile") == Some(&Value::Bool(true))).then_some("Pixel 10"))
        {
            let (width, height, ratio, mobile) = match device {
                "Pixel 10" | "Pixel 9" | "Pixel 8" | "Pixel 7" => (412, 915, 2.625, true),
                "Pixel 5" => (393, 851, 2.75, true),
                "iPhone 15" | "iPhone 15 Pro" | "iPhone 16" => (393, 852, 3., true),
                "iPhone 17" | "iPhone 16 Pro" => (402, 874, 3., true),
                "iPhone 12" | "iPhone 13" | "iPhone 14" => (390, 844, 3., true),
                "iPhone SE" => (375, 667, 2., true),
                "iPad" | "iPad (gen 7)" => (810, 1080, 2., true),
                "Desktop Chrome" | "Desktop Edge" | "Desktop Firefox" | "Desktop Safari" => {
                    (1280, 720, 1., false)
                }
                _ => bail!(
                    "unknown device, provide explicit viewport, deviceScaleFactor, isMobile and hasTouch"
                ),
            };
            context["viewport"] = json!({"width":width,"height":height});
            context["deviceScaleFactor"] = json!(ratio);
            context["isMobile"] = json!(mobile);
            context["hasTouch"] = json!(mobile);
        }
        for key in [
            "baseURL",
            "viewport",
            "screen",
            "deviceScaleFactor",
            "isMobile",
            "hasTouch",
            "locale",
            "timezoneId",
            "geolocation",
            "permissions",
            "extraHTTPHeaders",
            "httpCredentials",
            "userAgent",
            "colorScheme",
            "contrast",
            "reducedMotion",
            "forcedColors",
            "offline",
            "javaScriptEnabled",
            "bypassCSP",
            "storageState",
            "acceptDownloads",
        ] {
            if let Some(value) = option(key) {
                context[key] = value.clone();
            }
        }
        let profile = Self {
            launch,
            idle_timeout,
            name: p["preset"]
                .as_str()
                .or_else(|| p["configName"].as_str().filter(|_| direct))
                .map(String::from),
            context,
        };
        profile.validate()?;
        Ok(profile)
    }

    fn validate(&self) -> Result<()> {
        let c = &self.context;
        if let Some(base) = c.get("baseURL") {
            let url = reqwest::Url::parse(base.as_str().context("expected baseURL string")?)?;
            ensure!(
                matches!(url.scheme(), "http" | "https"),
                "baseURL must be an HTTP URL"
            );
        }
        if let Some(state) = c.get("storageState") {
            ensure!(
                state["cookies"].is_array() && state["origins"].is_array(),
                "storageState must contain cookies and origins"
            );
        }
        if let Some(video) = c.get("recordVideo").filter(|v| !v.is_null()) {
            let _: cyberhand_computer_use::browser::VideoOptions =
                serde_json::from_value(video.clone())?;
        }
        for key in [
            "isMobile",
            "acceptDownloads",
            "hasTouch",
            "offline",
            "javaScriptEnabled",
            "bypassCSP",
        ] {
            ensure!(
                c.get(key).is_none_or(Value::is_boolean),
                "{key} should be a boolean"
            );
        }
        Ok(())
    }

    pub fn context(&self, options: &Value) -> Result<Self> {
        let mut profile = self.clone();
        if !options.is_null() {
            for (name, value) in options.as_object().context("expected context options")? {
                profile.context[name] = value.clone();
            }
        }
        profile.validate()?;
        Ok(profile)
    }

    pub fn describe(&self) -> Value {
        // A config may contain proxy credentials, storage or header values.
        // Return only non-secret fields, never arbitrary configuration JSON.
        let mut description = json!({"browser":self.launch.browser,"config":self.name,"headed":self.launch.headed,
            "persistent":self.launch.profile.is_some(),"idleTimeout":self.idle_timeout});
        for key in [
            "viewport",
            "deviceScaleFactor",
            "isMobile",
            "hasTouch",
            "locale",
            "timezoneId",
            "colorScheme",
            "offline",
            "acceptDownloads",
        ] {
            if let Some(value) = self.context.get(key) {
                description[key] = value.clone();
            }
        }
        description
    }

    pub fn resolve_url(&self, request: &mut Value) -> Result<()> {
        if let (Some(base), Some(url)) = (self.context["baseURL"].as_str(), request["url"].as_str())
        {
            request["url"] = json!(reqwest::Url::parse(base)?.join(url)?.as_str());
        }
        Ok(())
    }

    // Install defaults when a context is created. Storage and permissions
    // are seeded once a live tab exists. Reopening a tab must not restore
    // a previous sign-in or undo dynamic context changes.
    pub async fn configure(&self, browser: &mut Browser, name: Option<&str>) -> Result<()> {
        let ctx = &self.context;
        // Named contexts can use their virtual fixtures before any page
        // exists. Load once so deleting a fixture before newPage sticks.
        if name.is_some()
            && let Some(entries) = ctx["storageState"].get("credentials")
        {
            Box::pin(
                browser
                    .credentials(name)?
                    .restore(serde_json::from_value(entries.clone())?),
            )
            .await?;
        }
        let mut operations = Vec::new();
        if let Some(view) = ctx.get("viewport").filter(|v| !v.is_null()) {
            operations.push(json!({"action":"resize","width":view["width"],"height":view["height"],"deviceScaleFactor":ctx["deviceScaleFactor"],
                "isMobile":ctx["isMobile"],"hasTouch":ctx["hasTouch"],"screen":ctx["screen"]}));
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
        if let Some(geo) = ctx.get("geolocation") {
            operations.push(json!({"action":"set-geolocation","latitude":geo["latitude"],"longitude":geo["longitude"],"accuracy":geo["accuracy"]}));
        }
        if ctx["offline"] == true {
            operations.push(json!({"action":"network-state-set","state":"offline"}));
        }
        // A named context can perform API calls before its first tab
        // opens. Seed its cookie jar now, exactly once.
        if name.is_some()
            && ctx["storageState"]["cookies"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        {
            operations
                .push(json!({"action":"cookie-add","cookies":ctx["storageState"]["cookies"]}));
        }
        for mut op in operations {
            if browser.owned() || name.is_some() {
                op["contextWide"] = json!(true);
            }
            if let Some(key) = name {
                op["context"] = json!(key)
            }
            Box::pin(browser.execute(op)).await?;
        }
        if let Some(value) = ctx.get("recordVideo").filter(|v| !v.is_null()) {
            let mut video: cyberhand_computer_use::browser::VideoOptions =
                serde_json::from_value(value.clone())?;
            if video.size.is_none()
                && let (Some(w), Some(h)) = (
                    ctx["viewport"]["width"].as_u64(),
                    ctx["viewport"]["height"].as_u64(),
                )
            {
                let scale = (800. / w.max(h) as f64).min(1.);
                video.size = Some(cyberhand_computer_use::browser::VideoSize {
                    width: (w as f64 * scale).round() as u32,
                    height: (h as f64 * scale).round() as u32,
                })
            }
            Box::pin(browser.record_video(name, video)).await?;
        }
        Ok(())
    }

    pub async fn seed(&self, browser: &mut Browser, cookies_seeded: bool) -> Result<()> {
        for (field, action, param) in [
            ("acceptDownloads", "accept-downloads", "enabled"),
            ("permissions", "grant-permissions", "permissions"),
            ("storageState", "state-load", "state"),
        ] {
            if let Some(value) = self.context.get(field) {
                let mut data = value.clone();
                if cookies_seeded && field == "storageState" {
                    data.as_object_mut().unwrap().remove("credentials");
                    data["cookies"] = json!([])
                }
                Box::pin(browser.execute(json!({"action":action,(param):data}))).await?;
            }
        }
        Ok(())
    }
}
