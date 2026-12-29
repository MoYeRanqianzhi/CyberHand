//! In-process control of a browser through its native debugging protocol.
//! A [Browser] owns the connection. A [Page] borrows that connection and
//! identifies one attachment, never whichever window happens to be active.
//!
//! ```no_run
//! use cyberhand_computer_use::browser::{Browser, Launch};
//! # async fn example() -> anyhow::Result<()> {
//! let mut browser = Browser::launch(Launch::default()).await?;
//! let page = browser.page(None)?;
//! page.goto("data:text/html,<title>Example</title>").await?;
//! assert_eq!(page.title().await?, "Example");
//! browser.close().await?;
//! # Ok(()) }
//! ```
mod actions;
pub mod android;
mod archive;
mod aria;
mod binding;
mod callbacks;
mod capture;
mod cdp;
mod client;
mod clock;
mod comparison;
mod context;
mod cookies;
mod coverage;
mod credentials;
mod devices;
mod download;
mod electron;
mod events;
mod extension;
mod grid;
mod handles;
mod har;
mod init;
mod input;
mod inspector;
mod launch;
mod locator;
mod network;
mod observe;
mod origin;
mod permissions;
mod picker;
mod pipe;
mod proxy;
mod realm;
mod record;
mod request;
mod route;
mod server;
mod session;
mod settings;
mod snapshot;
mod trace;
mod upload;
mod video;
mod webmcp;
mod wire;

pub use actions::ReviewFrame;
pub use actions::uses_input;
use anyhow::{Context, Result, bail, ensure};
pub use aria::{AriaMode, AriaOptions};
pub use callbacks::ScriptCommands;
pub use capture::{
    ScreenshotAnimations, ScreenshotCaret, ScreenshotClip, ScreenshotFormat, ScreenshotMask,
    ScreenshotOptions, ScreenshotScale,
};
pub use cdp::{CdpOptions, ChromiumAttachment};
pub use client::{
    ConnectOptions, PlaywrightApiRequestContext, PlaywrightAssertion, PlaywrightBrowser,
    PlaywrightPage, RemoteLaunchOptions,
};
pub use clock::{ClockAction, ClockReading};
pub use comparison::{
    PixelTolerance, ScreenshotComparator, ScreenshotDifference,
    expect::{ScreenshotAssertion, ScreenshotExpectation},
};
pub use coverage::{
    CoverageKind, CoverageOptions, CoverageReport, ExecutionCount, FunctionCoverage,
    ScriptCoverage, StyleCoverage, UsedRange,
};
pub use credentials::{CredentialOptions, VirtualCredential, VirtualCredentials};
pub use devices::{Device, Viewport, devices};
pub use download::Download;
pub use electron::ElectronLaunch;
pub use events::Tab;
pub use extension::{Approval, Extension, Invitation};
pub use grid::SeleniumGrid;
pub use har::{HarArchive, HarContent, HarFilter, HarMode, HarOptions, read_har};
pub use launch::{
    ArtifactDirectories, BrowserPackage, BrowserPreference, Engine, IgnoreDefaultArgs, Launch,
};
pub use locator::{Locator, NormalizedLocator};
pub use network::har::HarRecording;
pub use observe::{BrowserEvent, EventBatch};
pub use origin::OriginPolicy;
pub use proxy::Proxy;
pub use realm::Frame;
pub use request::{ApiRequestContext, ApiResponse, PreparedFetch};
use serde_json::{Value, json};
pub use server::{
    BrowserServer, DriverSignals, LaunchSignals, PlaywrightServer, PlaywrightServerMode,
    PlaywrightServerOptions, RecordedProgram, RecorderContextOptions, RecorderLaunchOptions,
    RecorderLocation, RecorderMode, RecorderOptions, RecorderOutput, ServerOptions,
    run_playwright_driver, run_playwright_driver_with_android,
};
pub use session::{CdpEvent, CdpSession, ChromiumTrace, ChromiumTracingOptions};
pub use settings::{
    OriginEntry, OriginFile, OriginStorage, StorageOptions, StorageState, WebStorage,
};
pub use snapshot::{Snapshot, SnapshotOptions};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;
pub use trace::api::ApiTracing;
pub use trace::coverage::{IstanbulCoverage, IstanbulFileCoverage};
pub use trace::source_entries as trace_source_entries;
pub use upload::file_content_type;
use url::Url;
use uuid::Uuid;
pub use video::{RecordedVideo, VideoOptions, VideoSize};
pub use wire::Transport as CdpTransport;
use wire::Wire;

/// Playwright wire compatibility advertised by the SDK connection and
/// local browser registry. The CyberHand release has its own version.
pub const PLAYWRIGHT_VERSION: &str = "1.67.0";

// A path describes a resource on the browser's own machine. Only an
// explicitly authorized local launch may navigate there. Apply the same
// scheme check before forwarding a URL over a Playwright connection.
fn navigation_url(url: &str, allow_files: bool) -> Result<Url> {
    // Local development addresses commonly omit the HTTP scheme.
    // Match a whole host, so a hostname prefix cannot change policy.
    let parsed = if matches!(
        url.split([':', '/', '?', '#']).next(),
        Some("localhost" | "127.0.0.1")
    ) {
        let parsed = Url::parse(&format!("http://{url}"))?;
        ensure!(
            matches!(parsed.host_str(), Some("localhost" | "127.0.0.1")),
            "expected a local address"
        );
        parsed
    } else {
        Url::parse(url).context("expected an absolute URL")?
    };
    if parsed.scheme() == "file" {
        ensure!(
            allow_files,
            "file: navigation requires a local browser with host file authorization"
        );
        let path = parsed.to_file_path().ok();
        ensure!(
            parsed.host().is_none() && path.as_deref().is_some_and(|p| p.is_absolute()),
            "expected a local file URL"
        );
        #[cfg(windows)]
        ensure!(
            matches!(path.unwrap().components().next(), Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_))),
            "expected a local drive file URL"
        );
    } else {
        ensure!(
            matches!(parsed.scheme(), "http" | "https" | "data")
                || parsed.scheme() == "about"
                    && parsed.path() == "blank"
                    && parsed.host().is_none(),
            "unsupported navigation scheme"
        );
    }
    Ok(parsed)
}

