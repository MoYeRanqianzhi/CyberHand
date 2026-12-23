//! Skydive account operations are local to the invoking process. The
//! resident control protocol never carries login prompts, URLs or tokens.
mod panel;
pub(crate) use panel::{Action, Update, Wait};

use crate::{controls::AppSettings, runtime::runtime};
use anyhow::{Context, Result, ensure};
use cyberhand::agent::skydive::account::{self, Prompt, Usage};
use cyberhand_config::{Config, Model, home, read_jsonc};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Use this Skydive profile instead of app.skydive for this operation.
    #[arg(long, global = true, value_name = "PROVIDER/MODEL")]
    model: Option<String>,
    #[command(subcommand)]
    operation: Operation,
}

#[derive(clap::Subcommand)]
enum Operation {
    /// Show configured Skydive profiles and local login states offline.
    List,
    /// Inspect the selected profile without starting a call or contacting it.
    Status,
    /// Authorize this application with the configured issuer.
    Login {
        /// Use a short user code instead of a browser callback.
        #[arg(long, conflicts_with = "manual")]
        device: bool,
        /// Print the browser URL locally instead of launching it.
        #[arg(long)]
        manual: bool,
    },
    /// Check service assignment and usage without sending a screen or audio.
    Probe {
        /// Query every configured Skydive backend, refreshing its own login if needed.
        #[arg(long, conflicts_with = "model")]
        all: bool,
    },
    /// Forget the selected profile's local login. Does not revoke a browser session.
    Logout,
}

fn eligible(model: &Model) -> bool {
    model.supports_skydive
        && (!model.skydive_url.is_empty() || !model.skydive_backend_url.is_empty())
}

type Readings = BTreeMap<String, Result<Usage>>;

// A comparison can contact several operators and rotate their grants.
// Keep it explicit, serial and cancellable. A failed lookup belongs to
// that row and must not hide the successful readings for other profiles.
async fn compare<'a>(
    home: &Path,
    profiles: impl Iterator<Item = (&'a String, &'a Model)>,
) -> Readings {
    let mut readings = BTreeMap::new();
    for (id, model) in profiles.filter(|(_, m)| !m.skydive_backend_url.is_empty()) {
        readings.insert(id.clone(), account::probe(home, model).await);
    }
    readings
}

fn local(home: &Path, id: &str, model: &Model) -> Result<Value> {
    let authentication = if model.skydive_oauth.is_some() {
        "oauth"
    } else if model.api_key_env.is_some() {
        "environment"
    } else {
        "optional"
    };
    Ok(
        json!({"profile":id,"authentication":authentication,"state":account::status(home,model)?,
        "discovery":!model.skydive_backend_url.is_empty(),"call":model.skydive_call_endpoint().is_some()}),
    )
}

// The sign-in URL includes a one-use state. Only send it to the
// originating terminal when manual opening is necessary or requested.
fn terminal(prompt: Prompt, manual: bool) -> Result<bool> {
    match prompt {
        Prompt::Browser {
            url,
            device_available,
        } => {
            if !manual && open(&url) {
                eprintln!("Finish Skydive sign-in in your browser.");
            } else if !manual && device_available {
                return Ok(false);
            } else {
                eprintln!("Open in your browser to sign in\n{url}");
            }
        }
        Prompt::Device {
            verification_uri,
            user_code,
        } => {
            eprintln!("Open {verification_uri} and enter {user_code}");
        }
    }
    Ok(true)
}

impl Args {
    pub(super) fn run(self) -> Result<()> {
        let home = home()?;
        let result=runtime()?.block_on(async {
            tokio::select! {
                biased;
                Ok(())=tokio::signal::ctrl_c()=>anyhow::bail!("Skydive account operation cancelled"),
                result=Box::pin(self.execute(&home))=>result,
            }
        })?;
        println!("{result}");
        Ok(())
    }

    async fn execute(&self, home: &Path) -> Result<Value> {
        let config = Config::read(home)?;
        let app: AppSettings = read_jsonc(home, "app")?;
        let profiles = || config.models.iter().filter(|(_, m)| eligible(m));
        match self.operation {
            Operation::List => {
                ensure!(self.model.is_none(), "list covers all Skydive profiles");
                let rows = profiles()
                    .map(|(id, model)| {
                        let mut row = local(home, id, model)
                            .unwrap_or_else(|_| json!({"profile":id,"state":"unavailable"}));
                        row["selected"] = json!(Some(id) == app.skydive.as_ref());
                        row
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({"profiles":rows}));
            }
            Operation::Probe { all: true } => {
                let rows = compare(home, profiles())
                    .await
                    .into_iter()
                    .map(|(id, result)| match result {
                        Ok(usage) => json!({"profile":id,"usage":usage}),
                        Err(error) => json!({"profile":id,"error":error.to_string()}),
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({"profiles":rows}));
            }
            _ => {}
        }
        let id = self.model.as_ref().or(app.skydive.as_ref()).context(
            "Set app.skydive or use --model PROVIDER/MODEL. Run chh skydive list to see profiles",
        )?;
        let model = config
            .models
            .get(id)
            .filter(|m| eligible(m))
            .context("Unknown Skydive profile")?;
        match self.operation {
            Operation::Login { device, manual } => {
                account::login(home, model, device, |p| terminal(p, manual)).await?
            }
            Operation::Probe { all: false } => {
                let usage = account::probe(home, model).await?;
                return Ok(json!({"profile":id,"usage":usage}));
            }
            Operation::Logout => account::logout(home, model).await?,
            Operation::Status => {}
            Operation::List | Operation::Probe { all: true } => unreachable!(),
        }
        local(home, id, model)
    }
}

// The URL is an already validated HTTP(S) endpoint. Pass it directly to
// the OS URI handler, never interpolate it into a shell command.
#[cfg(windows)]
fn open(url: &reqwest::Url) -> bool {
    use std::ptr::null;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let address: Vec<_> = url.as_str().encode_utf16().chain([0]).collect();
    // SAFETY: both UTF-16 strings are nul-terminated and remain alive
    // until ShellExecuteW returns. Success is a value greater than 32.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            windows_sys::w!("open"),
            address.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
            > 32
    }
}

#[cfg(target_os = "linux")]
fn open(url: &reqwest::Url) -> bool {
    let Ok(bus) = dbus::blocking::Connection::new_session() else {
        return false;
    };
    let portal = bus.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        std::time::Duration::from_secs(3),
    );
    let result: Result<(dbus::Path<'static>,), dbus::Error> = portal.method_call(
        "org.freedesktop.portal.OpenURI",
        "OpenURI",
        ("", url.as_str(), dbus::arg::PropMap::new()),
    );
    result.is_ok()
}
