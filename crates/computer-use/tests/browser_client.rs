//! Verify both directions with separate owners. The browser server can
//! also be an independently installed Playwright, used only as a test peer.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{
    Browser, BrowserServer, ConnectOptions, Engine, Launch, Locator, ServerOptions,
};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

fn engines() -> impl Iterator<Item = (Engine, PathBuf)> {
    [
        (Engine::Chromium, "CH_TEST_BROWSER"),
        (Engine::Firefox, "CH_TEST_FIREFOX"),
        (Engine::WebKit, "CH_TEST_WEBKIT"),
    ]
    .into_iter()
    .filter_map(|(engine, key)| Some((engine, PathBuf::from(std::env::var_os(key)?))))
}
fn options(browser: Engine) -> ConnectOptions {
    ConnectOptions {
        browser,
        ..Default::default()
    }
}

async fn isolated(engine: Engine, endpoint: &str) -> Result<()> {
    let (mut a, mut b) = tokio::try_join!(
        Browser::connect_playwright(endpoint, options(engine)),
        Browser::connect_playwright(endpoint, options(engine))
    )?;
    assert!(a.tabs().is_empty() && b.contexts().is_empty());
    assert_ne!(a.id(), b.id());
    assert!(!a.version().is_empty());
    let (first, second) = tokio::try_join!(a.new_context("test"), b.new_context("test"))?;
    assert_ne!(first, second);
    let (left, right) = tokio::try_join!(a.new_page(Some("test")), b.new_page(Some("test")))?;
    assert_ne!(left, right);
    assert!(a.page(Some(&right)).is_err());
    let page = a.page(Some(&left))?;
    let before = a.event_cursor();
    page.goto("data:text/html,<title>Left</title><label>Name<input></label><button onclick='document.title=this.textContent'>Send</button>").await?;
    assert_eq!(
        page.wait_for_event(before, "load", Duration::from_secs(2))
            .await?
            .tab,
        left
    );
    assert_eq!(page.title().await?, "Left");
    assert_eq!(page.frames()?.len(), 1);
    assert_eq!(page.count(&Locator::css("button")).await?, 1);
    page.fill(&Locator::css("input"), "remote").await?;
    page.click(&Locator::role("button", Some("Send"))).await?;
    assert_eq!(
        page.evaluate("[document.title,document.querySelector('input').value]")
            .await?,
        serde_json::json!(["Send", "remote"])
    );
    // Dropping an in-flight command must send __abort__. A late element
    // must not receive input after the caller's deadline has expired.
    let missing = Locator::css("#late");
    assert!(
        timeout(Duration::from_millis(100), page.click(&missing))
            .await
            .is_err()
    );
    page.evaluate("document.body.insertAdjacentHTML('beforeend', '<button id=late onclick=\"document.title=1\">Delayed</button>')").await?;
    page.evaluate("new Promise(done=>setTimeout(()=>done(true),250))")
        .await?;
    assert_eq!(page.title().await?, "Send");
    let before = a.event_cursor();
    page.evaluate("new Promise(ok=>{window.worker=new Worker(URL.createObjectURL(new Blob(['self.x=17; postMessage(x)'],{type:'text/javascript'})));worker.onmessage=e=>ok(e.data)})").await?;
    page.wait_for_event(before, "worker", Duration::from_secs(5))
        .await?;
    let worker = page.workers()?.pop().context("missing worker")?;
    assert_eq!(page.evaluate_worker(&worker.id, "self.x").await?, 17);
    let before = a.event_cursor();
    page.evaluate("worker.terminate()").await?;
    page.wait_for_event(before, "workerclosed", Duration::from_secs(5))
        .await?;
    assert!(page.evaluate_worker(&worker.id, "self.x").await.is_err());
    a.close_page(&left).await?;
    assert!(a.page(Some(&left)).is_err());
    a.close_context("test").await?;
    a.close().await?;
    assert!(b.connected());
    b.page(None)?
        .goto("data:text/html,<title>Right</title>")
        .await?;
    assert_eq!(b.page(None)?.title().await?, "Right");
    b.close().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local browsers and CH_TEST_PLAYWRIGHT_CORE pointing to the official server"]
async fn official_server() -> Result<()> {
    for (engine, exe) in engines() {
        let mut server = Command::new("node")
            .arg("tests/browser_client.cjs")
            .arg(engine.family())
            .env("CH_BROWSER_EXECUTABLE", exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
        let endpoint = timeout(Duration::from_secs(45), lines.next_line())
            .await??
            .context("no official server endpoint")?;
        let result = isolated(engine, &endpoint).await;
        drop(server.stdin.take());
        ensure!(
            timeout(Duration::from_secs(20), server.wait())
                .await??
                .success(),
            "Playwright peer failed"
        );
        result?;
        println!("{} official server passed", engine.family());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a local test browser"]
async fn local_servers() -> Result<()> {
    for (engine, exe) in engines() {
        let launch = Launch {
            browser: engine,
            executable: Some(exe),
            ..Default::default()
        };
        let server = BrowserServer::launch(launch.clone(), ServerOptions::default()).await?;
        isolated(engine, server.ws_endpoint()).await?;
        assert!(server.connected());
        server.close().await?;
        let mut owner = Browser::launch(launch).await?;
        owner
            .page(None)?
            .goto("data:text/html,<title>Published</title>")
            .await?;
        for opt in [
            ServerOptions::default(),
            ServerOptions {
                port: Some(0),
                ..Default::default()
            },
        ] {
            let endpoint = owner.bind("client fixture", opt).await?;
            let mut guest = Browser::connect_playwright(&endpoint, options(engine)).await?;
            assert_eq!(guest.contexts().len(), 1);
            assert_eq!(guest.tabs().len(), 1);
            assert_eq!(guest.page(None)?.title().await?, "Published");
            assert!(guest.close_context("").await.is_err());
            owner.unbind().await?;
            timeout(Duration::from_secs(3), guest.wait_closed()).await?;
            assert!(!guest.connected());
            assert_eq!(owner.tabs().len(), 1)
        }
        owner.close().await?;
        println!("{} local servers passed", engine.family());
    }
    Ok(())
}
