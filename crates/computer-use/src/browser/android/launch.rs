//! Android Chrome consumes a device-wide command-line file at startup.
//! Hold it only for Activity Manager's startup transaction. Existing
//! files and running browsers are separate resources owned by the user.
use super::{AndroidDevice, Browser};
use crate::browser::Proxy;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

/// Complete host authorization to start a browser on a dedicated
/// test device. Only this package may be restarted, and only when
/// the host has explicitly granted that disruptive operation.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct AndroidBrowser {
    pub pkg: Option<String>,
    pub restart: bool,
    pub args: Vec<String>,
    pub proxy: Option<Proxy>,
}

/// Optional confirmations from a script. Omitted values inherit from
/// the grant. They can never supply an alternate package or proxy.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidLaunch {
    pub pkg: Option<String>,
    pub args: Option<Vec<String>>,
    pub proxy: Option<Proxy>,
}

impl AndroidBrowser {
    pub(in crate::browser) fn validate(&self, request: &AndroidLaunch) -> Result<&str> {
        let pkg = self.pkg.as_deref().unwrap_or("com.android.chrome");
        ensure!(
            request.pkg.as_deref().is_none_or(|value| value == pkg)
                && request.args.as_ref().is_none_or(|args| args == &self.args)
                && (request.proxy.is_none()
                    || serde_json::to_value(&request.proxy)? == serde_json::to_value(&self.proxy)?),
            "Android browser options must match the host preset"
        );
        ensure!(
            pkg.len() <= 255
                && pkg.contains('.')
                && pkg
                    .split('.')
                    .all(|part| part.starts_with(|c: char| c.is_ascii_alphabetic())
                        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
            "invalid Android browser package"
        );
        ensure!(
            self.args.iter().all(|arg| arg.starts_with("--")
                && !arg.contains("--remote-debugging")
                && !arg.chars().any(char::is_control)),
            "invalid Android browser arguments"
        );
        Ok(pkg)
    }

    fn command(&self, request: &AndroidLaunch, socket: &str) -> Result<String> {
        let pkg = self.validate(request)?;
        let mut flags = format!(
            "_ --disable-fre --no-first-run --no-default-browser-check --remote-debugging-socket-name={socket}"
        );
        if let Some(proxy) = &self.proxy {
            flags.push_str(&format!(
                " --proxy-server={} --proxy-bypass-list={}",
                proxy.server,
                proxy.chromium_bypass()
            ));
        }
        for arg in &self.args {
            flags.push(' ');
            flags.push_str(arg);
        }
        ensure!(flags.len() <= 8192, "Android browser flags too long");
        // The command line is one quoted data value. Keep Chrome's own
        // quoting intact even for an argument with embedded whitespace.
        let flags = flags.replace('\'', r"'\''");
        let restart = if self.restart {
            format!("am force-stop {pkg} || exit 1")
        } else {
            format!("if pidof {pkg} >/dev/null; then echo CYBERHAND_RUNNING; exit 1; fi")
        };
        // The shell owns cleanup even if the client disappears. Use
        // exclusive creation and compare the contents before unlinking.
        // No package receives a restart until the file has been claimed.
        Ok(format!(
            r#"file=/data/local/tmp/chrome-command-line
flags='{flags}'
umask 022
if ! (set -C; printf '%s\n' "$flags" >"$file"); then echo CYBERHAND_BUSY; exit 1; fi
cleanup() {{ if [ -f "$file" ] && [ "$(cat "$file")" = "$flags" ]; then unlink "$file"; fi; }}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
{restart}
am start -W -a android.intent.action.VIEW -d about:blank -p {pkg} && echo CYBERHAND_STARTED"#
        ))
    }
}

impl AndroidDevice {
    /// Start the host-approved Android Chrome package. An invocation
    /// gets a private abstract socket, not a shared TCP debugging port.
    /// Closing the Browser detaches from its persistent device profile.
    pub async fn launch_browser(&self, request: AndroidLaunch) -> Result<Browser> {
        let grant = self
            .grant
            .browser
            .as_ref()
            .context("Android browser launch not authorized")?;
        let socket = format!("cyberhand_{}_devtools_remote", Uuid::new_v4().simple());
        let command = grant.command(&request, &socket)?;
        let mut active = self
            .browser
            .try_lock()
            .context("Android browser launch in progress")?;
        ensure!(
            !active
                .as_ref()
                .and_then(|wire| wire.upgrade())
                .is_some_and(|wire| wire.state(|s| s.disconnected.is_none())),
            "Android browser already open"
        );
        self.perform(async{
            let result=self.target.exec(&command,64<<10).await?;
            let status=std::str::from_utf8(&result)?.lines().next_back();
            ensure!(status!=Some("CYBERHAND_RUNNING"),"Android test browser already running");
            ensure!(status!=Some("CYBERHAND_BUSY"),"Android browser command-line file in use");
            ensure!(status==Some("CYBERHAND_STARTED"),"Android browser activity failed to start");
            let service=format!("localabstract:{socket}");
            let deadline=Instant::now()+Duration::from_secs(10);
            let stream=loop{
                match self.target.service(&service).await{
                    Ok(stream)=>break stream,
                    Err(_) if Instant::now()<deadline=>sleep(Duration::from_millis(100)).await,
                    Err(error)=>return Err(error.context("Android browser did not expose the requested test socket. Check Chrome command-line support")),
                }
            };
            let browser=self.connect_browser(stream).await?;
            if let Some(proxy)=grant.proxy.clone(){
                browser.install_proxy("",Arc::new(proxy)).await?;
            }
            *active=Some(browser.wire.downgrade());
            Ok(browser)
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_arguments_and_restart_are_pinned() -> Result<()> {
        let mut host = AndroidBrowser {
            args: vec!["--user-agent='sample phone'".into()],
            ..Default::default()
        };
        let mut launch = AndroidLaunch::default();
        let command = host.command(&launch, "fixture")?;
        assert!(command.contains(r"--user-agent='\''sample phone'\''"));
        assert!(!command.contains("force-stop"));
        launch.args = Some(vec!["--extra".into()]);
        assert!(host.command(&launch, "fixture").is_err());
        host.pkg = Some("com.example;exit".into());
        assert!(host.command(&AndroidLaunch::default(), "fixture").is_err());
        Ok(())
    }
}
