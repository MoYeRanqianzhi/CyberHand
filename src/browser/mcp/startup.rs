//! Trusted browser defaults for one MCP server. Resolve files at startup
//! before a peer can supply a session name or script. Each peer gets a
//! fresh pool and shares only these immutable launch settings.
use super::{Options, codegen::Language};
use crate::browser::{command, profile::Defaults, session_name};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf, rc::Rc};

// A single shape for command-line and file options lets either source
// supply the port. Validate combinations only after merging both.
#[derive(Default, clap::Args, serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Transport {
    /// Serve Streamable HTTP and legacy SSE. Zero selects a free port.
    #[arg(long)]
    pub port: Option<u16>,
    /// HTTP listen address. Defaults to loopback. Protect nonlocal connections with TLS.
    #[arg(long)]
    pub host: Option<String>,
    /// Accepted HTTP Host names or authorities, separated by commas. '*' accepts any host.
    #[arg(long, value_delimiter=',',num_args=1..,value_name="HOSTS")]
    pub allowed_hosts: Option<Vec<String>>,
}

#[derive(Default, clap::Args)]
pub(super) struct Startup {
    #[command(flatten)]
    destination: super::remote::Destination,
    /// Read browser and MCP defaults from a host JSON or JSONC file.
    #[arg(
        long,
        requires = "browser",
        conflicts_with = "browser_preset",
        value_name = "FILE"
    )]
    config: Option<String>,
    /// Register the default browser with local Playwright clients under this title or the MCP client's name.
    #[arg(long, requires = "browser", num_args=0..=1, value_name = "TITLE")]
    bind: Option<Option<String>>,
    /// Read exact form input aliases from a host dotenv file. No environment expansion.
    #[arg(long, requires = "browser", value_name = "FILE")]
    secrets: Option<PathBuf>,
    /// Default browser session name within each conversation.
    #[arg(long, requires = "browser", value_name = "NAME")]
    pub(super) session_name: Option<String>,
    /// Use this browser executable for new local sessions.
    #[arg(long, requires = "browser", value_name = "FILE")]
    executable_path: Option<PathBuf>,
    /// Launch without a visible browser window.
    #[arg(long, requires = "browser", conflicts_with = "headed")]
    headless: bool,
    /// Show newly launched browser windows.
    #[arg(long, requires = "browser")]
    headed: bool,
    /// Keep Chromium sandboxing enabled, overriding the host configuration.
    #[arg(long, requires = "browser", conflicts_with = "no_sandbox")]
    sandbox: bool,
    /// Disable Chromium sandboxing. Use only in an isolated test environment.
    #[arg(long, requires = "browser")]
    no_sandbox: bool,
    /// Explicitly share the default browser context among MCP connections.
    #[arg(long, requires = "browser")]
    pub(super) shared_browser_context: bool,
    /// Require a disposable profile for each new browser.
    #[arg(long, requires = "browser", conflicts_with = "user_data_dir")]
    isolated: bool,
    /// Reopen this persistent profile. Only one browser can own it at a time.
    #[arg(long, requires = "browser", value_name = "DIRECTORY")]
    user_data_dir: Option<PathBuf>,
    /// Seed local contexts with storage state from this host file.
    #[arg(long, requires = "browser", value_name = "FILE")]
    storage_state: Option<PathBuf>,
    /// Run a host JavaScript file in each new document, before page scripts.
    #[arg(long,requires="browser",num_args=1..,value_name="FILE")]
    init_script: Vec<PathBuf>,
    /// Run each default-exported JS or TypeScript hook once per tab before first use.
    #[arg(long,requires="browser",num_args=1..,value_name="FILE")]
    pub(super) init_page: Vec<PathBuf>,
    /// Permissions granted to new local contexts, e.g. geolocation.
    #[arg(long,requires="browser",value_delimiter=',',num_args=1..,value_name="PERMISSION")]
    grant_permissions: Vec<String>,
    /// Prevent pages in new contexts from registering service workers.
    #[arg(long, requires = "browser")]
    block_service_workers: bool,
    /// Override the default user agent for local contexts.
    #[arg(long, requires = "browser", value_name = "STRING")]
    user_agent: Option<String>,
    /// Limit browser and API requests to these HTTP origins (semicolon-separated).
    #[arg(
        long,
        requires = "browser",
        value_delimiter = ';',
        value_name = "ORIGINS"
    )]
    allowed_origins: Vec<String>,
    /// Block HTTP origins, taking priority over the allowlist (semicolon-separated).
    #[arg(
        long,
        requires = "browser",
        value_delimiter = ';',
        value_name = "ORIGINS"
    )]
    blocked_origins: Vec<String>,
    /// Proxy used by new local browsers.
    #[arg(long, requires = "browser", value_name = "URL")]
    proxy_server: Option<String>,
    /// Comma-separated proxy exclusions for --proxy-server.
    #[arg(long, requires = "proxy_server", value_name = "HOSTS")]
    proxy_bypass: Option<String>,
    /// Close an inactive browser after this many milliseconds. Zero disables expiry.
    #[arg(long,requires="browser",value_name="MS",value_parser=clap::value_parser!(u64).range(0..=604800000))]
    idle_timeout: Option<u64>,
}

