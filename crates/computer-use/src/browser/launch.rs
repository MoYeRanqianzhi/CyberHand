//! A profile is a directory of browser data, independent from a live
//! controller. Holding the lock before starting the browser also prevents
//! Chromium from forwarding our command into an older running instance.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Chromium,
    Chrome,
    #[serde(alias = "edge")]
    Msedge,
    #[serde(rename = "chrome-beta")]
    ChromeBeta,
    #[serde(rename = "chrome-dev")]
    ChromeDev,
    #[serde(rename = "chrome-canary")]
    ChromeCanary,
    #[serde(rename = "msedge-beta")]
    MsedgeBeta,
    #[serde(rename = "msedge-dev")]
    MsedgeDev,
    #[serde(rename = "msedge-canary")]
    MsedgeCanary,
    /// A Firefox build exposing the Juggler protocol.
    Firefox,
    /// The WebKit MiniBrowser or Windows WebKit inspector shell.
    WebKit,
}

/// Browser applications available as independent archives. The headless
/// shell speaks CDP but cannot display an approval window or a review.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserPackage {
    Chromium,
    ChromiumHeadlessShell,
    Firefox,
    #[serde(rename = "webkit")]
    WebKit,
}

impl BrowserPackage {
    /// Hold this file in the package directory exclusively before removing
    /// managed builds. Launches share the lock until their processes exit.
    pub const INSTALLATION_LOCK: &'static str = ".cyberhand-targets.lock";

    /// Stable name for package directories and the installation receipt.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::ChromiumHeadlessShell => "chromium-headless-shell",
            Self::Firefox => "firefox",
            Self::WebKit => "webkit",
        }
    }

    /// Each platform supplies a real browser executable. In particular
    /// WebKit's shell script is not required to start MiniBrowser.
    pub fn relative_executable(self, headed: bool) -> Option<&'static str> {
        match self {
            Self::ChromiumHeadlessShell if headed => None,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            Self::Chromium => Some(
                "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            ),
            #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
            Self::Chromium => Some(
                "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            ),
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            Self::ChromiumHeadlessShell => {
                Some("chrome-headless-shell-mac-arm64/chrome-headless-shell")
            }
            #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
            Self::ChromiumHeadlessShell => {
                Some("chrome-headless-shell-mac-x64/chrome-headless-shell")
            }
            #[cfg(target_os = "macos")]
            Self::Firefox => Some("firefox/Nightly.app/Contents/MacOS/firefox"),
            #[cfg(target_os = "macos")]
            Self::WebKit => Some("Playwright.app/Contents/MacOS/Playwright"),
            #[cfg(windows)]
            Self::Chromium => Some("chrome-win64/chrome.exe"),
            #[cfg(windows)]
            Self::ChromiumHeadlessShell => {
                Some("chrome-headless-shell-win64/chrome-headless-shell.exe")
            }
            #[cfg(windows)]
            Self::Firefox => Some("firefox/firefox.exe"),
            #[cfg(windows)]
            Self::WebKit => Some("Playwright.exe"),
            #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
            Self::Chromium => Some("chrome-linux-arm64/chrome"),
            #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
            Self::ChromiumHeadlessShell => {
                Some("chrome-headless-shell-linux-arm64/chrome-headless-shell")
            }
            #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
            Self::Chromium => Some("chrome-linux64/chrome"),
            #[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
            Self::ChromiumHeadlessShell => {
                Some("chrome-headless-shell-linux64/chrome-headless-shell")
            }
            #[cfg(target_os = "linux")]
            Self::Firefox => Some("firefox/firefox"),
            #[cfg(target_os = "linux")]
            Self::WebKit => Some(if headed {
                "minibrowser-gtk/bin/MiniBrowser"
            } else {
                "minibrowser-wpe/bin/MiniBrowser"
            }),
        }
    }

    /// Locate an explicitly provisioned version. The selection file can
    /// only name one immutable generation directly below this package.
    pub fn installed(self, home: &Path, headed: bool) -> Option<PathBuf> {
        let dir = home.join("browser/targets").join(self.name());
        let mut current = [0; 32];
        std::io::Read::read_exact(&mut File::open(dir.join("current")).ok()?, &mut current).ok()?;
        if !current.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let path = dir
            .join(std::str::from_utf8(&current).ok()?)
            .join(self.relative_executable(headed)?);
        let path = std::path::absolute(path).ok()?;
        path.is_file().then_some(path)
    }

    /// Locate the highest revision in the user's existing Playwright
    /// browser cache. Browsers installed elsewhere are never modified.
    pub fn cached(self, headed: bool) -> Option<PathBuf> {
        let relative = self.relative_executable(headed)?;
        #[cfg(windows)]
        let cache = env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(target_os = "linux")]
        let cache = env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
        #[cfg(target_os = "macos")]
        let cache = dirs::cache_dir();
        let root = env::var_os("PLAYWRIGHT_BROWSERS_PATH")
            .map(PathBuf::from)
            .or_else(|| cache.map(|p| p.join("ms-playwright")))?;
        if !root.is_absolute() {
            return None;
        }
        let prefix = match self {
            Self::ChromiumHeadlessShell => "chromium_headless_shell",
            _ => self.name(),
        };
        fs::read_dir(root)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let (browser, revision) = name.to_str()?.rsplit_once('-')?;
                if browser != prefix && browser != self.name() {
                    return None;
                }
                let path = entry.path().join(relative);
                path.is_file()
                    .then_some((revision.parse::<u32>().ok()?, path))
            })
            .max_by_key(|(n, _)| *n)
            .map(|(_, path)| path)
    }
}

