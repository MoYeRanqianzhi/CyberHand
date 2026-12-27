//! Network and storage effects are scoped to a page or its browser
//! context. An extension session cannot export a user's entire profile
//! or manipulate another origin through an unselected browser target.
use super::{
    Page,
    actions::{number, text},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

#[derive(Default, Clone)]
pub(super) struct Settings {
    media: BTreeMap<String, String>,
    pub viewport: Value,
    pub session_scripts: BTreeMap<String, String>,
    pub har: Option<u64>,
}

/// An origin with no live page still needs a document for IndexedDB.
/// Supply a local blank response even if the site's server is unavailable.
/// This guard also closes the hidden target when a restore is cancelled.
struct StorageDocument<'a> {
    page: Page<'a>,
    native: String,
}

impl Drop for StorageDocument<'_> {
    fn drop(&mut self) {
        self.page
            .browser
            .wire
            .release("", "Target.closeTarget", json!({"targetId":self.native}));
    }
}

impl<'a> Page<'a> {
    async fn storage_document(&self, origin: &str) -> Result<StorageDocument<'a>> {
        let wire = &self.browser.wire;
        let info = self
            .context_command(
                "Target.createTarget",
                json!({"url":"about:blank","background":true,"hidden":true}),
            )
            .await?;
        let native = text(&info, "targetId")?.to_owned();
        let mut doc = StorageDocument {
            page: self.clone(),
            native,
        };
        // Chromium represents a hidden target as "other" on some
        // channels. The page auto-attach filter intentionally excludes
        // unrelated "other" targets, so attach only this exact ID.
        let target = wire
            .call("", "Target.getTargetInfo", json!({"targetId":doc.native}))
            .await?;
        if target["targetInfo"]["type"] != "page" {
            wire.call(
                "",
                "Target.attachToTarget",
                json!({"targetId":doc.native,"flatten":true}),
            )
            .await?;
        }
        let id = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            wire.wait(|s| {
                s.targets
                    .iter()
                    .find(|t| t.native == doc.native)
                    .map(|t| t.info.id.clone())
            }),
        )
        .await
        .with_context(|| {
            format!(
                "storage target did not attach ({})",
                target["targetInfo"]["type"]
            )
        })??;
        wire.state(|s| {
            if let Some(t) = s.targets.iter_mut().find(|t| t.native == doc.native) {
                t.storage_document = true;
                t.info.kind = "page".into();
                s.journal.forget(&t.info.id);
            }
        });
        doc.page = self.browser.page(Some(&id))?;
        doc.page.call("Page.enable", json!({})).await?;
        doc.page
            .call("Page.setLifecycleEventsEnabled", json!({"enabled":true}))
            .await?;
        doc.page
            .call("Network.setBypassServiceWorker", json!({"bypass":true}))
            .await?;
        doc.page
            .call("Network.setCacheDisabled", json!({"cacheDisabled":true}))
            .await?;
        doc.page
            .call(
                "Fetch.enable",
                json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}]}),
            )
            .await?;
        doc.page.goto(&format!("{origin}/")).await?;
        ensure!(
            doc.page.evaluate("location.origin").await? == origin,
            "storage document has an unexpected origin"
        );
        Ok(doc)
    }
}