/// Resolve an HTTP or WebSocket match expression in its owning context.
/// Leading stars deliberately span origins. Protect glob punctuation
/// across URL parsing without changing already percent-encoded literals.
pub fn resolve_url_glob(input: &str, base: Option<&str>, socket: bool) -> Result<String> {
    ensure!(input.len() <= 128 << 10, "URL glob exceeds 128 KiB");
    // Backslashes quote glob punctuation. A quoted query separator is
    // still a separator in a URL and must not turn into a path slash.
    if !input.contains(['*', '{', '}', '\\']) && base.is_none() {
        return Ok(Url::parse(input).map_or_else(|_| input.to_owned(), |url| url.to_string()));
    }
    let input = input.replace(r"\\?", "?").replace(r"\?", "?");
    let mark = if input.to_ascii_lowercase().contains("chglob")
        || base.is_some_and(|url| url.to_ascii_lowercase().contains("chglob"))
    {
        format!("chglob{}", Uuid::new_v4().simple())
    } else {
        "chglob".to_owned()
    };
    let protect = [('\\', "back"), ('{', "left"), ('}', "right")];
    let mut path = input.clone();
    for (ch, tag) in protect {
        path = path.replace(ch, &format!("{mark}{tag}"));
    }
    let mut url = if path.starts_with('*') {
        // Encode spaces and non-ASCII path/query bytes without attaching
        // an origin. Opaque schemes such as data: can retain raw spaces.
        if !path.contains('/') && !path.contains('?') {
            return Ok(input);
        }
        let parsed = Url::parse("https://glob.invalid/")?.join(&path)?;
        parsed[url::Position::BeforePath..]
            .trim_start_matches('/')
            .to_owned()
    } else if let Some((scheme, tail)) = path
        .split_once("://")
        .filter(|(scheme, _)| scheme.contains(['*', '{']) || scheme.contains(&mark))
    {
        // URL parsers require a literal scheme. Use a hierarchical URL
        // to canonicalize the host and path independently of the glob.
        format!(
            "{}:{}",
            scheme.to_ascii_lowercase(),
            &Url::parse(&format!("http://{tail}"))?.as_str()[5..]
        )
    } else {
        let mut origin = base.map(Url::parse).transpose()?;
        if socket
            && let Some(origin) = &mut origin
            && matches!(origin.scheme(), "http" | "https")
        {
            origin
                .set_scheme(if origin.scheme() == "https" {
                    "wss"
                } else {
                    "ws"
                })
                .map_err(|_| anyhow::anyhow!("invalid WebSocket base URL"))?;
        }
        match Url::options().base_url(origin.as_ref()).parse(&path) {
            Ok(url) => url.to_string(),
            Err(_) => path,
        }
    };
    for (ch, tag) in protect {
        url = url.replace(&format!("{mark}{tag}"), &ch.to_string());
    }
    Ok(url)
}

/// Compile a complete URL glob. The returned expression also works in
/// JavaScript, so local waits and native network interception can share
/// one interpretation of escapes, alternation and directory boundaries.
pub fn url_glob_regex(glob: &str, base: Option<&str>, socket: bool) -> Result<regex::Regex> {
    let resolved = resolve_url_glob(glob, base, socket)?;
    let mut chars = resolved.chars().peekable();
    let mut group = false;
    let mut slash = false;
    let mut pattern = String::from("^");
    while let Some(c) = chars.next() {
        match c {
            '\\' => pattern.push_str(&regex::escape(&chars.next().unwrap_or('\\').to_string())),
            '*' if chars.next_if_eq(&'*').is_some() => {
                while chars.next_if_eq(&'*').is_some() {}
                if slash && chars.next_if_eq(&'/').is_some() {
                    pattern.push_str("(?:.*/)?");
                    continue;
                }
                pattern.push_str(".*");
            }
            '*' => pattern.push_str("[^/]*"),
            '{' => {
                ensure!(!group, "invalid URL glob: nested '{{' is not supported");
                group = true;
                pattern.push_str("(?:");
            }
            '}' => {
                ensure!(group, "invalid URL glob: unmatched '}}'");
                group = false;
                pattern.push(')');
            }
            ',' if group => pattern.push('|'),
            _ => pattern.push_str(&regex::escape(&c.to_string())),
        }
        slash = c == '/';
    }
    ensure!(!group, "invalid URL glob: unmatched '{{'");
    pattern.push('$');
    Ok(regex::RegexBuilder::new(&pattern)
        .size_limit(1 << 20)
        .build()?)
}

fn pattern(glob: &str) -> Result<regex::Regex> {
    url_glob_regex(glob, None, false)
}

/// A native browser instance. Dropping a launched browser releases only
/// its own child process. An attached browser always remains open.
pub struct Browser {
    wire: Wire,
    process: Option<launch::Process>,
    // A remote lease belongs only to the original owner. Browser
    // views share the protocol wire, never the right to release it.
    grid: Option<Box<grid::Lease>>,
    // Only the owning browser can evaluate in its application process.
    electron: Option<Box<electron::Main>>,
    id: String,
    selected: String,
    contexts: BTreeMap<String, String>,
    reuse: context::Reuse,
    product: String,
    extension: Option<Extension>,
    // Present only on a suspended script command's private browser view.
    locator_checks: Option<std::sync::Arc<callbacks::LocatorChecks>>,
    // A remote debugger may stop its operation before real input.
    debug_input: Option<server::debugger::Input>,
    download_dirs: BTreeMap<String, std::sync::Arc<download::Directory>>,
    artifacts: ArtifactDirectories,
    // Only the owner holds the listening socket. Continuations and
    // connected clients may borrow the wire but never inherit a server.
    server: Option<server::Listener>,
    // Use native IDs so a newly created context with a reused public
    // name can never receive the old panel's controls.
    inspectors: BTreeMap<String, server::Inspector>,
    guest: bool,
}

// The native allocation already exists while settings are installed.
// Keep a cancellation guard until the identity is visible to its owner.
// A cancelled launch on a borrowed wire cannot rely on disconnecting
// the whole browser to release its private context or blank page.
struct Opening {
    wire: Wire,
    id: String,
    context: bool,
}

