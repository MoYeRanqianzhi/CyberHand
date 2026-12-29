//! Chromium can advertise one debugging endpoint through its profile,
//! or display an extension's explicit tab selection page. These forms
//! may name local paths, so only a trusted host can resolve them.
use crate::browser::Engine;
use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::path::PathBuf;
use url::Url;

/// Parsed local addressing information. Parsing never reads a profile
/// or starts a process. Validate the host's grants before doing either.
pub enum ChromiumAttachment {
    /// A bare channel is shorthand for `remote-debugging://<channel>`.
    Debugging {
        channel: Engine,
        user_data_dir: Option<PathBuf>,
    },
    /// An invitation may select a single profile within a data directory.
    Extension {
        channel: Engine,
        user_data_dir: Option<PathBuf>,
        executable_path: Option<PathBuf>,
        profile_directory: Option<String>,
    },
}

impl ChromiumAttachment {
    /// A network address returns None and must be handled by the host's
    /// normal CDP connection policy. A malformed local address is an error.
    pub fn parse(raw: &str) -> Result<Option<Self>> {
        let Some((_, authority)) = raw.split_once("://") else {
            return Ok(Some(Self::Debugging {
                channel: channel(raw)?,
                user_data_dir: None,
            }));
        };
        let mut url = Url::parse(raw)?;
        if !matches!(url.scheme(), "extension" | "remote-debugging") {
            return Ok(None);
        }
        super::validate(&url)?;
        ensure!(url.port().is_none(), "invalid browser URL");
        let channel = channel(url.host_str().context("missing browser channel")?)?;
        let mut user_data_dir = None;
        let mut executable_path = None;
        for (key, value) in url.query_pairs() {
            let path = PathBuf::from(value.as_ref());
            ensure!(path.is_absolute(), "expected an absolute browser path");
            let slot = match key.as_ref() {
                "userDataDir" => &mut user_data_dir,
                "executablePath" if url.scheme() == "extension" => &mut executable_path,
                _ => bail!("unexpected browser connection option"),
            };
            ensure!(
                slot.replace(path).is_none(),
                "duplicate browser connection option"
            );
        }
        // URL parsers normalize dot segments. Inspect the original single
        // component so a malformed name cannot silently select Default.
        let path = authority
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .split_once('/')
            .map_or("", |(_, name)| name);
        if url.scheme() == "remote-debugging" {
            ensure!(
                path.is_empty(),
                "remote debugging cannot select one profile"
            );
            return Ok(Some(Self::Debugging {
                channel,
                user_data_dir,
            }));
        }
        let profile_directory = if path.is_empty() {
            None
        } else {
            // Query decoding treats '+' as a space and '&' as a separator.
            // Escape both because they are literal in a path component.
            let encoded = path.replace('+', "%2B").replace('&', "%26");
            url.set_query(Some(&format!("name={encoded}")));
            let name = url
                .query_pairs()
                .next()
                .context("missing profile name")?
                .1
                .into_owned();
            ensure!(
                !matches!(name.as_str(), "." | "..")
                    && !name.contains(['/', '\\', ':'])
                    && !name.chars().any(char::is_control),
                "invalid browser profile directory"
            );
            Some(name)
        };
        Ok(Some(Self::Extension {
            channel,
            user_data_dir,
            executable_path,
            profile_directory,
        }))
    }
}

impl Engine {
    /// Resolve only the WebSocket explicitly published by this local
    /// channel in DevToolsActivePort. No port scanning or fallback.
    pub async fn debugging_endpoint(self, data: Option<PathBuf>) -> Result<String> {
        ensure!(self.family() == "chromium", "expected a Chromium channel");
        let root = match data {
            Some(dir) => dir,
            None => default_data(self)?,
        };
        ensure!(root.is_absolute(), "expected absolute browser profile root");
        debugging_address(root).await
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
    #[cfg(target_os = "macos")]
    let path = dirs::data_dir()
        .context("no Application Support directory")?
        .join(match engine {
            Engine::Chrome => "Google/Chrome",
            Engine::Msedge => "Microsoft Edge",
            Engine::ChromeBeta => "Google/Chrome Beta",
            Engine::ChromeDev => "Google/Chrome Dev",
            Engine::ChromeCanary => "Google/Chrome Canary",
            Engine::MsedgeBeta => "Microsoft Edge Beta",
            Engine::MsedgeDev => "Microsoft Edge Dev",
            Engine::MsedgeCanary => "Microsoft Edge Canary",
            _ => "Chromium",
        });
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