impl Engine {
    /// Browser engine family used for protocol capabilities and traces.
    pub fn family(self) -> &'static str {
        match self {
            Self::Firefox => "firefox",
            Self::WebKit => "webkit",
            _ => "chromium",
        }
    }
    pub(super) fn inspector(self) -> bool {
        matches!(self, Self::Firefox | Self::WebKit)
    }

    fn cached_executable(self, headed: bool) -> Option<PathBuf> {
        use BrowserPackage as Package;
        let packages: &[Package] = match self {
            Self::Firefox => &[Package::Firefox],
            Self::WebKit => &[Package::WebKit],
            Self::Chromium if !headed => &[Package::Chromium, Package::ChromiumHeadlessShell],
            Self::Chromium => &[Package::Chromium],
            _ => return None,
        };
        let home = env::var_os("CYBERHAND_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::home_dir().map(|p| p.join(".cyberhand")));
        home.and_then(|home| packages.iter().find_map(|p| p.installed(&home, headed)))
            .or_else(|| packages.iter().find_map(|p| p.cached(headed)))
    }

    /// Locate an installed target even in a standalone process with no
    /// PATH. Browser selection never downloads or installs an application.
    pub fn executable(self) -> Result<PathBuf> {
        self.executable_for(false)
    }

    /// Find a target compatible with the requested window mode.
    pub fn executable_for(self, headed: bool) -> Result<PathBuf> {
        if let Some(path) = self.cached_executable(headed) {
            return Ok(path);
        }
        if self.inspector() {
            bail!("no installed {self:?} inspector build, provide an absolute executable path")
        }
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
                    Self::ChromeBeta => {
                        vec![root.join("Google/Chrome Beta/Application/chrome.exe")]
                    }
                    Self::ChromeDev => vec![root.join("Google/Chrome Dev/Application/chrome.exe")],
                    Self::ChromeCanary => {
                        vec![root.join("Google/Chrome SxS/Application/chrome.exe")]
                    }
                    Self::MsedgeBeta => {
                        vec![root.join("Microsoft/Edge Beta/Application/msedge.exe")]
                    }
                    Self::MsedgeDev => vec![root.join("Microsoft/Edge Dev/Application/msedge.exe")],
                    Self::MsedgeCanary => {
                        vec![root.join("Microsoft/Edge SxS/Application/msedge.exe")]
                    }
                    Self::Firefox | Self::WebKit => vec![],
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
                Self::ChromeBeta => vec!["/opt/google/chrome-beta/chrome".into()],
                Self::ChromeDev => vec!["/opt/google/chrome-unstable/chrome".into()],
                Self::ChromeCanary => vec!["/opt/google/chrome-canary/chrome".into()],
                Self::MsedgeBeta => vec!["/opt/microsoft/msedge-beta/msedge".into()],
                Self::MsedgeDev => vec!["/opt/microsoft/msedge-dev/msedge".into()],
                Self::MsedgeCanary => vec![],
                Self::Firefox | Self::WebKit => vec![],
            }
        };
        #[cfg(target_os = "macos")]
        let paths: Vec<_> = {
            // Launch the actual bundle executable so that the browser
            // process retains its private pipe endpoints and profile.
            let apps: &[&str] = match self {
                Self::Chromium => &["Chromium", "Google Chrome", "Microsoft Edge"],
                Self::Chrome => &["Google Chrome"],
                Self::ChromeBeta => &["Google Chrome Beta"],
                Self::ChromeDev => &["Google Chrome Dev"],
                Self::ChromeCanary => &["Google Chrome Canary"],
                Self::Msedge => &["Microsoft Edge"],
                Self::MsedgeBeta => &["Microsoft Edge Beta"],
                Self::MsedgeDev => &["Microsoft Edge Dev"],
                Self::MsedgeCanary => &["Microsoft Edge Canary"],
                Self::Firefox | Self::WebKit => &[],
            };
            [
                Some(PathBuf::from("/Applications")),
                dirs::home_dir().map(|p| p.join("Applications")),
            ]
            .into_iter()
            .flatten()
            .flat_map(|root| {
                apps.iter()
                    .map(move |name| root.join(format!("{name}.app/Contents/MacOS/{name}")))
            })
            .collect()
        };
        paths
            .into_iter()
            .find(|path| path.is_absolute() && path.is_file())
            .with_context(|| {
                format!("no installed {self:?} browser found, provide an absolute executable path")
            })
    }
}

