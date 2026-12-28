//! Network and storage effects are scoped to a page or its browser
//! context. An extension session cannot export a user's entire profile
//! or manipulate another origin through an unselected browser target.
use super::{Browser, Page, actions::text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

pub(super) const ORIGIN_LIMIT: usize = 512;
const DATABASE_LIMIT: usize = 16 << 20;

/// Extra data to include in a snapshot. Session storage is tab-local.
/// A snapshot containing virtual credentials includes test private keys.
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StorageOptions {
    #[serde(rename = "indexedDB")]
    pub indexed_db: bool,
    pub opfs: bool,
    pub session_storage: bool,
    pub credentials: bool,
}

/// A snapshot can be cloned and seeded into multiple independent contexts.
/// Cookies retain native attributes such as partition keys.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct StorageState {
    pub cookies: Vec<Value>,
    pub origins: Vec<OriginStorage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Vec<super::VirtualCredential>>,
}

/// All entries are keyed to one exact HTTP origin, including its port.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginStorage {
    pub origin: String,
    pub local_storage: Vec<OriginEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_storage: Option<Vec<OriginEntry>>,
    #[serde(rename = "indexedDB", skip_serializing_if = "Option::is_none")]
    pub indexed_db: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opfs: Option<Vec<OriginFile>>,
}

/// A DOM storage item. Names and values can be empty.
#[derive(Clone, Serialize, Deserialize)]
pub struct OriginEntry {
    pub name: String,
    pub value: String,
}

/// Paths are slash-separated components under the site's private root.
/// They are never resolved against the host filesystem.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum OriginFile {
    Directory { path: String },
    File { path: String, base64: String },
}

