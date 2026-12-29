//! Resolve a host-owned debugging endpoint or open the visible tab
//! consent UI. A refused CDP connection never falls back to a different
//! browser or opens an extension invitation in the user's default profile.
use super::{Access, Browser, Engine, Extension, profile::Profile};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{
    Approval, CdpOptions, ConnectOptions, Invitation, PlaywrightBrowser,
};
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

// A default remote connection is a host grant, never a set of fields
// supplied by a browser script. Keep connection options out of responses
// and do not forward them to a different named preset.
pub(super) struct Remote {
    pub connection: Connection,
    pub mode: Transport,
    pub timeout: Option<u64>,
}

pub(super) enum Transport {
    Playwright {
        isolated: bool,
    },
    Cdp,
    Extension {
        kind: Extension,
        directory: Option<String>,
        approval: Approval,
    },
}

impl Remote {
    // A dedicated server usually has no contexts. Create an unnamed
    // private context so subsequent page and context calls agree on
    // their default destination. Existing shared contexts stay intact.
    pub async fn initialize(
        &self,
        browser: &mut super::Session,
        profile: &Profile,
        navigation: Option<Value>,
    ) -> Result<()> {
        if let super::Session::Playwright(client) = browser {
            if client.contexts().is_empty() {
                client
                    .new_default_context(&profile.context_options())
                    .await?;
            } else {
                ensure!(
                    !matches!(self.mode, Transport::Playwright { isolated: true }),
                    "isolated connections require a server without shared contexts"
                );
            }
        }
        if browser.selected().is_empty() {
            browser.execute(json!({"action":"tab-new"})).await?;
        }
        for code in profile.scripts.iter() {
            browser
                .execute(json!({"action":"add-init-script","contextWide":true,"code":code}))
                .await?;
        }
        if let Some(mut p) = navigation {
            profile.resolve_url(&mut p)?;
            browser.execute(p).await?;
        }
        Ok(())
    }

    pub fn prepare(&self, p: &mut Value) -> Result<()> {
        for key in [
            "headers",
            "cdp",
            "endpoint",
            "endpointURL",
            "wsEndpoint",
            "wsHeaders",
            "exposeNetwork",
            "launchOptions",
            "extension",
            "profileKey",
            "binding",
            "profileDirName",
        ] {
            ensure!(
                p.get(key).is_none(),
                "cannot override a host connection with {key}"
            );
        }
        if let Some(ms) = self.timeout {
            p["timeout"] = json!(ms);
        } else {
            // An action or navigation deadline is not a handshake timeout.
            p.as_object_mut().unwrap().remove("timeout");
        }
        if matches!(self.mode, Transport::Playwright { .. }) {
            p["action"] = json!("connect");
        } else {
            p["action"] = json!("attach");
            // Never reconfigure an existing profile as a new browser.
            p["noDefaults"] = json!(true);
        }
        Ok(())
    }
}

/// Only trusted configuration supplies endpoints and handshake headers.
/// Do not include these fields in session descriptions or debug output.
#[derive(Clone, Default)]
pub(super) struct Connection {
    endpoint: Option<String>,
    headers: BTreeMap<String, String>,
    allow_client_certificates: bool,
    expose_network: Option<String>,
    launch_options: Option<Value>,
}