impl Drop for Opening {
    fn drop(&mut self) {
        if self.id.is_empty() {
            return;
        }
        if self.context {
            self.wire.state(|s| {
                s.defaults.remove(&self.id);
            });
            self.wire.release(
                "",
                "Target.disposeBrowserContext",
                json!({"browserContextId":self.id}),
            );
        } else {
            self.wire
                .release("", "Target.closeTarget", json!({"targetId":self.id}));
        }
    }
}

impl Browser {
    // A borrowed view can issue page commands but cannot close the
    // process, publish the server again or change the owner's selection.
    fn view(&self) -> Self {
        Self {
            wire: self.wire.clone(),
            process: None,
            grid: None,
            electron: None,
            id: self.id.clone(),
            selected: self.selected.clone(),
            contexts: self.contexts.clone(),
            reuse: Default::default(),
            product: self.product.clone(),
            extension: self.extension,
            locator_checks: None,
            debug_input: None,
            download_dirs: self.download_dirs.clone(),
            artifacts: self.artifacts.clone(),
            server: None,
            inspectors: self.inspectors.clone(),
            guest: self.guest,
        }
    }

    /// Launch a Playwright server host. A temporary Chromium browser
    /// without explicit extensions can reserve the entire timeline for
    /// one guest. A persistent profile or an extension can have private
    /// background activity even before its first page appears.
    pub async fn launch_for_server(options: Launch) -> Result<Self> {
        Self::launch_with_deadline(options, true).await
    }

    pub async fn launch(options: Launch) -> Result<Self> {
        Self::launch_with_deadline(options, false).await
    }

    // One deadline covers process startup, protocol attachment, the
    // initial page and any early retry. Dropping the future releases the
    // exact process and private profile acquired for this attempt.
    async fn launch_with_deadline(mut options: Launch, server: bool) -> Result<Self> {
        let ms = options.timeout.unwrap_or(30_000);
        // The launch task may include an inspector handshake and a
        // complete retry. Keep it off small embedding thread stacks,
        // including when no overall launch timeout is requested.
        let startup = Box::pin(async move {
            if options.browser.inspector()
                && let Some(policy) = options.origin_policy.clone()
            {
                options.proxy = Some(server::Guard::protect(policy, options.proxy.take()).await?);
            }
            if server
                && !options.browser.inspector()
                && options.profile.is_none()
                && options.extensions.is_empty()
            {
                return Box::pin(Self::launch_empty(options)).await;
            }
            Box::pin(Self::launch_default(options)).await
        });
        if ms == 0 {
            startup.await
        } else {
            timeout(Duration::from_millis(ms), startup)
                .await
                .with_context(|| format!("browser launch timed out after {ms} ms"))?
        }
    }

    async fn launch_empty(options: Launch) -> Result<Self> {
        let browser = Box::pin(Self::start(&options, false)).await?;
        browser.prepare_storage_target().await?;
        browser.wire.state(|s| {
            s.launch_proxy = options.proxy.map(std::sync::Arc::new);
            s.sessions.dedicated = true;
        });
        Ok(browser)
    }

    async fn launch_default(options: Launch) -> Result<Self> {
        let browser = Box::pin(Self::launch_ready(&options)).await?;
        browser.configure_launch_proxy(options.proxy).await?;
        Ok(browser)
    }

    // A newly allocated Chromium session inherits the launch proxy in
    // its existing profile and in future isolated contexts.
    async fn configure_launch_proxy(&self, proxy: Option<Proxy>) -> Result<()> {
        if let Some(proxy) = proxy {
            let proxy = std::sync::Arc::new(proxy);
            self.wire.state(|s| s.launch_proxy = Some(proxy.clone()));
            let id = self.setting_context(&self.selected, &json!({"context":""}))?;
            self.install_proxy(&id, proxy).await?;
        }
        Ok(())
    }

    async fn launch_ready(options: &Launch) -> Result<Self> {
        let mut browser = Box::pin(Self::start(options, true)).await?;
        // Auto-attach can select Chromium's startup tab before it
        // replays the initial blank document. Use the same initialization
        // barrier as new_page so the caller sees a stable document ID.
        // A deliberately empty Chromium profile must remain empty.
        if !browser.inspector() && browser.selected.is_empty() {
            return Ok(browser);
        }
        // A cold Juggler process can accept browser commands yet publish
        // no content events, even for a second tab. Retire that process
        // once, only while we own the untouched startup blank. Errors,
        // partially initialized documents and user operations never retry.
        if options.browser == Engine::Firefox && browser.selected.is_empty() {
            let (id, mut opening) = browser.attach_blank(None, false).await?;
            let first_signal = browser.wire.wait(|s| {
                s.targets
                    .iter()
                    .find(|t| t.info.id == id)
                    .is_none_or(|t| {
                        !t.frames.is_empty()
                            || !t.worlds.is_empty()
                            || t.initialization_error.is_some()
                    })
                    .then_some(())
            });
            match timeout(Duration::from_secs(3), first_signal).await {
                Ok(signal) => {
                    signal?;
                    opening.id.clear();
                    browser.selected = id;
                }
                Err(_) => {
                    Box::pin(browser.close()).await?;
                    browser = Box::pin(Self::start(options, true))
                        .await
                        .context("restarting Firefox before its first document")?;
                    Box::pin(browser.new_page(None))
                        .await
                        .context("initializing Firefox after a silent first window")?;
                    return Ok(browser);
                }
            }
        }
        if browser.selected.is_empty() {
            browser.new_page(None).await?;
        } else {
            browser
                .wait_initialized(&browser.selected)
                .await
                .context("initializing the startup page")?;
        }
        if options.browser == Engine::WebKit {
            browser.read_webkit_version().await?;
        }
        Ok(browser)
    }

    // The shell and remote Web Inspector both expose the running
    // engine's user agent without requiring a browser-wide command.
    async fn read_webkit_version(&mut self) -> Result<()> {
        let agent = self.page(None)?.evaluate("navigator.userAgent").await?;
        if let Some(agent) = agent.as_str() {
            // The standalone shell may not expose a Safari release.
            // Report its own WebKit token instead of assigning the
            // version of a different browser or of the test driver.
            let token = |prefix| {
                agent
                    .split_whitespace()
                    .find_map(|s| s.strip_prefix(prefix))
            };
            if let Some(version) = token("Version/").or_else(|| token("AppleWebKit/")) {
                self.product = format!("WebKit/{version}");
            }
            self.wire.state(|s| s.user_agent = agent.into());
        }
        Ok(())
    }