impl StorageState {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.origins.len() <= ORIGIN_LIMIT,
            "storage state exceeds {ORIGIN_LIMIT} origins"
        );
        let mut seen = BTreeSet::new();
        let mut bytes = 0;
        let mut entries = 0;
        let mut database_bytes = DATABASE_LIMIT;
        for cookie in &self.cookies {
            text(cookie, "name")?;
            text(cookie, "value")?;
        }
        for entry in &self.origins {
            let url = Url::parse(&entry.origin)?;
            ensure!(
                matches!(url.scheme(), "https" | "http")
                    && url.origin().ascii_serialization() == entry.origin
                    && seen.insert(&entry.origin),
                "expected a unique HTTP origin"
            );
            let mut paths = BTreeMap::new();
            if let Some(data) = &entry.indexed_db {
                database_bytes = database_bytes
                    .checked_sub(serde_json::to_vec(data)?.len())
                    .context("IndexedDB state exceeds 16 MiB")?;
            }
            for item in entry.opfs.iter().flatten() {
                entries += 1;
                ensure!(entries <= 16384, "too many origin file entries");
                let path = match item {
                    OriginFile::Directory { path } => path,
                    OriginFile::File { path, base64 } => {
                        bytes += base64.len();
                        ensure!(
                            bytes <= 16 << 20,
                            "origin files exceed 16 MiB of base64 data"
                        );
                        STANDARD
                            .decode(base64)
                            .context("invalid origin file data")?;
                        path
                    }
                };
                ensure!(
                    path.len() <= 4096
                        && path.split('/').count() <= 64
                        && path
                            .split('/')
                            .all(|part| !matches!(part, "" | "." | "..")
                                && !part.contains(['\\', '\0'])),
                    "expected a relative origin file path"
                );
                ensure!(
                    paths
                        .insert(path.as_str(), matches!(item, OriginFile::Directory { .. }))
                        .is_none(),
                    "duplicate origin file path"
                );
            }
            for mut path in paths.keys().copied() {
                while let Some((parent, _)) = path.rsplit_once('/') {
                    ensure!(
                        paths.get(parent) != Some(&false),
                        "origin file cannot contain another file"
                    );
                    path = parent;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
pub(super) struct Settings {
    pub locale: Option<String>,
    pub agent: Value,
    pub headers: Value,
    pub media: BTreeMap<String, String>,
    pub viewport: Value,
    // Juggler retains a page override even after its context changes.
    // An explicit size equal to the current default is still an override.
    pub viewport_override: bool,
    pub session_scripts: BTreeMap<String, String>,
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
    /// Read all visited origins, including sites whose tabs have closed.
    /// The context name is local to this browser instance.
    pub async fn storage_state(
        &self,
        context: Option<&str>,
        options: StorageOptions,
    ) -> Result<StorageState> {
        let mut params = json!(options);
        params["context"] = json!(context.unwrap_or(""));
        Ok(serde_json::from_value(
            self.context_storage("", "state-save", &params).await?,
        )?)
    }

    /// Replace cookies, DOM storage, IndexedDB, OPFS and test fixtures in
    /// this context. Validation precedes removal of existing state.
    pub async fn set_storage_state(
        &self,
        context: Option<&str>,
        state: &StorageState,
    ) -> Result<()> {
        self.context_storage(
            "",
            "state-load",
            &json!({"context":context.unwrap_or(""),"state":state}),
        )
        .await?;
        Ok(())
    }

    // A reused partition has no application pages. Use the same private
    // storage document as state import, but also retire workers and
    // cached resources outside the storage-state file format.
    pub(super) async fn reset_storage(&self, name: &str) -> Result<()> {
        let context = self.context_id(Some(name))?;
        {
            let (_guard, page) = self.storage_document(&context, None).await?;
            page.restore(&json!(StorageState::default()), true, true)
                .await?;
        }
        // A context viewport update also resizes any storage documents.
        // Juggler may wait forever for a closing renderer to resize.
        // Park only after all their detach events have been delivered.
        self.wire
            .wait(|s| {
                (!s.targets
                    .iter()
                    .any(|t| t.storage_document && t.info.context == context))
                .then_some(())
            })
            .await
    }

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
                s.hars.hidden(&t.info.id);
                let session = t.session.clone();
                s.isolate_storage_scripts(&session);
            }
        });
        if self.inspector() {
            self.wait_initialized(&id).await?;
        }
        let page = self.page(Some(&id))?;
        let Some(origin) = origin else {
            return Ok((doc, page));
        };
        if !self.inspector() {
            page.call("Page.enable", json!({})).await?;
            page.call("Page.setLifecycleEventsEnabled", json!({"enabled":true}))
                .await?;
        }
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
        let result = page.call("Runtime.callFunctionOn",json!({
            "executionContextId":page.world(false).await?,"returnByValue":true,
            "functionDeclaration":r#"(origin,id)=>location.origin===origin && document.querySelector('meta[name="cyberhand-storage"]')?.content===id"#,
            "arguments":[{"value":origin},{"value":id}]
        })).await?;
        ensure!(
            super::value(result)? == true,
            "the storage document was not served by the local interceptor"
        );
        Ok((doc, page))
    }

    // Chromium rejects hidden targets if its debugging registry is
    // completely empty. A dedicated temporary server starts without
    // tabs and can lose the last guest at any time. Keep a single inert
    // hidden target on the browser root, outside all guest contexts.
    // Only the initial bootstrap page belongs to this operation.
    pub(super) async fn prepare_storage_target(&self) -> Result<()> {
        let wire = &self.wire;
        let initial = wire
            .call(
                "",
                "Target.createTarget",
                json!({"url":"about:blank","background":true,"focus":false}),
            )
            .await?;
        let mut startup = super::Opening {
            wire: wire.clone(),
            id: text(&initial, "targetId")?.to_owned(),
            context: false,
        };
        let hidden = wire
            .call(
                "",
                "Target.createTarget",
                json!({"url":"about:blank","background":true,"hidden":true}),
            )
            .await?;
        let native = text(&hidden, "targetId")?;
        wire.call("", "Target.closeTarget", json!({"targetId":startup.id}))
            .await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            wire.wait(|s| {
                s.targets
                    .iter()
                    .all(|t| t.native != startup.id)
                    .then_some(())
            }),
        )
        .await??;
        startup.id.clear();
        let target = wire
            .call("", "Target.getTargetInfo", json!({"targetId":native}))
            .await?;
        ensure!(
            target["targetInfo"]["type"] == "other",
            "expected a hidden storage target"
        );
        Ok(())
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

/// A page-bound view of Web Storage. Navigation changes the origin read
/// by the next operation, but selecting a different tab has no effect.
pub struct WebStorage<'a> {
    page: Page<'a>,
    local: bool,
}

impl<'a> Page<'a> {
    /// Persistent origin storage shared by pages of this browser context.
    pub fn local_storage(&self) -> WebStorage<'a> {
        WebStorage {
            page: self.clone(),
            local: true,
        }
    }

    /// The current origin's data in this tab's page session.
    pub fn session_storage(&self) -> WebStorage<'a> {
        WebStorage {
            page: self.clone(),
            local: false,
        }
    }
}