// Use the same types for options read from JSON and from the CLI.
// Missing fields inherit defaults. Invalid fields fail before launch.
pub(super) fn setting<T: serde::de::DeserializeOwned>(
    file: &Value,
    key: &str,
) -> Result<Option<T>> {
    file.pointer(key)
        .map(|v| {
            serde_json::from_value(v.clone()).with_context(|| format!("invalid MCP setting {key}"))
        })
        .transpose()
}

pub(in crate::browser) fn scripts(paths: Vec<PathBuf>) -> Result<Rc<[String]>> {
    let mut remaining = 8_u64 << 20;
    let mut sources = vec![];
    ensure!(paths.len() <= 64, "use at most 64 initialization scripts");
    for path in paths {
        let file = std::fs::File::open(&path)
            .with_context(|| format!("opening init script {}", path.display()))?;
        ensure!(
            file.metadata()?.is_file(),
            "expected a regular initialization script"
        );
        let mut source = String::new();
        file.take(remaining + 1).read_to_string(&mut source)?;
        remaining = remaining
            .checked_sub(source.len() as u64)
            .context("initialization scripts exceed 8 MiB")?;
        sources.push(source);
    }
    Ok(sources.into())
}

fn binding(file: &Value) -> Result<Option<Option<String>>> {
    match file.pointer("/browser/bind") {
        None | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(None)),
        Some(Value::String(title)) => Ok(Some(Some(title.clone()))),
        _ => anyhow::bail!("expected browser.bind to be a boolean or title"),
    }
}

impl Defaults {
    // An explicit file or private preset can select a remote destination.
    // Keep this grant on one launch, outside both the shared service's
    // defaults and any script's command arguments.
    pub(in crate::browser) fn direct_open(
        home: &std::path::Path,
        p: &mut Value,
        host: Option<&Self>,
    ) -> Result<Box<Self>> {
        let file = if let Some(preset) = p.get("preset") {
            ensure!(p.get("configuration").is_none(), "choose preset or config");
            crate::browser::profile::read_preset(home, preset)?
        } else {
            p.as_object_mut()
                .unwrap()
                .remove("configuration")
                .unwrap_or_default()
        };
        if p.get("session").is_none()
            && let Some(session) = file.get("sessionName")
        {
            p["session"] = session.clone();
        }
        let mut defaults = Box::new(Self {
            grid: host.and_then(|h| h.grid.clone()),
            ..Self::default()
        });
        // A missing destination means local launch. Never interpret a
        // malformed remote setting as permission to start a local copy.
        if [
            "remoteEndpoint",
            "cdpEndpoint",
            "remoteHeaders",
            "cdpHeaders",
            "cdpTimeout",
        ]
        .iter()
        .any(|key| file["browser"].get(*key).is_some())
            || file.get("extension").is_some()
        {
            if let Some(isolated) = p.get("isolated").or_else(|| file.get("isolated")) {
                defaults.overrides["isolated"] = isolated.clone();
            }
            defaults.remote = super::remote::Destination::default().resolve(
                &file,
                &mut defaults.overrides,
                p.get("session").is_some(),
            )?;
        }
        // Publishing a freshly opened session is an opt-in. A file
        // supplied to attach must never republish an existing browser.
        if p["action"] == "open"
            && let Some(title) = binding(&file)?
        {
            ensure!(
                !defaults.remote.as_ref().is_some_and(|r| matches!(
                    r.mode,
                    crate::browser::connection::Transport::Playwright { .. }
                )),
                "cannot publish another Playwright server"
            );
            let title = title.unwrap_or(session_name(p)?.to_owned());
            defaults.registry = Some(crate::browser::server::registry::Registry::new(
                Some(title),
                p["preset"].as_str().map(str::to_owned),
                setting(p, "/_workspace")?,
            )?);
        }
        let allowed = setting::<Vec<String>>(&file, "/network/allowedOrigins")?.unwrap_or_default();
        let blocked = setting::<Vec<String>>(&file, "/network/blockedOrigins")?.unwrap_or_default();
        if !allowed.is_empty() || !blocked.is_empty() {
            ensure!(
                p["action"] == "open" && defaults.remote.is_none(),
                "HTTP origin filtering requires a locally launched browser"
            );
            defaults.origin_policy = Some(cyberhand_computer_use::browser::OriginPolicy::new(
                &allowed, &blocked,
            )?);
        }
        defaults.file = Some(file);
        Ok(defaults)
    }
}

