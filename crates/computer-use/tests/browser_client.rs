//! Verify both directions with separate owners. The browser server can
//! also be an independently installed Playwright, used only as a test peer.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{
    Browser, BrowserServer, ConnectOptions, Engine, Launch, Locator, ScreenshotExpectation,
    ServerOptions,
};
use serde_json::json;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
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
    // Neither the download event nor the local cache is visible to a
    // sibling connection, even when both use the same context name.
    let before = a.event_cursor();
    page.evaluate("(()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([new Uint8Array([0,255,7])]));a.download='x.bin';document.body.append(a);a.click()})()").await?;
    page.wait_for_event(before, "download", Duration::from_secs(6))
        .await?;
    let item = page.downloads().pop().context("download not announced")?;
    assert!(b.page(None)?.downloads().is_empty());
    assert!(b.page(None)?.download_file(&item.id).await.is_err());
    let path = page.download_path(&item.id).await?;
    assert!(path.ends_with(&item.id));
    assert_eq!(std::fs::read(&path)?, [0, 255, 7]);
    assert_eq!(page.downloads()[0].received, 3);
    commands(&mut a).await?;
    callbacks(&mut a).await?;
    network(&mut a).await?;
    a.close_page(&left).await?;
    assert!(a.page(Some(&left)).is_err());
    assert!(path.exists());
    a.close_context("test").await?;
    assert!(!path.exists());
    a.close().await?;
    assert!(b.connected());
    b.page(None)?
        .goto("data:text/html,<title>Right</title>")
        .await?;
    assert_eq!(b.page(None)?.title().await?, "Right");
    b.close().await?;
    Ok(())
}

// A ticket and its suspended operation belong to the issuing interpreter.
// Answering one never grants access to the other, even on the same page.
async fn callbacks(browser: &mut cyberhand_computer_use::browser::PlaywrightBrowser) -> Result<()> {
    let owner = uuid::Uuid::new_v4();
    let other = uuid::Uuid::new_v4();
    let expose = |id: uuid::Uuid| json!({"action":"expose-binding","name":"answer","_script":id.to_string()});
    let first = browser.execute(expose(owner)).await?;
    let start = |id: uuid::Uuid| json!({"action":"eval","code":"answer(42)","_script":id.to_string(),"_callbacks":true,"timeout":4000});
    let parked = browser.execute(start(owner)).await?;
    assert_eq!(parked["callback"]["handler"], first["result"]["identifier"]);
    let answer = |id: uuid::Uuid| json!({"action":"binding-answer","ticket":parked["callback"]["ticket"],"arg":["value",17],"_script":id.to_string()});
    let resume = |id: uuid::Uuid| json!({"action":"resume-operation","continuation":parked["continuation"],"_script":id.to_string()});
    assert!(browser.execute(answer(other)).await.is_err());
    assert!(browser.execute(resume(other)).await.is_err());
    browser.release(Some(other)).await;
    browser.execute(answer(owner)).await?;
    assert!(browser.execute(answer(owner)).await.is_err());
    assert_eq!(browser.execute(resume(owner)).await?["result"], 17);
    assert!(browser.execute(resume(owner)).await.is_err());

    // Stopping while the renderer is awaiting its answer must release
    // both the pending protocol call and the name for the next run.
    let pending = browser.execute(start(owner)).await?;
    browser.release(Some(owner)).await;
    let second = browser.execute(expose(other)).await?;
    assert_ne!(
        second["result"]["identifier"],
        first["result"]["identifier"]
    );
    let stale = json!({"action":"resume-operation","continuation":pending["continuation"],"_script":owner.to_string()});
    assert!(browser.execute(stale).await.is_err());
    let pending = browser.execute(start(other)).await?;
    assert_eq!(
        pending["callback"]["handler"],
        second["result"]["identifier"]
    );
    browser.execute(json!({"action":"abandon-operation","continuation":pending["continuation"],"_script":other.to_string()})).await?;
    assert_eq!(
        browser.page(None)?.evaluate("typeof answer").await?,
        "undefined"
    );
    Ok(())
}

