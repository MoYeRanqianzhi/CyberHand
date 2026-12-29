//! Opt-in browser tests use disposable profiles and self-contained pages.
//! No account, access to the user's running browser or external site is
//! needed. Set CH_TEST_BROWSER to test a particular installed executable.
use anyhow::Result;
use cyberhand_computer_use::browser::{
    Browser, ChromiumTracingOptions, ClockAction, CoverageKind, CoverageReport, HarContent,
    HarFilter, HarOptions, Launch, VideoOptions, VideoSize, read_har,
};
use serde_json::json;
use std::path::PathBuf;

fn launch() -> Launch {
    Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(PathBuf::from),
        ..Launch::default()
    }
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn chromium_traces_return_json_and_release_the_recorder_on_drop() -> Result<()> {
    let browser = Browser::launch(launch()).await?;
    let page = browser.page(None)?;
    let first = browser
        .start_tracing(Some(&page), ChromiumTracingOptions::default())
        .await?;
    assert!(
        browser
            .start_tracing(None, ChromiumTracingOptions::default())
            .await
            .is_err()
    );
    drop(first);
    let trace = browser
        .start_tracing(
            None,
            ChromiumTracingOptions {
                categories: Some(vec!["-*".into(), "blink.user_timing".into()]),
                ..Default::default()
            },
        )
        .await?;
    page.evaluate("performance.mark('ch_fixture'); true")
        .await?;
    let bytes = trace.stop().await?;
    let recording: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert!(
        recording["traceEvents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "ch_fixture")
    );
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn cdp_clients_own_their_domains_and_detach_without_retiring_the_target() -> Result<()> {
    let browser = Browser::launch(launch()).await?;
    let page = browser.page(None)?;
    let control = browser.new_browser_cdp_session().await?;
    let info = control.send("Browser.getVersion", json!({})).await?;
    assert_eq!(info["userAgent"], browser.user_agent());
    {
        let mut events = page.new_cdp_session().await?;
        let isolated = page.new_cdp_session().await?;
        events.send("Runtime.enable", json!({})).await?;
        isolated.send("Runtime.disable", json!({})).await?;
        let data = isolated
            .send(
                "Runtime.evaluate",
                json!({"expression":"console.log('fixture'); 17"}),
            )
            .await?;
        assert_eq!(data["result"]["value"], 17);
        let message = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while let Some(event) = events.next_event().await? {
                if event.method == "Runtime.consoleAPICalled" {
                    return Ok::<_, anyhow::Error>(event.params["args"][0]["value"].clone());
                }
            }
            anyhow::bail!("unexpected protocol detach")
        })
        .await??;
        assert_eq!(message, "fixture");
        assert_eq!(browser.tabs().len(), 1);
        isolated.detach().await?;
        // Drop both a pending attachment and a live client. A late
        // response must not register an extra page or disable Runtime.
        let mut pending = Box::pin(page.new_cdp_session());
        assert!(futures_util::poll!(&mut pending).is_pending());
    }
    control.detach().await?;
    assert_eq!(page.evaluate("20+22").await?, 42);
    assert_eq!(browser.tabs().len(), 1);
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn har_guards_end_with_their_native_context() -> Result<()> {
    let mut browser = Browser::launch(launch()).await?;
    browser.new_context("har").await?;
    let options = HarOptions {
        content: HarContent::Attach,
        url_filter: Some(HarFilter::Glob("**/fixture".into())),
        ..Default::default()
    };
    let first = browser.start_har(Some("har"), options.clone())?;
    assert!(browser.start_har(Some("har"), options.clone()).is_err());
    let other = browser.start_har(None, HarOptions::default())?;
    drop(first);
    let recording = browser.start_har(Some("har"), options.clone())?;
    browser.execute(json!({"action":"route","contextWide":true,"context":"har","pattern":"**/*","body":"<title>Sample</title>","contentType":"text/html"})).await?;
    let id = browser.new_page(Some("har")).await?;
    browser
        .page(Some(&id))?
        .goto("http://127.0.0.1/fixture")
        .await?;
    browser.close_page(&id).await?;
    let archive = recording.stop().await?;
    assert_eq!(archive.manifest["log"]["pages"][0]["title"], "Sample");
    let data = read_har(&archive.zip()?, |_, _| panic!("unexpected file access"))?;
    let entries = data["log"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["request"]["url"], "http://127.0.0.1/fixture");
    assert_eq!(
        entries[0]["response"]["content"]["text"], "PHRpdGxlPlNhbXBsZTwvdGl0bGU+",
        "{entries:?}"
    );
    assert!(
        other.stop().await?.manifest["log"]["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let stale = browser.start_har(Some("har"), options.clone())?;
    browser.close_context("har").await?;
    browser.new_context("har").await?;
    let fresh = browser.start_har(Some("har"), options)?;
    assert!(stale.stop().await.is_err());
    fresh.stop().await?;
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn a_cancelled_clock_advance_cannot_keep_executing_or_leak_to_another_context() -> Result<()>
{
    use std::time::Duration;
    let mut browser = Browser::launch(launch()).await?;
    browser.new_context("frozen").await?;
    browser
        .context_clock(Some("frozen"), ClockAction::PauseAt(500))
        .await?;
    let main = browser.selected().to_owned();
    let tab = browser.new_page(Some("frozen")).await?;
    let page = browser.page(Some(&tab))?;
    assert_eq!(page.evaluate("Date.now()").await?, 500);
    page.evaluate("window.calls=0;setInterval(()=>calls++,1)")
        .await?;
    let mut long = Box::pin(page.clock(ClockAction::RunFor(Duration::from_secs(900))));
    // Wait for actual execution before cancellation. The result may be
    // partial, but a parked manual advance has no autonomous driver.
    let inspect = async {
        loop {
            if page.evaluate("calls").await?.as_u64().unwrap() > 0 {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        value=&mut long=>panic!("advance ended before cancellation: {value:?}"),
        ready=tokio::time::timeout(Duration::from_secs(4),inspect)=>ready??,
    }
    drop(long);
    let done = page.evaluate("calls").await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(page.evaluate("calls").await?, done);
    assert!(done.as_u64().unwrap() < 900_000);
    page.clock(ClockAction::RunFor(Duration::from_millis(1)))
        .await?;
    assert_eq!(page.evaluate("calls").await?, done.as_u64().unwrap() + 1);
    assert!(
        browser
            .page(Some(&main))?
            .clock(ClockAction::Read)
            .await?
            .is_none()
    );
    browser.close_context("frozen").await?;
    browser.new_context("frozen").await?;
    assert!(
        browser
            .context_clock(Some("frozen"), ClockAction::Read)
            .await?
            .is_none()
    );
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn dropped_collectors_release_only_their_own_domains() -> Result<()> {
    let browser = Browser::launch(launch()).await?;
    let page = browser.page(None)?;
    let js = CoverageKind::Js;
    let css = CoverageKind::Css;
    page.start_coverage(css, Default::default()).await?;
    // Poll once on the single-thread runtime to cancel after enqueue,
    // before the renderer can answer. Neither drop may reset CSS.
    {
        let mut start = Box::pin(page.start_coverage(js, Default::default()));
        assert!(futures_util::poll!(&mut start).is_pending());
    }
    page.start_coverage(js, Default::default()).await?;
    {
        let mut stop = Box::pin(page.stop_coverage(js));
        assert!(futures_util::poll!(&mut stop).is_pending());
    }
    page.start_coverage(js, Default::default()).await?;
    page.goto("data:text/html,<style>div{width:44px}</style><div></div><script>function once(){return 5}once()</script>").await?;
    assert_eq!(
        page.evaluate("document.querySelector('div').offsetWidth")
            .await?,
        44
    );
    let CoverageReport::Js(scripts) = page.stop_coverage(js).await? else {
        unreachable!()
    };
    assert!(
        scripts
            .iter()
            .flat_map(|s| &s.functions)
            .any(|f| f.function_name == "once" && f.ranges[0].count == 1)
    );
    let CoverageReport::Css(styles) = page.stop_coverage(css).await? else {
        unreachable!()
    };
    assert_eq!(styles.len(), 1);
    assert_eq!(styles[0].ranges[0].end, 15);
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn frozen_review_keeps_the_snapshot_cursor_and_document_identity() -> Result<()> {
    let mut browser = Browser::launch(launch()).await?;
    let page = browser.page(None)?;
    // A delta is returned only when smaller than the complete tree.
    page.goto("data:text/html,<main><button>Before</button><h1>Stable</h1><button>B</button><button>C</button><button>D</button></main>").await?;
    let initial = page.snapshot(Default::default()).await?;
    let preview = page.review_frame(false).await?;
    assert_eq!(preview.mime, "image/jpeg");
    assert!(preview.snapshot.is_none());
    let review = page.review_frame(true).await?;
    assert_eq!(review.document, preview.document);
    assert_eq!(review.mime, "image/png");
    assert!(
        review
            .snapshot
            .unwrap()
            .nodes
            .iter()
            .any(|n| n.name == "Before")
    );
    page.evaluate("document.querySelector('button').textContent='After'")
        .await?;
    let diff = page
        .snapshot(cyberhand_computer_use::browser::SnapshotOptions {
            since: Some(initial.id.clone()),
            ..Default::default()
        })
        .await?;
    assert_eq!(diff.base.as_ref(), Some(&initial.id));
    page.goto("data:text/html,<title>Next</title>").await?;
    assert_ne!(page.document_id()?, review.document);
    let tab = browser.new_page(None).await?;
    let page = browser.page(Some(&tab))?;
    let close = page.evaluate("setTimeout(()=>window.close(),25)");
    let (_, _) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(page.wait_closed(), close)
    })
    .await?;
    assert!(browser.page(Some(&tab)).is_err());
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn context_movie_tracks_only_its_tab() -> Result<()> {
    let mut browser = Browser::launch(launch()).await?;
    let original = browser.selected().to_owned();
    browser.new_context("capture").await?;
    let dir = tempfile::tempdir()?;
    browser
        .record_video(
            Some("capture"),
            VideoOptions {
                dir: Some(dir.path().join("movies")),
                size: Some(VideoSize {
                    width: 192,
                    height: 128,
                }),
                ..Default::default()
            },
        )
        .await?;
    let tab = browser.new_page(Some("capture")).await?;
    let movie = browser.recorded_video(&tab).unwrap();
    assert!(browser.recorded_video(&original).is_none());
    let copy = dir.path().join("view.webm");
    browser
        .page(Some(&tab))?
        .goto("data:text/html,<body style='background:blue'>")
        .await?;
    assert!(!movie.path().exists());
    tokio::try_join!(movie.save_as(&copy), browser.close_context("capture"))?;
    assert_eq!(std::fs::read(movie.path())?, std::fs::read(&copy)?);
    assert!(movie.save_as(&copy).await.is_err());
    browser.close().await?;
    // The embedding host still owns the video after the connection
    // ends. Replaced files must not be exported or removed by its handle.
    std::fs::write(movie.path(), b"replacement")?;
    assert!(movie.delete().await.is_err());
    assert!(movie.save_as(dir.path().join("extra.webm")).await.is_err());
    assert_eq!(std::fs::read(movie.path())?, b"replacement");
    Ok(())
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn tabs_and_contexts() -> Result<()> {
    let mut b = Browser::launch(launch()).await?;
    let first = b.selected().to_owned();
    let page = b.page(None)?;
    // Immediately navigating a new process used to see the late replay
    // of about:blank as a competing navigation. The initial document
    // must already have its own identity when launch returns.
    let blank = page.document_id()?;
    assert_eq!(page.evaluate("location.href").await?, "about:blank");
    assert_eq!(page.document_id()?, blank);
    page.goto("data:text/html,<title>One</title><input>")
        .await?;
    assert_ne!(page.document_id()?, blank);
    assert_eq!(page.title().await?, "One");
    let other = b.new_page(Some("second")).await?;
    b.page(None)?
        .goto("data:text/html,<title>Two</title>")
        .await?;
    assert_eq!(b.page(None)?.title().await?, "Two");
    assert_eq!(b.page(Some(&first))?.title().await?, "One");
    let cursor = b.event_cursor();
    b.page(None)?
        .evaluate("console.log('second context')")
        .await?;
    let page = b.page(Some(&first))?;
    let log = page.evaluate("console.log('first context')");
    let event = page.wait_for_event(cursor, "console", std::time::Duration::from_secs(3));
    let (received, _) = tokio::try_join!(event, log)?;
    assert_eq!(received.data["text"], "first context");
    assert_eq!(received.tab, first);
    let tabs = b.refresh_tabs().await;
    assert_eq!(tabs.len(), 2);
    assert_ne!(tabs[0].context, tabs[1].context);
    assert!(
        tabs.iter().any(|tab| tab.id == first && tab.title == "One"),
        "{tabs:?}"
    );
    b.close_page(&other).await?;
    assert!(b.page(None).is_err());
    assert!(b.page(Some(&other)).is_err());
    b.close_context("second").await?;
    b.select(&first).await?;
    assert_eq!(b.page(None)?.evaluate("1+2").await?, json!(3));
    b.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn frame_and_worker_ownership() -> Result<()> {
    let mut browser = Browser::launch(launch()).await?;
    let first = browser.selected().to_owned();
    let other = browser.new_page(Some("other")).await?;
    let page = browser.page(Some(&first))?;
    page.goto("data:text/html,<iframe srcdoc='<title>Child</title>'></iframe>")
        .await?;
    let frame = page
        .frames()
        .into_iter()
        .find(|f| f.parent_id.is_some())
        .unwrap();
    assert_eq!(page.frame_by_id(&frame.id).await?.title().await?, "Child");
    let before = browser.event_cursor();
    // Target attachment can precede execution of the worker's script.
    page.evaluate(r#"new Promise((resolve,reject)=>{
        const src = new Blob(['self.answer = 42; postMessage("ready")'],{type:'application/javascript'})
        window.worker = new Worker(URL.createObjectURL(src))
        worker.onmessage = () => resolve(true)
        worker.onerror = reject
    })"#).await?;
    let event = page
        .wait_for_event(before, "worker", std::time::Duration::from_secs(5))
        .await?;
    let id = event.data["id"].as_str().unwrap();
    assert_eq!(page.evaluate_worker(id, "self.answer").await?, 42);
    let peer = browser.page(Some(&other))?;
    assert!(peer.evaluate_worker(id, "self.answer").await.is_err());
    assert!(peer.frame_by_id(&frame.id).await.is_err());
    let before = browser.event_cursor();
    page.evaluate("worker.terminate()").await?;
    page.wait_for_event(before, "workerclosed", std::time::Duration::from_secs(5))
        .await?;
    assert!(page.evaluate_worker(id, "self.answer").await.is_err());
    browser.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
#[cfg(windows)]
async fn owned_browser_ends_with_host() -> Result<()> {
    use std::time::Duration;
    const CHILD: &str = "CH_TEST_CHILD_PROFILE";
    if let Some(dir) = std::env::var_os(CHILD) {
        let browser = Browser::launch(Launch {
            profile: Some(dir.into()),
            ..launch()
        })
        .await?;
        assert_eq!(browser.page(None)?.evaluate("2+3").await?, 5);
        // Leave both the browser and the job handle alive at process
        // exit. This exercises OS cleanup without crashing the runner.
        std::mem::forget(browser);
        return Ok(());
    }
    let other = Browser::launch(launch()).await?;
    let dir = tempfile::tempdir()?;
    let status = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "owned_browser_ends_with_host",
            "--ignored",
            "--nocapture",
        ])
        .env(CHILD, dir.path())
        .status()
        .await?;
    assert!(status.success());
    let endpoint = std::fs::read_to_string(dir.path().join("DevToolsActivePort"))?;
    let port = endpoint.lines().next().unwrap().parse::<u16>()?;
    tokio::time::timeout(Duration::from_secs(6), async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    assert_eq!(other.page(None)?.evaluate("42").await?, 42);
    other.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn exclusive_profile_and_ownership() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let opts = Launch {
        profile: Some(dir.path().to_owned()),
        ..launch()
    };
    let first = Browser::launch(opts.clone()).await?;
    let tab = first.selected().to_owned();
    assert!(Browser::launch(opts.clone()).await.is_err());
    let second = Browser::launch(launch()).await?;
    assert_ne!(second.id(), first.id());
    assert!(second.page(Some(&tab)).is_err());
    second.close().await?;
    first.close().await?;
    let reopened = Browser::launch(opts).await?;
    assert!(reopened.page(Some(&tab)).is_err());
    reopened.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn snapshots_and_queries() -> Result<()> {
    use cyberhand_computer_use::browser::{Locator, SnapshotOptions};
    let b = Browser::launch(launch()).await?;
    let p = b.page(None)?;
    p.goto("data:text/html,<title>Shop</title><main><h1>Products</h1><button>Buy</button><button>Cancel</button><section>One</section><section>Two</section></main><aside>Ignored</aside><iframe srcdoc='<h3>Frame</h3>'></iframe>").await?;
    let options = SnapshotOptions {
        root: Some(Locator::css("main")),
        boxes: true,
        ..Default::default()
    };
    let tree = p.snapshot(options.clone()).await?;
    assert!(!tree.nodes.iter().any(|n| n.name == "Ignored"));
    let buy = tree
        .nodes
        .iter()
        .find(|n| n.name == "Buy" && n.role == "button")
        .unwrap();
    assert!(buy.bounds.unwrap()[2] > 1.);
    let named = Locator::parse("getByRole('button', {name: 'Buy'})")?;
    let exact = Locator::parse(buy.reference.as_ref().unwrap())?;
    assert_eq!(p.text_content(&exact).await?.as_deref(), Some("Buy"));
    assert_eq!(
        p.count(&exact.clone().within(Locator::css("main"))).await?,
        1
    );
    assert_eq!(
        p.count(&exact.clone().within(Locator::css("aside")))
            .await?,
        0
    );
    assert_eq!(p.count(&named).await?, 1);
    assert_eq!(p.count(&Locator::css("section")).await?, 2);
    assert_eq!(
        p.text_content(&Locator::parse("xpath=//section")?.nth(-1))
            .await?
            .as_deref(),
        Some("Two")
    );
    assert!(p.text_content(&Locator::css("section")).await.is_err());
    let f = p.frame(&Locator::css("iframe")).await?;
    assert_eq!(
        f.text_content(&Locator::css("h3")).await?.as_deref(),
        Some("Frame")
    );
    p.evaluate("document.querySelector('button').textContent='Ordered'")
        .await?;
    let diff = p
        .snapshot(SnapshotOptions {
            since: Some(tree.id.clone()),
            ..options
        })
        .await?;
    assert_eq!(diff.base, Some(tree.id));
    assert!(diff.nodes.iter().any(|n| n.name == "Ordered"));
    assert_eq!(p.count(&named).await?, 0);
    assert_eq!(p.text_content(&exact).await?.as_deref(), Some("Ordered"));
    p.goto("data:text/html,<button>Buy</button>").await?;
    assert!(p.text_content(&exact).await.is_err());
    assert!(p.is_visible(&named).await?);
    b.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn picker_drop_restores_input_in_the_original_world() -> Result<()> {
    use cyberhand_computer_use::browser::Locator;
    use tokio::time::{Duration, timeout};

    let b = Browser::launch(launch()).await?;
    let p = b.page(None)?;
    p.goto("data:text/html,<main></main>").await?;
    p.evaluate(r#"document.querySelector("main").attachShadow({mode:"open"}).innerHTML="<button>Post</button>";
        window.clicks=0;document.addEventListener("click",()=>++clicks);0"#).await?;
    let button = Locator::role("button", Some("Post"));
    let overlay = Locator::css("[data-cyberhand-picker]");
    let ready = || async {
        while p.count(&overlay).await? == 0 {
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    };
    // Drop after installation, before a click or cancellation response.
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            r=p.pick_locator("data-testid")=>panic!("early pick {r:?}"),
            r=ready()=>r,
        }
    })
    .await??;
    assert_eq!(p.count(&overlay).await?, 0);
    p.click(&button).await?;
    let (selected, clicked) = timeout(Duration::from_secs(5), async {
        tokio::join!(p.pick_locator("data-testid"), async {
            ready().await?;
            p.click(&button).await
        })
    })
    .await?;
    clicked?;
    let selected = selected?;
    assert_eq!(p.evaluate("clicks").await?, 1);
    selected.frame(&p).await?.click(&selected.target).await?;
    assert_eq!(p.evaluate("clicks").await?, 2);
    assert_eq!(p.count(&overlay).await?, 0);
    b.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn trusted_input_and_shadow_dom() -> Result<()> {
    use cyberhand_computer_use::browser::Locator;
    let b = Browser::launch(launch()).await?;
    let p = b.page(None)?;
    p.goto("data:text/html,<label>Message<input></label><button>Post</button><section></section>")
        .await?;
    p.evaluate(r#"document.querySelector('section').attachShadow({mode:'open'}).innerHTML='<button>Other</button>';
    window.receipts=[]; document.addEventListener('click',e=>receipts.push(e.isTrusted)); 1"#).await?;
    let field = Locator::parse("getByLabel('Message')")?;
    assert_eq!(p.count(&Locator::css("button")).await?, 2);
    p.fill(&field, "消息").await?;
    p.press("End").await?;
    p.type_text(" test+", 0).await?;
    assert_eq!(
        p.evaluate_on(Some(&field), "el=>el.value", json!(null))
            .await?,
        "消息 test+"
    );
    p.press("Control+a").await?;
    p.insert_text("replacement").await?;
    assert_eq!(
        p.evaluate("document.querySelector('input').value").await?,
        "replacement"
    );
    p.fill(&field, "").await?;
    assert_eq!(
        p.evaluate("document.querySelector('input').value").await?,
        ""
    );
    p.click(&Locator::text("Post", true)).await?;
    p.click(&Locator::role("button", Some("Other"))).await?;
    assert_eq!(p.evaluate("receipts").await?, json!([true, true]));
    b.close().await
}

// Serve a loopback origin so storage, navigation, authentication and
// routing exercise the browser's real network stack and security model.
async fn site() -> Result<String> {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let home = format!("http://{}/", server.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let _=socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<!doctype html><title>Fixture</title><main><label>User<input></label><input type=checkbox><select><option>A</option><option>B</option></select><button>Done</button></main>").await;
            });
        }
    });
    Ok(home)
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn storage_emulation_and_artifacts() -> Result<()> {
    let mut b = Browser::launch(launch()).await?;
    let url = site().await?;
    b.execute(json!({"action":"goto","url":url})).await?;
    b.execute(json!({"action":"fill-form","fields":[
        {"target":"getByLabel('User')","value":"Example"},
        {"target":"[type=checkbox]","type":"checkbox","value":true},
        {"target":"select","type":"select","value":"B"}
    ]}))
    .await?;
    assert_eq!(b.page(None)?.evaluate("Array.from(document.querySelectorAll('input,select'),e=>e.type==='checkbox'?e.checked:e.value)").await?,json!(["Example",true,"B"]));
    b.execute(json!({"action":"set-color-scheme","value":"dark"}))
        .await?;
    b.execute(json!({"action":"resize","width":784,"height":632}))
        .await?;
    assert_eq!(
        b.page(None)?
            .evaluate("[innerWidth,innerHeight,matchMedia('(prefers-color-scheme:dark)').matches]")
            .await?,
        json!([784, 632, true])
    );
    b.execute(json!({"action":"cookie-set","name":"fixture","value":"alpha"}))
        .await?;
    let local = b.page(None)?.local_storage();
    let session = b.page(None)?.session_storage();
    local.set_item("language", "中文").await?;
    local.set_item("", "").await?;
    assert_eq!(local.get_item("").await?.as_deref(), Some(""));
    local.remove_item("").await?;
    assert_eq!(local.get_item("").await?, None);
    assert_eq!(local.items().await?[0].value, "中文");
    session.set_item("language", "other").await?;
    session.clear().await?;
    assert_eq!(session.get_item("language").await?, None);
    session.set_item("step", "next").await?;
    let state = b
        .execute(json!({"action":"state-save","sessionStorage":true,"indexedDB":true}))
        .await?;
    assert_eq!(state["result"]["cookies"][0]["name"], "fixture");
    let snapshot = b
        .storage_state(
            None,
            cyberhand_computer_use::browser::StorageOptions {
                session_storage: true,
                indexed_db: true,
                opfs: true,
                ..Default::default()
            },
        )
        .await?;
    b.new_context("preseed").await?;
    b.set_storage_state(Some("preseed"), &snapshot).await?;
    let exported = b.storage_state(Some("preseed"), Default::default()).await?;
    assert_eq!(exported.origins[0].local_storage[0].value, "中文");
    let seeded = b.new_page(Some("preseed")).await?;
    let page = b.page(Some(&seeded))?;
    page.goto(&url).await?;
    assert_eq!(page.evaluate("sessionStorage.step").await?, "next");
    b.close_context("preseed").await?;
    b.execute(json!({"action":"tab-new","url":url,"context":"isolated"}))
        .await?;
    assert_eq!(
        b.execute(json!({"action":"cookie-list"})).await?["result"],
        json!([])
    );
    b.execute(json!({"action":"state-load","state":state["result"]}))
        .await?;
    assert_eq!(
        b.page(None)?
            .evaluate("[document.cookie,localStorage.language,sessionStorage.step]")
            .await?,
        json!(["fixture=alpha", "中文", "next"])
    );
    for (args, magic) in [
        (json!({"action":"pdf"}), "JVBER"),
        (json!({"action":"screenshot","fullPage":true}), "iVBOR"),
        (
            json!({"action":"screenshot","target":"button","type":"jpeg"}),
            "/9j/",
        ),
    ] {
        assert!(
            b.execute(args).await?["result"]["base64"]
                .as_str()
                .unwrap()
                .starts_with(magic)
        );
    }
    b.close().await
}
