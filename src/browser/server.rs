//! A controller can publish a fresh isolated server or lend its current
//! pages. Only trusted configuration may grant a tool the latter. Script
//! lifetimes come from the interpreter host, never a parameter in the VM.
pub(super) mod registry;
use super::{Access, Browser, Instance, profile::Profile};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{LaunchSignals, ServerOptions};
use serde_json::{Value, json};
use uuid::Uuid;

// The process owner can configure a foreground server directly. Keep
// configuration parsing identical to a local launch and never feed the
// resulting paths back into the channel's handshake or discovery line.
pub(crate) fn server_template(
    home: &std::path::Path,
    browser: Option<String>,
    config: Option<String>,
) -> Result<(
    super::Launch,
    Option<cyberhand_computer_use::browser::SeleniumGrid>,
    ServerOptions,
    std::time::Duration,
    LaunchSignals,
)> {
    let settings = config
        .as_deref()
        .map(super::command::configuration)
        .transpose()?
        .unwrap_or_else(|| json!({}));
    let mut endpoint = json!({});
    for key in [
        "host",
        "port",
        "wsPath",
        "allowedHosts",
        "workspaceDir",
        "metadata",
    ] {
        if let Some(value) = settings.get(key) {
            endpoint[key] = value.clone();
        }
    }
    // Signal handling controls the lifetime of this foreground process.
    // Only the host's launch template can change it, never a remote peer.
    let nested = settings["browser"]
        .get("launchOptions")
        .unwrap_or(&settings["launchOptions"]);
    let mut signals = json!({});
    for key in ["handleSIGINT", "handleSIGTERM", "handleSIGHUP"] {
        if let Some(value) = settings.get(key).or_else(|| nested.get(key)) {
            signals[key] = value.clone();
        }
    }
    let mut p = json!({"action":"launch-server","configuration": settings,"isolated":true});
    if let Some(browser) = browser {
        p["browser"] = json!(browser);
    }
    let profile = Profile::parse(
        home,
        &super::Controller::cli(None)?,
        "server",
        &p,
        Access::Direct,
    )?;
    Ok((
        profile.launch,
        profile.grid,
        serde_json::from_value(endpoint)?,
        profile.slow_mo,
        serde_json::from_value(signals)?,
    ))
}

pub(super) struct Binding {
    // Only an explicitly configured MCP host registers with other
    // local clients. The record expires together with the listener.
    registration: Option<registry::Registration>,
    run: Option<Uuid>,
    direct: bool,
    pub dedicated: bool,
    pub(super) title: Option<String>,
    engine: super::Engine,
    shared: bool,
    // Kept only in the owning slot. Summaries, traces and dashboard
    // enumeration must never include this bearer capability.
    endpoint: String,
}

fn run(p: &Value) -> Result<Option<Uuid>> {
    p["_site"]
        .get("run")
        .map(|v| {
            Ok(Uuid::parse_str(
                v.as_str().context("invalid server owner")?,
            )?)
        })
        .transpose()
}

impl Binding {
    pub(super) fn named(&self, name: &str) -> Option<(String, super::Engine)> {
        (self.direct && self.title.as_deref() == Some(name))
            .then(|| (self.endpoint.clone(), self.engine))
    }

    pub fn permits(&self, endpoint: &str, p: &Value) -> bool {
        !self.direct
            && self.endpoint == endpoint
            && self.run.is_some()
            && run(p).ok() == Some(self.run)
    }

    pub fn expires_with(&self, ending: Option<Uuid>) -> bool {
        self.run
            .is_some_and(|owner| ending.is_none_or(|id| id == owner))
    }
    pub fn check(&self, access: Access, p: &Value) -> Result<()> {
        ensure!(
            access == Access::Direct || (!self.direct && self.run == run(p)?),
            "this server belongs to another run or the local host"
        );
        Ok(())
    }
    pub async fn publish(
        browser: &mut Browser,
        profile: &Profile,
        access: Access,
        p: &Value,
        dedicated: bool,
    ) -> Result<Self> {
        let owner = run(p)?;
        let shared = !dedicated && p["isolated"] != true;
        ensure!(
            !shared || access == Access::Direct || profile.allow_binding,
            "publishing existing pages requires allowBrowserBinding in the host preset"
        );
        let mut input = json!({});
        if let Some(hosts) = &profile.allowed_hosts {
            // A script may repeat the proxy list supplied by the host,
            // but cannot widen it for an existing shared session.
            ensure!(
                access == Access::Direct || p.get("allowedHosts").is_none_or(|v| v == hosts),
                "allowedHosts must match the host preset"
            );
            input["allowedHosts"] = hosts.clone();
        }
        for key in [
            "host",
            "port",
            "wsPath",
            "allowedHosts",
            "workspaceDir",
            "metadata",
        ] {
            if let Some(v) = p.get(key) {
                input[key] = v.clone()
            }
        }
        let options: ServerOptions = serde_json::from_value(input)?;
        // A task cannot reserve a fixed port or choose a guessable path
        // that a web document could predict before the server is running.
        if access != Access::Direct {
            ensure!(
                options.port.unwrap_or(0) == 0 && options.ws_path.is_none(),
                "custom server ports and WebSocket paths require the local CLI"
            );
        }
        let endpoint = if shared {
            browser
                .bind(
                    p["title"].as_str().context("provide a server title")?,
                    options,
                )
                .await?
        } else {
            browser.bind_isolated(options).await?
        };
        Ok(Self {
            registration: None,
            run: owner,
            direct: access == Access::Direct,
            engine: browser.engine(),
            title: (!dedicated && access == Access::Direct)
                .then(|| p["title"].as_str().map(str::to_owned))
                .flatten(),
            dedicated,
            shared,
            endpoint,
        })
    }

    pub fn receipt(&self, browser: &Browser) -> Value {
        let mut result = json!({"endpoint":self.endpoint,"isolated":!self.shared});
        if self.dedicated {
            result["pid"] = json!(browser.process_id());
        }
        result
    }
}

impl Instance {
    pub(super) async fn stop_binding(&mut self) -> Result<()> {
        self.browser.native_mut()?.unbind().await?;
        // A server launched by a script must still be closed at the end
        // of that run if a reviewer has disconnected its clients.
        if !self.binding.as_ref().is_some_and(|b| b.dedicated) {
            self.binding = None
        }
        Ok(())
    }
}