// A real redirect exercises the event stream while goto is pending.
// A local server runs only as long as the client test, including on error.
async fn network(browser: &mut cyberhand_computer_use::browser::PlaywrightBrowser) -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    async fn serve(listener: TcpListener) -> Result<()> {
        loop {
            let (stream, _) = listener.accept().await?;
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                stream.read_line(&mut first).await?;
                let mut line = String::new();
                loop {
                    line.clear();
                    if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
                        break;
                    }
                }
                let (status, body) = if first.starts_with("GET /redirect ") {
                    ("302 Found\r\nLocation: /final", "")
                } else if first.starts_with("GET /final ") {
                    (
                        "200 OK",
                        "<title>network</title><script>console.log('hello remote')</script>",
                    )
                } else {
                    ("404 Not Found", "")
                };
                let out = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.get_mut().write_all(out.as_bytes()).await
            });
        }
    }
    let client = async {
        let cursor = browser.event_cursor();
        let result = browser
            .execute(json!({"action":"goto","url":format!("{base}/redirect"),"response":true}))
            .await?;
        let response = &result["result"];
        assert_eq!(response["url"], format!("{base}/final"), "{result}");
        assert_eq!(response["status"], 200);
        let index = &response["index"];
        let previous = &response["redirectedFrom"];
        assert!(previous.is_number(), "{response}");
        let redirect = browser
            .execute(json!({"action":"request-metadata","index":previous}))
            .await?;
        assert_eq!(redirect["result"]["redirectedTo"], *index);
        assert_eq!(redirect["result"]["status"], 302);
        let end = browser.execute(json!({"action":"request-metadata","index":index,"until":"finished","timeout":3000})).await?;
        assert_eq!(end["result"]["finished"], true);
        let result = browser
            .execute(json!({"action":"response-body","index":index}))
            .await?;
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let body = STANDARD.decode(
            result["result"]["base64"]
                .as_str()
                .context("missing response body")?,
        )?;
        assert!(String::from_utf8(body)?.contains("<title>network</title>"));
        let result = browser
            .execute(json!({"action":"events","after":cursor}))
            .await?;
        let items = result["result"]["events"].as_array().unwrap();
        let order = items
            .iter()
            .filter(|e| e["data"]["index"] == *index)
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            ["request", "response", "requestfinished"],
            "{result}"
        );
        assert!(
            items
                .iter()
                .any(|e| e["event"] == "console" && e["data"]["text"] == "hello remote"),
            "{result}"
        );
        let result = browser.execute(json!({"action":"console"})).await?;
        assert!(
            result["result"].to_string().contains("hello remote"),
            "{result}"
        );
        // Cancelling one run while a fetch is intercepted must release
        // the transfer without removing the next run's rules.
        let one = uuid::Uuid::new_v4();
        let two = uuid::Uuid::new_v4();
        let register = |owner: uuid::Uuid, pattern: &str| {
            json!({"action":"route","pattern":pattern,
            "handler":true,"_script":owner.to_string()})
        };
        browser.execute(register(one, "**/paused")).await?;
        let next = browser.execute(register(two, "**/other")).await?;
        let fetch = |owner: uuid::Uuid, path: &str| {
            json!({"action":"eval","code":format!("fetch('/{path}').then(r=>r.text())"),
            "_script":owner.to_string(),"_callbacks":true,"timeout":4000})
        };
        let parked = browser.execute(fetch(one, "paused")).await?;
        let answer = |ticket: &serde_json::Value| {
            json!({"action":"route-answer","_script":two.to_string(),
            "ticket":ticket,"decision":"fulfill","options":{"body":"still active"}})
        };
        assert_eq!(parked["callback"]["kind"], "route");
        assert!(
            browser
                .execute(answer(&parked["callback"]["ticket"]))
                .await
                .is_err()
        );
        browser.release(Some(one)).await;
        let parked = browser.execute(fetch(two, "other")).await?;
        assert_eq!(parked["callback"]["handler"], next["result"]["id"]);
        let decision = answer(&parked["callback"]["ticket"]);
        browser.execute(decision.clone()).await?;
        assert!(browser.execute(decision).await.is_err());
        let result = browser
            .execute(
                json!({"action":"resume-operation","_script":two.to_string(),
            "continuation":parked["continuation"]}),
            )
            .await?;
        assert_eq!(result["result"], "still active");
        browser.release(Some(two)).await;
        assert_eq!(
            browser
                .page(None)?
                .evaluate("fetch('/paused').then(r=>r.status)")
                .await?,
            404
        );
        Ok(())
    };
    tokio::select! { result=serve(listener)=>result, result=client=>result }
}

