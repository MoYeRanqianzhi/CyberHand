//! Foreground browser endpoints write a single discovery line. The
//! parent keeps stdin open for the lifetime of the service. Neither
//! browser diagnostics nor a normal CLI receipt belong on this stream.
use crate::browser::{CHANNELS, server_template};
use anyhow::Result;
use cyberhand_computer_use::browser::{
    BrowserServer, DriverSignals, LaunchSignals, PlaywrightServer, PlaywrightServerMode,
    PlaywrightServerOptions,
};
use std::{io::Write, path::PathBuf};

#[derive(clap::Args)]
pub(super) struct Run {
    /// Loopback IP address or localhost.
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    /// WebSocket path. Defaults to a private random path.
    #[arg(long)]
    path: Option<String>,
    /// Comma-separated permitted Host values in the upgrade request.
    #[arg(long, value_delimiter = ',')]
    allowed_hosts: Vec<String>,
    /// Extension mode reuses processes and permits explicit page inspection.
    #[arg(long, value_parser=["default","extension"], default_value="default")]
    mode: String,
    /// Maximum concurrent clients. Excess clients wait in the listen queue.
    #[arg(long, default_value_t = 16)]
    max_clients: usize,
    #[arg(long)]
    artifacts_dir: Option<PathBuf>,
    /// Limit this endpoint to a single engine or channel.
    #[arg(long, value_parser=CHANNELS)]
    browser: Option<String>,
    /// Trusted local browser configuration. Restricts clients to its engine.
    #[arg(long)]
    config: Option<String>,
}

#[derive(clap::Args)]
pub(super) struct Launch {
    #[arg(long, value_parser=CHANNELS)]
    browser: String,
    /// Browser launch and server settings in JSON or JSONC.
    #[arg(long)]
    config: Option<String>,
}

async fn finished(
    line: &str,
    policy: LaunchSignals,
    closed: impl Future<Output = ()>,
) -> Result<()> {
    let signals = DriverSignals::default();
    let mut input = super::resident::input()?;
    writeln!(std::io::stdout(), "{line}")?;
    std::io::stdout().flush()?;
    tokio::select! {
        result = super::browser_driver::forward(&signals) => result?,
        _ = signals.closing(policy) => {},
        _ = closed => {},
        result = async {
            while let Some(chunk) = input.recv().await { chunk?; }
            Ok::<_, anyhow::Error>(())
        } => result?,
    }
    Ok(())
}

impl Run {
    pub async fn execute(self, home: PathBuf) -> Result<()> {
        let mut policy = LaunchSignals::default();
        let mut options = PlaywrightServerOptions {
            mode: if self.mode == "extension" {
                PlaywrightServerMode::Extension
            } else {
                PlaywrightServerMode::Default
            },
            max_clients: self.max_clients,
            allowed_hosts: self
                .allowed_hosts
                .into_iter()
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty())
                .collect(),
            ..Default::default()
        };
        if self.config.is_some()
            || self.browser.is_some()
            || std::env::var_os("SELENIUM_REMOTE_URL").is_some_and(|v| !v.is_empty())
        {
            let (launch, grid, endpoint, delay, signals) =
                server_template(&home, self.browser, self.config)?;
            policy = signals;
            options.endpoint = endpoint;
            options.browsers = vec![launch];
            options.grid = grid;
            options.slow_mo = delay;
        }
        options.endpoint.host = self.host.or(options.endpoint.host);
        options.endpoint.port = self.port.or(options.endpoint.port);
        options.endpoint.ws_path = self.path.or(options.endpoint.ws_path);
        if let Some(root) = self.artifacts_dir {
            let path = std::path::absolute(root)?;
            for template in &mut options.browsers {
                template.artifacts.root = Some(path.clone());
            }
        }
        let server = PlaywrightServer::listen(options).await?;
        let line = format!("Listening on {}", server.ws_endpoint());
        let result = finished(&line, policy, server.wait_closed()).await;
        result.and(server.close().await)
    }
}

impl Launch {
    pub async fn execute(self, home: PathBuf) -> Result<()> {
        let (launch, grid, endpoint, delay, policy) =
            server_template(&home, Some(self.browser), self.config)?;
        let server = if let Some(grid) = grid {
            Box::pin(BrowserServer::launch_grid(grid, launch, endpoint)).await?
        } else {
            Box::pin(BrowserServer::launch(launch, endpoint)).await?
        };
        server.set_slow_mo(delay);
        let result = finished(server.ws_endpoint(), policy, server.wait_closed()).await;
        result.and(Box::pin(server.close()).await)
    }
}
