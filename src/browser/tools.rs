//! Foreground page commands own one native browser. Nothing is registered
//! with the resident service, so a screenshot cannot reuse a session or
//! change another controller's selection, cookies or artifact directories.
use super::{Access, Browser, Controller, Engine, command, profile::Profile};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{Args, Subcommand};
use cyberhand_computer_use::browser::{HarContent, HarFilter, HarOptions, devices};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Save a page image in a new PNG, JPEG or WebP file.
    Screenshot {
        #[command(flatten)]
        page: Box<Capture>,
        /// Capture the entire scrollable document.
        #[arg(long)]
        full_page: bool,
    },
    /// Print a page to a new PDF file using Chromium.
    Pdf {
        #[command(flatten)]
        page: Box<Capture>,
        /// Letter, Legal, Tabloid, Ledger or A0 through A6.
        #[arg(long)]
        paper_format: Option<String>,
    },
}

#[derive(Args)]
pub(crate) struct Capture {
    #[command(flatten)]
    settings: Settings,
    url: String,
    filename: PathBuf,
    /// Wait for a visible element before capturing the page.
    #[arg(long)]
    wait_for_selector: Option<String>,
    /// Additional wait after navigation and selector matching, in milliseconds.
    #[arg(long)]
    wait_for_timeout: Option<u64>,
}

#[derive(Args)]
struct Settings {
    /// Browser type (chromium, firefox, webkit or cr, ff, wk).
    #[arg(short, long)]
    browser: Option<String>,
    /// Installed Chrome or Edge channel.
    #[arg(long)]
    channel: Option<String>,
    /// Named browser settings from the local catalog.
    #[arg(long, conflicts_with = "config")]
    preset: Option<String>,
    /// Local JSONC or INI browser configuration.
    #[arg(long)]
    config: Option<String>,
    #[arg(long)]
    executable_path: Option<PathBuf>,
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
    #[arg(long)]
    device: Option<String>,
    /// CSS pixel dimensions (WIDTH,HEIGHT or WIDTHxHEIGHT).
    #[arg(long)]
    viewport_size: Option<String>,
    #[arg(long)]
    user_agent: Option<String>,
    #[arg(long)]
    lang: Option<String>,
    #[arg(long)]
    timezone: Option<String>,
    #[arg(long)]
    color_scheme: Option<String>,
    /// Latitude and longitude in degrees.
    #[arg(long, allow_hyphen_values = true)]
    geolocation: Option<String>,
    #[arg(long)]
    block_service_workers: bool,
    #[arg(long)]
    proxy_server: Option<String>,
    #[arg(long, requires = "proxy_server")]
    proxy_bypass: Option<String>,
    /// HTTP authentication (username:password). Prefer a private preset.
    #[arg(long)]
    http_credentials: Option<String>,
    #[arg(long)]
    load_storage: Option<String>,
    #[arg(long)]
    save_storage: Option<PathBuf>,
    #[arg(long)]
    save_har: Option<PathBuf>,
    #[arg(long, requires = "save_har")]
    save_har_glob: Option<String>,
    /// Per-operation timeout in milliseconds, capped at five minutes.
    #[arg(long, default_value_t = 30_000)]
    timeout: u64,
}

fn browser_type(name: &str) -> Result<Engine> {
    Ok(match name {
        "cr" | "chromium" => Engine::Chromium,
        "ff" | "firefox" => Engine::Firefox,
        "wk" | "webkit" => Engine::WebKit,
        _ => anyhow::bail!("expected chromium, firefox or webkit"),
    })
}

// Parse user information at the boundary. It must never become part
// of a browser command line, an artifact receipt or an origin header.
fn proxy(server: &str, bypass: Option<&str>) -> Result<Value> {
    let mut value = json!({"server":server,"bypass":bypass});
    if server.contains('@') {
        let mut url = Url::parse(server).context("expected proxy URL with scheme")?;
        let decode = |s: &str| -> Result<String> {
            let query = format!("value={}", s.replace('+', "%2B").replace('&', "%26"));
            let parsed = Url::parse(&format!("http://localhost/?{query}"))?;
            let (_, value) = parsed
                .query_pairs()
                .next()
                .context("invalid proxy settings")?;
            Ok(value.into_owned())
        };
        value["username"] = json!(decode(url.username())?);
        if let Some(password) = url.password() {
            value["password"] = json!(decode(password)?);
        }
        url.set_password(None)
            .map_err(|_| anyhow::anyhow!("invalid proxy"))?;
        url.set_username("")
            .map_err(|_| anyhow::anyhow!("invalid proxy"))?;
        value["server"] = json!(url.as_str());
    }
    Ok(value)
}