impl Options {
    pub(super) fn load(&mut self, transport: &mut Transport) -> Result<Option<Rc<Defaults>>> {
        if self.browser.is_none() {
            return Ok(None);
        }
        let launch = &mut self.startup;
        let mut defaults = Defaults::default();
        let mut paths = vec![];
        let mut inputs = None;
        if let Some(path) = &launch.config {
            ensure!(
                path != "-",
                "MCP configuration requires a file, stdin carries MCP messages"
            );
            let mut file = command::configuration(path)?;
            super::environment::clear_disabled(&mut file);
            // This host-only table must never be merged into a browser
            // preset or sent to an external browser connection.
            inputs = file.as_object_mut().unwrap().remove("secrets");
            let base = std::path::absolute(path)?;
            let base = base.parent().context("expected a configuration file")?;
            self.settings.configure(&file)?;
            self.ignore_roots |= setting::<bool>(&file, "/ignoreRoots")?.unwrap_or(false);
            self.allow_unrestricted_file_access |=
                setting::<bool>(&file, "/allowUnrestrictedFileAccess")?.unwrap_or(false)
                    && self.browser_root.is_none();
            launch.shared_browser_context |=
                setting::<bool>(&file, "/sharedBrowserContext")?.unwrap_or(false);
            if setting::<bool>(&file, "/browser/isolated")?.unwrap_or(false)
                || setting::<bool>(&file, "/isolated")?.unwrap_or(false)
            {
                launch.shared_browser_context = false;
            }
            if launch.bind.is_none() {
                launch.bind = binding(&file)?;
            }
            if self.tools.caps.is_none() {
                self.tools.caps = setting(&file, "/capabilities")?;
            }
            if setting::<bool>(&file, "/webmcp")? == Some(false) {
                self.tools.no_webmcp = true;
            }
            self.output.configure(&file, base)?;
            if self.codegen.is_none() {
                self.codegen = setting::<Language>(&file, "/codegen")?;
            }
            if launch.session_name.is_none() {
                launch.session_name = setting(&file, "/sessionName")?;
            }
            if launch.idle_timeout.is_none() {
                launch.idle_timeout = setting(&file, "/timeouts/idle")?;
            }
            if launch.init_script.is_empty() {
                for path in
                    setting::<Vec<PathBuf>>(&file, "/browser/initScript")?.unwrap_or_default()
                {
                    paths.push(base.join(path))
                }
            }
            if launch.allowed_origins.is_empty() {
                launch.allowed_origins =
                    setting(&file, "/network/allowedOrigins")?.unwrap_or_default()
            }
            if launch.blocked_origins.is_empty() {
                launch.blocked_origins =
                    setting(&file, "/network/blockedOrigins")?.unwrap_or_default()
            }
            if let Some(server) = setting::<Transport>(&file, "/server")? {
                transport.port = transport.port.or(server.port);
                transport.host = transport.host.take().or(server.host);
                transport.allowed_hosts = transport.allowed_hosts.take().or(server.allowed_hosts);
            }
            if launch.init_page.is_empty() {
                for path in setting::<Vec<PathBuf>>(&file, "/browser/initPage")?.unwrap_or_default()
                {
                    launch.init_page.push(base.join(path));
                }
            }
            defaults.file = Some(file);
        }
        if self.tools.vision {
            self.tools
                .caps
                .get_or_insert_default()
                .push(super::Capability::Vision);
        }
        // A request for isolation always wins, including when it came
        // from a configuration file and sharing came from the CLI.
        launch.shared_browser_context &= !launch.isolated;
        self.settings.inputs = super::inputs::Inputs::load(launch.secrets.as_deref(), inputs)?;
        if let Some(session) = &launch.session_name {
            session_name(&json!({"session":session}))?;
        }
        paths.append(&mut launch.init_script);
        defaults.scripts = scripts(paths)?;
        defaults.disable_webmcp = self.tools.no_webmcp;
        defaults.allow_file_navigation = self.allow_unrestricted_file_access;
        let p = &mut defaults.overrides;
        if let Some(path) = &launch.executable_path {
            p["executable"] = json!(path)
        }
        if let Some(path) = &launch.user_data_dir {
            p["userDataDir"] = json!(path)
        }
        if let Some(path) = &launch.storage_state {
            p["storageState"] = json!(path)
        }
        if let Some(ua) = &launch.user_agent {
            p["userAgent"] = json!(ua)
        }
        if let Some(ms) = launch.idle_timeout {
            ensure!(ms <= 604_800_000, "idle timeout must not exceed seven days");
            p["idleTimeout"] = json!(ms);
        }
        if launch.isolated {
            p["isolated"] = json!(true)
        }
        if launch.headed || launch.headless {
            p["headed"] = json!(launch.headed)
        }
        if launch.sandbox || launch.no_sandbox {
            p["chromiumSandbox"] = json!(launch.sandbox)
        }
        if launch.block_service_workers {
            p["serviceWorkers"] = json!("block")
        }
        if !launch.grant_permissions.is_empty() {
            p["permissions"] = json!(launch.grant_permissions)
        }
        if let Some(url) = &launch.proxy_server {
            p["proxy"] =
                json!({"server":url,"bypass":launch.proxy_bypass.as_deref().unwrap_or("")});
        }
        defaults.remote = launch.destination.resolve(
            defaults.file.as_ref().unwrap_or(&Value::Null),
            p,
            launch.session_name.is_some(),
        )?;
        if let Some(title) = launch.bind.take() {
            ensure!(
                !defaults.remote.as_ref().is_some_and(|r| matches!(
                    r.mode,
                    crate::browser::connection::Transport::Playwright { .. }
                )),
                "cannot publish another Playwright server"
            );
            defaults.registry = Some(crate::browser::server::registry::Registry::new(
                title,
                self.browser_preset.clone(),
                None,
            )?);
        }
        if defaults.remote.is_some() {
            ensure!(
                self.browser_preset.is_none(),
                "choose either a default browser connection or a browser preset"
            );
            ensure!(
                launch.allowed_origins.is_empty() && launch.blocked_origins.is_empty(),
                "HTTP origin filtering requires a locally launched browser"
            );
        }
        if !p.is_null() {
            command::resolve_files(&std::env::current_dir()?, p)?;
        }
        if !launch.allowed_origins.is_empty() || !launch.blocked_origins.is_empty() {
            defaults.origin_policy = Some(cyberhand_computer_use::browser::OriginPolicy::new(
                &launch.allowed_origins,
                &launch.blocked_origins,
            )?);
        }
        if defaults.file.is_none()
            && defaults.registry.is_none()
            && defaults.remote.is_none()
            && p.is_null()
            && defaults.scripts.is_empty()
            && !defaults.disable_webmcp
            && !defaults.allow_file_navigation
            && defaults.origin_policy.is_none()
        {
            return Ok(None);
        }
        Ok(Some(Rc::new(defaults)))
    }
}