/// Output directories chosen by the embedding host. Each download
/// context receives a separate temporary subdirectory. Saved movies,
/// trace resources and explicit exports outlive the connection.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ArtifactDirectories {
    pub root: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
    pub traces: Option<PathBuf>,
}

/// A native engine preference. Firefox stores signed 32-bit integers.
/// WebKit also accepts fractional numbers. A preference is always one
/// scalar, never an object, a list or a command-line fragment.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum BrowserPreference {
    Flag(bool),
    Integer(i32),
    Decimal(f64),
    Text(String),
}

/// Optional engine switches to omit. Protocol endpoints, profile
/// ownership and explicit host settings are never optional defaults.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum IgnoreDefaultArgs {
    All(bool),
    List(Vec<String>),
}

impl IgnoreDefaultArgs {
    fn includes(&self, argument: &str) -> bool {
        match self {
            Self::All(enabled) => *enabled,
            Self::List(items) => items.iter().any(|value| value == argument),
        }
    }
}

/// Settings provided by the embedding application. Never deserialize path
/// or preference overrides from page content, a model tool request or an
/// uploaded script. Preferences can affect proxies, files and permissions.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Launch {
    pub browser: Engine,
    pub executable: Option<PathBuf>,
    /// Extra arguments from the embedding host. Each is a single
    /// argument to the executable and is never interpreted by a shell.
    pub args: Vec<String>,
    /// Explicit additions to the minimal OS and desktop environment.
    pub env: BTreeMap<String, String>,
    pub ignore_default_args: Option<IgnoreDefaultArgs>,
    /// Total startup budget in milliseconds. Zero disables this budget.
    /// Individual protocol operations retain their own deadlines.
    pub timeout: Option<u64>,
    pub profile: Option<PathBuf>,
    pub headed: bool,
    /// Keep Chromium's process sandbox unless a trusted embedding host
    /// explicitly requests otherwise. Unset preserves the browser default.
    pub chromium_sandbox: Option<bool>,
    /// Enable the browser's experimental WebMCP API for this launch.
    pub webmcp: bool,
    /// Firefox applies these through Juggler before the first page.
    /// User preferences can persist in a caller-supplied profile.
    pub firefox_user_prefs: BTreeMap<String, BrowserPreference>,
    /// Passed as one serialized object to each WebKit shell, including
    /// any private processes used to isolate proxy configurations.
    pub webkit_settings: BTreeMap<String, BrowserPreference>,
    /// Applied to the initial profile and inherited by new contexts.
    pub proxy: Option<super::Proxy>,
    /// HTTP(S) rules inherited by owned pages, new contexts, and
    /// requests issued through their shared API request clients.
    pub origin_policy: Option<super::OriginPolicy>,
    /// Permit explicit navigation to local file URLs. This is a broad
    /// host grant, independent of uploads or any workspace directory.
    pub allow_file_navigation: bool,
    pub extensions: Vec<PathBuf>,
    pub artifacts: ArtifactDirectories,
}

// Environment values and command-line switches can contain private
// configuration. A debug dump only identifies the effective launch mode.
impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("browser", &self.browser)
            .field("headed", &self.headed)
            .field("persistent", &self.profile.is_some())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

