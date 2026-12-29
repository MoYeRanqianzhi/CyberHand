//! In-process Playwright protocol client for an explicitly supplied
//! endpoint. The remote browser owns contexts, pages and evaluation
//! worlds. A connection never opens a second native debugger transport.
pub(super) mod android;
mod api;
pub use api::PlaywrightApiRequestContext;
mod artifact;
mod callbacks;
mod cdp;
mod commands;
mod debugger;
mod expect;
pub use expect::PlaywrightAssertion;
pub(super) mod forward;
mod input;
mod network;
mod operations;
mod recorder;
mod recording;
mod routing;
mod screencast;
mod selector;
pub(super) use selector::portable_selector;
mod snapshot;
mod socket;
mod state;
mod transport;
mod upload;
mod video;

use super::{
    Browser, BrowserEvent, Engine, Frame, Locator, Tab,
    actions::text,
    observe::Query,
    server::serialized::{self, plain},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;
pub(super) use transport::Rpc;
use uuid::Uuid;

const DEFAULT: Duration = Duration::from_secs(30);

/// Launch options for a Playwright server that starts a fresh browser
/// for each connection. All paths refer to that server. This type is
/// separate from [super::Launch] so local profiles, environment variables
/// and artifact directories can never be forwarded by default.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct RemoteLaunchOptions {
    pub channel: Option<Engine>,
    pub headless: Option<bool>,
    pub args: Option<Vec<String>>,
    pub ignore_default_args: Option<super::IgnoreDefaultArgs>,
    pub chromium_sandbox: Option<bool>,
    pub firefox_user_prefs: Option<BTreeMap<String, super::BrowserPreference>>,
    pub webkit_settings: Option<BTreeMap<String, super::BrowserPreference>>,
    pub executable_path: Option<String>,
    pub downloads_path: Option<String>,
    pub artifacts_dir: Option<String>,
    pub proxy: Option<super::Proxy>,
    pub slow_mo: Option<f64>,
    pub timeout: Option<u64>,
}

impl RemoteLaunchOptions {
    pub(super) fn validate(&self, browser: Engine) -> Result<()> {
        ensure!(
            self.channel.is_none_or(|c| c.family() == browser.family()),
            "remote channel and browser do not match"
        );
        ensure!(
            self.slow_mo.is_none_or(|v| (0.0..=300000.0).contains(&v)),
            "invalid remote slowMo value"
        );
        Ok(())
    }

    // The official wire format distinguishes omitting all optional
    // switches from omitting a list. Escape non-ASCII as UTF-16 code
    // units, including surrogate pairs, so the HTTP header stays ASCII.
    fn header(&self, browser: Engine) -> Result<String> {
        use std::fmt::Write;
        self.validate(browser)?;
        let mut fields = serde_json::to_value(self)?;
        let map = fields.as_object_mut().unwrap();
        map.retain(|_, v| !v.is_null());
        let all = matches!(
            self.ignore_default_args,
            Some(super::IgnoreDefaultArgs::All(true))
        );
        if !matches!(
            self.ignore_default_args,
            Some(super::IgnoreDefaultArgs::List(_))
        ) {
            map.remove("ignoreDefaultArgs");
        }
        map.insert("ignoreAllDefaultArgs".to_owned(), json!(all));
        let mut header = String::new();
        for unit in fields.to_string().encode_utf16() {
            if (32..127).contains(&unit) {
                header.push(unit as u8 as char);
            } else {
                write!(header, "\\u{unit:04x}")?;
            }
            ensure!(
                header.len() <= 16 << 10,
                "remote launch options exceed 16 KiB"
            );
        }
        Ok(header)
    }
}

