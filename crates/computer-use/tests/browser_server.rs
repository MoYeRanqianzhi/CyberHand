//! The official JS client is a test peer only. Browser startup and every
//! server operation run inside the independently linked Rust library.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{Browser, BrowserServer, Engine, Launch, ServerOptions};
use std::{path::PathBuf, time::Duration};
use tokio::{process::Command, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};

async fn peer(engine: Engine, endpoint: &str, mode: &str) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let mut cmd = Command::new("node");
    // Assertion diagnostics can traverse the circular protocol object
    // graph. Bound the disposable test client separately from the host.
    cmd.arg("--max-old-space-size=512")
        .arg("tests/browser_server.cjs")
        .arg(engine.family())
        .arg(mode)
        .env("CH_ENDPOINT", endpoint)
        .env("CH_PEER_DIR", scratch.path())
        .kill_on_drop(true);
    let result = timeout(Duration::from_secs(90), cmd.output())
        .await
        .context("channel client did not finish")??;
    ensure!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    println!("{}", String::from_utf8_lossy(&result.stdout));
    Ok(())
}

#[tokio::test]
#[ignore = "requires a browser and CH_TEST_PLAYWRIGHT_CORE pointing to the official JS client"]
async fn channel_server() -> Result<()> {
    for (engine, key) in [
        (Engine::Chromium, "CH_TEST_BROWSER"),
        (Engine::Firefox, "CH_TEST_FIREFOX"),
        (Engine::WebKit, "CH_TEST_WEBKIT"),
    ] {
        let Some(exe) = std::env::var_os(key).map(PathBuf::from) else {
            continue;
        };
        let launch = Launch {
            browser: engine,
            webmcp: engine != Engine::WebKit,
            executable: Some(exe),
            ..Default::default()
        };
        let server = BrowserServer::launch(launch.clone(), ServerOptions::default()).await?;
        assert!(server.process_id().is_some());
        let endpoint = server.ws_endpoint().to_owned();
        let mut req = endpoint.as_str().into_client_request()?;
        req.headers_mut()
            .insert("Origin", "https://example.invalid".parse()?);
        assert!(connect_async(req).await.is_err());
        let mut req = endpoint.as_str().into_client_request()?;
        req.headers_mut().insert("Host", "example.invalid".parse()?);
        assert!(connect_async(req).await.is_err());
        assert!(connect_async(format!("{endpoint}/bad")).await.is_err());
        peer(engine, &endpoint, "isolated").await?;
        peer(engine, &endpoint, "reuse").await?;
        peer(engine, &endpoint, "debug").await?;
        peer(engine, &endpoint, "recorder").await?;
        peer(engine, &endpoint, "recordings").await?;
        assert!(server.connected());
        server.close().await?;
        assert!(connect_async(endpoint).await.is_err());

        let mut owner = Browser::launch(launch).await?;
        owner
            .page(None)?
            .goto("data:text/html,<title>Shared</title>")
            .await?;
        let selected = owner.selected().to_owned();
        for options in [
            ServerOptions::default(),
            ServerOptions {
                port: Some(0),
                ..Default::default()
            },
        ] {
            let endpoint = owner.bind("Reviewed page", options).await?;
            peer(engine, &endpoint, "shared").await?;
            owner.unbind().await?;
            assert_eq!(owner.selected(), selected);
            assert_eq!(owner.tabs().len(), 1);
            assert_eq!(owner.page(None)?.title().await?, "Shared");
        }
        owner.close().await?;
    }
    Ok(())
}