    async fn start(options: &Launch, startup_page: bool) -> Result<Self> {
        let (process, endpoint) = options.start(startup_page).await?;
        let mut browser = match endpoint {
            launch::Endpoint::WebSocket(url) => {
                Box::pin(Self::connect_native(
                    &url,
                    true,
                    options.origin_policy.clone(),
                ))
                .await?
            }
            launch::Endpoint::Pipe(pipe) => {
                let wire = Wire::start(inspector::Inspector::new(pipe, options));
                wire.state(|s| {
                    s.engine = options.browser;
                    s.origin_policy.clone_from(&options.origin_policy);
                });
                timeout(Duration::from_secs(20), Self::from_wire(wire, true))
                    .await
                    .context("browser inspector did not start. Check the engine and executable")??
            }
        };
        browser.wire.state(|s| {
            s.engine = options.browser;
            s.allow_file_navigation = options.allow_file_navigation;
        });
        browser.process = Some(process);
        browser.artifacts = options.artifacts.clone();
        browser.init_downloads("").await?;
        Ok(browser)
    }

    async fn from_wire(wire: Wire, owned: bool) -> Result<Self> {
        wire.state(|s| s.owned = owned);
        let version = wire.call("", "Browser.getVersion", json!({})).await?;
        wire.state(|s| s.user_agent = version["userAgent"].as_str().unwrap_or_default().to_owned());
        wire.call(
            "",
            "Target.setAutoAttach",
            json!({
                "autoAttach":true,"flatten":true,"waitForDebuggerOnStart":owned,
                "filter":[{"type":"page"},{"type":"service_worker"},{"type":"shared_worker"}]
            }),
        )
        .await?;
        let selected = wire.state(|s| {
            s.targets
                .iter()
                .find(|t| t.info.kind == "page")
                .map(|t| t.info.id.clone())
                .unwrap_or_default()
        });
        Ok(Self {
            wire,
            process: None,
            grid: None,
            electron: None,
            id: Uuid::new_v4().to_string(),
            selected,
            contexts: BTreeMap::new(),
            reuse: Default::default(),
            product: version["product"].as_str().unwrap_or_default().to_owned(),
            extension: None,
            locator_checks: None,
            debug_input: None,
            download_dirs: BTreeMap::new(),
            artifacts: ArtifactDirectories::default(),
            server: None,
            inspectors: BTreeMap::new(),
            guest: false,
        })
    }

    /// Selected launch channel or the Chromium family for a CDP attachment.
    pub fn engine(&self) -> Engine {
        self.wire.state(|s| s.engine)
    }

    fn inspector(&self) -> bool {
        self.engine().inspector()
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn extension(&self) -> Option<Extension> {
        self.extension
    }
    /// Whether this connection owns the local process or remote Grid
    /// allocation. File access is a separate property of the transport.
    pub fn owned(&self) -> bool {
        self.process.is_some() || self.grid.is_some()
    }
    /// Whether native browser commands can use files from this host.
    /// The extension still enforces its own per-connection file grants.
    pub fn is_local(&self) -> bool {
        self.extension.is_some() || self.wire.state(|s| s.owned || s.local_files)
    }
    /// The browser's original User-Agent, independent of context settings.
    /// A remote adapter may omit it.
    pub fn user_agent(&self) -> String {
        self.wire.state(|s| s.user_agent.clone())
    }
    pub fn product(&self) -> &str {
        &self.product
    }
    /// An external close or revoked grant leaves no input target.
    /// The next page must be selected explicitly by its stable ID.
    pub fn selected(&self) -> &str {
        if self.selected.is_empty()
            || self.wire.state(|s| {
                s.targets
                    .iter()
                    .any(|t| t.info.id == self.selected && self.visible_context(s, &t.info.context))
            })
        {
            &self.selected
        } else {
            ""
        }
    }
    pub fn connected(&self) -> bool {
        self.wire.state(|s| s.disconnected.is_none())
    }
    /// Release keys and buttons held by explicit down operations across
    /// every attached page, including background tabs.
    pub fn release_input(&self) {
        for tab in self.tabs() {
            if let Ok(page) = self.page(Some(&tab.id)) {
                page.release_input();
            }
        }
    }

    // A server's private contexts are allocated on the same native
    // transport. Filter before producing either a list or a page
    // handle, even if a different caller has learned the stable ID.
    fn visible_context(&self, state: &events::State, context: &str) -> bool {
        if self.guest {
            self.contexts.values().any(|id| id == context)
        } else {
            !state.guest_contexts.contains(context)
        }
    }

    /// Last known tab metadata. For a live document title, use
    /// [Self::refresh_tabs] or [Page::title].
    pub fn tabs(&self) -> Vec<Tab> {
        self.wire.state(|s| self.visible_tabs(s))
    }

    fn visible_tabs(&self, state: &events::State) -> Vec<Tab> {
        state
            .targets
            .iter()
            .filter(|t| {
                t.info.kind == "page"
                    && !t.storage_document
                    && self.visible_context(state, &t.info.context)
            })
            .map(|t| t.info.clone())
            .collect()
    }

    /// Chromium can report a URL in place of the document title. Refresh
    /// those entries concurrently without making the tab picker depend
    /// on a renderer blocked by a dialog or a long-running page script.
    pub async fn refresh_tabs(&self) -> Vec<Tab> {
        let pending = self
            .tabs()
            .into_iter()
            .filter(|t| t.title.is_empty() || t.title == t.url)
            .filter_map(|t| self.page(Some(&t.id)).ok())
            .filter(|p| {
                p.attached(|t| t.dialog.is_none() && t.load.ready)
                    .unwrap_or(false)
            })
            .map(|page| async move {
                let _ = page.title().await;
            });
        let _ = timeout(
            Duration::from_millis(250),
            futures_util::future::join_all(pending),
        )
        .await;
        self.tabs()
    }

    /// The application-assigned name of a context that we own. A default
    /// profile and a context opened by someone else have no local name.
    pub fn context_name(&self, tab: &str) -> Option<&str> {
        let context = self.page(Some(tab)).ok()?.context_id().ok()?;
        self.contexts
            .iter()
            .find_map(|(name, id)| (id == &context).then_some(name.as_str()))
    }

    /// Look up a stable handle. Losing the selected tab must never redirect
    /// the next input to a different page, even after an index is reused.
    pub fn page(&self, id: Option<&str>) -> Result<Page<'_>> {
        let id = id.unwrap_or(&self.selected);
        self.wire.state(|s| s.targets.iter().find(|t|t.info.id==id && t.info.kind=="page" && self.visible_context(s,&t.info.context))
            .map(|t| Page { browser:self, run:None,engines:None,session:t.session.clone(), id:t.info.id.clone(),
                frame:None,top:t.session.clone(),transform:Default::default() }))
            .context("tab is closed, revoked or belongs to another browser. List tabs and select a live ID")
    }

