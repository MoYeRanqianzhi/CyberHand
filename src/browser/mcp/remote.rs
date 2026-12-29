//! Resolve a single browser destination from trusted startup settings.
//! The handshake, its headers and extension options stay together. No
//! request can switch transports while keeping the original grants.
use super::startup::setting;
use crate::browser::connection::{Connection, Remote, Transport};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{Approval, Extension};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default, clap::Args)]
pub(super) struct Destination {
    /// Connect to this CDP, Web Inspector, remote-debugging:// or extension:// address.
    #[arg(long, requires = "browser", value_name = "URL")]
    cdp_endpoint: Option<String>,
    /// Send one or more "Name: value" headers to this debugger.
    #[arg(long,requires="browser",num_args=1..,value_name="HEADER")]
    cdp_header: Vec<String>,
    /// Timeout for a debugger or extension connection in milliseconds.
    #[arg(long, requires = "browser", value_name = "MS")]
    cdp_timeout: Option<u64>,
    /// Connect to a Playwright server by URL, local pipe or registered browser title.
    #[arg(long, requires = "browser", value_name = "ENDPOINT")]
    endpoint: Option<String>,
    /// Send one or more "Name: value" headers to an explicit Playwright server.
    #[arg(long,requires="browser",num_args=1..,value_name="HEADER")]
    remote_header: Vec<String>,
    /// Request tab sharing through the Playwright or CyberHand extension.
    #[arg(long,requires="browser",num_args=0..=1,default_missing_value="playwright",value_parser=["playwright","cyberhand"])]
    extension: Option<String>,
    /// Select the browser profile directory for the extension invitation.
    #[arg(long, requires = "browser", value_name = "NAME")]
    profile_dir_name: Option<String>,
    /// Ask the extension to keep controlled tabs in the background.
    #[arg(long, requires = "browser")]
    background: bool,
    /// Do not group tabs approved through the extension.
    #[arg(long, requires = "browser")]
    no_tab_group: bool,
    /// Color of the extension tab group.
    #[arg(long, requires = "browser", value_name = "COLOR")]
    session_color: Option<String>,
    /// Ask the extension to resume a matching named group, subject to its own approval rules.
    #[arg(long, requires = "browser")]
    resume_session: bool,
    /// Ask the extension to close granted tabs on disconnect, including manually selected tabs.
    #[arg(long, requires = "browser")]
    close_tabs_on_disconnect: bool,
}

type Headers = BTreeMap<String, String>;

// Header names are case-insensitive. Never append a second copy under a
// different spelling or include a rejected header value in diagnostics.
fn insert(headers: &mut Headers, name: &str, value: &str) -> Result<()> {
    let key = HeaderName::from_bytes(name.as_bytes()).context("invalid connection header name")?;
    HeaderValue::from_str(value).context("invalid connection header value")?;
    headers.insert(key.as_str().into(), value.into());
    Ok(())
}

fn headers(file: &Value, key: &str, output: &mut Headers) -> Result<()> {
    for (name, value) in setting::<Headers>(file, key)?.unwrap_or_default() {
        insert(output, &name, &value)?;
    }
    Ok(())
}