/// Settings for BrowserType.connect. Timeout covers both transport and
/// protocol initialization. Header values and the endpoint stay private.
#[derive(Clone)]
pub struct ConnectOptions {
    pub browser: Engine,
    pub headers: BTreeMap<String, String>,
    /// Explicit startup settings for a trusted, on-demand WebSocket server.
    pub launch_options: Option<RemoteLaunchOptions>,
    /// Test services this trusted server may reach through the client.
    /// A comma-separated list of host patterns with optional ports,
    /// e.g. `<loopback>:3000,*.test.example:443`. Off by default.
    /// Requires a supporting endpoint on a loopback IP or verified WSS.
    pub expose_network: Option<String>,
    pub timeout: Duration,
    pub slow_mo: Duration,
    /// Permit this specific server to receive inline TLS identities,
    /// including private keys and passphrases. Requires a local pipe,
    /// a loopback endpoint or a verified WSS connection.
    pub allow_client_certificates: bool,
}
impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            browser: Engine::Chromium,
            headers: BTreeMap::new(),
            launch_options: None,
            expose_network: None,
            timeout: DEFAULT,
            slow_mo: Duration::ZERO,
            allow_client_certificates: false,
        }
    }
}

/// A connected browser. Each instance has its own local IDs even when
/// two connections share pages. Dropping it disconnects only this client.
pub struct PlaywrightBrowser {
    rpc: Rpc,
    input: std::sync::Arc<std::sync::Mutex<input::Input>>,
    pending: std::sync::Mutex<BTreeMap<Uuid, callbacks::Pending>>,
    id: String,
    root: String,
    playwright: String,
    engine: Engine,
    version: String,
    user_agent: String,
    contexts: BTreeMap<String, String>,
    private: HashSet<String>,
    reuse: super::context::Reuse,
    selected: String,
    slow_mo: Duration,
    allow_client_certificates: bool,
}

/// A page borrowed from one connected browser. Selection changes never
/// redirect a page handle, and closed or reissued GUIDs do not revive it.
pub struct PlaywrightPage<'a> {
    browser: &'a PlaywrightBrowser,
    id: String,
}