    pub async fn select(&mut self, id: &str) -> Result<()> {
        let page = self.page(Some(id))?;
        page.call("Page.bringToFront", json!({})).await?;
        self.selected = id.to_owned();
        Ok(())
    }

    /// A context has its own cookie jar, caches and storage. Only contexts
    /// created by this controller can be disposed through this interface.
    pub async fn new_context(&mut self, name: &str) -> Result<String> {
        self.new_context_with_proxy(name, None).await
    }

    /// Create an isolated context with its own proxy. Omit the override
    /// to inherit the launch proxy, including for context API requests.
    pub async fn new_context_with_proxy(
        &mut self,
        name: &str,
        proxy: Option<Proxy>,
    ) -> Result<String> {
        ensure!(
            self.extension.is_none(),
            "extensions cannot create browser-wide contexts"
        );
        ensure!(
            !name.is_empty() && name.len() <= 128 && !self.contexts.contains_key(name),
            "provide a new context name"
        );
        // An explicit context proxy changes the upstream only. Inherit
        // the launch filter even when that upstream differs or bypasses
        // selected hosts. Unchanged contexts share one listener.
        let proxy = match proxy {
            Some(proxy) if self.inspector() => {
                let policy = self.wire.state(|s| s.origin_policy.clone());
                Some(std::sync::Arc::new(match policy {
                    Some(policy) => server::Guard::protect(policy, Some(proxy)).await?,
                    None => proxy,
                }))
            }
            Some(proxy) => Some(std::sync::Arc::new(proxy)),
            None => self.wire.state(|s| s.launch_proxy.clone()),
        };
        let mut options = json!({"disposeOnDetach":true});
        if let Some(proxy) = &proxy {
            proxy.context_options(self.engine(), &mut options);
        }
        let result = self
            .wire
            .call("", "Target.createBrowserContext", options)
            .await?;
        let id = result["browserContextId"]
            .as_str()
            .context("no new browser context")?
            .to_owned();
        let mut opening = Opening {
            wire: self.wire.clone(),
            id,
            context: true,
        };
        if let Some(proxy) = proxy {
            Box::pin(self.install_proxy(&opening.id, proxy)).await?;
        }
        Box::pin(self.init_downloads(&opening.id)).await?;
        let id = std::mem::take(&mut opening.id);
        self.wire.state(|s| {
            if self.guest {
                s.guest_contexts.insert(id.clone());
            } else if s.cdp_default.is_some() {
                s.cdp_contexts.insert(id.clone());
            }
        });
        self.contexts.insert(name.into(), id.clone());
        Ok(id)
    }

    pub async fn close_context(&mut self, name: &str) -> Result<()> {
        let id = self.contexts.get(name).context("no such owned context")?;
        let selected = self.context_name(self.selected()) == Some(name);
        Box::pin(self.video_before_close(Some(id), None)).await;
        self.wire
            .call(
                "",
                "Target.disposeBrowserContext",
                json!({"browserContextId":id}),
            )
            .await?;
        if let Some(listener) = &self.server {
            listener.retire(id);
        }
        self.wire.state(|s| {
            s.cdp_contexts.remove(id);
            s.guest_contexts.remove(id);
            s.forget_downloads(id);
            s.defaults.remove(id);
            s.credentials.remove(id);
            s.forget_scripts(id);
            s.hars.forget(id);
        });
        let traces = Box::pin(self.finish_traces(Some(id))).await;
        if let Some(inspector) = self.inspectors.remove(id) {
            inspector.close();
        }
        self.download_dirs.remove(id);
        let videos = Box::pin(self.video_after_close(Some(id), None)).await;
        self.contexts.remove(name);
        self.reuse.closed(name);
        // Closing a context invalidates its selection just as closing
        // an individual tab does. Never switch to another context here.
        if selected {
            self.selected.clear()
        }
        videos.and(traces)
    }

    async fn attach_blank(
        &mut self,
        context: Option<&str>,
        background: bool,
    ) -> Result<(String, Opening)> {
        let mut params = json!({"url":"about:blank"});
        if background {
            params["background"] = json!(true)
        }
        ensure!(
            !self.guest || context.is_some() || self.contexts.contains_key(""),
            "private connections require a context"
        );
        if let Some(name) = context {
            if !self.contexts.contains_key(name) {
                self.new_context(name).await?;
            }
            params["browserContextId"] = json!(self.contexts[name]);
        }
        let result = self.wire.call("", "Target.createTarget", params).await?;
        let native = result["targetId"].as_str().context("no new page")?;
        let opening = Opening {
            wire: self.wire.clone(),
            id: native.into(),
            context: false,
        };
        let id = timeout(
            Duration::from_secs(10),
            self.wire.wait(|s| {
                s.targets
                    .iter()
                    .find(|t| t.native == native)
                    .map(|t| t.info.id.clone())
            }),
        )
        .await
        .context("new page did not attach")??;
        Ok((id, opening))
    }

    /// Open and select a new page in this context.
    pub async fn new_page(&mut self, context: Option<&str>) -> Result<String> {
        self.create_page(context, false).await
    }

    /// Request a background tab and leave this connection's selection
    /// unchanged. Address the returned tab explicitly until selecting it.
    pub async fn new_background_page(&mut self, context: Option<&str>) -> Result<String> {
        self.create_page(context, true).await
    }