impl Settings {
    fn limit(&self) -> u64 {
        if self.timeout == 0 {
            300_000
        } else {
            self.timeout.min(300_000)
        }
    }

    fn profile(&self, home: &Path, headed: bool, engine: Option<Engine>) -> Result<Profile> {
        let mut p = json!({"action":"open","headed":headed,"timeout":self.limit()});
        if let Some(config) = &self.config {
            p["configuration"] = command::configuration(config)?;
        }
        if let Some(name) = &self.preset {
            p["preset"] = json!(name);
        }
        let mut browser = engine.or(self.browser.as_deref().map(browser_type).transpose()?);
        if let Some(channel) = &self.channel {
            let chosen: Engine = serde_json::from_value(json!(channel))?;
            ensure!(
                chosen.family() == "chromium" && browser.is_none_or(|b| b == Engine::Chromium),
                "a Chromium channel requires a Chromium browser"
            );
            browser = Some(chosen);
        }
        if let Some(device) = &self.device {
            let item = devices()
                .get(device)
                .context("unknown device. Use browser devices to list names")?;
            if self.config.is_none() && self.preset.is_none() {
                browser.get_or_insert(item.default_browser_type);
            }
            p["device"] = json!(device);
        }
        if let Some(engine) = browser {
            p["browser"] = json!(engine)
        }
        for (key, path) in [
            ("userDataDir", &self.user_data_dir),
            ("executable", &self.executable_path),
        ] {
            if let Some(path) = path {
                p[key] = json!(std::path::absolute(path)?);
            }
        }
        for (key, value) in [
            ("locale", &self.lang),
            ("userAgent", &self.user_agent),
            ("timezoneId", &self.timezone),
            ("colorScheme", &self.color_scheme),
        ] {
            if let Some(value) = value {
                p[key] = json!(value)
            }
        }
        if let Some(raw) = &self.viewport_size {
            let (width, height) = raw
                .split_once([',', 'x'])
                .context("expected WIDTH,HEIGHT")?;
            p["viewport"] = command::viewport_size(&format!("{}x{}", width.trim(), height.trim()))?;
        }
        if let Some(raw) = &self.geolocation {
            let (a, b) = raw.split_once(',').context("expected latitude,longitude")?;
            let (lat, lon) = (a.trim().parse::<f64>()?, b.trim().parse::<f64>()?);
            ensure!(
                (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon),
                "invalid coordinates"
            );
            p["geolocation"] = json!({"latitude":lat,"longitude":lon});
            p["permissions"] = json!(["geolocation"]);
        }
        if self.block_service_workers {
            p["serviceWorkers"] = json!("block");
        }
        if let Some(server) = &self.proxy_server {
            p["proxy"] = proxy(server, self.proxy_bypass.as_deref())?;
        }
        if let Some(credentials) = &self.http_credentials {
            let (user, password) = credentials
                .split_once(':')
                .context("expected username:password")?;
            p["httpCredentials"] = json!({"username":user,"password":password});
        }
        if let Some(path) = &self.load_storage {
            p["storageState"] =
                serde_json::from_slice(&command::read(path)?).context("invalid storage state")?;
        }
        let profile = Profile::parse(
            home,
            &Controller::cli(None)?,
            "foreground",
            &p,
            Access::Direct,
        )?;
        ensure!(profile.electron.is_none(), "expected a browser preset");
        Ok(profile)
    }