pub(super) enum Leader {
    Standard {
        child: Box<Child>,
        #[cfg(windows)]
        _job: crate::windows_job::Group,
    },
    #[cfg(windows)]
    Native {
        process: std::os::windows::io::OwnedHandle,
        _job: crate::windows_job::Group,
    },
}

impl Leader {
    pub(super) fn id(&self) -> Option<u32> {
        match self {
            Self::Standard { child, .. } => child.id(),
            #[cfg(windows)]
            Self::Native { process, .. } => {
                use std::os::windows::io::AsRawHandle;
                // SAFETY: the owned process handle outlives this query.
                let id = unsafe {
                    windows_sys::Win32::System::Threading::GetProcessId(process.as_raw_handle())
                };
                (id != 0).then_some(id)
            }
        }
    }

    pub(super) fn spawn(cmd: &mut Command) -> Result<Self> {
        #[cfg(windows)]
        crate::windows_job::prepare(cmd);
        let child = cmd
            .kill_on_drop(true)
            .spawn()
            .context("launching browser")?;
        Ok(Self::Standard {
            #[cfg(windows)]
            _job: crate::windows_job::Group::attach(&child)
                .context("tracking browser process tree")?,
            child: Box::new(child),
        })
    }

    // Only an owning server can request an immediate exit. Always act
    // on the original process handle so PID recycling is irrelevant.
    pub(super) async fn kill(&mut self) -> Result<()> {
        match self {
            Self::Standard { child, .. } => child.start_kill()?,
            #[cfg(windows)]
            Self::Native { process, .. } => {
                use std::os::windows::io::AsRawHandle;
                use windows_sys::Win32::System::Threading::{
                    TerminateProcess, WaitForSingleObject,
                };
                // SAFETY: this is the live, exclusively owned child handle.
                unsafe {
                    if TerminateProcess(process.as_raw_handle(), 1) == 0 {
                        let error = std::io::Error::last_os_error();
                        if WaitForSingleObject(process.as_raw_handle(), 0)
                            != windows_sys::Win32::Foundation::WAIT_OBJECT_0
                        {
                            return Err(error.into());
                        }
                    }
                }
            }
        }
        self.wait().await
    }

    pub(super) async fn wait(&mut self) -> Result<()> {
        match self {
            Self::Standard { child, .. } => {
                child.wait().await?;
            }
            #[cfg(windows)]
            Self::Native { process, .. } => {
                use std::os::windows::io::AsRawHandle;
                use windows_sys::Win32::{
                    Foundation::WAIT_OBJECT_0,
                    System::Threading::{INFINITE, WaitForSingleObject},
                };
                let process = process.try_clone()?;
                // SAFETY: the worker owns only a duplicate of the process
                // handle. The job still drops if the outer wait is cancelled.
                tokio::task::spawn_blocking(move || unsafe {
                    if WaitForSingleObject(process.as_raw_handle(), INFINITE) == WAIT_OBJECT_0 {
                        Ok(())
                    } else {
                        Err(std::io::Error::last_os_error())
                    }
                })
                .await??;
            }
        }
        Ok(())
    }
}

pub(super) enum Endpoint {
    WebSocket(String),
    Pipe(super::pipe::Pipe),
}

pub(super) struct Process {
    pub leader: Leader,
    _lock: File,
    _package: Option<File>,
    pub(super) temporary: Option<TempDir>,
}