impl Destination {
    pub(super) fn resolve(
        &self,
        file: &Value,
        overrides: &mut Value,
        named: bool,
    ) -> Result<Option<Remote>> {
        let cdp = self
            .cdp_endpoint
            .clone()
            .or(setting(file, "/browser/cdpEndpoint")?);
        let timeout = self.cdp_timeout.or(setting(file, "/browser/cdpTimeout")?);
        let extension_url = cdp
            .as_deref()
            .is_some_and(|s| s.starts_with("extension://"));
        let extension = self.extension.is_some()
            || extension_url
            || setting::<bool>(file, "/extension")?.unwrap_or(false);
        let remote = self
            .endpoint
            .as_ref()
            .map(|s| json!(s))
            .or_else(|| file.pointer("/browser/remoteEndpoint").cloned());
        let mut fields = Headers::new();
        let approval = Approval {
            color: self
                .session_color
                .clone()
                .or(setting(file, "/sessionColor")?),
            no_tab_group: self.no_tab_group || setting::<bool>(file, "/tabGroup")? == Some(false),
            background: self.background || setting::<bool>(file, "/background")?.unwrap_or(false),
            close_tabs_on_disconnect: self.close_tabs_on_disconnect
                || setting::<bool>(file, "/closeTabsOnDisconnect")?.unwrap_or(false),
            resume_group: self.resume_session
                || setting::<bool>(file, "/resumeSession")?.unwrap_or(false),
            ..Default::default()
        };
        let directory = self
            .profile_dir_name
            .clone()
            .or(setting(file, "/profileDirName")?);
        ensure!(
            extension
                || (!approval.no_tab_group
                    && !approval.background
                    && !approval.close_tabs_on_disconnect
                    && !approval.resume_group
                    && approval.color.is_none()
                    && directory.is_none()),
            "tab group and profile options require an extension"
        );
        ensure!(
            extension
                || cdp.is_some()
                || (timeout.is_none()
                    && self.cdp_header.is_empty()
                    && file.pointer("/browser/cdpHeaders").is_none()),
            "CDP options require a debugger endpoint or extension"
        );
        ensure!(
            remote.is_some()
                || (file.pointer("/browser/remoteHeaders").is_none()
                    && self.remote_header.is_empty()),
            "remoteHeaders require a Playwright endpoint"
        );
        let isolated = overrides["isolated"] == true
            || setting::<bool>(file, "/browser/isolated")?.unwrap_or(false);
        if let Some(remote) = remote {
            ensure!(
                cdp.is_none() && !extension,
                "choose a Playwright endpoint, a debugger or an extension"
            );
            // Replacing the address from the command line discards its
            // associated headers, even if both endpoints are local.
            if self.endpoint.is_none() {
                headers(file, "/browser/remoteHeaders", &mut fields)?;
            }
            let (endpoint, timeout) = if let Some(url) = remote.as_str() {
                (url.to_owned(), None)
            } else {
                let object = remote
                    .as_object()
                    .context("expected a Playwright address or connection options")?;
                for key in object.keys() {
                    ensure!(
                        matches!(
                            key.as_str(),
                            "endpoint"
                                | "timeout"
                                | "headers"
                                | "slowMo"
                                | "exposeNetwork"
                                | "launchOptions"
                        ),
                        "unsupported remoteEndpoint option {key}"
                    );
                }
                headers(&remote, "/headers", &mut fields)?;
                if let Some(ms) = setting::<f64>(&remote, "/slowMo")? {
                    overrides["slowMo"] = json!(ms);
                }
                (
                    setting::<String>(&remote, "/endpoint")?
                        .context("missing remoteEndpoint.endpoint")?,
                    setting(&remote, "/timeout")?,
                )
            };
            for header in &self.remote_header {
                let (name, value) = header.split_once(':').unwrap_or((header, ""));
                insert(&mut fields, name.trim(), value.trim())?;
            }
            let network = setting::<String>(&remote, "/exposeNetwork")?.filter(|s| !s.is_empty());
            let certificates = self.endpoint.is_none()
                && setting::<bool>(file, "/browser/allowClientCertificates")?.unwrap_or(false);
            // Resolve a title once, before accepting client traffic.
            // A local registry entry may never inherit the credentials
            // granted to an explicitly configured server address.
            let endpoint = if endpoint.contains("://")
                || std::path::Path::new(&endpoint).is_absolute()
            {
                endpoint
            } else {
                ensure!(
                    fields.is_empty()
                        && !certificates
                        && network.is_none()
                        && remote.get("launchOptions").is_none(),
                    "named connections do not accept headers, certificate grants, exposeNetwork or launchOptions"
                );
                let (endpoint, engine) = crate::browser::server::registry::find(&endpoint)?;
                overrides["browserName"] = json!(engine);
                endpoint
            };
            let mut settings = json!({"wsEndpoint":endpoint,"wsHeaders":fields,
                "allowClientCertificates":certificates});
            if let Some(launch) = remote.get("launchOptions") {
                settings["wsLaunchOptions"] = launch.clone();
            }
            if let Some(pattern) = network {
                settings["exposeNetwork"] = json!(pattern);
            }
            let connection = Connection::configured(&settings, true)?;
            return Ok(Some(Remote {
                mode: Transport::Playwright { isolated },
                connection,
                timeout,
            }));
        }
        if cdp.is_none() && !extension {
            return Ok(None);
        }
        ensure!(
            !isolated,
            "a debugger or extension attaches to an existing profile and cannot guarantee isolation"
        );
        if self.cdp_endpoint.is_none() && self.extension.is_none() {
            headers(file, "/browser/cdpHeaders", &mut fields)?;
        }
        for header in &self.cdp_header {
            let (name, value) = header.split_once(':').unwrap_or((header, ""));
            insert(&mut fields, name.trim(), value.trim())?;
        }
        let mode = if extension {
            ensure!(
                cdp.is_none() || extension_url,
                "use an extension:// endpoint with --extension"
            );
            ensure!(
                !approval.resume_group || (named && !approval.no_tab_group),
                "resuming requires a named tab group"
            );
            if let Some(color) = &approval.color {
                ensure!(
                    matches!(
                        color.as_str(),
                        "grey"
                            | "blue"
                            | "red"
                            | "yellow"
                            | "green"
                            | "pink"
                            | "purple"
                            | "cyan"
                            | "orange"
                    ),
                    "invalid tab group color"
                );
            }
            let kind = if self.extension.as_deref() == Some("cyberhand") {
                Extension::CyberHand
            } else {
                Extension::Playwright
            };
            Transport::Extension {
                kind,
                directory,
                approval,
            }
        } else {
            Transport::Cdp
        };
        let connection = if let Some(address) = cdp {
            Connection::configured(&json!({"cdpEndpoint":address,"cdpHeaders":fields}), false)?
        } else {
            Connection::invitation(fields)?
        };
        Ok(Some(Remote {
            mode,
            connection,
            timeout,
        }))
    }
}