    async fn create_page(&mut self, context: Option<&str>, background: bool) -> Result<String> {
        let (id, mut opening) = self.attach_blank(context, background).await?;
        self.wait_initialized(&id).await?;
        #[cfg(windows)]
        if self.engine() == Engine::WebKit {
            let page = self.page(Some(&id))?;
            if page.attached(|t| t.auto_video)? {
                // A new Windows WebKit view can serve script calls for
                // several seconds while its backing store is still blank.
                // Wait for one native paint before handing a recording page
                // to the caller. No pixel probe is needed for other pages.
                timeout(
                    Duration::from_secs(10),
                    page.call(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","clip":{"x":0,"y":0,"width":1,"height":1}}),
                    ),
                )
                .await
                .context("first video paint timed out")??;
            }
        }
        Box::pin(self.page(Some(&id))?.seed_pending_session()).await?;
        opening.id.clear();
        if !background {
            self.selected.clone_from(&id);
        }
        Ok(id)
    }

    async fn wait_initialized(&self, id: &str) -> Result<()> {
        // On Windows the WebKit renderer can spend several seconds per
        // IPC handle in OpenProcess before it serves Page.enable. Allow
        // the same budget as a process-swapping navigation, without
        // extending the deadlines of subsequent actions on this page.
        let seconds = if cfg!(windows) && self.engine() == Engine::WebKit {
            30
        } else {
            10
        };
        timeout(
            Duration::from_secs(seconds),
            self.wire.wait(|s| {
                let Some(t) = s.targets.iter().find(|t| t.info.id == id) else {
                    return Some(Err(anyhow::anyhow!("page closed during initialization")));
                };
                if let Some(issue) = &t.initialization_error {
                    return Some(Err(anyhow::anyhow!("{issue}")));
                }
                // Juggler can publish an existing execution context
                // before replaying the initial blank document's load.
                // A listener registered after new_page belongs to the
                // next navigation, not to that replay.
                // Hidden storage pages never announce themselves to
                // listeners. Their main world is sufficient for setup.
                let initialized = s.engine != Engine::Firefox || t.storage_document
                    || t.announced && (t.info.url != "about:blank" || t.load.loaded);
                (t.initializing == 0 && initialized
                    && (!s.engine.inspector() || t.worlds.contains_key(&t.native)))
                    .then_some(Ok(()))
            }),
        )
        .await
        .with_context(|| {
            self.wire.state(|s| {
                let Some(page) = s.targets.iter().find(|t| t.info.id == id) else {
                    return "page closed during initialization".to_owned();
                };
                format!(
                    "browser context initialization timed out ({} pending commands, {} frames, {} main worlds)",
                    page.initializing, page.frames.len(), page.worlds.len()
                )
            })
        })???;
        // Firefox creates the blank window and applies its context
        // viewport asynchronously. The load notification can arrive
        // before the content process has the new dimensions. Await the
        // native resize on this new blank without pinning a page override
        // or changing dimensions chosen by a popup's opener.
        if self.engine() == Engine::Firefox {
            let page = self.page(Some(id))?;
            let metrics = page.attached(|t| t.settings.viewport.clone())?;
            if metrics.get("width").is_some() {
                timeout(
                    Duration::from_secs(10),
                    page.call("Emulation.clearDeviceMetricsOverride", metrics),
                )
                .await
                .context("Firefox did not apply the initial viewport")??;
            }
        }
        Ok(())
    }

    pub async fn close_page(&mut self, id: &str) -> Result<()> {
        let tab = self.page(Some(id))?;
        let native = tab.attached(|t| t.native.clone())?;
        if self.wire.state(|s| s.hars.active()) {
            let _ = timeout(Duration::from_millis(250), tab.title()).await;
        }
        Box::pin(self.video_before_close(None, Some(id))).await;
        if let Some(app) = &self.electron {
            app.close_contents(&native, false).await?;
        } else {
            self.wire
                .call("", "Target.closeTarget", json!({"targetId":native}))
                .await?;
        }
        let closed = timeout(
            Duration::from_secs(10),
            self.wire
                .wait(|s| s.find(&tab.session).is_none().then_some(())),
        )
        .await?;
        // Closing an Electron window can also close the whole app
        // before Chromium emits the final per-target detach event.
        if self.electron.is_none() || self.connected() {
            closed?;
        }
        if id == self.selected {
            self.selected.clear();
        }
        Box::pin(self.video_after_close(None, Some(id))).await
    }

    /// Gracefully drain a launched browser so it can flush persistent
    /// profile data. Closing an attached instance only disconnects.
    pub async fn close(mut self) -> Result<()> {
        self.unbind().await?;
        Box::pin(self.video_before_close(None, None)).await;
        let videos = Box::pin(self.video_after_close(None, None)).await;
        let traces = Box::pin(self.finish_traces(None)).await;
        if let Some(lease) = self.grid.take() {
            lease.release().await?;
        } else if let Some(process) = &mut self.process {
            if let Some(main) = self.electron.take() {
                // Electron's main process owns the window lifecycle. A
                // connected Node inspector can itself prevent final exit.
                main.quit().await;
            } else {
                let _ = timeout(
                    Duration::from_secs(3),
                    self.wire.call("", "Browser.close", json!({})),
                )
                .await;
            }
            timeout(Duration::from_secs(10), process.leader.wait())
                .await
                .context("browser did not exit")??;
        } else {
            let _ = timeout(Duration::from_secs(2), Box::pin(self.restore_clocks())).await;
            if self.download_dirs.contains_key("") {
                // The default profile outlives this client. Restore Chrome's
                // policy before releasing the claim to another controller.
                let _ = timeout(
                    Duration::from_secs(2),
                    self.wire.call(
                        "",
                        "Browser.setDownloadBehavior",
                        json!({"behavior":"default","eventsEnabled":false}),
                    ),
                )
                .await;
            }
        }
        videos.and(traces)
    }
}

/// The native page is selected once. A page never changes the selection
/// of other scripts and does not keep the browser alive on its own.
#[derive(Clone)]
pub struct Page<'a> {
    browser: &'a Browser,
    run: Option<Uuid>,
    engines: Option<std::sync::Arc<BTreeMap<String, locator::SelectorSource>>>,
    session: String,
    id: String,
    frame: Option<String>,
    top: String,
    transform: realm::FrameTransform,
}