// Explicit executable paths can refer to older installed revisions too.
// Hold the same package reservation for all of them. A cache or system
// installation has no such file and never needs a writable directory.
fn package_lease(executable: &Path) -> Result<Option<File>> {
    for generation in executable.ancestors().skip(1).take(3) {
        let Some(id) = generation.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Some(package) = generation.parent().filter(|dir| {
            dir.parent()
                .is_some_and(|root| root.ends_with("browser/targets"))
        }) else {
            continue;
        };
        let lock = match File::open(package.join(BrowserPackage::INSTALLATION_LOCK)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        lock.try_lock_shared()
            .context("browser package is being uninstalled")?;
        ensure!(
            executable.is_file(),
            "browser package was uninstalled during launch"
        );
        return Ok(Some(lock));
    }
    Ok(None)
}

// Reserve a profile before the first process starts. App runtimes and
// regular browsers use the same exclusive ownership and cleanup rules.
fn reserve(profile: Option<&Path>) -> Result<(Option<TempDir>, File)> {
    let temporary = profile
        .is_none()
        .then(|| {
            tempfile::Builder::new()
                .prefix("cyberhand-browser-")
                .tempdir()
        })
        .transpose()?;
    let dir = profile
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
    Ok((temporary, lock))
}

impl Process {
    pub(super) fn electron(
        options: &super::ElectronLaunch,
    ) -> Result<(Self, tokio::process::ChildStderr)> {
        let (temporary, lock) = reserve(None)?;
        let dir = temporary.as_ref().unwrap().path();
        let mut cmd = command(&options.executable_path)?;
        // Both inspector endpoints belong to this child. A command-line
        // switch supplied after the application path could override one.
        for arg in &options.args {
            let key = arg
                .split('=')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            ensure!(
                !key.starts_with("--inspect")
                    && !key.starts_with("--remote-debugging")
                    && !matches!(
                        key.as_str(),
                        "--user-data-dir" | "--profile-directory" | "--debug" | "--debug-brk"
                    ),
                "Electron owns its profile and debugging switches"
            );
        }
        cmd.arg("--inspect=0").arg("--remote-debugging-port=0");
        let mut path = std::ffi::OsString::from("--user-data-dir=");
        path.push(dir);
        cmd.arg(path)
            .args(&options.args)
            .envs(&options.env)
            .env_remove("NODE_OPTIONS")
            .env_remove("ELECTRON_RUN_AS_NODE")
            .stderr(Stdio::piped());
        let cwd = options
            .cwd
            .as_deref()
            .unwrap_or_else(|| options.executable_path.parent().unwrap());
        ensure!(
            cwd.is_absolute() && cwd.is_dir(),
            "expected an absolute Electron working directory"
        );
        cmd.current_dir(cwd);
        let mut leader = Leader::spawn(&mut cmd)?;
        let stderr = match &mut leader {
            Leader::Standard { child, .. } => child
                .stderr
                .take()
                .context("missing Electron startup pipe")?,
            #[cfg(windows)]
            _ => unreachable!(),
        };
        Ok((
            Self {
                leader,
                _lock: lock,
                _package: None,
                temporary,
            },
            stderr,
        ))
    }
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

// The bundled Linux MiniBrowser uses its own libraries and process
// directory. Point the browser at those resources directly so launching
// it never depends on a shell, dirname or readlink on PATH.
#[cfg(target_os = "linux")]
fn webkit_command(exe: &Path) -> Result<Command> {
    ensure!(
        exe.is_absolute() && exe.is_file(),
        "expected an absolute WebKit executable path"
    );
    let Some(parent) = exe.parent() else {
        bail!("missing WebKit directory")
    };
    let root = if parent.ends_with("bin") {
        parent.parent().context("missing WebKit directory")?
    } else {
        parent
    };
    let bin = root.join("bin");
    let lib = root.join("lib");
    if !exe.ends_with("MiniBrowser") || !bin.join("MiniBrowser").is_file() || !lib.is_dir() {
        return command(exe);
    }
    let mut cmd = command(&bin.join("MiniBrowser"))?;
    // The real-browser tests use disposable profiles. Keep startup
    // diagnostics in their captured logs so a loader or renderer failure
    // is distinguishable from a broken inspector pipe. A library caller
    // must never inherit output from a user's browsing session.
    #[cfg(test)]
    cmd.stderr(Stdio::inherit());
    cmd.env("WEBKIT_EXEC_PATH", bin)
        .env("WEBKIT_INJECTED_BUNDLE_PATH", &lib)
        .env("WEBKIT_INSPECTOR_RESOURCES_PATH", root.join("share"))
        .env(
            "LD_LIBRARY_PATH",
            env::join_paths([lib, root.join("sys/lib")])?,
        );
    Ok(cmd)
}

// WebKit consumes the complete settings object as a single argument.
// Let Command handle operating system quoting, even for JSON strings
// containing spaces, quotes, backslashes or apparent command options.
pub(super) fn webkit_settings(
    cmd: &mut Command,
    settings: &BTreeMap<String, BrowserPreference>,
) -> Result<()> {
    if !settings.is_empty() {
        cmd.arg(format!(
            "--webkit-settings={}",
            serde_json::to_string(settings)?
        ));
    }
    Ok(())
}

impl Launch {
    // Environment entries can contain secrets and flags can contain
    // file paths. Keep their values out of diagnostics. Process control,
    // user data and the debugger must remain bound to this controller.
    pub(super) fn validate_process(&self) -> Result<()> {
        for (key, value) in &self.env {
            ensure!(
                !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
                "invalid browser environment entry"
            );
        }
        for arg in &self.args {
            let flag = arg.split_once('=').map_or(arg.as_str(), |(key, _)| key);
            let key = flag.trim_start_matches('-').to_ascii_lowercase();
            ensure!(
                arg.starts_with('-')
                    && !key.is_empty()
                    && !arg.contains('\0')
                    && !key.starts_with("remote-debugging")
                    && !matches!(
                        key.as_str(),
                        "user-data-dir"
                            | "profile-directory"
                            | "profile"
                            | "p"
                            | "createprofile"
                            | "juggler-pipe"
                            | "inspector-pipe"
                            | "no-startup-window"
                            | "marionette"
                            | "headless"
                            | "no-sandbox"
                            | "load-extension"
                            | "disable-extensions-except"
                            | "proxy-server"
                            | "proxy-bypass-list"
                            | "proxy-pac-url"
                            | "no-proxy-server"
                            | "curl-proxy"
                            | "proxy"
                            | "webkit-settings"
                    ),
                "browser args require switches. Use the dedicated profile, extension, proxy, headless or sandbox setting for reserved options"
            );
        }
        Ok(())
    }

    // A Grid slot and a local Chrome use the same presentation and
    // network settings. Only a local process receives host paths and
    // the debugging address reserved by the process launcher.
    pub(super) fn chromium_switches(&self) -> Vec<String> {
        let mut args = [
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-component-update",
            "--disable-default-apps",
            "--disable-popup-blocking",
        ]
        .into_iter()
        .filter(|flag| {
            self.ignore_default_args
                .as_ref()
                .is_none_or(|ignore| !ignore.includes(flag))
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
        // No other launch option, including headless mode, a missing
        // helper or a failed launch, implicitly disables the sandbox.
        if self.chromium_sandbox == Some(false) {
            args.push("--no-sandbox".into());
        }
        if !self.headed {
            args.push("--headless=new".into());
        }
        // Chrome consumes a single features switch. Merge the host's
        // explicit feature list so adding WebMCP preserves other entries.
        let mut features = Vec::new();
        for arg in &self.args {
            if let Some(list) = arg.strip_prefix("--enable-features=") {
                features.extend(list.split(',').filter(|s| !s.is_empty()));
            } else {
                args.push(arg.clone());
            }
        }
        if self.webmcp && !features.contains(&"WebMCP") {
            features.push("WebMCP");
        }
        if !features.is_empty() {
            args.push(format!("--enable-features={}", features.join(",")));
        }
        if let Some(proxy) = &self.proxy {
            args.push(format!("--proxy-server={}", proxy.server));
            args.push(format!("--proxy-bypass-list={}", proxy.chromium_bypass()));
        }
        args
    }

    fn default_args(&self, command: &mut Command, args: &[&str]) {
        command.args(args.iter().filter(|arg| {
            self.ignore_default_args
                .as_ref()
                .is_none_or(|ignore| !ignore.includes(arg))
        }));
    }

    // Validate before creating a profile directory or starting a child.
    // Juggler's integer setter cannot preserve fractions or wraparound.
    pub(super) fn validate_preferences(&self) -> Result<()> {
        ensure!(
            self.firefox_user_prefs.is_empty() || self.browser == Engine::Firefox,
            "firefoxUserPrefs requires Firefox"
        );
        ensure!(
            self.webkit_settings.is_empty() || self.browser == Engine::WebKit,
            "webkitSettings requires WebKit"
        );
        for (name, value) in self.firefox_user_prefs.iter().chain(&self.webkit_settings) {
            ensure!(
                !name.is_empty() && !name.chars().any(char::is_control),
                "invalid browser preference name"
            );
            match value {
                BrowserPreference::Decimal(v) => {
                    ensure!(v.is_finite(), "browser preferences require finite numbers");
                    ensure!(
                        self.browser != Engine::Firefox
                            || (v.fract() == 0. && *v >= i32::MIN as f64 && *v <= i32::MAX as f64),
                        "Firefox preferences require signed 32-bit integers"
                    );
                }
                BrowserPreference::Text(s) => {
                    ensure!(!s.contains('\0'), "invalid browser preference string")
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) async fn start(&self, startup_page: bool) -> Result<(Process, Endpoint)> {
        self.validate_preferences()?;
        self.validate_process()?;
        let exe = match &self.executable {
            Some(exe) => exe.clone(),
            None => self.browser.executable_for(self.headed)?,
        };
        let package = package_lease(&exe)?;
        let (temporary, lock) = reserve(self.profile.as_deref())?;
        let dir = self
            .profile
            .as_deref()
            .or_else(|| temporary.as_ref().map(TempDir::path))
            .unwrap();
        #[cfg(target_os = "linux")]
        let mut cmd = if self.browser == Engine::WebKit {
            webkit_command(&exe)?
        } else {
            command(&exe)?
        };
        #[cfg(any(windows, target_os = "macos"))]
        let mut cmd = command(&exe)?;
        cmd.envs(&self.env);
        if self.browser.inspector() {
            ensure!(self.extensions.is_empty(), "extensions require Chromium");
            ensure!(
                !self.webmcp || self.browser == Engine::Firefox,
                "WebMCP is not supported in WebKit"
            );
            if self.browser == Engine::Firefox {
                // A modifier held on the desktop must not change the
                // launch mode of an unrelated automation window. Keep
                // background Remote Settings traffic out of the profile.
                cmd.env("MOZ_DISABLE_SAFE_MODE_KEY", "1")
                    .env("MOZ_REMOTE_SETTINGS_DISABLED", "1")
                    .env("MOZ_REMOTE_SETTINGS_DEVTOOLS", "1");
                cmd.args(["-no-remote", "-profile"])
                    .arg(dir)
                    .arg("-juggler-pipe");
                self.default_args(&mut cmd, &["-silent"]);
                if !self.headed {
                    cmd.arg("-headless");
                }
            } else {
                // Without a starter page the shell has no default
                // context backed by the selected profile directory.
                webkit_settings(&mut cmd, &self.webkit_settings)?;
                cmd.arg("--inspector-pipe").arg(format!(
                    "--user-data-dir={}",
                    dir.to_str().context("browser profile must be UTF-8")?
                ));
                // Windows WebKit's inspector samples the software backing
                // store. A fixed header can move the whole view onto a
                // composited surface, silently freezing its frame stream.
                #[cfg(windows)]
                cmd.arg("--disable-accelerated-compositing");
                if !self.headed {
                    cmd.arg("--headless");
                }
                if let Some(proxy) = &self.proxy {
                    cmd.arg(format!(
                        "--{}proxy={}",
                        if cfg!(windows) { "curl-" } else { "" },
                        proxy.webkit_server()
                    ));
                    if !proxy.bypass.is_empty() {
                        #[cfg(windows)]
                        cmd.arg(format!("--curl-noproxy={}", proxy.bypass));
                        #[cfg(unix)]
                        cmd.args(
                            proxy
                                .bypass
                                .split(',')
                                .map(|host| format!("--ignore-host={host}")),
                        );
                    }
                }
            }
            cmd.args(&self.args);
            if self.browser == Engine::WebKit {
                cmd.arg("about:blank");
            }
            let (leader, pipe) = super::pipe::spawn(&mut cmd)?;
            return Ok((
                Process {
                    leader,
                    _lock: lock,
                    _package: package,
                    temporary,
                },
                Endpoint::Pipe(pipe),
            ));
        }
        let endpoint = dir.join("DevToolsActivePort");
        let old = fs::read_to_string(&endpoint).ok();
        cmd.arg(format!(
            "--user-data-dir={}",
            dir.to_str().context("browser profile must be UTF-8")?
        ))
        .args([
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
        ]);
        cmd.args(self.chromium_switches());
        if !startup_page {
            // Even an empty profile can start background extensions.
            // A dedicated server has no owner tab and must keep its
            // private profile out of a guest's performance timeline.
            cmd.args([
                "--disable-extensions",
                "--disable-component-extensions-with-background-pages",
            ]);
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
        let mut process = Process {
            leader: Leader::spawn(cmd.arg(if startup_page {
                "about:blank"
            } else {
                "--no-startup-window"
            }))?,
            _lock: lock,
            _package: package,
            temporary,
        };
        let child = match &mut process.leader {
            Leader::Standard { child, .. } => child,
            #[cfg(windows)]
            _ => unreachable!(),
        };
        let url = timeout(Duration::from_secs(20), async {
            loop {
                if let Some(status) = child.try_wait()? {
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
        Ok((process, Endpoint::WebSocket(url)))
    }
}
