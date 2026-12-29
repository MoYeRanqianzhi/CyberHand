//! Reusable settings and persisted browser data have different lifetimes.
//! Reading the same configuration twice should start two isolated browsers
//! unless its author explicitly asked to reopen the same data directory.
use super::{Access, Browser, Controller, Engine, Launch};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{BrowserPreference, devices};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

// A host can supply a default configuration and explicit overrides
// without letting a tool manufacture a configuration object. Selecting
// a named preset replaces the file, including any private state in it.
#[derive(Default)]
pub(super) struct Defaults {
    pub remote: Option<super::connection::Remote>,
    pub registry: Option<super::server::registry::Registry>,
    pub file: Option<Value>,
    // A resident service has no client environment. Carry the
    // caller's Grid grant for one launch, outside script arguments.
    pub grid: Option<cyberhand_computer_use::browser::SeleniumGrid>,
    pub overrides: Value,
    pub scripts: std::rc::Rc<[String]>,
    pub disable_webmcp: bool,
    pub allow_file_navigation: bool,
    pub origin_policy: Option<cyberhand_computer_use::browser::OriginPolicy>,
}

#[derive(Clone)]
pub(super) struct Profile {
    pub launch: Launch,
    pub grid: Option<cyberhand_computer_use::browser::SeleniumGrid>,
    pub electron: Option<Box<cyberhand_computer_use::browser::ElectronLaunch>>,
    #[cfg(windows)]
    managed: bool,
    pub connection: super::connection::Connection,
    pub allow_binding: bool,
    pub allowed_hosts: Option<Value>,
    pub no_defaults: bool,
    pub is_local: Option<bool>,
    pub slow_mo: std::time::Duration,
    pub idle_timeout: u64,
    pub commands: super::mcp::CommandDefaults,
    pub page_program: Option<std::rc::Rc<super::mcp::PageProgram>>,
    pub name: Option<String>,
    context: Value,
    pub scripts: std::rc::Rc<[String]>,
}

// Untrusted scripts may request display geometry or a rendering mode.
// Parse values in full so a second switch cannot be embedded in one.
fn safe_switch(engine: Engine, flag: &str) -> bool {
    if engine.family() != "chromium" {
        return false;
    }
    if matches!(
        flag,
        "--mute-audio"
            | "--hide-scrollbars"
            | "--disable-gpu"
            | "--start-maximized"
            | "--enable-features=WebMCP"
    ) {
        return true;
    }
    if let Some(size) = flag.strip_prefix("--window-size=") {
        return size.split_once(',').is_some_and(|(x, y)| {
            [x, y]
                .iter()
                .all(|s| s.parse::<u16>().is_ok_and(|n| (1..=16384).contains(&n)))
        });
    }
    flag.strip_prefix("--lang=").is_some_and(|s| {
        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

// Apply a device as one independent set of defaults. A new device
// replaces an inherited screen even when its catalog record only
// supplies a viewport. Explicit fields in the same options win.
fn apply_device(
    engine: Engine,
    context: &mut Value,
    device: Option<&Value>,
    mobile: bool,
) -> Result<()> {
    ensure!(
        !mobile || device.is_none(),
        "choose either --mobile or --device"
    );
    let name = if mobile {
        ensure!(
            engine != Engine::Firefox,
            "--mobile is unavailable with Firefox. Select an explicit device or viewport"
        );
        if engine == Engine::WebKit {
            "iPhone 17"
        } else {
            "Pixel 10"
        }
    } else if let Some(value) = device {
        value.as_str().context("device must be a name")?
    } else {
        return Ok(());
    };
    let item = devices()
        .get(name)
        .context("unknown device. Use browser devices to list names")?;
    let row = serde_json::to_value(item)?;
    context.as_object_mut().unwrap().remove("screen");
    for (key, value) in row.as_object().unwrap() {
        context[key] = value.clone();
    }
    context["device"] = json!(name);
    Ok(())
}

pub(super) fn device_info(p: &Value) -> Result<Value> {
    let result = if let Some(name) = p.get("name") {
        let name = name.as_str().context("device must be a name")?;
        json!(devices().get(name).context("unknown device")?)
    } else {
        json!(devices().keys().collect::<Vec<_>>())
    };
    Ok(json!({"result":result}))
}

// Windows refuses to rename a directory while a child file is
// open. Serialize the transition between the in-profile lifetime lock
// and the directory rename using a separate, exclusive sibling file.
// CREATE_NEW never replaces an existing file. The kernel removes only
// this new file even if the owner exits during startup or retirement.
#[cfg(windows)]
fn transition(path: &Path) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    std::fs::File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path.with_extension("transition"))
        .context("cannot reserve browser profile during startup or cleanup")
}

/// Only automatically allocated profiles belong to the CLI. Configured
/// directories may be personal browser profiles even when placed under
/// CyberHand's home. Resolve the same engine, preset and controller that
/// created the directory, without accepting a path as a deletion target.
pub(super) fn delete_data(home: &Path, owner: &Controller, mut p: Value) -> Result<Value> {
    let name = super::session_name(&p)?.to_owned();
    let dry = p["dryRun"] == true;
    p["persistent"] = json!(true);
    let profile = Profile::parse(home, owner, &name, &p, Access::Direct)?;
    let path = profile
        .launch
        .profile
        .as_deref()
        .context("expected a managed browser profile")?;
    let mut result = json!({"session":name,"browser":profile.launch.browser,"dryRun":dry,
        "existed":false,"deletedUserDataDir":false});
    let relative = path.strip_prefix(home)?;
    let mut dir = home.to_owned();
    for component in relative.components() {
        ensure!(
            matches!(component, std::path::Component::Normal(_)),
            "invalid profile component"
        );
        dir.push(component);
        let meta = match dir.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(json!({"result":result}));
            }
            Err(error) => return Err(error.into()),
        };
        ensure!(meta.is_dir(), "expected a profile directory without links");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "profile reparse points are not allowed"
            );
        }
    }
    ensure!(
        path.canonicalize()? == home.canonicalize()?.join(relative),
        "profile path changed"
    );
    #[cfg(windows)]
    let gate = if dry { None } else { Some(transition(path)?) };
    // A missing lock is not an unused profile. Require the regular file
    // written by the launcher and share its OS lock across all processes.
    let lock = crate::agent::files::regular(&path.join("CyberHand.lock"))
        .context("missing or invalid CyberHand profile lock")?;
    lock.try_lock()
        .context("profile in use. Close the browser before deleting its data")?;
    result["existed"] = json!(true);
    if !dry {
        // Keep the profile reserved until its new name is committed.
        // A simultaneous reopen of the original name can never be
        // swept up by recursive removal.
        let parent = path.parent().context("missing browser profile parent")?;
        let retired = tempfile::Builder::new()
            .prefix(".retired-")
            .tempdir_in(parent)?;
        #[cfg(windows)]
        drop(lock);
        std::fs::rename(path, retired.path().join("profile"))
            .context("could not retire browser profile")?;
        #[cfg(windows)]
        drop(gate);
        #[cfg(unix)]
        drop(lock);
        let location = retired.path().to_owned();
        retired
            .close()
            .with_context(|| format!("could not finish deleting {}", location.display()))?;
        result["deletedUserDataDir"] = json!(true);
    }
    Ok(json!({"result":result}))
}