// WebKit's inspector calls tryClose but ignores a synchronous "ready"
// result. A passive listener makes WebKit finish through its document
// callback even when the page has no handlers. It never asks for a
// prompt and never overrides the application's own unload decision.
const WEBKIT_UNLOAD: &str = "addEventListener('beforeunload',()=>{},{once:true,passive:true})";

impl Page<'_> {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Wait until this specific attachment closes, is revoked or loses
    /// its connection. An unrelated tab cannot keep the waiter alive.
    /// The returned future can outlive the borrowed page without
    /// retaining permission to send commands or holding the connection.
    pub fn wait_closed(&self) -> impl Future<Output = ()> + use<> {
        self.browser.wire.detached(self.session.clone())
    }

    /// Ask the browser to close this tab with its native unload checks.
    /// A beforeunload prompt can cancel the request. Use the page's
    /// dialog and close events to observe the decision. Only the actual
    /// detach retires the page, its frames and its active recording.
    pub async fn run_before_unload(&self) -> Result<()> {
        ensure!(
            self.session == self.top && self.frame.is_none(),
            "close requires a page"
        );
        ensure!(
            self.attached(|t| t.dialog.is_none())?,
            "page already has an open dialog"
        );
        if self.attached(|t| t.auto_video)? {
            Box::pin(self.browser.video_before_close(None, Some(&self.id))).await;
        }
        if let Some(app) = &self.browser.electron {
            return app
                .close_contents(&self.attached(|t| t.native.clone())?, true)
                .await;
        }
        let wire = &self.browser.wire;
        if self.browser.engine() == Engine::WebKit {
            let world = self.world(false).await?;
            value(
                self.call(
                    "Runtime.evaluate",
                    json!({"expression":WEBKIT_UNLOAD,
                "contextId":world,"returnByValue":true}),
                )
                .await?,
            )?;
        }
        // A successful close may retire the renderer before its reply.
        let reply = self.call("Page.close", json!({})).await;
        if wire.state(|s| s.disconnected.is_some() || s.find(&self.session).is_some()) {
            reply?;
        }
        Ok(())
    }

    /// Opaque identity of the current document, stable across scrolls.
    /// A new loader invalidates input prepared from the previous view.
    pub fn document_id(&self) -> Result<String> {
        self.attached(|t| t.loader.clone().unwrap_or_else(|| self.session.clone()))
    }

    /// Read the current document while an operation borrows the browser.
    /// The observer cannot issue commands or prolong the connection.
    /// It stays pinned to this attachment even if selection changes.
    pub fn observe_document(&self) -> impl Fn() -> Result<String> + use<> {
        let wire = self.browser.wire.downgrade();
        let session = self.session.clone();
        let id = self.id.clone();
        move || {
            wire.upgrade().context("browser closed")?.state(|s| {
                s.find(&session)
                    .filter(|t| t.info.id == id && s.disconnected.is_none())
                    .map(|t| t.loader.clone().unwrap_or_else(|| session.clone()))
                    .context("browser tab closed or authorization revoked")
            })
        }
    }

    fn attached<T>(&self, read: impl FnOnce(&events::Target) -> T) -> Result<T> {
        self.browser
            .wire
            .state(|s| {
                s.find(&self.session)
                    .filter(|t| t.info.id == self.id)
                    .map(read)
            })
            .context("browser tab closed or authorization revoked")
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.attached(|_| ())?;
        let wire = &self.browser.wire;
        tokio::select! {
            biased;
            _ = wire.wait(|s| s.find(&self.session).is_none().then_some(())) =>
                bail!("browser tab closed or authorization revoked"),
            result = wire.call(&self.session, method, params) => result,
        }
    }

    pub async fn goto(&self, url: &str) -> Result<Value> {
        self.navigate(url, "load").await
    }

    /// Use the loader ID from the navigation receipt. A load event for
    /// the previous document must never satisfy this wait.
    pub async fn navigate(&self, url: &str, until: &str) -> Result<Value> {
        self.navigate_with_referer(url, until, None).await
    }

    /// Supply a referrer for this navigation only. The browser still
    /// applies its referrer policy on the request and any redirect.
    pub async fn navigate_with_referer(
        &self,
        url: &str,
        until: &str,
        referer: Option<&str>,
    ) -> Result<Value> {
        timeout(
            Duration::from_secs(30),
            self.navigate_document(url, until, referer),
        )
        .await
        .with_context(|| format!("navigation did not reach {until}"))?
    }

    // Dispatch owns the action budget, including the renderer reply,
    // redirects and any quiet interval for networkidle.
    async fn navigate_document(
        &self,
        url: &str,
        until: &str,
        referer: Option<&str>,
    ) -> Result<Value> {
        let parsed = navigation_url(url, self.browser.wire.state(|s| s.allow_file_navigation))?;
        ensure!(
            matches!(
                until,
                "load" | "domcontentloaded" | "commit" | "networkidle"
            ),
            "invalid navigation wait state"
        );
        // A blocked navigation may not produce a load event. Reject it
        // before changing the current document or starting a wait.
        if matches!(parsed.scheme(), "http" | "https") {
            ensure!(
                self.browser.wire.state(|s| s
                    .origin_policy
                    .as_ref()
                    .is_none_or(|rule| rule.permits(&parsed))),
                "navigation failed: net::ERR_BLOCKED_BY_CLIENT"
            );
        }
        let mut params = json!({"url":parsed.as_str()});
        let wire = &self.browser.wire;
        // An externally attached tab or popup may also be used before
        // Page.setLifecycleEventsEnabled has replied. Its replayed commit
        // belongs to the outgoing document. Sample the loader and sequence
        // together after that replay, before issuing the one navigation.
        let (before, previous, header) = wire
            .wait(|s| {
                let Some(t) = s.find(&self.top) else {
                    return Some(None);
                };
                if !s.engine.inspector() && t.initializing != 0 {
                    return None;
                }
                let header = t.settings.headers.as_object().and_then(|headers| {
                    headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("referer"))
                        .and_then(|(_, value)| value.as_str())
                        .map(str::to_owned)
                });
                Some(
                    s.frame_load(&self.top, self.frame.as_deref())
                        .map(|(loader, _)| (s.sequence, loader.map(str::to_owned), header)),
                )
            })
            .await?
            .context("page or frame closed before navigation")?;
        if let Some(value) = referer.or(header.as_deref()) {
            ensure!(
                header.as_deref().is_none_or(|current| current == value),
                r#""referer" is already specified as extra HTTP header"#
            );
            ensure!(
                !value.contains(['\r', '\n', '\0']),
                "invalid navigation referrer"
            );
            params["referrer"] = json!(value);
        }
        if let Some(frame) = &self.frame {
            params["frameId"] = json!(frame)
        }
        // A cross-site navigation may retire the current child session
        // before its reply. The tab owns the frame across renderer swaps.
        let mut result = tokio::select! {
            biased;
            _ = wire.detached(self.top.clone()) => bail!("page closed during navigation"),
            reply = wire.wait_call(&self.top, "Page.navigate", params) => reply?,
        };
        if let Some(error) = result["errorText"].as_str() {
            bail!("navigation failed: {error}");
        }
        ensure!(
            result["isDownload"] != true,
            "navigation started a download"
        );
        if let Some(mut loader) = result["loaderId"].as_str().map(str::to_owned) {
            let mut redirects = 0;
            self.browser
                .wire
                .wait(|s| {
                    let Some(t) = s.find(&self.top) else {
                        return Some(Err(anyhow::anyhow!("page closed during navigation")));
                    };
                    // Follow only an explicit handoff from this frame's
                    // loader. An unrelated navigation must still fail the
                    // old wait, even if its URL happens to be identical.
                    while s.engine.inspector()
                        && let Some((_, event)) = s.history.iter().rev().find(|(_, event)| {
                            event["sessionId"] == self.top
                                && event["method"] == "Page.navigationRedirect"
                                && event["params"]["loaderId"] == loader
                        })
                    {
                        let params = &event["params"];
                        if params["pending"] == true {
                            return None;
                        }
                        let Some(next) = params["replacement"].as_str() else {
                            return Some(Err(anyhow::anyhow!(
                                "navigation redirect failed: {}",
                                params["errorText"]
                                    .as_str()
                                    .unwrap_or("no replacement document")
                            )));
                        };
                        redirects += 1;
                        if redirects > 20 {
                            return Some(Err(anyhow::anyhow!("too many navigation redirects")));
                        }
                        loader = next.to_owned();
                    }
                    let loader = loader.as_str();
                    if let Some((_, event)) = s.history.iter().rev().find(|(_, event)| {
                        event["sessionId"] == self.top
                            && event["method"] == "Page.navigationFailed"
                            && event["params"]["loaderId"] == loader
                    }) {
                        return Some(Err(anyhow::anyhow!(
                            "navigation failed: {}",
                            event["params"]["errorText"]
                                .as_str()
                                .unwrap_or("document cancelled")
                        )));
                    }
                    let frame = result["frameId"].as_str().unwrap_or(&t.native);
                    let Some((active, state)) = s.frame_load(&self.top, Some(frame)) else {
                        return Some(Err(anyhow::anyhow!("frame detached during navigation")));
                    };
                    // The outgoing document remains active until a new
                    // commit. An unrelated commit can arrive before the
                    // command acknowledgement, or even reuse its URL.
                    if state.generation > before
                        && active.is_some()
                        && active != Some(loader)
                        && active != previous.as_deref()
                    {
                        return Some(Err(anyhow::anyhow!(
                            "Navigation is interrupted by another navigation"
                        )));
                    }
                    (t.dialog.is_some() || active == Some(loader) && state.reached(until))
                        .then_some(Ok(()))
                })
                .await??;
            if redirects > 0 {
                result["loaderId"] = json!(loader);
            }
            if until == "networkidle" {
                self.wait_network_idle(Some(&loader)).await?;
            }
        } else {
            // A fragment navigation has no new loader or response. Its
            // acknowledgement can precede the event that updates the URL.
            // Wait on this frame only, retaining earlier load milestones.
            wire.wait(|s| {
                let Some((active, load)) = s.frame_load(&self.top, self.frame.as_deref()) else {
                    return Some(Err(anyhow::anyhow!(
                        "page or frame closed during navigation"
                    )));
                };
                if load.generation > before && active != previous.as_deref() {
                    return Some(Err(anyhow::anyhow!(
                        "Navigation is interrupted by another navigation"
                    )));
                }
                (load.history_position > before
                    || s.find(&self.top).is_some_and(|t| t.dialog.is_some()))
                .then_some(Ok(()))
            })
            .await??;
            self.wait_ready(until).await?;
        }
        Ok(result)
    }

    /// Evaluate inside the page's JavaScript realm. The result crosses
    /// the connection as JSON, never a function or native host object.
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        let mut params = json!({"expression":expression,"returnByValue":true,"awaitPromise":true,"userGesture":true});
        if self.frame.is_some() {
            params["contextId"] = json!(self.world(true).await?);
        }
        let result = self.call("Runtime.evaluate", params).await?;
        value(result)
    }

    pub async fn title(&self) -> Result<String> {
        let loader = self.attached(|t| t.loader.clone())?;
        let world = self.world(false).await?;
        let result = value(
            self.call(
                "Runtime.evaluate",
                json!({"expression":"document.title","contextId":world,"returnByValue":true}),
            )
            .await?,
        )?;
        let title = result.as_str().unwrap_or_default().to_owned();
        if self.frame.is_none() {
            self.browser.wire.state(|s| {
                if let Some(t) = s
                    .targets
                    .iter_mut()
                    .find(|t| t.session == self.session && t.loader == loader)
                {
                    t.info.title.clone_from(&title);
                    s.hars.title(&t.info.id, &title);
                }
            })
        }
        Ok(title)
    }

    pub async fn url(&self) -> Result<String> {
        Ok(self
            .evaluate("location.href")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }
}

fn value(mut result: Value) -> Result<Value> {
    if let Some(exception) = result.get("exceptionDetails") {
        let message = exception["exception"]["description"]
            .as_str()
            .or_else(|| exception["text"].as_str())
            .unwrap_or("page exception");
        bail!(
            "{}",
            &message[..message.floor_char_boundary(message.len().min(1024))]
        );
    }
    Ok(result["result"]["value"].take())
}