impl Page<'_> {
    pub(super) fn context_id(&self) -> Result<String> {
        self.attached(|t| t.info.context.clone())
    }

    async fn context_command(&self, method: &str, mut params: Value) -> Result<Value> {
        ensure!(
            self.browser.extension.is_none(),
            "browser-wide state unavailable through an extension"
        );
        let id = self.context_id()?;
        if !id.is_empty() {
            params["browserContextId"] = json!(id);
        }
        self.browser.wire.call("", method, params).await
    }

    async fn cookies(&self, p: &Value) -> Result<Vec<Value>> {
        let mut data = if self.browser.extension.is_some() {
            self.call("Network.getCookies", json!({"urls":[self.url().await?]}))
                .await?
        } else if let Some(urls) = p.get("urls") {
            self.call("Network.getCookies", json!({"urls":urls}))
                .await?
        } else {
            self.context_command("Storage.getCookies", json!({}))
                .await?
        };
        let mut rows = std::mem::take(
            data["cookies"]
                .as_array_mut()
                .context("cookie list unavailable")?,
        );
        rows.retain(|row| {
            ["name", "domain", "path"]
                .iter()
                .all(|k| p.get(k).is_none_or(|v| v == &row[k]))
        });
        Ok(rows)
    }

    async fn set_cookies(&self, values: &[Value]) -> Result<()> {
        ensure!(
            self.browser.extension.is_none(),
            "cookie changes require a browser context"
        );
        let mut cookies = Vec::new();
        for value in values {
            text(value, "name")?;
            text(value, "value")?;
            let mut cookie = json!({});
            for key in [
                "name",
                "value",
                "url",
                "domain",
                "path",
                "secure",
                "httpOnly",
                "sameSite",
                "expires",
                "priority",
                "sameParty",
                "sourceScheme",
                "sourcePort",
                "partitionKey",
            ] {
                if let Some(v) = value.get(key) {
                    cookie[key] = v.clone();
                }
            }
            if cookie["url"].is_null() && cookie["domain"].is_null() {
                cookie["url"] = json!(self.url().await?);
            }
            if cookie["domain"].is_string() && cookie["path"].is_null() {
                cookie["path"] = json!("/");
            }
            cookies.push(cookie);
        }
        self.context_command("Storage.setCookies", json!({"cookies":cookies}))
            .await?;
        Ok(())
    }

    async fn storage(&self, action: &str, p: &Value) -> Result<Value> {
        let local = action.starts_with("localstorage-");
        let op = action
            .split_once('-')
            .context("expected storage operation")?
            .1;
        if op != "list" && op != "clear" {
            text(p, "key")?;
        }
        if op == "set" {
            text(p, "value")?;
        }
        let world = self.world(false).await?;
        // The isolated world shares storage with this document without
        // running a setter or prototype override installed by the site.
        super::value(self.call("Runtime.callFunctionOn",json!({
            "executionContextId":world,"returnByValue":true,
            "functionDeclaration":r#"(local,op,key,value)=>{
                const store=local?localStorage:sessionStorage
                switch(op){
                  case 'list': return Array.from({length:store.length},(_,i)=>{const name=store.key(i);return {name,value:store.getItem(name)}})
                  case 'get': return store.getItem(key)
                  case 'set': store.setItem(key,value);return null
                  case 'delete': store.removeItem(key);return null
                  case 'clear': store.clear();return null
                  default: throw new Error('unknown storage command')
                }
            }"#,
            "arguments":[{"value":local},{"value":op},{"value":p["key"]},{"value":p["value"]}]
        })).await?)
    }

    async fn state(&self, p: &Value) -> Result<Value> {
        let context = self.context_id()?;
        let urls = self.browser.wire.state(|s| {
            s.targets
                .iter()
                .filter(|t| {
                    t.info.context == context
                        && t.info.kind == "page"
                        && (self.browser.extension.is_none() || t.session == self.session)
                })
                .map(|t| t.info.id.clone())
                .collect::<Vec<_>>()
        });
        let mut origins = BTreeMap::new();
        for id in urls {
            let page = self.browser.page(Some(&id))?;
            let origin = Url::parse(&page.url().await?)?
                .origin()
                .ascii_serialization();
            if origin == "null" || origins.contains_key(&origin) {
                continue;
            }
            let values = page.storage("localstorage-list", &json!({})).await?;
            let mut entry = json!({"origin":origin,"localStorage":values});
            if p["sessionStorage"] == true {
                entry["sessionStorage"] = page.storage("sessionstorage-list", &json!({})).await?;
            }
            if p["indexedDB"] == true {
                entry["indexedDB"] = page.database(None).await?;
            }
            origins.insert(origin, entry);
        }
        Ok(
            json!({"cookies":self.cookies(&json!({})).await?,"origins":origins.into_values().collect::<Vec<_>>()}),
        )
    }

    async fn database(&self, restore: Option<&Value>) -> Result<Value> {
        let params = json!({"executionContextId":self.world(false).await?,"returnByValue":true,"awaitPromise":true,
            "functionDeclaration":include_str!("database.js"),"arguments":[{"value":restore}]});
        super::value(self.call("Runtime.callFunctionOn", params).await?)
    }

    // Validate the complete list before changing the cookie jar. Only
    // values cross into the isolated storage world, never executable code.
    async fn restore(&self, state: &Value) -> Result<()> {
        ensure!(
            self.browser.extension.is_none(),
            "cannot import profile state through an extension"
        );
        let origins = state["origins"]
            .as_array()
            .context("expected origins array")?;
        let cookies = state["cookies"]
            .as_array()
            .context("expected cookies array")?;
        let context = self.context_id()?;
        let mut pages = BTreeMap::new();
        for tab in self
            .browser
            .tabs()
            .into_iter()
            .filter(|t| t.context == context)
        {
            let page = self.browser.page(Some(&tab.id))?;
            let origin = Url::parse(&page.url().await?)?
                .origin()
                .ascii_serialization();
            pages.insert(origin, page);
        }
        for entry in origins {
            let origin = text(entry, "origin")?;
            let url = Url::parse(origin)?;
            ensure!(
                matches!(url.scheme(), "https" | "http")
                    && url.origin().ascii_serialization() == origin,
                "expected an HTTP origin"
            );
            for key in ["localStorage", "sessionStorage"] {
                if key == "sessionStorage" && entry.get(key).is_none() {
                    continue;
                }
                for pair in entry[key].as_array().context("expected storage array")? {
                    text(pair, "name")?;
                    text(pair, "value")?;
                }
            }
        }
        self.set_cookies(cookies).await?;
        for entry in origins {
            let origin = text(entry, "origin")?;
            let doc;
            let page = if let Some(page) = pages.get(origin) {
                page
            } else {
                doc = self.storage_document(origin).await?;
                &doc.page
            };
            let session = if pages.contains_key(origin) {
                entry["sessionStorage"].clone()
            } else {
                Value::Null
            };
            super::value(page.call("Runtime.callFunctionOn",json!({
                "executionContextId":page.world(false).await?,
                "functionDeclaration":"(origin,local,session)=>{if(location.origin!==origin)throw Error('origin changed');for(const pair of local)localStorage.setItem(pair.name,pair.value);for(const pair of session||[])sessionStorage.setItem(pair.name,pair.value)}",
                "arguments":[{"value":origin},{"value":entry["localStorage"]},{"value":session}],"returnByValue":true
            })).await?)?;
            if !pages.contains_key(origin)
                && entry["sessionStorage"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
            {
                // sessionStorage belongs to the destination tab. Install a
                // one-navigation initializer in that tab's isolated world.
                let source = format!(
                    "if(self===top && location.origin==={})for(const pair of JSON.parse({}))sessionStorage.setItem(pair.name,pair.value)",
                    json!(origin),
                    json!(entry["sessionStorage"].to_string())
                );
                let script = self
                    .call(
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({"source":source,"worldName":"CyberHand"}),
                    )
                    .await?;
                let id = text(&script, "identifier")?.to_owned();
                if let Some(old) = self.browser.wire.state(|s| {
                    s.targets
                        .iter_mut()
                        .find(|t| t.session == self.session)?
                        .settings
                        .session_scripts
                        .insert(origin.to_owned(), id)
                }) {
                    self.call(
                        "Page.removeScriptToEvaluateOnNewDocument",
                        json!({"identifier":old}),
                    )
                    .await?;
                }
            }
            if let Some(db) = entry.get("indexedDB") {
                page.database(Some(db)).await?;
            }
        }
        Ok(())
    }

    async fn media(&self, action: &str, p: &Value) -> Result<()> {
        let mut media = self.attached(|t| t.settings.media.clone())?;
        for (key, field, css) in [
            ("color-scheme", "colorScheme", "prefers-color-scheme"),
            ("reduced-motion", "reducedMotion", "prefers-reduced-motion"),
            ("forced-colors", "forcedColors", "forced-colors"),
            ("contrast", "contrast", "prefers-contrast"),
            ("media", "media", "media"),
        ] {
            if action == format!("clear-{key}") || p.get(field).is_some_and(Value::is_null) {
                media.remove(css);
            } else if let Some(value) = p[field].as_str().or_else(|| {
                (action == format!("set-{key}"))
                    .then(|| p["value"].as_str())
                    .flatten()
            }) {
                media.insert(css.into(), value.into());
            }
        }
        let features = media
            .iter()
            .filter(|(k, _)| *k != "media")
            .map(|(name, value)| json!({"name":name,"value":value}))
            .collect::<Vec<_>>();
        self.call("Emulation.setEmulatedMedia",json!({"media":media.get("media").map(String::as_str).unwrap_or_default(),"features":features})).await?;
        self.browser.wire.state(|s| {
            if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                t.settings.media = media;
            }
        });
        Ok(())
    }

    pub(super) async fn settings(&self, action: &str, p: &Value) -> Result<Value> {
        match action {
            "cookie-list" => return Ok(json!(self.cookies(p).await?)),
            "cookie-get" => {
                text(p, "name")?;
                return Ok(self
                    .cookies(p)
                    .await?
                    .into_iter()
                    .next()
                    .unwrap_or_default());
            }
            "cookie-set" => self.set_cookies(std::slice::from_ref(p)).await?,
            "cookie-add" => {
                self.set_cookies(p["cookies"].as_array().context("expected cookies array")?)
                    .await?
            }
            "cookie-delete" | "cookie-clear" => {
                ensure!(
                    self.browser.extension.is_none(),
                    "cookie changes require a browser context"
                );
                if action == "cookie-delete" {
                    text(p, "name")?;
                }
                if ["name", "path", "domain"]
                    .iter()
                    .any(|k| p.get(k).is_some())
                {
                    for cookie in self.cookies(p).await? {
                        let mut params = json!({"name":cookie["name"],"domain":cookie["domain"],"path":cookie["path"]});
                        if let Some(key) = cookie.get("partitionKey") {
                            params["partitionKey"] = key.clone();
                        }
                        self.call("Network.deleteCookies", params).await?;
                    }
                } else {
                    self.context_command("Storage.clearCookies", json!({}))
                        .await?;
                }
            }
            a if a.starts_with("localstorage-") || a.starts_with("sessionstorage-") => {
                return self.storage(action, p).await;
            }
            "state-save" => return self.state(p).await,
            "state-load" => self.restore(&p["state"]).await?,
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
                let metrics = json!({"width":w as i64,"height":h as i64,"deviceScaleFactor":ratio,"mobile":p["isMobile"]==true,
                    "screenWidth":p["screen"]["width"].as_u64().unwrap_or(w as u64),
                    "screenHeight":p["screen"]["height"].as_u64().unwrap_or(h as u64)});
                self.call("Emulation.setDeviceMetricsOverride", metrics.clone())
                    .await?;
                self.call(
                    "Emulation.setTouchEmulationEnabled",
                    json!({"enabled":p["hasTouch"]==true||p["isMobile"]==true}),
                )
                .await?;
                self.browser.wire.state(|s| {
                    if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                        t.settings.viewport = metrics;
                    }
                });
            }
            "viewport" => return self
                .evaluate(
                    "({width:innerWidth,height:innerHeight,deviceScaleFactor:devicePixelRatio})",
                )
                .await,
            "reset-viewport" => {
                self.call("Emulation.clearDeviceMetricsOverride", json!({}))
                    .await?;
                self.call(
                    "Emulation.setTouchEmulationEnabled",
                    json!({"enabled":false}),
                )
                .await?;
            }
            "set-media"
            | "clear-media"
            | "set-color-scheme"
            | "clear-color-scheme"
            | "set-contrast"
            | "clear-contrast"
            | "set-forced-colors"
            | "clear-forced-colors"
            | "set-reduced-motion"
            | "clear-reduced-motion"
            | "emulate-media" => self.media(action, p).await?,
            "set-geolocation" => {
                self.call("Emulation.setGeolocationOverride",json!({"latitude":number(p,"latitude")?,"longitude":number(p,"longitude")?,"accuracy":p["accuracy"].as_f64().unwrap_or(0.)})).await?;
            }
            "clear-geolocation" => {
                self.call("Emulation.clearGeolocationOverride", json!({}))
                    .await?;
            }
            "set-timezone" => {
                self.call(
                    "Emulation.setTimezoneOverride",
                    json!({"timezoneId":text(p,"timezoneId")?}),
                )
                .await?;
            }
            "set-locale" => {
                self.call(
                    "Emulation.setLocaleOverride",
                    json!({"locale":text(p,"locale")?}),
                )
                .await?;
            }
            "set-user-agent" => {
                let mut params = json!({"userAgent":text(p,"userAgent")?});
                for name in ["acceptLanguage", "platform", "userAgentMetadata"] {
                    if let Some(value) = p.get(name) {
                        params[name] = value.clone();
                    }
                }
                self.call("Emulation.setUserAgentOverride", params).await?;
            }
            "set-headers" => {
                self.call(
                    "Network.setExtraHTTPHeaders",
                    json!({"headers":p["headers"]}),
                )
                .await?;
            }
            "network-state-set" => {
                let state = text(p, "state")?;
                ensure!(
                    matches!(state, "offline" | "online"),
                    "expected online or offline"
                );
                self.call("Network.emulateNetworkConditions",json!({"offline":state=="offline","latency":p["latency"].as_f64().unwrap_or(0.),
                    "downloadThroughput":p["download"].as_f64().unwrap_or(-1.),"uploadThroughput":p["upload"].as_f64().unwrap_or(-1.)})).await?;
            }
            "grant-permissions" => {
                let mut args = json!({"permissions":p["permissions"]});
                if let Some(origin) = p.get("origin") {
                    args["origin"] = origin.clone();
                }
                self.context_command("Browser.grantPermissions", args)
                    .await?;
            }
            "clear-permissions" => {
                self.context_command("Browser.resetPermissions", json!({}))
                    .await?;
            }
            "bypass-csp" => {
                self.call("Page.setBypassCSP", json!({"enabled":p["enabled"]==true}))
                    .await?;
            }
            "javascript" => {
                self.call(
                    "Emulation.setScriptExecutionDisabled",
                    json!({"value":p["enabled"]==false}),
                )
                .await?;
            }
            _ => bail!("unknown browser action: {action}"),
        }
        Ok(Value::Null)
    }
}