impl Browser {
    /// Connect to a Playwright browser server via WS(S) or a local pipe.
    /// Use [Self::connect_over_cdp] for a Chromium debugger endpoint.
    pub async fn connect_playwright(
        endpoint: &str,
        options: ConnectOptions,
    ) -> Result<PlaywrightBrowser> {
        let opening = async {
            let rules = options
                .expose_network
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(forward::Rules::parse)
                .transpose()?;
            let rpc = Rpc::open(endpoint, &options).await?;
            let result = rpc
                .call(
                    "",
                    "initialize",
                    json!({"sdkLanguage":"javascript","supportsLoneSurrogates":false}),
                    Duration::ZERO,
                )
                .await?;
            let (playwright, root, version, user_agent, contexts) =
                rpc.state(|s| -> Result<_> {
                    let pw = s.target(&result, "playwright", "Playwright")?;
                    let browser = s
                        .target(&pw.init, "preLaunchedBrowser", "Browser")
                        .context("expected a Playwright browser server endpoint")?;
                    let name = browser.init["browserName"]
                        .as_str()
                        .or_else(|| browser.init["name"].as_str());
                    ensure!(
                        name == Some(options.browser.family()),
                        "unexpected Playwright browser engine"
                    );
                    let root = s.guid(&browser.id, "Browser")?;
                    let mut contexts = BTreeMap::new();
                    for (i, ctx) in s.children(root, "BrowserContext").into_iter().enumerate() {
                        let key = if i == 0 {
                            String::new()
                        } else {
                            format!("shared-{}", i + 1)
                        };
                        contexts.insert(key, s.objects[ctx].id.clone());
                    }
                    Ok((
                        pw.id.clone(),
                        root.to_owned(),
                        text(&browser.init, "version")?.to_owned(),
                        browser.init["userAgent"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        contexts,
                    ))
                })?;
            // No connection to a client-side service before both the
            // server identity and its forwarding capability are known.
            if let Some(rules) = rules {
                rpc.enable_network(&playwright, rules).await?;
            }
            let selected = rpc.state(|s| {
                s.tabs(&root)
                    .into_iter()
                    .next()
                    .map(|tab| tab.id)
                    .unwrap_or_default()
            });
            let connection = PlaywrightBrowser {
                rpc,
                input: Default::default(),
                pending: Default::default(),
                id: Uuid::new_v4().to_string(),
                root,
                playwright,
                version,
                user_agent,
                contexts,
                private: HashSet::new(),
                reuse: Default::default(),
                engine: options.browser,
                selected,
                slow_mo: options.slow_mo,
                allow_client_certificates: options.allow_client_certificates,
            };
            for name in connection.contexts.keys() {
                connection.subscribe(&connection.context(name)?).await?;
            }
            Ok(connection)
        };
        if options.timeout.is_zero() {
            opening.await
        } else {
            timeout(options.timeout, opening)
                .await
                .context("Playwright connection timed out")?
        }
    }
}

impl PlaywrightBrowser {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn engine(&self) -> Engine {
        self.engine
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }
    pub fn connected(&self) -> bool {
        self.rpc.connected()
    }
    pub async fn wait_closed(&self) {
        self.rpc.disconnected().await
    }
    /// Disconnect without sending a browser-wide shutdown command.
    pub async fn close(mut self) -> Result<()> {
        self.release_input();
        // Flush private video copies and release a device's single
        // context before disconnecting. Shared contexts stay with their owner.
        let recording = self.rpc.state(|s| {
            self.contexts
                .iter()
                .filter(|(name, id)| {
                    self.private.contains(*name)
                        && (s.movies.saving(id) || s.object(&self.root, "AndroidDevice").is_ok())
                })
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        });
        let mut result = Ok(());
        for name in recording {
            if let Err(error) = self.close_context(&name).await {
                result = Err(error);
            }
        }
        self.rpc.flush().await;
        self.rpc.close().await;
        result
    }
    /// A page can be closed by a different client. Its replacement
    /// must never receive input intended for the original selection.
    pub fn selected(&self) -> &str {
        if self.selected.is_empty() || self.rpc.state(|s| s.guid(&self.selected, "Page").is_ok()) {
            &self.selected
        } else {
            ""
        }
    }
    pub fn tabs(&self) -> Vec<Tab> {
        if !self.connected() {
            return vec![];
        }
        self.rpc.state(|s| s.tabs(&self.root))
    }
    pub fn contexts(&self) -> BTreeMap<String, String> {
        if !self.connected() {
            return BTreeMap::new();
        }
        self.rpc.state(|s| {
            self.contexts
                .iter()
                .filter(|(_, id)| s.guid(id, "BrowserContext").is_ok())
                .map(|(name, id)| (name.clone(), id.clone()))
                .collect()
        })
    }
    pub fn page(&self, tab: Option<&str>) -> Result<PlaywrightPage<'_>> {
        let id = tab.unwrap_or(&self.selected);
        ensure!(self.connected(), "Playwright connection closed");
        self.rpc.state(|s| s.tab(s.guid(id, "Page")?))?;
        Ok(PlaywrightPage {
            browser: self,
            id: id.into(),
        })
    }
    /// Connection-local identity for a named context. A context opened
    /// under the same name after closing has a different identity.
    pub fn context_id(&self, name: Option<&str>) -> Result<&str> {
        let id = self
            .contexts
            .get(name.unwrap_or_default())
            .context("unknown Playwright context")?;
        self.rpc
            .state(|s| s.guid(id, "BrowserContext").map(|_| ()))?;
        Ok(id)
    }
    fn context(&self, name: &str) -> Result<String> {
        let id = self.context_id(Some(name))?;
        self.rpc
            .state(|s| s.guid(id, "BrowserContext").map(String::from))
    }
    /// Service worker handles belong to the selected remote context
    /// and remain usable with no open pages.
    pub fn service_workers(&self, name: Option<&str>) -> Result<Vec<Tab>> {
        let ctx = self.context(name.unwrap_or_default())?;
        self.rpc.state(|s| {
            s.children(&ctx, "Worker")
                .into_iter()
                .map(|key| s.worker(key))
                .collect()
        })
    }