pub(super) fn read_preset(home: &Path, preset: &Value) -> Result<Value> {
    let key = preset.as_str().context("expected preset name")?;
    ensure!(
        !key.trim().is_empty() && key.len() <= 80 && !key.chars().any(char::is_control),
        "invalid browser preset name"
    );
    // The only source of named settings is the host's private
    // catalog. A model-supplied string never becomes a path.
    let mut catalog: Value = crate::config::read_jsonc(home, "browser")?;
    let mut preset_data = catalog["presets"]
        .get_mut(key)
        .context("unknown browser preset")?
        .take();
    ensure!(preset_data.is_object(), "invalid browser preset");
    super::command::resolve_files(home, &mut preset_data)?;
    Ok(preset_data)
}

impl Profile {
    // User-supplied directories never get a sibling file. Only names
    // allocated by the host can be retired through delete-data.
    #[cfg(windows)]
    pub fn reserve_launch(&self) -> Result<Option<std::fs::File>> {
        let Some(path) = self.launch.profile.as_deref().filter(|_| self.managed) else {
            return Ok(None);
        };
        std::fs::create_dir_all(path.parent().context("missing browser profile parent")?)?;
        transition(path).map(Some)
    }

    pub fn base_url(&self) -> Option<&str> {
        self.context["baseURL"].as_str()
    }
    pub fn parse(
        home: &Path,
        owner: &Controller,
        name: &str,
        p: &Value,
        access: Access,
    ) -> Result<Self> {
        Self::configured(home, owner, name, p, access, None)
    }
    pub fn configured(
        home: &Path,
        owner: &Controller,
        name: &str,
        p: &Value,
        access: Access,
        host: Option<&Defaults>,
    ) -> Result<Self> {
        let direct = access == Access::Direct;
        if !direct {
            for key in [
                "executable",
                "initScript",
                "initPage",
                "seleniumGrid",
                "profile",
                "userDataDir",
                "extensions",
                "config",
                "configuration",
                "persistent",
                "profileDirName",
                "cdp",
                "endpoint",
                "proxy",
                "allowClientCertificates",
                "allowFileNavigation",
                "chromiumSandbox",
                "closeTabsOnDisconnect",
                "resumeSession",
            ] {
                ensure!(
                    p.get(key).is_none(),
                    "{key} requires explicit host configuration"
                )
            }
        }
        let disable_webmcp = host.is_some_and(|settings| settings.disable_webmcp);
        // A remote host's profile path, state and launch overrides only
        // apply to its own target. Keep global restrictions across presets.
        let host = host.filter(|settings| {
            settings.remote.is_none() || matches!(p["action"].as_str(), Some("attach" | "connect"))
        });
        // A direct open resolves the selected preset once for both
        // transport and profile. An embedded client choosing a different
        // preset must still bypass its host's default file.
        let preset_data;
        let defaults = if let Some(file) = host
            .and_then(|h| h.file.as_ref())
            .filter(|_| direct || p.get("preset").is_none())
        {
            file
        } else if let Some(preset) = p.get("preset") {
            ensure!(p.get("configuration").is_none(), "choose preset or config");
            preset_data = read_preset(home, preset)?;
            &preset_data
        } else {
            &p["configuration"]
        };
        let mut merged;
        let defaults = if let Some(overrides) = host
            .and_then(|h| h.overrides.as_object())
            .filter(|o| !o.is_empty())
        {
            merged = defaults.clone();
            for (k, v) in overrides {
                merged[k] = v.clone();
            }
            &merged
        } else {
            defaults
        };
        ensure!(
            defaults.is_null() || defaults.is_object(),
            "configuration must be an object"
        );
        ensure!(
            defaults.get("android").is_none(),
            "use _android.devices for this preset"
        );
        let option = |key: &str| p.get(key).or_else(|| defaults.get(key));
        let launch_options = defaults["browser"]
            .get("launchOptions")
            .unwrap_or(&defaults["launchOptions"]);
        ensure!(
            launch_options.is_null() || launch_options.is_object(),
            "launchOptions must be an object"
        );
        let find = |key: &str| option(key).or_else(|| launch_options.get(key));
        // chromium.launch({preset}) selects the engine family. Let the
        // preset choose its installed channel unless the script supplied
        // one explicitly. A different engine never inherits this choice.
        let inherited_channel = find("channel").filter(|v| {
            p["browser"] == "chromium"
                && p.get("channel").is_none()
                && serde_json::from_value::<Engine>((*v).clone())
                    .is_ok_and(|engine| engine.family() == "chromium")
        });
        let browser = inherited_channel
            .or_else(|| p.get("browser"))
            .or_else(|| find("channel"))
            .or_else(|| defaults.get("browser").filter(|v| v.is_string()))
            .or_else(|| defaults["browser"].get("browserName"))
            .or_else(|| defaults.get("browserName"));
        let browser: Engine =
            serde_json::from_value(browser.cloned().unwrap_or(json!("chromium")))?;
        for field in [
            "headed",
            "webmcp",
            "headless",
            "isolated",
            "persistent",
            "mobile",
            "isMobile",
            "hasTouch",
            "offline",
            "noDefaults",
            "allowFileNavigation",
            "chromiumSandbox",
            "isLocal",
        ] {
            ensure!(
                find(field).is_none_or(Value::is_boolean),
                "{field} must be a boolean"
            );
        }
        let read_path = |value: &Value| -> Result<PathBuf> {
            let path = PathBuf::from(value.as_str().context("expected absolute browser path")?);
            ensure!(path.is_absolute(), "expected absolute browser path");
            Ok(path)
        };
        let isolated = option("isolated")
            .or_else(|| defaults["browser"].get("isolated"))
            .map(|v| v.as_bool().context("isolated must be a boolean"))
            .transpose()?;
        let configured_dir = find("profile")
            .or_else(|| find("userDataDir"))
            .or_else(|| defaults["browser"].get("userDataDir"));
        if p["action"] == "delete-data" {
            ensure!(
                configured_dir.is_none(),
                "refusing to delete a user-supplied browser directory"
            );
        }
        // An empty name requests a disposable persistent context. A
        // non-empty name is scoped to the controller, engine and preset
        // even when each script chose a fresh session name. Only the
        // host's catalog may resolve a name to an arbitrary directory.
        let key = p
            .get("profileKey")
            .map(|value| {
                let key = value.as_str().context("expected a profile name")?;
                ensure!(
                    matches!(p["action"].as_str(), Some("open" | "delete-data"))
                        && key.len() <= 256
                        && !key.chars().any(char::is_control),
                    "invalid persistent profile name"
                );
                Ok::<_, anyhow::Error>(key)
            })
            .transpose()?;
        let profile = if key == Some("") {
            ensure!(
                configured_dir.is_none()
                    && option("persistent") != Some(&json!(true))
                    && isolated != Some(false),
                "temporary data conflicts with a persistent preset"
            );
            None
        } else if let Some(dir) = configured_dir {
            let path = read_path(dir)?;
            ensure!(
                key.is_none_or(|v| Some(v) == p["preset"].as_str() || Path::new(v) == path),
                "profile name must match its configured preset or directory"
            );
            Some(path)
        } else if key.is_some()
            || option("persistent") == Some(&json!(true))
            || (isolated == Some(false)
                && !matches!(p["action"].as_str(), Some("attach" | "connect")))
        {
            ensure!(
                direct || p.get("isolated").is_none(),
                "persistent data requires explicit host configuration"
            );
            // Two named environments can be opened in turn using the
            // same logical session. Keep their saved sign-ins separate.
            let mut scope = if let Some(key) = key {
                ensure!(
                    !key.trim().is_empty()
                        && !key.contains(['/', '\\', ':'])
                        && !matches!(key, "." | ".."),
                    "use a profile name or configure userDataDir in a trusted preset"
                );
                format!("named\0{}\0{}\0{key}", owner.key, json!(browser))
            } else {
                format!("{}\0{name}", owner.key)
            };
            if let Some(preset) = p["preset"].as_str() {
                scope.push('\0');
                scope.push_str(preset);
            }
            let key = format!("{:x}", Sha256::digest(scope));
            // Preserve the existing Chromium path. Other engines have
            // incompatible on-disk formats even for the same logical name.
            let mut root = home.join("browser/profiles");
            if browser.family() != "chromium" {
                root.push(browser.family())
            } else if !matches!(browser, Engine::Chromium | Engine::Chrome | Engine::Msedge) {
                // Preview channels may use a newer profile schema. Never
                // open those files with a stable channel automatically.
                root.push(json!(browser).as_str().unwrap())
            }
            Some(root.join(key))
        } else {
            None
        };
        ensure!(
            isolated != Some(true) || profile.is_none(),
            "isolated conflicts with a persistent profile"
        );
        // Names identify a complete host-owned app launch. A normal
        // Chromium preset never authorizes an Electron process, and
        // providing an app path cannot turn an arbitrary file into one.
        let electron = if p["electron"] == true {
            ensure!(
                p["action"] == "open" && browser == Engine::Chromium && profile.is_none(),
                "Electron requires a new isolated Chromium session"
            );
            ensure!(
                host.is_none_or(|h| h.origin_policy.is_none()),
                "Electron application launches cannot enforce host origin filtering"
            );
            let settings = defaults
                .get("electron")
                .context("Electron requires a trusted electron preset")?;
            for field in ["args", "cwd", "env", "allowMainProcess", "executablePath"] {
                ensure!(
                    p.get(field).is_none_or(|v| v == &settings[field]),
                    "Electron {field} must match the host preset"
                );
            }
            let mut app: cyberhand_computer_use::browser::ElectronLaunch =
                serde_json::from_value(settings.clone())?;
            if let Some(ms) = p.get("timeout") {
                app.timeout = Some(
                    ms.as_u64()
                        .context("expected an Electron timeout in milliseconds")?,
                );
            }
            Some(Box::new(app))
        } else {
            ensure!(
                defaults.get("electron").is_none(),
                "use an Electron launch for this preset"
            );
            None
        };
        let mut executable = if electron.is_some() {
            None
        } else if direct {
            find("executable").or_else(|| find("executablePath"))
        } else {
            defaults
                .get("executable")
                .or_else(|| defaults.get("executablePath"))
                .or_else(|| launch_options.get("executable"))
                .or_else(|| launch_options.get("executablePath"))
        }
        .map(read_path)
        .transpose()?;
        if !direct
            && electron.is_none()
            && let Some(path) = p.get("executablePath")
        {
            // Never launch the supplied string. It can only confirm a
            // channel selected by the host or the browser preset.
            let expected = match executable.take() {
                Some(v) => v,
                None => browser.executable()?,
            };
            ensure!(
                path.as_str()
                    .is_some_and(|path| Path::new(path) == expected),
                "executablePath requires explicit host configuration"
            );
            executable = Some(expected);
        }
        // Relative directories from a preset are resolved at the host
        // boundary, just like a CLI filename or authorized workspace.
        // Never copy an unresolved script argument into a browser option.
        let directory = |key: &str| -> Result<Option<PathBuf>> {
            ensure!(
                access != Access::Tool || p.get(key).is_none(),
                "{key} requires host file access"
            );
            find(key)
                .or_else(|| defaults["browser"].get(key))
                .map(read_path)
                .transpose()
        };
        // Arbitrary engine settings can change proxy routing, local
        // file access and security policy. A guest may opt into the
        // existing WebMCP capability or choose link tabbing. Other
        // values come only from a host preset or a direct CLI call.
        let preferences = |key: &str| -> Result<BTreeMap<String, BrowserPreference>> {
            let parse = |v: &Value| -> Result<BTreeMap<String, BrowserPreference>> {
                serde_json::from_value(v.clone())
                    .with_context(|| format!("{key} expects an object of scalar preferences"))
            };
            let mut values = defaults
                .get(key)
                .or_else(|| launch_options.get(key))
                .map(parse)
                .transpose()?
                .unwrap_or_default();
            if let Some(overrides) = p.get(key) {
                ensure!(
                    !matches!(p["action"].as_str(), Some("attach" | "connect")),
                    "{key} requires launching a browser"
                );
                for (name, value) in parse(overrides)? {
                    let safe = matches!(value, BrowserPreference::Flag(_))
                        && matches!(
                            (key, name.as_str()),
                            ("webkitSettings", "TabsToLinks")
                                | (
                                    "firefoxUserPrefs",
                                    "dom.modelcontext.enabled" | "dom.modelcontext.testing.enabled"
                                )
                        );
                    ensure!(
                        direct || safe,
                        "{key} requires a host browser preset for this preference"
                    );
                    values.insert(name, value);
                }
            }
            Ok(values)
        };
        // Launch arguments and environment entries can select native
        // code and change file or network access. A script may repeat a
        // host grant or select a small set of presentation switches.
        // An explicit preset cannot be silently replaced by other flags.
        let local = electron.is_none()
            && p.get("androidDevice").is_none()
            && matches!(p["action"].as_str(), Some("open" | "launch-server"));
        let launch_value = |key: &str| -> Result<Option<&Value>> {
            if !local {
                return Ok(None);
            }
            let configured = defaults.get(key).or_else(|| launch_options.get(key));
            if let Some(value) = p.get(key) {
                let safe = match key {
                    "args" => value.as_array().is_some_and(|flags| {
                        flags
                            .iter()
                            .all(|v| v.as_str().is_some_and(|flag| safe_switch(browser, flag)))
                    }),
                    "env" => value.as_object().is_some_and(|o| o.is_empty()),
                    "ignoreDefaultArgs" => {
                        value == false
                            || value
                                .as_array()
                                .is_some_and(|a| a.iter().all(|v| v == "--disable-popup-blocking"))
                    }
                    _ => false,
                };
                ensure!(
                    direct || Some(value) == configured || configured.is_none() && safe,
                    "{key} requires a matching host browser preset"
                );
                return Ok(Some(value));
            }
            Ok(configured)
        };
        let mut args = launch_value("args")?
            .map(|v| {
                serde_json::from_value::<Vec<String>>(v.clone())
                    .context("args must be an array of switches")
            })
            .transpose()?
            .unwrap_or_default();
        // The host's WebMCP decision applies to explicit feature lists
        // too. Keep unrelated experimental features in the same switch.
        if disable_webmcp {
            args.retain_mut(|arg| {
                for prefix in ["--enable-features=", "--enable-blink-features="] {
                    if let Some(list) = arg.strip_prefix(prefix) {
                        let remaining = list
                            .split(',')
                            .filter(|feature| !feature.starts_with("WebMCP"))
                            .collect::<Vec<_>>()
                            .join(",");
                        if remaining.is_empty() {
                            return false;
                        }
                        *arg = format!("{prefix}{remaining}");
                    }
                }
                true
            });
        }
        let mut launch = Launch {
            browser,
            timeout: if local {
                find("timeout")
                    .map(|ms| {
                        ms.as_u64()
                            .context("expected a launch timeout in milliseconds")
                    })
                    .transpose()?
            } else {
                None
            },
            env: launch_value("env")?
                .map(|v| serde_json::from_value(v.clone()).context("env must map names to strings"))
                .transpose()?
                .unwrap_or_default(),
            ignore_default_args: launch_value("ignoreDefaultArgs")?
                .map(|v| {
                    serde_json::from_value(v.clone())
                        .context("ignoreDefaultArgs must be a boolean or array of switches")
                })
                .transpose()?,
            // The grant belongs to a local launch. A controller cannot
            // carry it to a remote browser by switching the session type.
            allow_file_navigation: host.is_some_and(|h| h.allow_file_navigation)
                || direct && find("allowFileNavigation") == Some(&Value::Bool(true)),
            origin_policy: host.and_then(|h| h.origin_policy.clone()),
            chromium_sandbox: find("chromiumSandbox").and_then(Value::as_bool),
            firefox_user_prefs: preferences("firefoxUserPrefs")?,
            webkit_settings: preferences("webkitSettings")?,
            artifacts: cyberhand_computer_use::browser::ArtifactDirectories {
                root: directory("artifactsDir")?,
                downloads: directory("downloadsPath")?,
                traces: directory("tracesDir")?,
            },
            webmcp: find("webmcp") == Some(&Value::Bool(true))
                || (browser.family() == "chromium"
                    && args
                        .iter()
                        .filter_map(|s| s.strip_prefix("--enable-features="))
                        .flat_map(|s| s.split(','))
                        .any(|feature| feature == "WebMCP")),
            args,
            profile,
            executable,
            headed: find("headed")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| find("headless") == Some(&json!(false))),
            proxy: find("proxy")
                .or_else(|| defaults["browser"]["contextOptions"].get("proxy"))
                .or_else(|| defaults["contextOptions"].get("proxy"))
                .cloned()
                .map(serde_json::from_value)
                .transpose()?,
            extensions: find("extensions")
                .map(|v| {
                    v.as_array()
                        .context("expected extension paths")?
                        .iter()
                        .map(read_path)
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?
                .unwrap_or_default(),
        };
        // Apply the host decision after merging all launch sources.
        // Implicit opens can inherit engine-specific feature switches.
        if disable_webmcp {
            launch.webmcp = false;
            launch.firefox_user_prefs.remove("dom.modelcontext.enabled");
            launch
                .firefox_user_prefs
                .remove("dom.modelcontext.testing.enabled");
        }
        ensure!(
            launch.proxy.is_none() || p["action"] != "attach",
            "set a proxy on a new context when attaching to a browser"
        );
        let commands = if direct {
            super::mcp::CommandDefaults::direct(defaults, p)?
        } else {
            Default::default()
        };
        let idle_timeout = option("idleTimeout")
            .or_else(|| defaults.pointer("/timeouts/idle"))
            .map(|n| n.as_u64().context("expected idleTimeout in milliseconds"))
            .transpose()?
            .unwrap_or_else(|| {
                // Direct CLI sessions follow the standalone browser lifecycle.
                // Tool sessions retain their host's inactivity budget.
                if !direct {
                    30 * 60_000
                } else if launch.headed
                    || matches!(p["action"].as_str(), Some("attach" | "connect"))
                {
                    0
                } else {
                    60 * 60_000
                }
            });
        ensure!(
            idle_timeout <= 604_800_000,
            "use at most seven days for idleTimeout, or 0 for unlimited"
        );
        let configured = defaults["browser"]
            .get("contextOptions")
            .or_else(|| defaults.get("contextOptions"))
            .cloned()
            .unwrap_or(json!({}));
        ensure!(configured.is_object(), "contextOptions must be an object");
        for source in [&defaults["browser"], &configured] {
            ensure!(
                source.get("mobile").is_none_or(Value::is_boolean),
                "mobile must be a boolean"
            );
        }
        let explicit = p.get("device").is_some() || p["mobile"] == true;
        let mut context = json!({});
        if !explicit {
            apply_device(
                browser,
                &mut context,
                defaults
                    .get("device")
                    .or_else(|| defaults["browser"].get("device"))
                    .or_else(|| configured.get("device")),
                option("mobile")
                    .or_else(|| defaults["browser"].get("mobile"))
                    .or_else(|| configured.get("mobile"))
                    == Some(&Value::Bool(true)),
            )?;
        }
        for (key, value) in configured.as_object().unwrap() {
            if key != "device" && key != "mobile" {
                context[key] = value.clone();
            }
        }
        let fields = [
            "baseURL",
            "strictSelectors",
            "locateOnlyVisible",
            "viewport",
            "screen",
            "deviceScaleFactor",
            "isMobile",
            "hasTouch",
            "locale",
            "timezoneId",
            "geolocation",
            "permissions",
            "extraHTTPHeaders",
            "httpCredentials",
            "clientCertificates",
            "userAgent",
            "colorScheme",
            "contrast",
            "reducedMotion",
            "forcedColors",
            "offline",
            "javaScriptEnabled",
            "bypassCSP",
            "serviceWorkers",
            "storageState",
            "acceptDownloads",
        ];
        // Merge an entire layer at a time. A device supplied at open
        // replaces both nested and top-level preset geometry, while
        // explicit values alongside it still win over the device.
        for (source, set_device) in [(defaults, false), (p, explicit)] {
            if set_device {
                apply_device(browser, &mut context, p.get("device"), p["mobile"] == true)?;
            }
            for key in fields {
                if let Some(value) = source.get(key) {
                    context[key] = value.clone();
                }
            }
        }
        ensure!(
            p["action"] != "attach" || context.get("device").is_none(),
            "device presets require a new browser. Use a separate isolated session"
        );
        if p["action"] != "attach"
            && p.get("androidDevice").is_none()
            && electron.is_none()
            && context.get("viewport").is_none()
        {
            context["viewport"] = json!({"width":1280,"height":720});
        }
        if p["action"] == "open"
            && let Some(video) = p.pointer("/options/recordVideo")
        {
            context["recordVideo"] = video.clone();
        }
        let slow_mo = find("slowMo")
            .map(|ms| {
                ms.as_f64()
                    .filter(|m| (0.0..=300000.0).contains(m))
                    .context("slowMo must be between 0 and 300000 milliseconds")
            })
            .transpose()?
            .unwrap_or_default();
        if electron.is_some() {
            ensure!(
                launch.proxy.is_none() && launch.extensions.is_empty(),
                "Electron configures proxies and extensions in the application"
            );
            launch.headed = true;
        }
        // Scripts can select a preset but cannot manufacture a Grid
        // endpoint, credentials or arbitrary remote capabilities. An
        // explicit local executable always stays on the local machine.
        let grid = if let Some(grid) = defaults.get("seleniumGrid") {
            ensure!(local, "seleniumGrid requires a browser launch");
            Some(serde_json::from_value(grid.clone()).context("invalid seleniumGrid settings")?)
        } else if local && launch.executable.is_none() && launch.profile.is_none() {
            match host.and_then(|h| h.grid.as_ref()) {
                Some(grid) => Some(grid.clone()),
                None => cyberhand_computer_use::browser::SeleniumGrid::from_env()?,
            }
        } else {
            None
        };
        // Only explicit CLI launches and the configured MCP host can
        // install page code. A session command can neither replace a
        // running hook nor supply its own path to the resident process.
        let initialize =
            direct && matches!(p["action"].as_str(), Some("open" | "attach" | "connect"));
        let paths = |key: &str| -> Result<Vec<PathBuf>> {
            let Some(values) = option(key).or_else(|| defaults["browser"].get(key)) else {
                return Ok(Vec::new());
            };
            let values = values
                .as_array()
                .context("expected a list of initialization files")?;
            ensure!(values.len() <= 64, "too many initialization files");
            values.iter().map(read_path).collect()
        };
        let scripts = if initialize {
            super::mcp::scripts(paths("initScript")?)?
        } else {
            host.map(|h| h.scripts.clone()).unwrap_or_default()
        };
        let page_program = if initialize {
            super::mcp::PageProgram::load(&paths("initPage")?)?
        } else {
            None
        };
        let profile = Self {
            launch,
            grid,
            electron,
            scripts,
            page_program,
            #[cfg(windows)]
            managed: configured_dir.is_none(),
            // An inline parameter or nested context option cannot grant
            // a tool the right to share a profile with another client.
            allowed_hosts: defaults.get("allowedHosts").cloned(),
            allow_binding: defaults
                .get("allowBrowserBinding")
                .map(|v| v.as_bool().context("allowBrowserBinding must be boolean"))
                .transpose()?
                .unwrap_or(false),
            no_defaults: p["action"] == "attach" && find("noDefaults") == Some(&Value::Bool(true)),
            is_local: find("isLocal")
                .or_else(|| defaults["browser"].get("isLocal"))
                .map(|v| v.as_bool().context("isLocal must be a boolean"))
                .transpose()?,
            slow_mo: std::time::Duration::from_secs_f64(slow_mo / 1000.0),
            connection: if let Some(remote) = host.and_then(|settings| settings.remote.as_ref()) {
                remote.connection.clone()
            } else if matches!(p["action"].as_str(), Some("attach" | "connect")) {
                super::connection::Connection::configured(defaults, p["action"] == "connect")?
            } else {
                Default::default()
            },
            idle_timeout,
            commands,
            name: p["preset"]
                .as_str()
                .or_else(|| p["configName"].as_str().filter(|_| direct))
                .map(String::from),
            context,
        };
        profile.validate()?;
        Ok(profile)
    }

    fn validate(&self) -> Result<()> {
        let c = &self.context;
        if c.get("viewport") == Some(&Value::Null) {
            ensure!(
                c.get("deviceScaleFactor").is_none(),
                "deviceScaleFactor requires a non-null viewport"
            );
            ensure!(
                c["isMobile"] != true,
                "isMobile requires a non-null viewport"
            );
        }
        for key in ["viewport", "screen"] {
            if let Some(value) = c.get(key).filter(|v| !v.is_null()) {
                ensure!(
                    ["width", "height"]
                        .iter()
                        .all(|&k| value[k].as_u64().is_some_and(|n| (1..=16384).contains(&n))),
                    "{key} requires integer width and height in 1..=16384"
                );
            }
        }
        if let Some(ratio) = c.get("deviceScaleFactor") {
            ensure!(
                ratio.as_f64().is_some_and(|d| (0.1..=8.).contains(&d)),
                "invalid deviceScaleFactor"
            );
        }
        if let Some(base) = c.get("baseURL") {
            let url = reqwest::Url::parse(base.as_str().context("expected baseURL string")?)?;
            ensure!(
                matches!(url.scheme(), "http" | "https"),
                "baseURL must be an HTTP URL"
            );
        }
        ensure!(
            c.get("serviceWorkers")
                .is_none_or(|policy| policy == "allow" || policy == "block"),
            "serviceWorkers must be allow or block"
        );
        if let Some(state) = c.get("storageState") {
            ensure!(
                state["cookies"].is_array() && state["origins"].is_array(),
                "storageState must contain cookies and origins"
            );
        }
        if let Some(video) = c.get("recordVideo").filter(|v| !v.is_null()) {
            let _: cyberhand_computer_use::browser::VideoOptions =
                serde_json::from_value(video.clone())?;
        }
        for key in [
            "isMobile",
            "acceptDownloads",
            "hasTouch",
            "offline",
            "javaScriptEnabled",
            "bypassCSP",
            "strictSelectors",
            "locateOnlyVisible",
        ] {
            ensure!(
                c.get(key).is_none_or(Value::is_boolean),
                "{key} should be a boolean"
            );
        }
        Ok(())
    }

    pub fn context(&self, options: &Value) -> Result<Self> {
        let mut profile = self.clone();
        if !options.is_null() {
            // A spread device descriptor can omit screen. Never reuse the
            // screen or device label from the parent in that case.
            if options.get("defaultBrowserType").is_some() && options.get("viewport").is_some() {
                let target = profile.context.as_object_mut().unwrap();
                target.remove("device");
                target.remove("screen");
            }
            ensure!(
                options.get("mobile").is_none_or(Value::is_boolean),
                "mobile must be a boolean"
            );
            apply_device(
                self.launch.browser,
                &mut profile.context,
                options.get("device"),
                options["mobile"] == true,
            )?;
            for (name, value) in options.as_object().context("expected context options")? {
                if name != "device" && name != "mobile" {
                    profile.context[name] = value.clone();
                }
            }
        }
        profile.validate()?;
        Ok(profile)
    }

    // The remote endpoint receives context settings, never launch
    // paths, artifacts directories or handshake headers. The client
    // selects the permitted protocol fields from this merged layer.
    pub fn context_options(&self) -> Value {
        self.context.clone()
    }

    pub fn describe(&self) -> Value {
        // A config may contain proxy credentials, storage or header values.
        // Return only non-secret fields, never arbitrary configuration JSON.
        let mut description = json!({"browser":self.launch.browser,"config":self.name,"headed":self.launch.headed,
            "persistent":self.launch.profile.is_some(),"idleTimeout":self.idle_timeout});
        if self.grid.is_some() {
            description["seleniumGrid"] = json!(true);
        }
        if self.launch.browser.family() == "chromium"
            && let Some(enabled) = self.launch.chromium_sandbox
        {
            description["chromiumSandbox"] = json!(enabled);
        }
        description
            .as_object_mut()
            .unwrap()
            .extend(self.public_context());
        description
    }

    // Preserve the nested config shape without including launch paths,
    // headers, client identities or the original storage state.
    pub fn config(&self, attached: bool) -> Value {
        let mut value = self.commands.describe();
        let mut launch = json!({"headless":!self.launch.headed});
        if let Some(enabled) = self.launch.chromium_sandbox {
            launch["chromiumSandbox"] = json!(enabled);
        }
        value["browser"] = json!({"browserName":self.launch.browser.family(),
            "launchOptions":launch, "contextOptions":self.public_context(),
            "isolated":!attached && self.launch.profile.is_none()});
        value["timeouts"]["idle"] = json!(self.idle_timeout);
        value
    }

    fn public_context(&self) -> serde_json::Map<String, Value> {
        let mut description = serde_json::Map::new();
        for key in [
            "device",
            "viewport",
            "screen",
            "deviceScaleFactor",
            "isMobile",
            "hasTouch",
            "locale",
            "timezoneId",
            "colorScheme",
            "contrast",
            "reducedMotion",
            "forcedColors",
            "offline",
            "serviceWorkers",
            "acceptDownloads",
            "strictSelectors",
            "locateOnlyVisible",
        ] {
            if let Some(value) = self.context.get(key) {
                description.insert(key.to_owned(), value.clone());
            }
        }
        description
    }

    // Decide at dispatch, using the actual tab's context. A script
    // may inherit this browser or switch tabs before its first query.
    // Explicit strictness affects raw selectors, never Locator methods.
    pub fn selectors(&self, p: &mut Value) -> Result<()> {
        if p["_selectorQuery"] == "one" {
            let strict = p.get("strict").unwrap_or(&self.context["strictSelectors"]);
            ensure!(
                strict.is_null() || strict.is_boolean(),
                "expected a boolean strict option"
            );
            if strict != true {
                for field in ["target", "to"] {
                    if let Some(steps) = p.get_mut(field).and_then(Value::as_array_mut) {
                        steps.push(json!({"by":"nth","value":0}));
                    }
                }
            }
        } else if p["_selectorQuery"] != "all" && self.context["locateOnlyVisible"] == true {
            for field in ["target", "to"] {
                if let Some(value) = p.get_mut(field) {
                    visible_steps(value, true, 0)?;
                }
            }
            for key in ["frames", "toFrames"] {
                if let Some(frames) = p.get_mut(key).and_then(Value::as_array_mut) {
                    for frame in frames {
                        visible_steps(frame, false, 0)?;
                    }
                }
            }
            if let Some(masks) = p.get_mut("mask").and_then(Value::as_array_mut) {
                for mask in masks {
                    if let Some(target) = mask.get_mut("target") {
                        visible_steps(target, true, 0)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn resolve_url(&self, request: &mut Value) -> Result<()> {
        if let (Some(base), Some(url)) = (self.context["baseURL"].as_str(), request["url"].as_str())
        {
            request["url"] = json!(reqwest::Url::parse(base)?.join(url)?.as_str());
        }
        Ok(())
    }

    // Keep initialization outside the context options sent to peers.
    // Only the source crosses the connection, never its local path.
    fn script_commands<'a>(&'a self, name: Option<&'a str>) -> impl Iterator<Item = Value> + 'a {
        self.scripts.iter().map(move |source| {
            let mut p = json!({"action":"add-init-script","contextWide":true,"code":source});
            if let Some(context) = name {
                p["context"] = json!(context)
            }
            p
        })
    }

    pub async fn install_scripts(
        &self,
        browser: &mut super::Session,
        name: Option<&str>,
    ) -> Result<()> {
        for command in self.script_commands(name) {
            Box::pin(browser.execute(command)).await?;
        }
        Ok(())
    }

    // Seed the complete context before it can be observed by API
    // requests or a script. A second tab must never undo a logout.
    pub async fn configure(
        &self,
        browser: &mut Browser,
        name: Option<&str>,
        initialize: bool,
    ) -> Result<()> {
        if !self.no_defaults || name.is_some() {
            browser
                .configure_context(name, &self.context, initialize)
                .await?;
        }
        if initialize {
            // Register once per context, before the first navigation.
            // Re-registering for each tab would duplicate event handlers.
            for command in self.script_commands(name) {
                Box::pin(browser.execute(command)).await?;
            }
        }
        Ok(())
    }
}

// Visibility is a query constraint. Apply it before an index selects
// a candidate and to the final result, unless the last filter already
// chose visibility explicitly. A nested "has" may intentionally look
// for a hidden child, so only its positional steps are constrained.
fn visible_steps(value: &mut Value, result: bool, depth: usize) -> Result<()> {
    ensure!(depth <= 16, "nested locator too deep");
    let Some(steps) = value.as_array_mut() else {
        return Ok(());
    };
    let mut filter = false;
    for mut step in std::mem::take(steps) {
        match step["by"].as_str() {
            Some("nth") => {
                if filter {
                    steps.push(json!({"by":"filter","value":{"visible":true}}));
                    filter = false;
                }
            }
            Some("filter") => {
                filter = !step["value"]["visible"].is_boolean();
                if let Some(options) = step.get_mut("value") {
                    for key in ["has", "hasNot"] {
                        if let Some(inner) = options.get_mut(key) {
                            visible_steps(inner, false, depth + 1)?;
                        }
                    }
                }
            }
            Some("and" | "or" | "within") => {
                if let Some(inner) = step.get_mut("value") {
                    visible_steps(inner, false, depth + 1)?;
                }
                filter = true;
            }
            // A retained element is an identity, not a new search.
            Some("handle") => filter = false,
            _ => filter = true,
        }
        steps.push(step);
    }
    if result && filter {
        steps.push(json!({"by":"filter","value":{"visible":true}}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_sandbox_is_a_launch_setting() -> Result<()> {
        let owner = Controller::new("cli", "sandbox");
        let parse = |params: &Value, access| {
            Profile::parse(Path::new("."), &owner, "browser", params, access)
        };
        let mut params = super::super::command::parse(&["open".into(), "--no-sandbox".into()])?;
        assert_eq!(
            parse(&params, Access::Direct)?.launch.chromium_sandbox,
            Some(false)
        );
        for access in [Access::HostTool, Access::Tool] {
            assert!(parse(&params, access).is_err());
        }
        params["configuration"] = json!({"browser":{"launchOptions":{"chromiumSandbox":false}}});
        params["chromiumSandbox"] = json!(true);
        assert_eq!(
            parse(&params, Access::Direct)?.launch.chromium_sandbox,
            Some(true)
        );
        params.as_object_mut().unwrap().remove("chromiumSandbox");
        assert_eq!(
            parse(&params, Access::Direct)?.launch.chromium_sandbox,
            Some(false)
        );
        Ok(())
    }

    #[test]
    fn preferences_belong_to_the_launching_host() -> Result<()> {
        let home = tempfile::tempdir()?;
        let owner = Controller::new("cli", "preferences");
        let parse = |p: &Value, access| Profile::parse(home.path(), &owner, "example", p, access);
        let opts = json!({"browser":"firefox","action":"open","firefoxUserPrefs":{"network.proxy.type":1,"sample":"test"}});
        let profile = parse(&opts, Access::Direct)?;
        assert_eq!(
            profile.launch.firefox_user_prefs["network.proxy.type"],
            BrowserPreference::Integer(1)
        );
        assert!(!profile.describe().to_string().contains("network.proxy"));
        for access in [Access::HostTool, Access::Tool] {
            assert!(parse(&opts, access).is_err());
            assert!(parse(&json!({"action":"open","browser":"webkit","webkitSettings":{"AllowFileAccessFromFileURLs":true}}),access).is_err());
            let profile = parse(
                &json!({"action":"open","browser":"webkit","webkitSettings":{"TabsToLinks":true}}),
                access,
            )?;
            assert_eq!(
                profile.launch.webkit_settings["TabsToLinks"],
                BrowserPreference::Flag(true)
            );
        }
        assert!(
            parse(
                &json!({"action":"open","browser":"webkit","webkitSettings":{"nested":{}}}),
                Access::Direct
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn retire_only_an_idle_managed_profile() -> Result<()> {
        let home = tempfile::tempdir()?;
        let owner = Controller::new("cli", "cleanup");
        let request = json!({"action":"delete-data","session":"managed","persistent":true});
        let profile = Profile::parse(home.path(), &owner, "managed", &request, Access::Direct)?;
        let path = profile.launch.profile.as_ref().unwrap();
        std::fs::create_dir_all(path)?;
        let remove = || delete_data(home.path(), &owner, request.clone());
        assert!(remove().is_err());
        let lock = std::fs::File::create_new(path.join("CyberHand.lock"))?;
        lock.try_lock()?;
        assert!(remove().is_err());
        drop(lock);
        #[cfg(windows)]
        {
            let reservation = profile.reserve_launch()?.unwrap();
            assert!(remove().is_err());
            assert!(profile.reserve_launch().is_err());
            drop(reservation);
        }
        assert_eq!(remove()?["result"]["deletedUserDataDir"], true);
        assert!(!path.exists());
        assert!(path.parent().unwrap().read_dir()?.next().is_none());
        assert_eq!(remove()?["result"]["existed"], false);
        Ok(())
    }

    #[test]
    fn profile_names_are_isolated_from_sessions_and_other_controllers() -> Result<()> {
        let home = tempfile::tempdir()?;
        let first = Controller::new("harness", "A");
        let second = Controller::new("harness", "B");
        let profile =
            |owner: &Controller, session: &str, request: &Value| -> Result<Option<PathBuf>> {
                Ok(
                    Profile::parse(home.path(), owner, session, request, Access::Tool)?
                        .launch
                        .profile,
                )
            };
        let mut request = json!({"action":"open","profileKey":"pay"});
        let path = profile(&first, "one", &request)?;
        assert!(path.as_ref().unwrap().starts_with(home.path()));
        assert_eq!(path, profile(&first, "two", &request)?);
        assert_ne!(path, profile(&second, "one", &request)?);
        request["browser"] = json!("msedge");
        assert_ne!(path, profile(&first, "one", &request)?);
        request["profileKey"] = json!("");
        assert!(profile(&first, "one", &request)?.is_none());
        request["userDataDir"] = json!(home.path());
        assert!(profile(&first, "one", &request).is_err());
        let dir = home.path().join("approved");
        let catalog = json!({"presets":{"payments":{"userDataDir":dir}}});
        std::fs::write(home.path().join("browser.jsonc"), catalog.to_string())?;
        let mut request = json!({"action":"open","profileKey":"payments","preset":"payments"});
        assert_eq!(profile(&first, "one", &request)?, Some(dir.clone()));
        request["profileKey"] = json!(dir);
        assert_eq!(profile(&second, "two", &request)?, Some(dir));
        request["profileKey"] = json!("wrong");
        assert!(profile(&first, "one", &request).is_err());
        Ok(())
    }

    #[test]
    fn device_layers_replace_geometry_without_changing_other_options() -> Result<()> {
        let owner = Controller::new("test", "profiles");
        let parse =
            |p: &Value| Profile::parse(Path::new("."), &owner, "default", p, Access::Direct);
        let mut p = json!({"action":"open","configuration":{
            "device":"iPhone 15","viewport":{"width":777,"height":666},
            "browser":{"contextOptions":{"locale":"de-DE","userAgent":"First","hasTouch":false}}
        }});
        let profile = parse(&p)?;
        assert_eq!(profile.context["viewport"]["width"], 777);
        assert_eq!(profile.context["userAgent"], "First");
        assert_eq!(profile.context["screen"]["height"], 852);
        p["device"] = json!("Blackberry PlayBook");
        p["userAgent"] = json!("Second");
        let next = parse(&p)?;
        assert_eq!(next.context["viewport"]["width"], 600);
        assert_eq!(next.context["userAgent"], "Second");
        assert_eq!(next.context["locale"], "de-DE");
        assert!(next.context.get("screen").is_none());
        let child = profile.context(&json!(devices()["Blackberry PlayBook"]))?;
        assert!(child.context.get("screen").is_none());
        assert!(child.context.get("device").is_none());
        assert_eq!(profile.context["screen"]["height"], 852);
        assert_eq!(
            profile.context(&json!({"device":"Pixel 10"}))?.context["viewport"]["width"],
            360
        );
        assert!(parse(&json!({"action":"attach","device":"Pixel 10"})).is_err());
        assert!(
            parse(&json!({"action":"attach"}))?
                .context
                .get("viewport")
                .is_none()
        );
        Ok(())
    }
}
