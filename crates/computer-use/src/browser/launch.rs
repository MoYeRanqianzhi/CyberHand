//! A profile is a directory of browser data, independent from a live
//! controller. Holding the lock before starting the browser also prevents
//! Chromium from forwarding our command into an older running instance.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};
use url::Url;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Chromium,
    Chrome,
    #[serde(alias = "edge")]
    Msedge,
}

impl Engine {
    /// Locate an installed target even in a standalone process with no
    /// PATH. Browser selection never downloads or installs an application.
    pub fn executable(self) -> Result<PathBuf> {
        #[cfg(windows)]
        let paths: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .flat_map(|root| {
                let root = PathBuf::from(root);
                let chrome = root.join("Google/Chrome/Application/chrome.exe");
                let edge = root.join("Microsoft/Edge/Application/msedge.exe");
                match self {
                    Self::Chromium => {
                        vec![root.join("Chromium/Application/chrome.exe"), chrome, edge]
                    }
                    Self::Chrome => vec![chrome],
                    Self::Msedge => vec![edge],
                }
            })
            .collect();
        #[cfg(target_os = "linux")]
        let paths: Vec<_> = {
            let chrome = PathBuf::from("/usr/bin/google-chrome");
            let edge = PathBuf::from("/usr/bin/microsoft-edge");
            match self {
                Self::Chromium => vec![
                    "/usr/bin/chromium".into(),
                    "/usr/bin/chromium-browser".into(),
                    chrome,
                    edge,
                ],
                Self::Chrome => vec![chrome, "/opt/google/chrome/chrome".into()],
                Self::Msedge => vec![edge, "/opt/microsoft/msedge/msedge".into()],
            }
        };
        paths
            .into_iter()
            .find(|path| path.is_absolute() && path.is_file())
            .with_context(|| {
                format!("no installed {self:?} browser found, provide an absolute executable path")
            })
    }
}

/// Settings provided by the embedding application. Never deserialize path
/// overrides from page content, a model tool request or an uploaded script.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Launch {
    pub browser: Engine,
    pub executable: Option<PathBuf>,
    pub profile: Option<PathBuf>,
    pub headed: bool,
    /// Enable the browser's experimental WebMCP API for this launch.
    pub webmcp: bool,
    pub proxy: Option<String>,
    pub extensions: Vec<PathBuf>,
}

pub(super) struct Process {
    pub child: Child,
    #[cfg(windows)]
    _job: crate::windows_job::Group,
    _lock: File,
    _temporary: Option<TempDir>,
}

// Browsers receive the user's desktop and OS settings, never the API keys
// or shell environment of the embedding agent.
pub(super) fn command(exe: &Path) -> Result<Command> {
    ensure!(
        exe.is_absolute() && exe.is_file(),
        "expected an absolute browser executable path"
    );
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    for key in [
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "SystemRoot",
        "TEMP",
        "TMP",
        "TMPDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_SESSION_TYPE",
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "PATH",
        "FONTCONFIG_PATH",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW, no inherited console.
    Ok(cmd)
}

impl Launch {
    pub(super) async fn start(&self) -> Result<(Process, String)> {
        let exe = match &self.executable {
            Some(exe) => exe.clone(),
            None => self.browser.executable()?,
        };
        let temporary = self
            .profile
            .is_none()
            .then(|| {
                tempfile::Builder::new()
                    .prefix("cyberhand-browser-")
                    .tempdir()
            })
            .transpose()?;
        let dir = self
            .profile
            .as_deref()
            .or_else(|| temporary.as_ref().map(TempDir::path))
            .unwrap();
        ensure!(dir.is_absolute(), "browser profile path must be absolute");
        fs::create_dir_all(dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("CyberHand.lock"))?;
        lock.try_lock()
            .context("browser profile in use by another controller")?;
        let endpoint = dir.join("DevToolsActivePort");
        let old = fs::read_to_string(&endpoint).ok();
        let mut cmd = command(&exe)?;
        cmd.arg(format!(
            "--user-data-dir={}",
            dir.to_str().context("browser profile must be UTF-8")?
        ))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-component-update",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--disable-default-apps",
            "--disable-popup-blocking",
        ]);
        if !self.headed {
            cmd.arg("--headless=new");
        }
        if self.webmcp {
            cmd.arg("--enable-features=WebMCP");
        }
        if let Some(proxy) = &self.proxy {
            let parsed = Url::parse(proxy)?;
            ensure!(
                matches!(parsed.scheme(), "http" | "https" | "socks4" | "socks5")
                    && parsed.has_host()
                    && parsed.username().is_empty()
                    && parsed.password().is_none(),
                "invalid proxy URL"
            );
            cmd.arg(format!("--proxy-server={proxy}"));
        }
        if !self.extensions.is_empty() {
            let mut paths = Vec::new();
            for path in &self.extensions {
                ensure!(
                    path.is_absolute() && path.join("manifest.json").is_file(),
                    "invalid browser extension path"
                );
                let path = path.to_str().context("extension path must be UTF-8")?;
                ensure!(!path.contains(','), "extension path contains comma");
                paths.push(path);
            }
            cmd.arg(format!("--load-extension={}", paths.join(",")));
        }
        // Only an explicitly launched browser belongs to the host.
        // Opening the extension approval UI in an existing user profile
        // uses an independent command and does not transfer ownership.
        #[cfg(windows)]
        crate::windows_job::prepare(&mut cmd);
        let child = cmd
            .arg("about:blank")
            .kill_on_drop(true)
            .spawn()
            .context("launching browser")?;
        let mut process = Process {
            #[cfg(windows)]
            _job: crate::windows_job::Group::attach(&child)
                .context("tracking browser process tree")?,
            child,
            _lock: lock,
            _temporary: temporary,
        };
        let url = timeout(Duration::from_secs(20), async {
            loop {
                if let Some(status) = process.child.try_wait()? {
                    bail!("browser exited before startup ({status}). Check whether the profile is already open");
                }
                // A persisted profile can contain a stale port. Only use
                // a fresh endpoint and never honor a hostname in the file.
                if let Ok(value) = fs::read_to_string(&endpoint)
                    && Some(&value) != old.as_ref()
                    && let Some((port,path)) = value.split_once('\n')
                    && let Ok(port) = port.trim().parse::<u16>()
                    && path.trim().starts_with("/devtools/browser/")
                    && uuid::Uuid::parse_str(&path.trim()["/devtools/browser/".len()..]).is_ok()
                {
                    return Ok::<_,anyhow::Error>(format!("ws://127.0.0.1:{port}{}",path.trim()));
                }
                sleep(Duration::from_millis(20)).await;
            }
        }).await.context("browser did not publish its debugging endpoint")??;
        Ok((process, url))
    }
}