    /// Evaluate on a live worker owned by this remote partition.
    pub async fn evaluate_service_worker(
        &self,
        name: Option<&str>,
        id: &str,
        expression: &str,
    ) -> Result<Value> {
        let guid = self.service_worker(name, id)?;
        self.evaluate_in(&guid, expression).await
    }

    fn service_worker(&self, name: Option<&str>, id: &str) -> Result<String> {
        let ctx = self.context(name.unwrap_or_default())?;
        self.rpc.state(|s| {
            let guid = s.guid(id, "Worker")?;
            ensure!(
                s.objects[guid].parent == ctx,
                "worker belongs to another context"
            );
            Ok(guid.to_owned())
        })
    }

    async fn evaluate_in(&self, guid: &str, expression: &str) -> Result<Value> {
        let reply = self
            .call(
                guid,
                "evaluateExpression",
                json!({"expression":expression,"isFunction":false,
            "arg":{"value":{"v":"undefined"},"handles":[]}}),
                DEFAULT,
            )
            .await?;
        plain(&serialized::decode(&reply["value"], 0)?)
    }

    /// Open an isolated browser context. A name belongs to this
    /// connection. It never grants access to a similarly named profile.
    pub async fn new_context(&mut self, name: &str) -> Result<String> {
        self.create_context(Some(name), json!({}), false).await
    }

    /// Create a private default context on a server that published none.
    /// Calls to `new_page(None)` then address this partition. A connection
    /// with a shared or named context must keep its existing selection.
    pub async fn new_default_context(&mut self, options: &Value) -> Result<String> {
        self.configured_context(None, options, false).await
    }
    // Some endpoints keep one reusable context for the whole browser,
    // even when ordinary contexts are connection-local. A reset there
    // could invalidate a second host's active page. Only opt into the
    // wire methods when the server guarantees a slot per connection.
    fn isolated_reuse(&self) -> bool {
        self.rpc.state(|s| {
            s.objects
                .get(&self.root)
                .is_some_and(|root| root.init["contextReuseScope"] == "connection")
        })
    }

    async fn create_context(
        &mut self,
        name: Option<&str>,
        mut params: Value,
        reuse: bool,
    ) -> Result<String> {
        let name = if let Some(name) = name {
            ensure!(
                !name.is_empty() && name.len() <= 128 && !self.contexts().contains_key(name),
                "invalid or duplicate browser context name"
            );
            name
        } else {
            ensure!(self.contexts().is_empty(), "browser already has a context");
            ""
        };
        ensure!(
            self.rpc.state(|s| s.object(&self.root, "Browser").is_ok()),
            "an Android browser exposes only its initial context"
        );
        let isolated = reuse && self.isolated_reuse();
        let engines = if isolated {
            self.rpc
                .state(|s| s.reusable_engines.get_or_insert_default().fresh())
        } else {
            selector::Engines::default()
        };
        params["selectorEngines"] = engines.initial();
        let method = if isolated {
            "newContextForReuse"
        } else {
            "newContext"
        };
        let result = self.rpc.call(&self.root, method, params, DEFAULT).await?;
        let id = self.rpc.state(|s| -> Result<_> {
            let context = s.target(&result, "context", "BrowserContext")?;
            ensure!(
                context.parent == self.root && !self.contexts.values().any(|id| id == &context.id),
                "server returned an existing or foreign context"
            );
            let id = context.id.clone();
            let guid = s.guid(&id, "BrowserContext")?.to_owned();
            s.engines.insert(guid, engines);
            Ok(id)
        })?;
        self.contexts.insert(name.into(), id.clone());
        self.private.insert(name.into());
        if let Err(e) = self.subscribe(&self.context(name)?).await {
            let _ = self.close_context(name).await;
            return Err(e);
        }
        Ok(id)
    }
    pub async fn close_context(&mut self, name: &str) -> Result<()> {
        ensure!(
            self.private.contains(name),
            "cannot close a shared Playwright context"
        );
        let guid = self.context(name)?;
        self.rpc.call(&guid, "close", json!({}), DEFAULT).await?;
        self.retire_context(name).await
    }

