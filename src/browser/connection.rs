//! Resolve a host-owned debugging endpoint or open the visible tab
//! consent UI. A refused CDP connection never falls back to a different
//! browser or opens an extension invitation in the user's default profile.
use super::{Access, Browser, Engine, Extension, profile::Profile};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{Approval, CdpOptions, Invitation};
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

/// Only trusted configuration supplies endpoints and handshake headers.
/// Do not include these fields in session descriptions or debug output.
#[derive(Clone, Default)]
pub(super) struct Connection {
    endpoint: Option<String>,
    headers: BTreeMap<String, String>,
}

impl Connection {
    pub(super) fn configured(settings: &Value) -> Result<Self> {
        let field = |name: &str| settings.get(name).or_else(|| settings["browser"].get(name));
        let settings = Self {
            endpoint: field("cdpEndpoint")
                .map(|v| {
                    v.as_str()
                        .context("expected a CDP endpoint")
                        .map(String::from)
                })
                .transpose()?,
            headers: field("cdpHeaders")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default(),
        };
        ensure!(
            settings.headers.is_empty() || settings.endpoint.is_some(),
            "cdpHeaders require a cdpEndpoint in the same preset"
        );
        Ok(settings)
    }
    fn resolve(
        &self,
        p: &Value,
        access: Access,
    ) -> Result<(Option<String>, BTreeMap<String, String>, bool)> {
        let supplied = p
            .get("cdp")
            .or_else(|| p.get("endpoint"))
            .or_else(|| p.get("endpointURL"))
            .map(|v| v.as_str().context("expected a browser endpoint"))
            .transpose()?;
        let direct = access == Access::Direct;
        // An explicit address can never redirect the preset's headers,
        // even when a direct CLI caller supplied both options by mistake.
        if let (Some(configured), Some(url)) = (&self.endpoint, supplied) {
            ensure!(
                configured == url,
                "a debugger URL must match the host's cdpEndpoint preset"
            );
        }
        let trusted = direct || self.endpoint.is_some();
        let url = supplied.or(self.endpoint.as_deref());
        ensure!(
            p["overCDP"] != true || url.is_some(),
            "supply a host CDP preset or an extension URL"
        );
        if !trusted && let Some(url) = url {
            ensure!(
                url.starts_with("extension://") && self.endpoint.is_none(),
                "a debugger URL must match the host's cdpEndpoint preset"
            );
        }
        let mut headers = self.headers.clone();
        if let Some(fields) = p.get("headers") {
            let extra: BTreeMap<String, String> = serde_json::from_value(fields.clone())?;
            for (name, value) in extra {
                if let Some(key) = headers
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case(&name))
                    .cloned()
                {
                    ensure!(direct, "a script cannot replace a configured CDP header");
                    headers.remove(&key);
                }
                headers.insert(name, value);
            }
        }
        Ok((url.map(str::to_owned), headers, trusted))
    }
}

fn channel(name: &str) -> Result<Engine> {
    match name {
        "chromium" => Ok(Engine::Chromium),
        "chrome" => Ok(Engine::Chrome),
        "msedge" | "edge" => Ok(Engine::Msedge),
        _ => bail!("expected chrome, msedge or chromium"),
    }
}

fn default_data(engine: Engine) -> Result<PathBuf> {
    #[cfg(windows)]
    let path = {
        let base =
            std::env::var_os("LOCALAPPDATA").context("no local application data directory")?;
        PathBuf::from(base).join(match engine {
            Engine::Chrome => "Google/Chrome/User Data",
            Engine::Msedge => "Microsoft/Edge/User Data",
            _ => "Chromium/User Data",
        })
    };
    #[cfg(target_os = "linux")]
    let path = {
        let setting = |key: &str| {
            std::env::var_os(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        if let Some(dir) = setting("CHROME_USER_DATA_DIR") {
            dir
        } else {
            let root = setting("CHROME_CONFIG_HOME")
                .or_else(|| setting("XDG_CONFIG_HOME"))
                .or_else(|| setting("HOME").map(|dir| dir.join(".config")))
                .context("no browser configuration directory")?;
            root.join(match engine {
                Engine::Chrome => "google-chrome",
                Engine::Msedge => "microsoft-edge",
                _ => "chromium",
            })
        }
    };
    ensure!(path.is_absolute(), "expected absolute browser profile root");
    Ok(path)
}

// Only an explicit host request may name a local debugging profile.
// Read the one browser-advertised port, never probe other endpoints.
async fn debugging_address(root: PathBuf) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let path = root.join("DevToolsActivePort");
    ensure!(
        tokio::fs::symlink_metadata(&path).await?.is_file(),
        "expected browser port file"
    );
    let mut text = String::new();
    tokio::fs::File::open(path)
        .await?
        .take(1025)
        .read_to_string(&mut text)
        .await?;
    ensure!(text.len() <= 1024, "invalid debugging endpoint");
    let mut lines = text.lines();
    let port = lines
        .next()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|v| *v != 0)
        .context("invalid debugging port")?;
    let path = lines.next().context("missing browser endpoint")?;
    ensure!(
        path.strip_prefix("/devtools/browser/")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
        "invalid browser endpoint"
    );
    Ok(format!("ws://127.0.0.1:{port}{path}"))
}

