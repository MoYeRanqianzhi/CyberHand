//! Allocate only the browser on the host's Selenium Grid. No page
//! operation uses WebDriver. The resulting wire is an ordinary remote
//! CDP connection and never shares the controller's filesystem.
use super::{Browser, CdpOptions, Engine, Launch, cdp, request};
use anyhow::{Context, Result, bail, ensure};
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, body::Bytes, header::CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};
use url::Url;

/// Host-authorized Grid hub. Keep the headers and capabilities outside
/// browser scripts, logs, and page requests. A hub behind a reverse proxy
/// can include its base path (for example /wd/hub) in the URL.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeleniumGrid {
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: BTreeMap<String, Value>,
    /// Optional trusted origin for a separate CDP service. Only the hub
    /// receives the configured headers. Use HTTP(S) here even when the
    /// service advertises a WS(S) socket.
    #[serde(default)]
    pub cdp_origin: Option<String>,
}

impl SeleniumGrid {
    /// Construct a Grid configuration without reading the environment.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Default::default(),
            capabilities: Default::default(),
            cdp_origin: None,
        }
    }

    /// Read Playwright's three Selenium variables only when requested
    /// by the host. Browser::launch itself always stays local.
    pub fn from_env() -> Result<Option<Self>> {
        fn read(key: &str) -> Result<Option<String>> {
            std::env::var_os(key)
                .map(|v| {
                    v.into_string()
                        .map_err(|_| anyhow::anyhow!("invalid {key}"))
                })
                .transpose()
        }
        let Some(url) = read("SELENIUM_REMOTE_URL")?.filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        let mut grid = Self::new(url);
        if let Some(json) = read("SELENIUM_REMOTE_HEADERS")? {
            grid.headers = serde_json::from_str(&json)
                .map_err(|_| anyhow::anyhow!("invalid SELENIUM_REMOTE_HEADERS JSON"))?;
        }
        if let Some(json) = read("SELENIUM_REMOTE_CAPABILITIES")? {
            grid.capabilities = serde_json::from_str(&json)
                .map_err(|_| anyhow::anyhow!("invalid SELENIUM_REMOTE_CAPABILITIES JSON"))?;
        }
        Ok(Some(grid))
    }

    fn payload(&self, options: &Launch) -> Result<Bytes> {
        let (name, vendor) = match options.browser {
            Engine::Chromium
            | Engine::Chrome
            | Engine::ChromeBeta
            | Engine::ChromeDev
            | Engine::ChromeCanary => ("chrome", "goog:chromeOptions"),
            Engine::Msedge | Engine::MsedgeBeta | Engine::MsedgeDev | Engine::MsedgeCanary => {
                ("MicrosoftEdge", "ms:edgeOptions")
            }
            _ => bail!("Selenium Grid requires Chrome or Edge"),
        };
        options.validate_preferences()?;
        options.validate_process()?;
        ensure!(
            options.profile.is_none()
                && options.executable.is_none()
                && options.extensions.is_empty()
                && options.env.is_empty(),
            "local profiles, executables, extensions and environment overrides cannot be sent to Grid"
        );
        ensure!(
            options.origin_policy.is_none(),
            "Selenium Grid cannot enforce host origin rules"
        );
        let mut caps = json!(self.capabilities);
        ensure!(
            caps.get("browserName").is_none_or(|v| v == name),
            "Grid browserName conflicts with the selected channel"
        );
        caps["browserName"] = json!(name);
        if caps.get("browserVersion").is_none() {
            let version = match options.browser {
                Engine::ChromeBeta | Engine::MsedgeBeta => Some("beta"),
                Engine::ChromeDev | Engine::MsedgeDev => Some("dev"),
                Engine::ChromeCanary | Engine::MsedgeCanary => Some("canary"),
                _ => None,
            };
            if let Some(version) = version {
                caps["browserVersion"] = json!(version);
            }
        }
        let settings = &mut caps[vendor];
        if settings.is_null() {
            *settings = json!({});
        }
        ensure!(settings.is_object(), "expected Grid browser options");
        let mut switches = options.chromium_switches();
        switches.push("--remote-debugging-port=0".into());
        // Explicit vendor options belong to the trusted Grid provider.
        // Merge its flags without replacing the remaining capabilities.
        if let Some(args) = settings.get_mut("args") {
            let extra: Vec<String> =
                serde_json::from_value(args.take()).context("invalid Grid browser args")?;
            switches.extend(extra);
        }
        settings["args"] = json!(switches);
        let data = serde_json::to_vec(&json!({"capabilities":{"alwaysMatch":caps}}))?;
        ensure!(data.len() <= 1 << 20, "Grid request exceeds 1 MiB");
        Ok(Bytes::from(data))
    }
}

