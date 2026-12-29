//! A raw peer exercises the server boundary without a client validator.
//! It may send stale capabilities or invent option fields, but never
//! obtains native IDs or a second connection's object table.
use super::*;
use crate::browser::wire::Transport;
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Peer = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(peer: &mut Peer, guid: &str, method: &str, params: Value) -> Result<()> {
    peer.send(json!({"id":1,"guid":guid,"method":method,"params":params}))
        .await?;
    peer.flush().await
}
async fn reply(peer: &mut Peer) -> Result<Value> {
    timeout(Duration::from_secs(10), async {
        while let Some(mut message) = peer.receive().await? {
            if message["id"] == 1 {
                if let Some(error) = message.get("error") {
                    anyhow::bail!("{error}")
                }
                return Ok(message["result"].take());
            }
        }
        anyhow::bail!("connection closed")
    })
    .await?
}
async fn new_context(url: &str) -> Result<(Peer, String, String)> {
    let (mut peer, _) = connect_async(url).await?;
    send(
        &mut peer,
        "",
        "initialize",
        json!({"sdkLanguage":"javascript"}),
    )
    .await?;
    let browser = loop {
        let msg = peer.receive().await?.context("no browser initialized")?;
        if msg["params"]["type"] == "Browser" {
            break msg["params"]["guid"].as_str().unwrap().to_owned();
        }
    };
    reply(&mut peer).await?;
    send(&mut peer, &browser, "newContext", json!({})).await?;
    let context = reply(&mut peer).await?["context"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    Ok((peer, browser, context))
}
async fn new_page(url: &str) -> Result<(Peer, String, String, String)> {
    let (mut peer, browser, context) = new_context(url).await?;
    send(&mut peer, &context, "newPage", json!({})).await?;
    let frame = loop {
        let msg = peer.receive().await?.context("no frame")?;
        if msg["params"]["type"] == "Frame" {
            break msg["params"]["guid"].as_str().unwrap().to_owned();
        }
    };
    reply(&mut peer).await?;
    Ok((peer, browser, context, frame))
}

// The panel is intentionally invisible on both ends of the published
// connection. Only this in-process fixture can recover its private ID
// and operate its actual controls with trusted browser input.
#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn private_inspector_records_picks_and_releases_its_pause() -> Result<()> {
    use crate::browser::Locator;
    let server = BrowserServer::launch(
        Launch {
            executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
            ..Default::default()
        },
        ServerOptions::default(),
    )
    .await?;
    let host = &server.browser;
    let (mut peer, _, context, frame) = new_page(server.ws_endpoint()).await?;
    let target = host.wire.state(|s| s.targets[0].info.clone());
    send(
        &mut peer,
        &context,
        "showRecorder",
        json!({"outputFile":"remote.js"}),
    )
    .await?;
    assert!(reply(&mut peer).await.is_err());
    send(
        &mut peer,
        &context,
        "showRecorder",
        json!({"mode":"recording","testIdAttributeName":"data-key","pauseOnNextStatement":true,
            "device":"Pixel 7","launchOptions":{"executablePath":"private-binary"},
            "contextOptions":{"locale":"fr-FR","httpCredentials":{"password":"private-value"}}}),
    )
    .await?;
    reply(&mut peer).await?;
    let panel = host.wire.state(|s| {
        s.targets
            .iter()
            .find(|t| t.info.context != target.context)
            .unwrap()
            .info
            .clone()
    });
    assert!(host.tabs().is_empty());
    assert!(host.page(Some(&panel.id)).is_err());
    let mut view = host.view();
    view.guest = true;
    view.contexts.insert("target".into(), target.context);
    view.contexts.insert("inspector".into(), panel.context);
    let page = view.page(Some(&target.id))?;
    let ui = view.page(Some(&panel.id))?;
    assert_eq!(ui.title().await?, "CyberHand Inspector");
    page.evaluate("document.body.innerHTML='<button data-key=ok>Go</button>'; window.n=0; document.querySelector('button').onclick=()=>++n; void 0").await?;
    // Use DOM observations for synchronization so neither command
    // acknowledgement nor a synthetic button click can pass this test.
    let wait = async |expression: &str| -> Result<()> {
        timeout(Duration::from_secs(5), async {
            loop {
                if ui.evaluate(expression).await? == true {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for inspector: {expression}"))?
    };
    send(&mut peer, &frame, "click", json!({"selector":"button"})).await?;
    wait("!document.getElementById('resume').disabled").await?;
    assert_eq!(page.evaluate("n").await?, 0);
    ui.click(&Locator::css("#resume")).await?;
    reply(&mut peer).await?;
    wait("document.querySelector('#code').textContent.includes('getByTestId')").await?;
    ui.click(&Locator::css("#program")).await?;
    wait("document.querySelector('#code').textContent.includes('fr-FR')").await?;
    let source = ui
        .evaluate("document.querySelector('#code').textContent")
        .await?;
    let source = source.as_str().unwrap();
    assert!(source.contains("2.625") && source.contains("getByTestId"));
    assert!(!source.contains("private-"));
    page.evaluate("document.body.insertAdjacentHTML('beforeend','<input type=checkbox><input type=password value=private-password>')").await?;
    for (mode, selector, expected) in [
        ("assertingVisibility", "button", "toBeVisible()"),
        ("assertingText", "button", "toHaveText('Go')"),
        ("assertingSnapshot", "button", "toMatchAriaSnapshot("),
        ("assertingValue", "[type=checkbox]", "not.toBeChecked()"),
    ] {
        ui.click(&Locator::css(&format!("#{mode}"))).await?;
        wait(&format!(
            "document.getElementById('{mode}').getAttribute('aria-pressed')==='true'"
        ))
        .await?;
        page.click(&Locator::css(selector)).await?;
        wait(&format!(
            "document.querySelector('#code').textContent.includes({})",
            json!(expected)
        ))
        .await?;
    }
    assert_eq!(
        page.evaluate("document.querySelector('input').checked")
            .await?,
        false
    );
    page.click(&Locator::css("[type=password]")).await?;
    wait("document.querySelector('[role=alert]').textContent.includes('non-sensitive')").await?;
    assert_eq!(
        ui.evaluate("document.querySelector('#code').textContent.includes('private-password')")
            .await?,
        false
    );
    ui.click(&Locator::css("#inspecting")).await?;
    wait("document.querySelector('#inspecting').getAttribute('aria-pressed')==='true'").await?;
    page.click(&Locator::css("button")).await?;
    wait("document.querySelector('#locator').textContent.includes('getByTestId')").await?;
    assert_eq!(page.evaluate("n").await?, 1);
    ui.click(&Locator::css("#idle")).await?;
    wait("document.querySelector('#idle').getAttribute('aria-pressed')==='true'").await?;
    ui.click(&Locator::css("#requestPause")).await?;
    wait("document.getElementById('requestPause').disabled").await?;
    send(&mut peer, &frame, "click", json!({"selector":"button"})).await?;
    wait("!document.getElementById('resume').disabled").await?;
    ui.click(&Locator::css("#close")).await?;
    reply(&mut peer).await?;
    assert_eq!(page.evaluate("n").await?, 2);
    timeout(
        Duration::from_secs(5),
        host.wire
            .wait(|s| (s.guest_contexts.len() == 1).then_some(())),
    )
    .await??;
    peer.close(None).await?;
    server.close().await
}

// Dropping a suspended action releases its own UI state. Closing the
// window during the next action must release that action exactly once.
#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn native_inspector_scopes_recording_and_cancelled_pauses() -> Result<()> {
    use crate::browser::Locator;
    let mut host = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let tab = host.selected().to_owned();
    host.page(Some(&tab))?.evaluate("document.body.innerHTML='<button data-key=ok>Go</button>'; window.n=0; document.querySelector('button').onclick=()=>++n; void 0").await?;
    let other = host.new_page(Some("other")).await?;
    host.show_recorder(
        None,
        RecorderOptions {
            mode: RecorderMode::Recording,
            test_id_attribute_name: Some("data-key".into()),
            pause_on_next_statement: true,
            ..Default::default()
        },
    )
    .await?;
    let window = host
        .wire
        .state(|s| {
            s.targets
                .iter()
                .find(|t| s.guest_contexts.contains(&t.info.context) && t.info.kind == "page")
                .map(|t| t.info.clone())
        })
        .context("private inspector did not open")?;
    assert!(host.page(Some(&window.id)).is_err());
    let mut view = host.view();
    view.guest = true;
    view.contexts.insert("panel".into(), window.context);
    let ui = view.page(Some(&window.id))?;
    let wait = async |condition: &str| -> Result<()> {
        timeout(Duration::from_secs(5), async {
            while ui.evaluate(condition).await? != true {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await?
    };
    timeout(
        Duration::from_secs(3),
        host.execute(json!({"action":"title","tab":other,"_inspector":true})),
    )
    .await??;
    let action = json!({"action":"click","target":"button","tab":tab,"_inspector":true});
    tokio::select! {
        shown=wait("!document.querySelector('#resume').disabled")=>shown?,
        result=host.execute(action.clone())=>panic!("action did not pause: {result:?}"),
    }
    wait("document.querySelector('#resume').disabled").await?;
    assert_eq!(host.page(Some(&tab))?.evaluate("n").await?, 0);
    host.execute(action).await?;
    wait("document.querySelector('#code').textContent.includes('getByTestId')").await?;
    // A fresh tab is created in the same context. A real popup must
    // instead bind the result of the opener's click, exactly once.
    let second = host.new_page(None).await?;
    let child = host.page(Some(&second))?;
    child.evaluate("document.body.innerHTML='<button>Open</button>';document.querySelector('button').onclick=()=>window.open('about:blank');void 0").await?;
    child.click(&Locator::css("button")).await?;
    wait("document.querySelector('#code').textContent.includes('await page2Promise')").await?;
    let source = ui
        .evaluate("document.querySelector('#code').textContent")
        .await?;
    let source = source.as_str().unwrap();
    assert!(
        source.contains("const page1 = await page.context().newPage()")
            && source.contains("page1.waitForEvent('popup')")
    );
    assert_eq!(source.matches(".newPage()").count(), 1);
    host.close_page(&second).await?;
    wait("document.querySelector('#code').textContent.includes('page1.close()')").await?;
    let close = async {
        wait("!document.querySelector('#resume').disabled").await?;
        ui.click(&Locator::css("#close")).await?;
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(
            host.execute(json!({"action":"inspector-pause","tab":tab,"_inspector":true})),
            close
        )
    })
    .await??;
    assert_eq!(host.page(Some(&tab))?.evaluate("n").await?, 1);
    host.close().await
}

// A dedicated Chromium server must have no owner page to include in
// its first guest's performance trace. Keep the browser process usable
// after the last private context has been closed.
#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn dedicated_server_isolates_the_performance_recorder() -> Result<()> {
    let server = BrowserServer::launch(
        Launch {
            executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
            webmcp: true,
            ..Default::default()
        },
        ServerOptions::default(),
    )
    .await?;
    let owner = &server.browser;
    let (mut client, browser, context, _) = new_page(server.ws_endpoint()).await?;
    assert!(owner.tabs().is_empty());
    assert!(owner.wire.state(|s| {
        s.targets
            .iter()
            .all(|t| s.guest_contexts.contains(&t.info.context))
    }));
    send(&mut client, &browser, "startTracing", json!({})).await?;
    reply(&mut client).await?;
    let (mut other, _, _, _) = new_page(server.ws_endpoint()).await?;
    other.close(None).await?;
    send(&mut client, &browser, "stopTracing", json!({})).await?;
    assert!(
        reply(&mut client)
            .await
            .unwrap_err()
            .to_string()
            .contains("discarded")
    );
    send(&mut client, &context, "close", json!({})).await?;
    reply(&mut client).await?;
    client.close(None).await?;
    timeout(
        Duration::from_secs(5),
        owner.wire.wait(|s| s.targets.is_empty().then_some(())),
    )
    .await??;
    let (mut later, _, ctx) = new_context(server.ws_endpoint()).await?;
    send(&mut later, &ctx, "cookies", json!({"urls":[]})).await?;
    assert_eq!(reply(&mut later).await?["cookies"], json!([]));
    send(&mut later,&ctx,"setStorageState",json!({"storageState":{"cookies":[],"origins":[{"origin":"https://only.test","localStorage":[{"name":"peer","value":"later"}]}]}})).await?;
    reply(&mut later).await?;
    send(&mut later, &ctx, "storageState", json!({})).await?;
    assert_eq!(
        reply(&mut later).await?["origins"][0]["localStorage"][0]["value"],
        "later"
    );
    later.close(None).await?;
    server.close().await
}

#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn uploads_are_complete_and_owned_by_one_context() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let url = owner.bind_isolated(ServerOptions::default()).await?;
    let ((mut first, browser, context, frame), (mut other, _, _, foreign)) =
        tokio::try_join!(new_page(&url), new_page(&url))?;
    send(&mut first, &browser, "newContext", json!({})).await?;
    let sibling = reply(&mut first).await?["context"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    // Close the context containing the target frame last.
    for ctx in [&sibling, &context] {
        send(
            &mut first,
            ctx,
            "createTempFiles",
            json!({"items":[{"name":"one.bin"}]}),
        )
        .await?;
        let streams = reply(&mut first).await?["writableStreams"].take();
        let stream = streams[0]["guid"].as_str().unwrap();
        let upload = json!({"selector":"input","streams":streams});
        // Validation happens before selector resolution. Neither a
        // stale capability nor a partial write should reach the page.
        send(&mut first, &frame, "setInputFiles", upload.clone()).await?;
        let error = reply(&mut first).await.unwrap_err().to_string();
        assert!(
            error.contains(if ctx == &context {
                "not finished"
            } else {
                "another context"
            }),
            "{error}"
        );
        send(&mut other, &foreign, "setInputFiles", upload.clone()).await?;
        assert!(
            reply(&mut other)
                .await
                .unwrap_err()
                .to_string()
                .contains("unknown upload")
        );
        send(&mut first, stream, "write", json!({"binary":"AQID"})).await?;
        reply(&mut first).await?;
        send(&mut first, stream, "close", json!({})).await?;
        reply(&mut first).await?;
        send(&mut first, stream, "write", json!({"binary":"BA=="})).await?;
        assert!(
            reply(&mut first)
                .await
                .unwrap_err()
                .to_string()
                .contains("upload closed")
        );
        send(&mut first, ctx, "close", json!({})).await?;
        reply(&mut first).await?;
        send(&mut first, stream, "close", json!({})).await?;
        assert!(reply(&mut first).await.is_err());
    }
    drop((first, other));
    owner.close().await
}

#[tokio::test]
#[ignore = "requires CH_TEST_BROWSER, CH_TEST_FIREFOX or CH_TEST_WEBKIT"]
async fn reusable_partitions_keep_native_identity_and_retire_wire_objects() -> Result<()> {
    for (engine, key) in [
        (crate::browser::Engine::Chromium, "CH_TEST_BROWSER"),
        (crate::browser::Engine::Firefox, "CH_TEST_FIREFOX"),
        (crate::browser::Engine::WebKit, "CH_TEST_WEBKIT"),
    ] {
        if let Some(exe) = std::env::var_os(key) {
            check_partition(Launch {
                browser: engine,
                executable: Some(exe.into()),
                ..Default::default()
            })
            .await
            .with_context(|| format!("{} reuse", engine.family()))?;
        }
    }
    Ok(())
}
async fn check_partition(launch: Launch) -> Result<()> {
    let mut owner = Browser::launch(launch).await?;
    let url = owner.bind_isolated(ServerOptions::default()).await?;
    let (mut peer, browser, _, sibling) = new_page(&url).await.context("new sibling")?;
    let before = owner.wire.state(|s| s.guest_contexts.clone());
    let options = json!({"viewport":{"width":640,"height":480},"locale":"en-US"});
    send(&mut peer, &browser, "newContextForReuse", options).await?;
    let original = reply(&mut peer).await.context("create first partition")?["context"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    send(&mut peer, &original, "newPage", json!({})).await?;
    let page = reply(&mut peer).await.context("first page")?["page"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    let native = owner.wire.state(|s| s.guest_contexts.clone());
    assert_eq!(native.len(), before.len() + 1);
    send(
        &mut peer,
        &browser,
        "disconnectFromReusedContext",
        json!({"reason":"done"}),
    )
    .await?;
    reply(&mut peer).await.context("first reset")?;
    assert_eq!(
        owner.wire.state(|s| s.guest_contexts.clone()),
        native,
        "reset discarded partition"
    );
    send(
        &mut peer,
        &browser,
        "newContextForReuse",
        json!({"viewport":{"width":800,"height":600},"selectorEngines":[]}),
    )
    .await?;
    let next = reply(&mut peer).await.context("checkout with viewport")?["context"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(original, next);
    assert_eq!(owner.wire.state(|s| s.guest_contexts.clone()), native);
    for id in [&page, &original] {
        send(&mut peer, id, "close", json!({})).await?;
        assert!(reply(&mut peer).await.is_err());
    }
    // Incompatible options must allocate another native storage partition.
    send(
        &mut peer,
        &browser,
        "newContextForReuse",
        json!({"locale":"de-DE"}),
    )
    .await?;
    reply(&mut peer).await.context("incompatible checkout")?;
    let replacement = owner.wire.state(|s| s.guest_contexts.clone());
    assert_eq!(replacement.len(), native.len());
    assert_ne!(replacement, native);
    assert!(before.is_subset(&replacement));
    send(&mut peer, &sibling, "title", json!({})).await?;
    assert_eq!(reply(&mut peer).await?["value"], "");
    owner.unbind().await?;
    assert!(owner.wire.state(|s| s.guest_contexts.is_empty()));
    owner.close().await
}

#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn private_peers_never_publish_targets_to_siblings_or_host() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let url = owner.bind_isolated(ServerOptions::default()).await?;
    let ((mut first, _, _, a), (mut second, _, _, b)) =
        tokio::try_join!(new_page(&url), new_page(&url))?;
    assert_eq!(owner.server_activity().unwrap().0, 2);
    assert_eq!(owner.tabs().len(), 1);
    let hidden = owner.wire.state(|s| {
        s.targets
            .iter()
            .find(|t| s.guest_contexts.contains(&t.info.context))
            .unwrap()
            .info
            .id
            .clone()
    });
    assert!(owner.page(Some(&hidden)).is_err());
    assert!(owner.realm_data(&hidden).is_null());
    assert!(
        owner
            .execute(json!({"action":"events","tab":hidden,"after":0}))
            .await
            .is_err()
    );
    send(&mut second, &a, "title", json!({})).await?;
    assert!(reply(&mut second).await.is_err());
    send(
        &mut second,
        &b,
        "setInputFiles",
        json!({"localPaths":["file"],"selector":"input"}),
    )
    .await?;
    assert!(reply(&mut second).await.is_err());
    send(
        &mut first,
        &a,
        "waitForSelector",
        json!({"selector":"#never","strict":true}),
    )
    .await?;
    Transport::send(
        &mut first,
        json!({"guid":a,"method":"__abort__","params":{"id":1}}),
    )
    .await?;
    Transport::flush(&mut first).await?;
    assert!(
        reply(&mut first)
            .await
            .unwrap_err()
            .to_string()
            .contains("AbortError")
    );
    drop(first);
    send(&mut second, &b, "title", json!({"tab":owner.selected()})).await?;
    assert_eq!(reply(&mut second).await?["value"], "");
    send(
        &mut second,
        &b,
        "waitForSelector",
        json!({"selector":"#never"}),
    )
    .await?;
    timeout(Duration::from_secs(5), owner.unbind()).await??;
    assert!(owner.server_activity().is_none());
    assert!(owner.wire.state(|s| s.guest_contexts.is_empty()));
    assert_eq!(owner.tabs().len(), 1);
    assert!(owner.connected());
    owner.close().await
}

// Even peers attached to the same target must not share stops or
// call details. Exercise cancellation on both sides of auto-wait.
#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn debugger_abort_is_private_to_the_attached_peer() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let url = owner
        .bind(
            "Debugger",
            ServerOptions {
                port: Some(0),
                ..Default::default()
            },
        )
        .await?;
    let page = owner.page(None)?;
    page.evaluate("window.count=0; window.keys=0; document.body.innerHTML='<button>Go</button><input>'; document.onclick=()=>window.count++; document.onkeydown=()=>window.keys++; void 0").await?;
    let (mut a, _) = connect_async(&url).await?;
    send(
        &mut a,
        "",
        "initialize",
        json!({"sdkLanguage":"javascript"}),
    )
    .await?;
    let (mut debugger, mut frame) = (String::new(), String::new());
    while let Some(msg) = a.receive().await? {
        let p = &msg["params"];
        if p["type"] == "BrowserContext" {
            debugger = p["initializer"]["debugger"]["guid"]
                .as_str()
                .unwrap()
                .to_owned();
        }
        if p["type"] == "Frame" {
            frame = p["guid"].as_str().unwrap().to_owned();
        }
        if msg["id"] == 1 {
            break;
        }
    }
    assert!(!frame.is_empty() && !debugger.is_empty());
    let (mut b, _, other) = shared_page(&url).await?;
    for (i, (method, args)) in [
        ("click", json!({"selector":"button"})),
        ("click", json!({"selector":"button","modifiers":["Shift"]})),
        ("fill", json!({"selector":"input","value":"aborted"})),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 1 {
            send(&mut a, &debugger, "enable", json!({})).await?;
            reply(&mut a).await?;
        }
        send(&mut a, &debugger, "requestPause", json!({})).await?;
        reply(&mut a).await?;
        send(&mut a, &frame, method, args).await?;
        timeout(Duration::from_secs(5), async {
            while let Some(msg) = a.receive().await? {
                if msg["method"] == "pausedStateChanged"
                    && msg["params"]["pausedDetails"].is_object()
                {
                    return Ok::<_, anyhow::Error>(());
                }
                ensure!(msg["id"] != 1, "unexpected early response {msg}");
            }
            anyhow::bail!("peer disconnected")
        })
        .await??;
        send(&mut b, &other, "click", json!({"selector":"button"})).await?;
        reply(&mut b).await?;
        a.send(json!({"method":"__abort__","params":{"id":1}}))
            .await?;
        a.flush().await?;
        assert!(
            reply(&mut a)
                .await
                .unwrap_err()
                .to_string()
                .contains("aborted")
        );
        send(&mut a, &debugger, "resume", json!({})).await?;
        assert!(
            reply(&mut a)
                .await
                .unwrap_err()
                .to_string()
                .contains("not paused")
        );
    }
    // Each click belongs to the other peer. A temporary modifier or a
    // fill sent before the debugger stopped would leak across the pause.
    assert_eq!(
        page.evaluate("[window.count,window.keys,document.querySelector('input').value]")
            .await?,
        json!([3, 0, ""])
    );
    a.close(None).await?;
    b.close(None).await?;
    owner.unbind().await?;
    owner.close().await?;
    Ok(())
}

// Published pages participate in one input sequence per tab. Commands
// on another transport must not adopt a pressed modifier or the handles
// and startup scripts of a disconnected client.
async fn shared_page(url: &str) -> Result<(Peer, String, String)> {
    let (mut peer, _) = connect_async(url).await?;
    send(
        &mut peer,
        "",
        "initialize",
        json!({"sdkLanguage":"javascript"}),
    )
    .await?;
    let (page, frame) = loop {
        let msg = peer
            .receive()
            .await?
            .context("no page in published context")?;
        let p = &msg["params"];
        if p["type"] == "Page" {
            break (
                p["guid"].as_str().unwrap().to_owned(),
                p["initializer"]["mainFrame"]["guid"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
    };
    reply(&mut peer).await?;
    Ok((peer, page, frame))
}

#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn channel_teardown_releases_only_its_input_scripts_and_handles() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let url = owner
        .bind(
            "Input test",
            ServerOptions {
                port: Some(0),
                ..Default::default()
            },
        )
        .await?;
    let ((mut left, a, _), (mut right, b, frame)) =
        tokio::try_join!(shared_page(&url), shared_page(&url))?;
    let page = owner.page(None)?;
    page.evaluate(
        "window.keys=[]; window.addEventListener('keyup',e=>window.keys.push(e.key)); void 0",
    )
    .await?;
    send(
        &mut left,
        &a,
        "addInitScript",
        json!({"source":"window.fromPeer=true"}),
    )
    .await?;
    reply(&mut left).await?;
    send(&mut left, &a, "keyboardDown", json!({"key":"Shift"})).await?;
    reply(&mut left).await?;
    send(&mut right, &b, "keyboardUp", json!({"key":"Shift"})).await?;
    assert!(
        reply(&mut right)
            .await
            .unwrap_err()
            .to_string()
            .contains("another controller")
    );
    owner.release_input();
    assert_eq!(page.evaluate("window.keys").await?, json!([]));
    send(&mut right,&frame,"evaluateExpressionHandle",
        json!({"expression":"() => 42","isFunction":true,"arg":{"value":{"v":"undefined"},"handles":[]}})).await?;
    let handle = reply(&mut right).await?["handle"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    crate::browser::ScriptCommands::default().release(&owner, None);
    drop(left);
    timeout(Duration::from_secs(3), async {
        while page.evaluate("window.keys.length").await? == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(page.evaluate("window.keys").await?, json!(["Shift"]));
    send(&mut right, &handle, "jsonValue", json!({})).await?;
    assert_eq!(reply(&mut right).await?["value"]["n"], 42);
    send(&mut right, &b, "keyboardDown", json!({"key":"Alt"})).await?;
    reply(&mut right).await?;
    owner.unbind().await?;
    let page = owner.page(None)?;
    assert_eq!(page.evaluate("window.keys").await?, json!(["Shift", "Alt"]));
    page.goto("data:text/html,<title>New document</title>")
        .await?;
    assert_eq!(page.evaluate("typeof window.fromPeer").await?, "undefined");
    owner.close().await
}

#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn publication_never_follows_a_reused_name() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    owner.new_context("saved").await?;
    let url = owner
        .bind(
            "Pinned",
            ServerOptions {
                port: Some(0),
                ..Default::default()
            },
        )
        .await?;
    let (mut peer, _) = connect_async(&url).await?;
    async fn contexts(peer: &mut Peer) -> Result<Vec<String>> {
        send(peer, "", "initialize", json!({"sdkLanguage":"javascript"})).await?;
        let mut list = vec![];
        while let Some(msg) = peer.receive().await? {
            if msg["id"] == 1 {
                break;
            }
            if msg["params"]["type"] == "BrowserContext" {
                list.push(msg["params"]["guid"].as_str().unwrap().to_owned());
            }
        }
        Ok(list)
    }
    let initial = contexts(&mut peer).await?;
    assert_eq!(initial.len(), 2);
    owner.close_context("saved").await?;
    owner.new_context("saved").await?;
    let retired = timeout(Duration::from_secs(3), async {
        loop {
            let msg = peer.receive().await?.context("peer disconnected")?;
            if msg["method"] == "close" {
                break anyhow::Ok(msg["guid"].as_str().unwrap().to_owned());
            }
        }
    })
    .await??;
    assert!(initial.contains(&retired));
    send(&mut peer, &retired, "newPage", json!({})).await?;
    assert!(reply(&mut peer).await.is_err());
    let (mut fresh, _) = connect_async(&url).await?;
    assert_eq!(contexts(&mut fresh).await?.len(), 1);
    owner.close().await
}

#[tokio::test]
async fn pipe_preserves_incomplete_frames_when_interrupted() -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let (read, mut write) = tokio::io::duplex(128);
    let mut peer = transport::Pipe::new(read);
    write.write_all(b"{\"x\":").await?;
    assert!(futures_util::poll!(Box::pin(peer.receive())).is_pending());
    write.write_all(b"12}\0{}\0").await?;
    assert_eq!(peer.receive().await?, Some(json!({"x":12})));
    assert_eq!(peer.receive().await?, Some(json!({})));
    Ok(())
}