impl WebStorage<'_> {
    /// Read all entries, including empty names and values.
    pub async fn items(&self) -> Result<Vec<OriginEntry>> {
        Ok(serde_json::from_value(
            self.call("list", None, None).await?,
        )?)
    }

    /// A missing key returns None. An empty value returns Some("").
    pub async fn get_item(&self, key: &str) -> Result<Option<String>> {
        Ok(serde_json::from_value(
            self.call("get", Some(key), None).await?,
        )?)
    }

    /// Insert a new value or overwrite an existing one.
    pub async fn set_item(&self, key: &str, value: &str) -> Result<()> {
        self.call("set", Some(key), Some(value)).await?;
        Ok(())
    }

    /// Removing an absent key succeeds.
    pub async fn remove_item(&self, key: &str) -> Result<()> {
        self.call("delete", Some(key), None).await?;
        Ok(())
    }

    /// Clear just this store for the origin loaded in the page.
    pub async fn clear(&self) -> Result<()> {
        self.call("clear", None, None).await?;
        Ok(())
    }

    async fn call(&self, op: &str, key: Option<&str>, value: Option<&str>) -> Result<Value> {
        let world = self.page.world(false).await?;
        // The isolated world shares storage with this document without
        // running a setter or prototype override installed by the site.
        super::value(self.page.call("Runtime.callFunctionOn",json!({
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
            "arguments":[{"value":self.local},{"value":op},{"value":key},{"value":value}]
        })).await?)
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
        } else if let Some(urls) = p
            .get("urls")
            .filter(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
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
        rows.retain(super::cookies::matcher(p)?);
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
            // The public cookie API uses a schemeful site string for
            // third-party cookies. Native snapshots retain both flags.
            if let Some(site) = cookie["partitionKey"].as_str() {
                let site = Url::parse(site)?;
                ensure!(
                    matches!(site.scheme(), "http" | "https") && site.has_host(),
                    "expected an HTTP cookie partition site"
                );
                cookie["partitionKey"] = json!({"topLevelSite":site.origin().ascii_serialization(),"hasCrossSiteAncestor":true});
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

    // Prefer the selected tab's session storage when two tabs share an
    // origin. Extensions can inspect only the tab the user selected.
    fn storage_pages(&self, context: &str) -> Result<BTreeMap<String, Page<'_>>> {
        let mut pages = BTreeMap::new();
        for t in self.browser.tabs().into_iter().filter(|t| {
            t.context == context && (self.browser.extension.is_none() || t.id == self.id)
        }) {
            if let Ok(url) = Url::parse(&t.url)
                && matches!(url.scheme(), "http" | "https")
            {
                let origin = url.origin().ascii_serialization();
                if !pages.contains_key(&origin) || t.id == self.id {
                    pages.insert(origin, self.browser.page(Some(&t.id))?);
                }
            }
        }
        Ok(pages)
    }

    fn visited(&self, context: &str) -> Result<BTreeSet<String>> {
        if self.browser.extension.is_some() {
            return Ok(Default::default());
        }
        let origins = self.browser.wire.state(|s| {
            s.defaults
                .get(context)
                .map(|d| d.origins.clone())
                .unwrap_or_default()
        });
        ensure!(
            origins.len() <= ORIGIN_LIMIT,
            "more than {ORIGIN_LIMIT} visited origins in this context"
        );
        Ok(origins)
    }

    async fn state(&self, p: &Value) -> Result<Value> {
        let options: StorageOptions = serde_json::from_value(p.clone())?;
        let context = self.context_id()?;
        let pages = self.storage_pages(&context)?;
        let mut visited = self.visited(&context)?;
        visited.extend(pages.keys().cloned());
        let mut origins = Vec::new();
        let mut database_bytes = DATABASE_LIMIT;
        let (mut bytes, mut entries) = (16usize << 20, 16384usize);
        for origin in visited {
            let doc;
            let page = if let Some(live) = pages.get(&origin) {
                live
            } else {
                doc = self
                    .browser
                    .storage_document(&context, Some(&origin))
                    .await?;
                &doc.1
            };
            // The same isolated realm checks the origin and reads the
            // values. A navigation in between cannot relabel site data.
            let params = json!({"executionContextId":page.world(false).await?,"returnByValue":true,
                "functionDeclaration":r#"(origin,session)=>{
                    if(location.origin!==origin)throw Error("Storage origin changed")
                    const read=store=>Object.keys(store).sort().map(name=>({name,value:store.getItem(name)}))
                    const data={origin,localStorage:read(localStorage)}
                    if(session)data.sessionStorage=read(sessionStorage)
                    return data
                }"#,"arguments":[{"value":origin},{"value":options.session_storage}]});
            let mut item = super::value(page.call("Runtime.callFunctionOn", params).await?)?;
            if options.indexed_db {
                // The renderer bounds cursor reads for each site. Count
                // the complete schema and records across all sites too.
                let data = page.database(&origin, None, false).await?;
                database_bytes = database_bytes
                    .checked_sub(serde_json::to_vec(&data)?.len())
                    .context("IndexedDB state exceeds 16 MiB")?;
                item["indexedDB"] = data;
            }
            if options.opfs {
                let files = page.opfs(&origin, None, bytes, entries).await?;
                for file in files.as_array().context("invalid origin files")? {
                    bytes = bytes
                        .checked_sub(file["base64"].as_str().map_or(0, str::len))
                        .context("origin files too large")?;
                    entries = entries.checked_sub(1).context("too many origin files")?;
                }
                item["opfs"] = files;
            }
            if ["localStorage", "sessionStorage", "indexedDB", "opfs"]
                .iter()
                .any(|key| item[key].as_array().is_some_and(|v| !v.is_empty()))
            {
                origins.push(item);
            }
        }
        let mut state = json!({"cookies":self.cookies(&json!({})).await?,"origins":origins});
        if options.credentials {
            state["credentials"] = json!(
                self.browser
                    .virtual_credentials(context)?
                    .get(None, None)
                    .await?
            );
        }
        Ok(state)
    }

    async fn database(
        &self,
        origin: &str,
        restore: Option<&Value>,
        validate: bool,
    ) -> Result<Value> {
        let params = json!({"executionContextId":self.world(false).await?,"returnByValue":true,"awaitPromise":true,
            "functionDeclaration":include_str!("database.js"),"arguments":[{"value":restore},{"value":origin},{"value":validate},{"value":self.origin_files_available()?}]});
        super::value(self.call("Runtime.callFunctionOn", params).await?)
    }

    // WebKit exposes getDirectory() in nonpersistent contexts, but
    // rejects every access. Only the profile-backed default context has
    // an origin file system. Do not mistake unrelated I/O errors for it.
    fn origin_files_available(&self) -> Result<bool> {
        Ok(self.browser.engine() != super::Engine::WebKit || self.context_id()?.is_empty())
    }

    async fn opfs(
        &self,
        origin: &str,
        restore: Option<&Value>,
        bytes: usize,
        entries: usize,
    ) -> Result<Value> {
        if !self.origin_files_available()? {
            return Ok(json!([]));
        }
        let params = json!({"executionContextId":self.world(false).await?,"returnByValue":true,"awaitPromise":true,
            "functionDeclaration":include_str!("opfs.js"),"arguments":[{"value":origin},{"value":restore},{"value":{"bytes":bytes,"entries":entries}}]});
        super::value(self.call("Runtime.callFunctionOn", params).await?)
    }

    // Session storage belongs to a particular tab. Install a one-use
    // initializer in an isolated world, then remove it on navigation.
    async fn seed_session(&self, origin: &str, values: &Value) -> Result<()> {
        let source = format!(
            "if(self===top && location.origin==={})for(const pair of JSON.parse({}))sessionStorage.setItem(pair.name,pair.value)",
            json!(origin),
            json!(values.to_string())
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
        Ok(())
    }

    pub(super) async fn seed_pending_session(&self) -> Result<()> {
        let context = self.context_id()?;
        let pending = self
            .browser
            .wire
            .state(|s| {
                s.defaults
                    .get_mut(&context)
                    .map(|d| std::mem::take(&mut d.pending_sessions))
            })
            .unwrap_or_default();
        for (origin, values) in pending {
            self.seed_session(&origin, &values).await?;
        }
        Ok(())
    }

    // Inspectors without Storage.clearDataForOrigin can still clear
    // these stores in the isolated world of this exact origin. Keep the
    // browser's other contexts, service workers and permissions intact.
    async fn clear_origin(&self, origin: &str, reuse: bool) -> Result<()> {
        let params = json!({"executionContextId":self.world(false).await?,"returnByValue":true,"awaitPromise":true,
            "functionDeclaration":r#"async (origin,files,reuse)=>{
                if (location.origin!==origin) throw Error("Storage origin changed")
                if(reuse){
                    if(navigator.serviceWorker){
                        for(const registration of await navigator.serviceWorker.getRegistrations())
                            await registration.unregister()
                    }
                    if(globalThis.caches){
                        for(const name of await caches.keys())await caches.delete(name)
                    }
                }
                for(const {name} of await indexedDB.databases()){
                    await new Promise((ok,no)=>{
                        const drop=indexedDB.deleteDatabase(name)
                        drop.onsuccess=ok
                        drop.onerror=()=>no(drop.error)
                        drop.onblocked=()=>no(Error("Close open database connections before replacing storage"))
                    })
                }
                if(files && navigator.storage?.getDirectory){
                    const root=await navigator.storage.getDirectory()
                    const keys=root.keys()
                    while(true){
                        const entry=await keys.next()
                        if(entry.done)break
                        await root.removeEntry(entry.value,{recursive:true})
                    }
                }
                localStorage.clear()
                sessionStorage.clear()
            }"#,"arguments":[{"value":origin},{"value":self.origin_files_available()?},{"value":reuse}]});
        super::value(self.call("Runtime.callFunctionOn", params).await?)?;
        Ok(())
    }

    async fn restore(&self, state: &Value, replace: bool, reuse: bool) -> Result<()> {
        ensure!(
            self.browser.extension.is_none(),
            "cannot import profile state through an extension"
        );
        let snapshot: StorageState =
            serde_json::from_value(state.clone()).context("invalid browser storage state")?;
        snapshot.validate()?;
        ensure!(
            self.origin_files_available()?
                || !snapshot
                    .origins
                    .iter()
                    .any(|o| o.opfs.as_ref().is_some_and(|entries| !entries.is_empty())),
            "private WebKit contexts do not support origin files"
        );
        if self.browser.inspector() {
            for row in &snapshot.cookies {
                super::inspector::cookie(row, self.browser.engine() == super::Engine::Firefox)?;
            }
        }
        // Reject malformed structured records before clearing a live
        // context. Validation runs without opening a database.
        for entry in state["origins"].as_array().unwrap() {
            if let Some(data) = entry.get("indexedDB") {
                self.database("", Some(data), true).await?;
            }
        }
        let context = self.context_id()?;
        let pages = self.storage_pages(&context)?;
        let mut visited = self.visited(&context)?;
        visited.extend(pages.keys().cloned());
        visited.extend(snapshot.origins.iter().map(|entry| entry.origin.clone()));
        ensure!(visited.len() <= ORIGIN_LIMIT, "too many origins to restore");
        if let Some(entries) = snapshot.credentials {
            self.browser
                .virtual_credentials(context.clone())?
                .restore(entries)
                .await?;
        } else if replace
            && self
                .browser
                .wire
                .state(|s| s.credentials.contains_key(&context))
        {
            self.browser
                .virtual_credentials(context.clone())?
                .clear()
                .await?;
        }
        if replace {
            // Send each command to a page in this partition. Using the
            // browser root would clear a different context's live data.
            for origin in &visited {
                if self.browser.inspector() {
                    if let Some(page) = pages.get(origin) {
                        page.clear_origin(origin, reuse).await?;
                    } else {
                        let (_doc, page) = self
                            .browser
                            .storage_document(&context, Some(origin))
                            .await?;
                        page.clear_origin(origin, reuse).await?;
                    }
                } else {
                    self.call(
                        "Storage.clearDataForOrigin",
                        json!({"origin":origin,
                        "storageTypes":if reuse{"all"}else{"local_storage,indexeddb,file_systems"}}),
                    )
                    .await?;
                }
            }
            self.context_command("Storage.clearCookies", json!({}))
                .await?;
            let previous = self.browser.wire.state(|s| {
                let defaults = s.defaults.entry(context.clone()).or_default();
                defaults.pending_sessions.clear();
                defaults.origins.clear();
                s.targets
                    .iter_mut()
                    .filter(|t| t.info.context == context)
                    .flat_map(|t| {
                        std::mem::take(&mut t.settings.session_scripts)
                            .into_values()
                            .map(|id| (t.session.clone(), id))
                    })
                    .collect::<Vec<_>>()
            });
            for (session, id) in previous {
                self.browser
                    .wire
                    .call(
                        &session,
                        "Page.removeScriptToEvaluateOnNewDocument",
                        json!({"identifier":id}),
                    )
                    .await?;
            }
        }
        self.set_cookies(&snapshot.cookies).await?;
        let hidden = self.attached(|t| t.storage_document)?;
        for entry in state["origins"].as_array().unwrap() {
            let origin = text(entry, "origin")?;
            self.browser.wire.state(|s| {
                s.defaults
                    .entry(context.clone())
                    .or_default()
                    .visited(origin.into())
            });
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
                &entry["sessionStorage"]
            } else {
                &Value::Null
            };
            super::value(page.call("Runtime.callFunctionOn",json!({
                "executionContextId":page.world(false).await?,"returnByValue":true,
                "functionDeclaration":"(origin,local,session)=>{if(location.origin!==origin)throw Error('origin changed');for(const pair of local)localStorage.setItem(pair.name,pair.value);for(const pair of session||[])sessionStorage.setItem(pair.name,pair.value)}",
                "arguments":[{"value":origin},{"value":entry["localStorage"]},{"value":session}]
            })).await?)?;
            if !pages.contains_key(origin)
                && entry["sessionStorage"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
            {
                if hidden {
                    self.browser.wire.state(|s| {
                        s.defaults
                            .entry(context.clone())
                            .or_default()
                            .pending_sessions
                            .insert(origin.into(), entry["sessionStorage"].clone())
                    });
                } else {
                    self.seed_session(origin, &entry["sessionStorage"]).await?;
                }
            }
            if let Some(db) = entry.get("indexedDB") {
                page.database(origin, Some(db), false).await?;
            }
            if let Some(files) = entry.get("opfs") {
                page.opfs(origin, Some(files), 0, 0).await?;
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
                    let mut rows = self.cookies(p).await?;
                    if self.browser.inspector() {
                        // Neither native context API deletes a single
                        // cookie. Expire precisely the selected tuples and
                        // retain their security and partition attributes.
                        for row in &mut rows {
                            row["value"] = json!("");
                            row["expires"] = json!(1);
                        }
                        self.set_cookies(&rows).await?;
                        return Ok(Value::Null);
                    }
                    for cookie in rows {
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
                let (name, op) = a.split_once('-').unwrap();
                let store = if name == "localstorage" {
                    self.local_storage()
                } else {
                    self.session_storage()
                };
                let key = (!matches!(op, "list" | "clear"))
                    .then(|| text(p, "key"))
                    .transpose()?;
                let value = (op == "set").then(|| text(p, "value")).transpose()?;
                return store.call(op, key, value).await;
            }
            "state-save" => return Box::pin(self.state(p)).await,
            "state-load" => Box::pin(self.restore(&p["state"], p["merge"] != true, false)).await?,
            "viewport" => return self
                .evaluate(
                    "({width:innerWidth,height:innerHeight,deviceScaleFactor:devicePixelRatio})",
                )
                .await,
            "reset-viewport" => {
                let (engine, viewport) = self.browser.wire.state(|s| {
                    let default = s
                        .targets
                        .iter()
                        .find(|t| t.session == self.session)
                        .and_then(|t| s.defaults.get(&t.info.context))
                        .map(|d| d.viewport().clone())
                        .unwrap_or_default();
                    (s.engine, default)
                });
                // Restore the same geometry a new page inherits. Only
                // Firefox has a native context-wide viewport to fall
                // back to when removing a page override.
                if engine == super::Engine::Firefox || viewport.is_null() {
                    self.call(
                        "Emulation.clearDeviceMetricsOverride",
                        if engine == super::Engine::Firefox {
                            viewport.clone()
                        } else {
                            json!({})
                        },
                    )
                    .await?;
                } else {
                    self.call("Emulation.setDeviceMetricsOverride", viewport.clone())
                        .await?;
                }
                // Touch capability is independent of window geometry.
                // Firefox, in particular, shares it across the context.
                self.browser.wire.state(|s| {
                    if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                        t.settings.viewport = viewport;
                        t.settings.viewport_override = false;
                    }
                });
            }
            _ => bail!("unknown browser action: {action}"),
        }
        Ok(Value::Null)
    }
}