// Neither redirects nor response bodies from the remote host belong in
// logs. In particular some providers echo the full requested capabilities.
async fn exchange(endpoint: &Url, headers: &HeaderMap, data: Option<Bytes>) -> Result<Value> {
    let create = data.is_some();
    let mut request = if create {
        Request::post(endpoint.as_str())
    } else {
        Request::delete(endpoint.as_str())
    }
    .body(Full::new(data.unwrap_or_default()))?;
    *request.headers_mut() = headers.clone();
    if create {
        request.headers_mut().insert(
            CONTENT_TYPE,
            hyper::header::HeaderValue::from_static("application/json; charset=utf-8"),
        );
    }
    let response = request::transport()
        .request(request)
        .await
        .context("Grid connection failed")?;
    ensure!(
        response.status().is_success(),
        "Grid {} returned HTTP {}",
        if create { "allocation" } else { "release" },
        response.status()
    );
    if !create {
        return Ok(Value::Null);
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame?.into_data() {
            ensure!(
                bytes.len() + data.len() <= 1 << 20,
                "Grid response exceeds 1 MiB"
            );
            bytes.extend_from_slice(&data);
        }
    }
    let mut result: Value = serde_json::from_slice(&bytes).context("invalid Grid response")?;
    Ok(result
        .get_mut("value")
        .filter(|v| v.is_object())
        .context("invalid Grid response")?
        .take())
}

// The task owns the release URL from the first moment a session exists.
// If the caller goes away during POST, finish reading its response to
// learn which slot to release. No other controller can release that slot.
pub(super) struct Lease {
    done: oneshot::Sender<()>,
    task: JoinHandle<Result<()>>,
}
impl Lease {
    async fn allocate(
        mut hub: Url,
        headers: HeaderMap,
        data: Bytes,
        limit: Duration,
    ) -> Result<(Self, Value)> {
        hub.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid Grid root"))?
            .pop_if_empty()
            .push("session");
        let (ready, wait) = oneshot::channel();
        let (done, finish) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut result = timeout(limit, exchange(&hub, &headers, Some(data)))
                .await
                .context("Grid allocation timed out")??;
            let id = result["sessionId"]
                .as_str()
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 512
                        && !matches!(*id, "." | "..")
                        && !id.contains(['/', '\\'])
                        && !id.chars().any(char::is_control)
                })
                .context("missing or invalid Grid session ID")?;
            hub.path_segments_mut()
                .map_err(|_| anyhow::anyhow!("invalid Grid root"))?
                .push(id);
            if ready.send(result["capabilities"].take()).is_ok() {
                let _ = finish.await;
            }
            timeout(Duration::from_secs(10), exchange(&hub, &headers, None))
                .await
                .context("Grid release timed out")??;
            Ok(())
        });
        match wait.await {
            Ok(caps) => Ok((Self { done, task }, caps)),
            Err(_) => {
                task.await??;
                bail!("Grid closed before allocation")
            }
        }
    }

    pub(super) async fn release(self) -> Result<()> {
        let _ = self.done.send(());
        self.task.await?
    }
}

