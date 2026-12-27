//! Network and storage effects are scoped to a page or its browser
//! context. An extension session cannot export a user's entire profile
//! or manipulate another origin through an unselected browser target.
use super::{Browser, Page, actions::text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

#[derive(Default, Clone)]
pub(super) struct Settings {
    pub headers: Value,
    pub media: BTreeMap<String, String>,
    pub viewport: Value,
    pub session_scripts: BTreeMap<String, String>,
    pub har: Option<u64>,
}

/// An origin with no live page still needs a document for IndexedDB.
/// Supply a local blank response even if the site's server is unavailable.
/// This guard also closes the hidden target when a restore is cancelled.
struct StorageDocument<'a> {
    browser: &'a Browser,
    native: String,
}

impl Drop for StorageDocument<'_> {
    fn drop(&mut self) {
        self.browser
            .wire
            .release("", "Target.closeTarget", json!({"targetId":self.native}));
    }
}

impl Browser {
    async fn storage_document(
        &self,
        context: &str,
        origin: Option<&str>,
    ) -> Result<(StorageDocument<'_>, Page<'_>)> {
        ensure!(
            self.extension.is_none(),
            "browser-wide state unavailable through an extension"
        );
        let wire = &self.wire;
        let mut params = json!({"url":"about:blank","background":true,"hidden":true});
        if !context.is_empty() {
            params["browserContextId"] = json!(context)
        }
        let info = wire.call("", "Target.createTarget", params).await?;
        let native = text(&info, "targetId")?.to_owned();
        let doc = StorageDocument {
            browser: self,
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
                t.auto_video = false;
                s.recordings.discard(&t.info.id);
                t.info.kind = "page".into();
                s.journal.forget(&t.info.id);
            }
        });
        let page = self.page(Some(&id))?;
        let Some(origin) = origin else {
            return Ok((doc, page));
        };
        page.call("Page.enable", json!({})).await?;
        page.call("Page.setLifecycleEventsEnabled", json!({"enabled":true}))
            .await?;
        page.call("Network.setBypassServiceWorker", json!({"bypass":true}))
            .await?;
        page.call("Network.setCacheDisabled", json!({"cacheDisabled":true}))
            .await?;
        page.call(
            "Fetch.enable",
            json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}]}),
        )
        .await?;
        page.goto(&format!("{origin}/")).await?;
        ensure!(
            page.evaluate("location.origin").await? == origin,
            "storage document has an unexpected origin"
        );
        Ok((doc, page))
    }

    /// Context methods do not select or create a visible page. Chrome
    /// needs a target for some storage calls even before the first tab.
    pub(super) async fn context_storage(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
    ) -> Result<Value> {
        let context = self.setting_context(tab, p)?;
        if let Some(t) = self.tabs().into_iter().find(|t| t.context == context) {
            return self.page(Some(&t.id))?.settings(action, p).await;
        }
        let (_guard, page) = self.storage_document(&context, None).await?;
        page.settings(action, p).await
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
                        && !t.storage_document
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
        let mut state = json!({"cookies":self.cookies(&json!({})).await?,"origins":origins.into_values().collect::<Vec<_>>()});
        if p["credentials"] == true {
            state["credentials"] = json!(
                self.browser
                    .virtual_credentials(context)?
                    .get(None, None)
                    .await?
            );
        }
        Ok(state)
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
        if let Some(entries) = state.get("credentials") {
            self.browser
                .virtual_credentials(context.clone())?
                .restore(serde_json::from_value(entries.clone())?)
                .await?;
        }
        self.set_cookies(cookies).await?;
        for entry in origins {
            let origin = text(entry, "origin")?;
            let doc;
            let page = if let Some(page) = pages.get(origin) {
                page
            } else {
                doc = self
                    .browser
                    .storage_document(&context, Some(origin))
                    .await?;
                &doc.1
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
            _ => bail!("unknown browser action: {action}"),
        }
        Ok(Value::Null)
    }
}