pub(super) async fn attach(
    profile: &Profile,
    label: &str,
    p: &Value,
    access: Access,
) -> Result<Browser> {
    let (endpoint, headers, trusted) = profile.connection.resolve(p, access)?;
    let mut engine = profile.launch.browser;
    ensure!(
        engine.family() == "chromium",
        "CDP and browser extensions require Chromium"
    );
    let mut extension: Extension =
        serde_json::from_value(p.get("extension").cloned().unwrap_or(json!("cyberhand")))?;
    let mut executable = profile.launch.executable.clone();
    let mut data = profile.launch.profile.clone();
    let mut directory = p["profileDirName"].as_str().unwrap_or("Default").to_owned();
    let mut limit = p["timeout"]
        .as_u64()
        .unwrap_or(
            if endpoint
                .as_ref()
                .is_some_and(|s| !s.starts_with("extension://"))
            {
                30_000
            } else {
                120_000
            },
        )
        .min(300_000);
    if limit == 0 {
        limit = 300_000
    }
    let timeout = Duration::from_millis(limit);
    if let Some(raw) = endpoint {
        let mut location = if raw.contains("://") {
            Url::parse(&raw)?
        } else {
            channel(&raw)?;
            Url::parse(&format!("remote-debugging://{raw}"))?
        };
        if matches!(location.scheme(), "extension" | "remote-debugging") {
            ensure!(
                location.username().is_empty()
                    && location.password().is_none()
                    && location.port().is_none()
                    && location.fragment().is_none(),
                "invalid browser URL"
            );
            engine = channel(location.host_str().context("missing browser channel")?)?;
            for (key, value) in location.query_pairs() {
                ensure!(
                    trusted,
                    "profile and executable paths require an explicit host preset"
                );
                let path = PathBuf::from(value.as_ref());
                ensure!(path.is_absolute(), "expected an absolute browser path");
                match key.as_ref() {
                    "userDataDir" => data = Some(path),
                    "executablePath" if location.scheme() == "extension" => executable = Some(path),
                    _ => bail!("unexpected browser connection option"),
                }
            }
            if location.scheme() == "remote-debugging" {
                ensure!(
                    trusted && matches!(location.path(), "" | "/"),
                    "expected a trusted browser channel"
                );
                let root = if let Some(dir) = data {
                    dir
                } else {
                    default_data(engine)?
                };
                let url = debugging_address(root).await?;
                let options = CdpOptions {
                    headers,
                    timeout,
                    is_local: profile.is_local.unwrap_or(true),
                    // A profile path establishes locality but does not
                    // by itself authorize redirecting default downloads.
                    no_defaults: profile.no_defaults || profile.is_local != Some(true),
                    artifacts: profile.launch.artifacts.clone(),
                };
                return Browser::connect_over_cdp(&url, options).await;
            }
            if p.get("extension").is_none() {
                extension = Extension::Playwright
            }
            let path = location.path().strip_prefix('/').unwrap_or(location.path());
            if !path.is_empty() {
                // Decode exactly one percent-encoded profile component.
                // Literal '+' characters are not spaces in URL paths.
                let encoded = path.replace('+', "%2B").replace('&', "%26");
                location.set_query(Some(&format!("name={encoded}")));
                directory = location
                    .query_pairs()
                    .next()
                    .context("missing profile name")?
                    .1
                    .into_owned();
                ensure!(
                    trusted || directory == "Default",
                    "profile selection requires a host preset"
                );
            }
        } else {
            ensure!(trusted, "a debugger URL must be supplied by the host");
            let options = CdpOptions {
                headers,
                timeout,
                is_local: profile.is_local.unwrap_or(false),
                no_defaults: profile.no_defaults,
                artifacts: profile.launch.artifacts.clone(),
            };
            return Browser::connect_over_cdp(&raw, options).await;
        }
    } else if engine == Engine::Chromium {
        engine = Engine::Chrome;
    }
    let mut options = Approval {
        name: label.into(),
        color: p["sessionColor"].as_str().map(String::from),
        no_tab_group: p["noTabGroup"] == true,
        background: p["background"] == true,
        close_tabs_on_disconnect: access == Access::Direct && p["closeTabsOnDisconnect"] == true,
        resume_group: access == Access::Direct && p["resumeSession"] == true,
    };
    for (name, value) in headers {
        match name
            .to_ascii_lowercase()
            .strip_prefix("x-playwright-extension-")
        {
            Some("tab-group") => options.no_tab_group = !value.parse::<bool>()?,
            Some("tab-group-color") => options.color = Some(value),
            Some("background") => options.background = value.parse()?,
            Some("client-name" | "tab-group-title") => options.name = format!("{label} · {value}"),
            Some("close-tabs-on-disconnect") if access == Access::Direct => {
                options.close_tabs_on_disconnect = value.parse()?
            }
            _ => bail!("unsupported extension option. The browser must approve sharing tabs"),
        }
    }
    let invitation = Invitation::new(extension, options).await?;
    invitation.open(engine, executable.as_deref(), &directory, data.as_deref())?;
    invitation
        .accept_with_artifacts(timeout, profile.launch.artifacts.clone())
        .await
}