fn root(text: &str) -> Result<Url> {
    let endpoint = Url::parse(text).context("invalid Grid root")?;
    cdp::validate(&endpoint)?;
    ensure!(
        matches!(endpoint.scheme(), "http" | "https") && endpoint.query().is_none(),
        "expected an HTTP(S) Grid root without query parameters"
    );
    Ok(endpoint)
}

fn endpoint(caps: &Value, hub: &Url, other: Option<&Url>) -> Result<(Url, bool)> {
    // A Grid 4 reverse proxy advertises its WebSocket. A legacy node
    // advertises the debugger discovery address instead. Never forward
    // hub authorization to an origin chosen by the allocation response.
    let endpoint = if let Some(raw) = caps["se:cdp"].as_str() {
        let url = Url::parse(raw).context("invalid Grid CDP socket")?;
        if cdp::check_socket(hub, &url).is_ok() {
            return Ok((url, true));
        }
        cdp::check_socket(
            other.context("Grid CDP socket changed origin. Set a trusted cdpOrigin")?,
            &url,
        )?;
        url
    } else {
        let raw = ["goog:chromeOptions", "ms:edgeOptions"]
            .iter()
            .find_map(|&key| {
                caps[key]["debuggerAddress"]
                    .as_str()
                    .or_else(|| caps[key].as_str())
            })
            .context("Grid did not supply a CDP endpoint")?;
        let url = if raw.contains("://") {
            root(raw)?
        } else {
            root(&format!("http://{raw}"))?
        };
        if url.origin() == hub.origin() {
            return Ok((url, true));
        }
        ensure!(
            other.is_some_and(|target| target.origin() == url.origin()),
            "Grid node requires a trusted cdpOrigin"
        );
        url
    };
    Ok((endpoint, false))
}

impl Browser {
    /// Launch an independent Chrome or Edge session on an authorized
    /// Selenium Grid. The returned browser owns the allocation but has
    /// no local process or shared filesystem. Await close to confirm
    /// release before shutting down the Tokio runtime.
    pub async fn launch_grid(grid: SeleniumGrid, options: Launch) -> Result<Self> {
        let hub = root(&grid.url)?;
        let other = grid.cdp_origin.as_deref().map(root).transpose()?;
        if let Some(origin) = &other {
            ensure!(origin.path() == "/", "cdpOrigin cannot specify a path");
        }
        let headers = cdp::headers(&grid.headers)?;
        let data = grid.payload(&options)?;
        let ms = options.timeout.unwrap_or(30_000);
        let launch = async move {
            // A cancelled caller need not wait for a late allocation.
            // The detached lease task still has a bounded response time.
            let grace = Duration::from_millis(if ms == 0 {
                300_000
            } else {
                ms.saturating_add(10_000)
            });
            let (lease, caps) = Lease::allocate(hub.clone(), headers, data, grace).await?;
            let connect = async {
                let (url, same) = endpoint(&caps, &hub, other.as_ref())?;
                let cdp = CdpOptions {
                    timeout: Duration::ZERO,
                    headers: if same {
                        grid.headers
                    } else {
                        Default::default()
                    },
                    artifacts: options.artifacts,
                    ..Default::default()
                };
                let mut browser = Self::connect_over_cdp(url.as_str(), cdp).await?;
                browser.wire.state(|s| s.engine = options.browser);
                if browser.selected.is_empty() {
                    browser.new_page(None).await?;
                }
                Ok::<_, anyhow::Error>(browser)
            };
            let mut browser = match connect.await {
                Ok(browser) => browser,
                Err(error) => {
                    lease
                        .release()
                        .await
                        .context("releasing unusable Grid session")?;
                    return Err(error);
                }
            };
            browser.grid = Some(Box::new(lease));
            browser.configure_launch_proxy(options.proxy).await?;
            Ok(browser)
        };
        if ms == 0 {
            return Box::pin(launch).await;
        }
        timeout(Duration::from_millis(ms), Box::pin(launch))
            .await
            .context("Grid browser launch timed out")?
    }
}