    /// Release this connection's active checkout. A server without
    /// connection-scoped reuse receives a normal private-context close.
    pub async fn disconnect_from_reused_context(&mut self, name: &str, reason: &str) -> Result<()> {
        let id = self.context_id(Some(name))?;
        let parked = self
            .reuse
            .park(name, self.tabs().iter().any(|p| p.context == id))?;
        if self.isolated_reuse() {
            self.rpc
                .call(
                    &self.root,
                    "disconnectFromReusedContext",
                    json!({"reason":reason}),
                    DEFAULT,
                )
                .await?;
            self.retire_context(name).await?;
        } else {
            self.close_context(name).await?;
        }
        self.reuse = parked;
        Ok(())
    }

    async fn retire_context(&mut self, name: &str) -> Result<()> {
        let id = self.contexts.remove(name).unwrap();
        self.private.remove(name);
        self.reuse.closed(name);
        self.refresh_selection();
        self.finish_movies(Some(&id), None).await
    }
    /// An explicit new name requests a private context, just as on
    /// native connections. Omission can only address the default context
    /// of this connection and never falls back to a different controller's tab.
    pub async fn new_page(&mut self, context: Option<&str>) -> Result<String> {
        self.open_page(context, &Value::Null, false).await
    }
    /// Ask the peer to open the page without changing the active tab.
    pub async fn new_background_page(&mut self, context: Option<&str>) -> Result<String> {
        self.open_page(context, &Value::Null, true).await
    }
    async fn open_page(
        &mut self,
        context: Option<&str>,
        options: &Value,
        background: bool,
    ) -> Result<String> {
        if let Some(name) = context.filter(|name| !name.is_empty())
            && !self.contexts.contains_key(name)
        {
            self.configured_context(Some(name), options, false).await?;
        }
        let guid = self.context(context.unwrap_or_default())?;
        let params = if background {
            json!({"background":true})
        } else {
            json!({})
        };
        let result = self.rpc.call(&guid, "newPage", params, DEFAULT).await?;
        let id = self.rpc.state(|s| -> Result<_> {
            let page = s.target(&result, "page", "Page")?;
            ensure!(
                page.parent == guid,
                "server returned a page from another context"
            );
            Ok(page.id.clone())
        })?;
        if !background {
            self.selected.clone_from(&id);
        }
        Ok(id)
    }
    pub async fn close_page(&mut self, id: &str) -> Result<()> {
        let guid = self.rpc.state(|s| s.guid(id, "Page").map(String::from))?;
        self.rpc.call(&guid, "close", json!({}), DEFAULT).await?;
        self.refresh_selection();
        self.finish_movies(None, Some(id)).await
    }
    fn refresh_selection(&mut self) {
        if self.selected().is_empty() {
            self.selected.clear()
        }
    }
    pub fn event_cursor(&self) -> u64 {
        self.rpc.state(|s| s.journal.cursor())
    }
    async fn call(
        &self,
        guid: &str,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value> {
        if method == "goto" {
            let url = text(&params, "url")?;
            // A relative URL is resolved against the remote context's
            // HTTP base URL. Never grant access to the peer's local disk.
            if !matches!(
                url::Url::parse(url),
                Err(url::ParseError::RelativeUrlWithoutBase)
            ) {
                super::navigation_url(url, false)?;
            }
        }
        if !self.slow_mo.is_zero() {
            tokio::time::sleep(self.slow_mo).await
        }
        self.rpc.call(guid, method, params, limit).await
    }
}

impl PlaywrightPage<'_> {
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Observe this exact page until closure or transport loss. The
    /// observer has no ownership of the connection or selected page.
    pub fn wait_closed(&self) -> impl Future<Output = ()> + use<> {
        let rpc = self.browser.rpc.child();
        let id = self.id.clone();
        async move {
            let _ = rpc
                .wait(|s| {
                    let live = s.guid(&id, "Page").and_then(|guid| s.tab(guid)).is_ok();
                    Ok((!live).then_some(()))
                })
                .await;
        }
    }
    pub fn info(&self) -> Result<Tab> {
        self.browser.rpc.state(|s| s.tab(s.guid(&self.id, "Page")?))
    }
    pub fn frames(&self) -> Result<Vec<Frame>> {
        self.browser
            .rpc
            .state(|s| Ok(s.frames(s.guid(&self.id, "Page")?)))
    }
    /// List only workers belonging to this page. A worker ID from
    /// another page is never a valid execution target here.
    pub fn workers(&self) -> Result<Vec<Tab>> {
        self.browser
            .rpc
            .state(|s| Ok(s.workers(s.guid(&self.id, "Page")?)))
    }
    pub async fn evaluate_worker(&self, id: &str, expression: &str) -> Result<Value> {
        let worker = self.browser.rpc.state(|s| -> Result<_> {
            let page = s.guid(&self.id, "Page")?;
            let guid = s.guid(id, "Worker")?;
            let parent = &s.objects[guid].parent;
            ensure!(
                parent == page || parent == &s.objects[page].parent,
                "worker belongs to another page"
            );
            Ok(guid.to_owned())
        })?;
        self.browser.evaluate_in(&worker, expression).await
    }
    fn frame(&self) -> Result<String> {
        self.browser
            .rpc
            .state(|s| s.main(s.guid(&self.id, "Page")?).map(String::from))
    }
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.browser
            .call(&self.frame()?, method, params, DEFAULT)
            .await
    }
    pub async fn goto(&self, url: &str) -> Result<()> {
        self.request("goto", json!({"url":url,"waitUntil":"load"}))
            .await?;
        Ok(())
    }
    pub async fn title(&self) -> Result<String> {
        Ok(text(&self.request("title", json!({})).await?, "value")?.to_owned())
    }
    /// Evaluate a JSON-valued expression in the frame. Handle and graph
    /// values are kept in their tagged form by the script interface.
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        self.browser.evaluate_in(&self.frame()?, expression).await
    }

    fn selector(&self, target: &Locator) -> Result<String> {
        let frame = self.frame()?;
        selector::path(&json!(target), 0, &|key| {
            self.browser.resolve(&frame, &Value::Null, key)
        })
    }
    pub async fn click(&self, target: &Locator) -> Result<()> {
        self.request(
            "click",
            json!({"selector":self.selector(target)?,"strict":true}),
        )
        .await?;
        Ok(())
    }
    pub async fn fill(&self, target: &Locator, value: &str) -> Result<()> {
        self.request(
            "fill",
            json!({"selector":self.selector(target)?,"value":value,"strict":true}),
        )
        .await?;
        Ok(())
    }
    pub async fn count(&self, target: &Locator) -> Result<usize> {
        let reply = self
            .request("queryCount", json!({"selector":self.selector(target)?}))
            .await?;
        Ok(reply["value"]
            .as_u64()
            .context("expected a locator count")? as usize)
    }
    pub async fn wait_for_event(
        &self,
        after: u64,
        event: &str,
        limit: Duration,
    ) -> Result<BrowserEvent> {
        let query = Query {
            after,
            event: Some(event),
            terminal: false,
            limit: 1,
            context: None,
        };
        timeout(
            limit,
            self.browser.rpc.wait(|s| {
                let current = s.guid(&self.id, "Page").and_then(|guid| s.tab(guid)).ok();
                Ok(s.journal
                    .batch(&self.id, &query, current.as_ref(), |_| true)?
                    .events
                    .into_iter()
                    .next())
            }),
        )
        .await
        .context("browser event timed out")?
    }
}