impl Connection {
    // With no debugger address, these names are invitation options.
    // Never send an arbitrary HTTP header to the extension page.
    pub(super) fn invitation(headers: BTreeMap<String, String>) -> Result<Self> {
        ensure!(
            headers
                .keys()
                .all(|k| k.starts_with("x-playwright-extension-")),
            "only extension options can accompany an invitation"
        );
        Ok(Self {
            headers,
            ..Default::default()
        })
    }
    pub(super) fn configured(settings: &Value, playwright: bool) -> Result<Self> {
        let field = |name: &str| settings.get(name).or_else(|| settings["browser"].get(name));
        // A debugger and a Playwright server speak different protocols.
        // In particular their handshake credentials are not interchangeable.
        let (address, headers) = if playwright {
            ("wsEndpoint", "wsHeaders")
        } else {
            ("cdpEndpoint", "cdpHeaders")
        };
        let settings = Self {
            // Local launchOptions may contain host paths. Only this
            // dedicated, endpoint-bound field is for the remote host.
            launch_options: if playwright {
                field("wsLaunchOptions").cloned()
            } else {
                None
            },
            expose_network: if playwright {
                field("exposeNetwork")
                    .map(|v| {
                        v.as_str()
                            .context("expected exposeNetwork pattern")
                            .map(str::to_owned)
                    })
                    .transpose()?
                    .filter(|s| !s.is_empty())
            } else {
                None
            },
            allow_client_certificates: playwright
                && field("allowClientCertificates")
                    .map(|v| {
                        v.as_bool()
                            .context("allowClientCertificates must be boolean")
                    })
                    .transpose()?
                    .unwrap_or_default(),
            endpoint: field(address)
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.is_empty())
                        .context("expected a browser endpoint")
                        .map(String::from)
                })
                .transpose()?,
            headers: field(headers)
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?
                .unwrap_or_default(),
        };
        ensure!(
            (settings.headers.is_empty()
                && !settings.allow_client_certificates
                && settings.launch_options.is_none()
                && settings.expose_network.is_none())
                || settings.endpoint.is_some(),
            "{headers} and server grants require a {address} in the same preset"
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

impl super::Pool {
    // Resolve the grant before making any network or named-pipe request.
    // A script cannot reuse another run's published endpoint, even if the
    // controller is the same and it learned the entire address.
    pub(super) async fn connect_playwright(
        &self,
        owner: &super::Controller,
        profile: &Profile,
        p: &Value,
        access: Access,
    ) -> Result<PlaywrightBrowser> {
        let config = &profile.connection;
        let supplied = p
            .get("wsEndpoint")
            .map(|v| v.as_str().context("expected wsEndpoint"))
            .transpose()?;
        let endpoint = config
            .endpoint
            .as_deref()
            .or(supplied)
            .context("provide a Playwright server preset or wsEndpoint")?;
        ensure!(
            supplied.is_none_or(|v| v == endpoint),
            "address must match the preset's wsEndpoint"
        );
        ensure!(
            p.get("url").is_none(),
            "navigate after connecting to a browser context"
        );
        // Only a direct operator can introduce new network exposure.
        // Scripts can opt out or repeat the host's endpoint-bound grant.
        let supplied_network = p
            .get("exposeNetwork")
            .map(|v| v.as_str().context("expected exposeNetwork pattern"))
            .transpose()?;
        ensure!(
            access == Access::Direct
                || supplied_network
                    .is_none_or(|s| s.is_empty() || Some(s) == config.expose_network.as_deref()),
            "exposeNetwork requires the same grant in a trusted wsEndpoint preset"
        );
        let expose_network = supplied_network
            .or(config.expose_network.as_deref())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let launch = p.get("launchOptions").or(config.launch_options.as_ref());
        if access != Access::Direct
            && let Some(requested) = p.get("launchOptions")
        {
            let safe = requested.as_object().is_some_and(|options| {
                options.keys().all(|key| {
                    matches!(key.as_str(), "headless" | "channel" | "timeout" | "slowMo")
                })
            });
            ensure!(
                Some(requested) == config.launch_options.as_ref()
                    || config.launch_options.is_none() && safe,
                "launchOptions require a matching wsLaunchOptions grant in the endpoint preset"
            );
        }
        let launch_options = launch
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .context("invalid remote launch options")?;
        let mut headers = config.headers.clone();
        if access == Access::Direct {
            if let Some(fields) = p.get("headers") {
                for (key, value) in
                    serde_json::from_value::<BTreeMap<String, String>>(fields.clone())?
                {
                    headers.retain(|n, _| !n.eq_ignore_ascii_case(&key));
                    headers.insert(key, value);
                }
            }
        } else {
            ensure!(
                p.get("headers").is_none() && p.get("wsHeaders").is_none(),
                "Playwright headers require a host preset"
            );
            if config.endpoint.is_none() {
                let granted = self.0.borrow().iter().any(|((key, _), slot)| {
                    key == &owner.key
                        && slot.state.try_lock().is_ok_and(|s| {
                            s.as_ref().is_some_and(|i| {
                                i.browser.is_bound()
                                    && i.binding.as_ref().is_some_and(|b| b.permits(endpoint, p))
                            })
                        })
                });
                ensure!(
                    granted,
                    "use a trusted wsEndpoint preset or a server published in this run"
                );
            }
        }
        let ms = p
            .get("timeout")
            .map(|v| v.as_u64().context("invalid connection timeout"))
            .transpose()?
            .unwrap_or(30000);
        let timeout = Duration::from_millis(if ms == 0 { 300_000 } else { ms.min(300_000) });
        Browser::connect_playwright(
            endpoint,
            ConnectOptions {
                browser: profile.launch.browser,
                launch_options,
                headers,
                timeout,
                slow_mo: profile.slow_mo,
                allow_client_certificates: config.allow_client_certificates,
                expose_network,
            },
        )
        .await
    }
}

fn channel(name: &str) -> Result<Engine> {
    let channel: Engine =
        serde_json::from_value(json!(name)).context("expected a Chromium channel")?;
    ensure!(
        channel.family() == "chromium",
        "expected a Chromium channel"
    );
    Ok(channel)
}

fn default_data(engine: Engine) -> Result<PathBuf> {
    #[cfg(windows)]
    let path = {
        let base =
            std::env::var_os("LOCALAPPDATA").context("no local application data directory")?;
        PathBuf::from(base).join(match engine {
            Engine::Chrome => "Google/Chrome/User Data",
            Engine::Msedge => "Microsoft/Edge/User Data",
            Engine::ChromeBeta => "Google/Chrome Beta/User Data",
            Engine::ChromeDev => "Google/Chrome Dev/User Data",
            Engine::ChromeCanary => "Google/Chrome SxS/User Data",
            Engine::MsedgeBeta => "Microsoft/Edge Beta/User Data",
            Engine::MsedgeDev => "Microsoft/Edge Dev/User Data",
            Engine::MsedgeCanary => "Microsoft/Edge SxS/User Data",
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
                Engine::ChromeBeta => "google-chrome-beta",
                Engine::ChromeDev => "google-chrome-unstable",
                Engine::ChromeCanary => "google-chrome-canary",
                Engine::MsedgeBeta => "microsoft-edge-beta",
                Engine::MsedgeDev => "microsoft-edge-dev",
                Engine::MsedgeCanary => "microsoft-edge-canary",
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
    remote: Option<&Remote>,
    p: &Value,
    access: Access,
) -> Result<Browser> {
    let (endpoint, headers, trusted) = profile.connection.resolve(p, access)?;
    let mut engine = profile.launch.browser;

    let mut extension: Extension =
        serde_json::from_value(p.get("extension").cloned().unwrap_or(json!("cyberhand")))?;
    let granted = match remote.map(|r| &r.mode) {
        Some(Transport::Extension {
            kind,
            directory,
            approval,
        }) => {
            extension = *kind;
            Some((directory, approval))
        }
        _ => None,
    };
    let mut executable = profile.launch.executable.clone();
    let mut data = profile.launch.profile.clone();
    let mut directory = granted
        .and_then(|(dir, _)| dir.as_deref())
        .or_else(|| p["profileDirName"].as_str())
        .unwrap_or("Default")
        .to_owned();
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
    if engine == Engine::WebKit {
        ensure!(
            trusted && p.get("extension").is_none() && granted.is_none(),
            "use a Web Inspector endpoint supplied by the host"
        );
        let endpoint = endpoint.context("WebKit requires a Web Inspector endpoint")?;
        let options = CdpOptions {
            is_local: profile.is_local.unwrap_or(false),
            headers,
            timeout,
            artifacts: profile.launch.artifacts.clone(),
            ..Default::default()
        };
        return Browser::connect_webkit(&endpoint, options).await;
    }
    ensure!(
        engine.family() == "chromium",
        "CDP and browser extensions require Chromium"
    );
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
            if p.get("extension").is_none() && granted.is_none() {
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
    let mut title = None;
    if let Some((_, approval)) = granted {
        // A stable group title is independent of the per-peer label
        // shown on the consent page, including after a server restart.
        if approval.resume_group {
            title = Some(super::session_name(p)?.to_owned());
        }
        options = approval.clone();
        options.name = label.into();
    }
    for (name, value) in headers {
        match name
            .to_ascii_lowercase()
            .strip_prefix("x-playwright-extension-")
        {
            Some("tab-group") => options.no_tab_group = !value.parse::<bool>()?,
            Some("tab-group-color") => options.color = Some(value),
            Some("background") => options.background = value.parse()?,
            Some("tab-group-title") if access == Access::Direct || granted.is_some() => {
                title = Some(value)
            }
            Some("client-name" | "tab-group-title") => options.name = format!("{label} · {value}"),
            Some("resume-session") if access == Access::Direct || granted.is_some() => {
                options.resume_group = value.parse()?
            }
            Some("close-tabs-on-disconnect") if access == Access::Direct || granted.is_some() => {
                options.close_tabs_on_disconnect = value.parse()?
            }
            _ => bail!("unsupported extension option. The browser must approve sharing tabs"),
        }
    }
    let invitation = Invitation::for_group(extension, options, title.as_deref()).await?;
    invitation.open(engine, executable.as_deref(), &directory, data.as_deref())?;
    invitation
        .accept_with_artifacts(timeout, profile.launch.artifacts.clone())
        .await
}