    // A local file can be opened only when the caller named it directly.
    // In particular, a remote page cannot choose a local input path.
    fn address(&self, profile: &mut Profile, raw: &str) -> Result<String> {
        let url = if Path::new(raw).is_file() {
            Url::from_file_path(std::path::absolute(raw)?)
                .map_err(|_| anyhow::anyhow!("expected a local file"))?
        } else if let Some(base) = profile.base_url() {
            Url::parse(base)?.join(raw)?
        } else if raw.contains("://") || raw.starts_with("about:") || raw.starts_with("data:") {
            Url::parse(raw)?
        } else {
            Url::parse(&format!("http://{raw}"))?
        };
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "use HTTP credentials separately from the page address"
        );
        if url.scheme() == "file" {
            profile.launch.allow_file_navigation = true;
        }
        Ok(url.into())
    }

    fn outputs(&self, primary: Option<&Path>) -> Result<()> {
        let mut planned = Vec::new();
        for path in [
            primary,
            self.save_storage.as_deref(),
            self.save_har.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let path = std::path::absolute(path)?;
            ensure!(
                !path.try_exists()? && !planned.contains(&path),
                "choose separate new output files"
            );
            ensure!(
                path.parent().is_some_and(Path::is_dir),
                "output directory must exist"
            );
            planned.push(path);
        }
        Ok(())
    }

    fn begin_har(
        &self,
        browser: &Browser,
    ) -> Result<Option<cyberhand_computer_use::browser::HarRecording>> {
        self.save_har
            .as_ref()
            .map(|path| {
                browser.start_har(
                    None,
                    HarOptions {
                        content: if zipped(path) {
                            HarContent::Attach
                        } else {
                            HarContent::Embed
                        },
                        url_filter: self.save_har_glob.clone().map(HarFilter::Glob),
                        ..Default::default()
                    },
                )
            })
            .transpose()
    }

    async fn finish(
        &self,
        browser: &Browser,
        har: Option<cyberhand_computer_use::browser::HarRecording>,
        out: &mut Value,
    ) -> Result<()> {
        if let (Some(recording), Some(path)) = (har, &self.save_har) {
            let archive = recording.stop().await?;
            let mut data = if zipped(path) {
                json!({"result":{"base64":STANDARD.encode(archive.zip()?),"mime":"application/zip"}})
            } else {
                json!({"result":archive.manifest})
            };
            command::deliver(&mut data, Some(path), "har-stop", false)?;
            out["har"] = data["result"].take();
        }
        if let Some(path) = &self.save_storage {
            let state = browser.storage_state(None, Default::default()).await?;
            let mut data = json!({"result":state});
            command::deliver(&mut data, Some(path), "state-save", false)?;
            out["storage"] = data["result"].take();
        }
        Ok(())
    }
}

fn zipped(path: &Path) -> bool {
    path.extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("zip"))
}

async fn launch(profile: &Profile) -> Result<Browser> {
    #[cfg(windows)]
    let _reservation = profile.reserve_launch()?;
    let mut browser = Box::pin(Browser::launch(profile.launch.clone())).await?;
    browser.set_slow_mo(profile.slow_mo);
    if let Err(e) = Box::pin(profile.configure(&mut browser, None, true)).await {
        let _ = Box::pin(browser.close()).await;
        return Err(e);
    }
    Ok(browser)
}

async fn navigate(browser: &mut Browser, url: &str, timeout: u64) -> Result<()> {
    Box::pin(
        browser.execute(json!({"action":"goto","url":url,"timeout":timeout,"waitUntil":"load"})),
    )
    .await?;
    Ok(())
}

impl Capture {
    async fn execute(&self, home: &Path, mut request: Value) -> Result<Value> {
        let settings = &self.settings;
        settings.outputs(Some(&self.filename))?;
        let mut profile = settings.profile(home, false, None)?;
        let pdf = request["action"] == "pdf";
        ensure!(
            !pdf || profile.launch.browser.family() == "chromium",
            "PDF output requires Chromium"
        );
        let url = settings.address(&mut profile, &self.url)?;
        let mut browser = Box::pin(launch(&profile)).await?;
        let result = async {
            let har = settings.begin_har(&browser)?;
            let limit = settings.limit();
            Box::pin(navigate(&mut browser, &url, limit)).await?;
            if let Some(target) = &self.wait_for_selector {
                Box::pin(
                    browser.execute(json!({"action":"wait-for","target":target,"timeout":limit})),
                )
                .await?;
            }
            if let Some(delay) = self.wait_for_timeout {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            request["timeout"] = json!(limit);
            request["path"] = json!(self.filename);
            let mut out = Box::pin(browser.execute(request)).await?;
            command::deliver(
                &mut out,
                Some(&self.filename),
                if pdf { "pdf" } else { "screenshot" },
                false,
            )?;
            settings.finish(&browser, har, &mut out).await?;
            out["status"] = json!("ok");
            Ok::<_, anyhow::Error>(out)
        }
        .await;
        let closed = Box::pin(browser.close()).await;
        let out = result?;
        closed?;
        Ok(out)
    }
}

impl Command {
    pub(crate) async fn execute(self, home: &Path) -> Result<Value> {
        match self {
            Self::Screenshot { page, full_page } => {
                Box::pin(page.execute(home, json!({"action":"screenshot","fullPage":full_page})))
                    .await
            }
            Self::Pdf { page, paper_format } => {
                let mut p = json!({"action":"pdf"});
                if let Some(format) = paper_format {
                    p["format"] = json!(format)
                }
                Box::pin(page.execute(home, p)).await
            }
        }
    }
}