// Run identical structured commands against both implementations. The
// script bridge receives data and local IDs, never a remote object GUID.
async fn commands(browser: &mut cyberhand_computer_use::browser::PlaywrightBrowser) -> Result<()> {
    let owner = uuid::Uuid::new_v4().to_string();
    let html = r#"<main><input aria-label="Name"><div><button data-testid="go">Send</button></div>
        <select><option>red</option><option>green</option></select>
        <iframe srcdoc="<p>child</p>"></iframe></main>"#;
    browser
        .execute(json!({"action":"set-content","html":html}))
        .await?;
    browser
        .execute(json!({"action":"fill","text":"answer","target":[{"by":"label","value":"Name"}]}))
        .await?;
    let result = browser
        .execute(json!({"action":"input-value","target":"input"}))
        .await?;
    assert_eq!(result["result"], "answer");
    let result = browser
        .execute(json!({"action":"inner-text","frames":["iframe"],"target":"p"}))
        .await?;
    assert_eq!(result["result"], "child");
    let result = browser
        .execute(json!({"action":"select","target":"select","values":"green"}))
        .await?;
    assert_eq!(result["result"], json!(["green"]));
    let result = browser
        .execute(json!({"action":"texts","target":"option"}))
        .await?;
    assert_eq!(result["result"], json!(["red", "green"]));
    let result=browser.execute(json!({"action":"handle-eval","_script":owner,"code":"node=>node","remote":true,"target":[{"by":"testId","value":"go"}],"arg":["undefined"]})).await?;
    let handle = &result["result"]["id"];
    assert!(result["result"]["element"] == true);
    let read = json!({"action":"handle-eval","_script":owner,"code":"node=>node.textContent","handle":handle,"arg":["undefined"]});
    assert_eq!(
        browser.execute(read.clone()).await?["result"],
        json!(["value", "Send"])
    );
    let mut foreign = read.clone();
    foreign["_script"] = json!(uuid::Uuid::new_v4().to_string());
    assert!(browser.execute(foreign).await.is_err());
    browser.release(None).await;
    assert!(browser.execute(read).await.is_err());
    let page = browser.page(None)?;
    let button = Locator::css("button");
    let check = page
        .expect(Some(&button), "to.have.count", &json!({"expectedNumber":1}))
        .await?;
    assert!(check.passed);
    let mut settings = ScreenshotExpectation::default();
    settings.capture.target = Some(button);
    let shot = page.expect_screenshot(settings.clone(), None).await?;
    assert!(shot.passed && shot.actual.is_some());
    assert!(
        page.expect_screenshot(settings, shot.actual.as_deref())
            .await?
            .passed
    );
    let capture = browser
        .execute(json!({"action":"screenshot","target":"button"}))
        .await?;
    assert!(
        capture["result"]["base64"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR")
    );
    let result = browser
        .execute(json!({"action":"aria-snapshot-json","mode":"ai"}))
        .await?;
    assert!(result["result"].to_string().contains("Send"));
    let tree = browser
        .execute(json!({"action":"aria-snapshot-json","mode":"ai","target":"button"}))
        .await?;
    let name = tree["result"][0]["ref"]
        .as_str()
        .context("missing button reference")?;
    let locator = Locator::parse(name)?;
    assert_eq!(browser.page(None)?.count(&locator).await?, 1);
    let page = browser.page(None)?;
    let document = page.document_id()?;
    let preview = page.review_frame(false).await?;
    assert_eq!(preview.document, document);
    assert!(preview.base64.starts_with("/9j/"));
    let frozen = page.review_frame(true).await?;
    assert_eq!(frozen.document, document);
    assert!(frozen.base64.starts_with("iVBOR"));
    let snapshot = frozen.snapshot.unwrap();
    assert!(snapshot.nodes.iter().any(|n| n.name == "Send"));
    assert!(snapshot.nodes.iter().all(|n| n.reference.is_none()));
    let observe = "window.released=[];onkeyup=e=>released.push(e.key);onmouseup=e=>released.push(e.button);true";
    page.evaluate(observe).await?;
    let other = uuid::Uuid::new_v4();
    browser
        .execute(json!({"action":"keydown","key":"Shift","_script":owner}))
        .await?;
    // Shift changes the meaning of a click. A second script must
    // neither borrow the modifier nor lift it on the owner's page.
    let down = json!({"action":"mousedown","button":"left","_script":other.to_string()});
    for input in [
        down.clone(),
        json!({"action":"keyup","key":"Shift","_script":other.to_string()}),
    ] {
        let error = browser.execute(input).await.unwrap_err();
        assert!(
            error.to_string().contains("active input sequence"),
            "{error}"
        );
    }
    // Separate tabs may still hold independent input. Observe the
    // delivered up events on each page, not just the client's bookkeeping.
    let original = browser.selected().to_owned();
    let sibling = browser.new_page(Some("test")).await?;
    browser.page(None)?.evaluate(observe).await?;
    browser.execute(down).await?;
    browser.release(Some(other)).await;
    let check = |length| {
        format!(
            "new Promise(done=>{{const next=()=>released.length>={length}?done(released):setTimeout(next,10);next()}})"
        )
    };
    assert_eq!(
        timeout(
            Duration::from_secs(3),
            browser.page(None)?.evaluate(&check(1))
        )
        .await??,
        json!([0])
    );
    browser.close_page(&sibling).await?;
    browser
        .execute(json!({"action":"tab-select","tab":original}))
        .await?;
    assert_eq!(browser.page(None)?.evaluate("released").await?, json!([]));
    browser
        .execute(json!({"action":"mousedown","button":"left","_script":owner}))
        .await?;
    browser.release(None).await;
    assert_eq!(
        timeout(
            Duration::from_secs(3),
            browser.page(None)?.evaluate(&check(2))
        )
        .await??,
        json!([0, "Shift"])
    );
    let query = json!({"action":"find","query":"/^send$/i","regex":true,"context":0,"interactive":true,"boxes":true});
    let tree = browser.execute(query.clone()).await?;
    let found = &tree["result"]["nodes"];
    assert_eq!(found.as_array().unwrap().len(), 1, "{tree}");
    assert_eq!(found[0]["role"], "button");
    assert!(
        found[0]["box"][2].as_f64().is_some_and(|n| n > 0.),
        "{tree}"
    );
    let key = &found[0]["ref"];
    let read = json!({"action":"inner-text","target":key,"timeout":1500});
    assert_eq!(browser.execute(read.clone()).await?["result"], "Send");
    let mut next = query;
    next["since"] = tree["result"]["id"].clone();
    let diff = browser.execute(next).await?;
    assert_eq!(diff["result"]["base"], tree["result"]["id"], "{diff}");
    assert_eq!(diff["result"]["nodes"], json!([]));
    let first = browser.selected().to_owned();
    let next = browser.new_page(Some("test")).await?;
    browser
        .execute(json!({"action":"set-content","html":html}))
        .await?;
    browser.execute(json!({"action":"snapshot"})).await?;
    assert!(browser.execute(read.clone()).await.is_err());
    assert!(browser.page(None)?.count(&locator).await.is_err());
    browser.close_page(&next).await?;
    // A valid reference from the original page does not authorize an
    // implicit tab switch. Re-selecting its live owner restores access.
    assert!(browser.selected().is_empty());
    assert!(browser.execute(read.clone()).await.is_err());
    browser
        .execute(json!({"action":"tab-select","tab":first}))
        .await?;
    assert_eq!(browser.selected(), first);
    assert_eq!(browser.execute(read.clone()).await?["result"], "Send");
    browser
        .page(None)?
        .goto("data:text/html,<button>replacement</button>")
        .await?;
    browser.execute(json!({"action":"snapshot"})).await?;
    assert!(browser.execute(read).await.is_err());
    assert!(browser.page(None)?.count(&locator).await.is_err());
    assert_ne!(browser.page(None)?.document_id()?, document);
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
