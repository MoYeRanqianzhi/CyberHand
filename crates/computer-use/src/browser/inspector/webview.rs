//! A Web Inspector endpoint grants access to existing pages. Each page
//! has its own Target domain, request counter and lifetime. Use a local
//! proxy ID for multiplexing and never trust an ID provided by a sibling.
use super::{Client, Inspector, Page, text};
use crate::browser::{
    Browser, CdpOptions, Engine, Launch, cdp,
    pipe::Pipe,
    wire::{Transport, Wire},
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::client::IntoClientRequest};
use url::Url;

impl Browser {
    /// Attach to a trusted WebKit Web Inspector. HTTP(S) names a
    /// discovery root with a /json page list. WS(S) grants exactly one
    /// page. Dropping or closing the connection leaves the application
    /// running. This protocol has no process or private context control.
    pub async fn connect_webkit(endpoint: &str, options: CdpOptions) -> Result<Self> {
        ensure!(
            !options.is_local,
            "Web Inspector cannot share local file paths"
        );
        let limit = options.timeout;
        let task = async {
            let base = Url::parse(endpoint)?;
            cdp::validate(&base)?;
            let headers = cdp::headers(&options.headers)?;
            let mut pages = Vec::new();
            match base.scheme() {
                "ws" | "wss" => pages.push(base),
                "http" | "https" => {
                    let rows = cdp::discovery(base.clone(), "json", &headers).await?;
                    for item in rows
                        .as_array()
                        .context("expected a Web Inspector page list")?
                    {
                        let Some(address) = item["webSocketDebuggerUrl"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let url = Url::parse(address)?;
                        // No redirects or credentials across authorities.
                        // Validate the whole list before opening any page.
                        cdp::check_socket(&base, &url)?;
                        if !pages.contains(&url) {
                            ensure!(
                                pages.len() < 32,
                                "too many Web Inspector pages. Specify a page WebSocket"
                            );
                            pages.push(url);
                        }
                    }
                }
                _ => bail!("expected a Web Inspector HTTP(S) or WS(S) endpoint"),
            }
            ensure!(!pages.is_empty(), "no inspectable WebKit pages");
            let sockets = stream::iter(pages)
                .map(|url| {
                    let headers = &headers;
                    async move {
                        let mut request = url.as_str().into_client_request()?;
                        request.headers_mut().extend(headers.clone());
                        let (socket, _) = connect_async(request)
                            .await
                            .context("connecting to Web Inspector")?;
                        Ok::<_, anyhow::Error>(socket)
                    }
                })
                .buffered(4)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .collect::<Result<Vec<_>>>()?;
            Self::from_webviews(sockets, options).await
        };
        if limit.is_zero() {
            task.await
        } else {
            timeout(limit, task)
                .await
                .context("Web Inspector connection timed out")?
        }
    }
    /// Attach to a single Web Inspector page over a host-provided stream.
    /// It speaks the native Target domain and cannot open other pages or
    /// access local files. The host performs any device discovery itself.
    pub async fn connect_webkit_transport(
        stream: impl Transport,
        options: CdpOptions,
    ) -> Result<Self> {
        ensure!(
            !options.is_local,
            "Web Inspector cannot share local file paths"
        );
        ensure!(
            options.headers.is_empty(),
            "set headers when opening the Web Inspector transport"
        );
        let limit = options.timeout;
        let task = Self::from_webviews(vec![stream], options);
        if limit.is_zero() {
            task.await
        } else {
            timeout(limit, task)
                .await
                .context("Web Inspector connection timed out")?
        }
    }

    async fn from_webviews(sockets: Vec<impl Transport>, options: CdpOptions) -> Result<Self> {
        let count = sockets.len();
        let wire = Wire::start(webviews(sockets));
        wire.state(|s| {
            s.engine = Engine::WebKit;
            s.local_files = false;
        });
        let mut browser = Self::from_wire(wire, false).await?;
        browser.artifacts = options.artifacts;
        // The connection can precede the page's first target.
        // Keep discovery order independent of renderer startup order.
        let tabs = browser
            .wire
            .wait(|s| {
                (0..count)
                    .map(|i| {
                        let target = s.find(&format!("view-{i}"))?;
                        Some(target.info.id.clone())
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .await?;
        for id in &tabs {
            browser.wait_initialized(id).await?;
        }
        browser.selected = tabs[0].clone();
        browser.read_webkit_version().await?;
        Ok(browser)
    }
}

// Wait for the inspector to enable before reading any target. This
// keeps the first event behind engine selection, even on loopback.
fn webviews(sockets: Vec<impl Transport>) -> Inspector {
    let (events, input) = mpsc::channel(32);
    let (output, mut calls) = mpsc::channel::<Value>(32);
    let mut inspector = Inspector::new(
        Pipe { input, output },
        &Launch {
            browser: Engine::WebKit,
            ..Default::default()
        },
    );
    inspector.client.webview = true;
    inspector.client.state(|s| {
        for i in 0..sockets.len() {
            let native = format!("view-{i}");
            s.pages.insert(
                native.clone(),
                Page {
                    native,
                    view_dom: Some(Default::default()),
                    ..Default::default()
                },
            );
        }
    });
    tokio::spawn(async move {
        let Some(start) = calls.recv().await else {
            return;
        };
        if start["method"] != "Inspector.connect" {
            return;
        }
        let mut tabs = HashMap::new();
        let (finished, mut closed) = mpsc::channel(sockets.len());
        for (i, socket) in sockets.into_iter().enumerate() {
            let sid = format!("view-{i}");
            let (sender, receiver) = mpsc::channel(32);
            tabs.insert(sid.clone(), Some(sender));
            let events = events.clone();
            let finished = finished.clone();
            tokio::spawn(async move {
                let result = exchange(socket, &sid, receiver, &events).await;
                let _ = finished.send((sid, result)).await;
            });
        }
        if events
            .send(Ok(json!({"id":start["id"],"result":{}})))
            .await
            .is_err()
        {
            return;
        }
        drop(finished);
        loop {
            let mut call = tokio::select! {
                call=calls.recv()=>match call{Some(c)=>c,None=>break},
                done=closed.recv()=>{
                    let Some((sid,result))=done else{break};
                    tabs.remove(&sid);
                    let _=events.send(Ok(json!({"method":"Playwright.pageProxyDestroyed","params":{"pageProxyId":sid}}))).await;
                    if tabs.is_empty(){
                        if let Err(error)=result{let _=events.send(Err(error)).await;}
                        break;
                    }
                    continue;
                }
            };
            let id = call["id"].clone();
            let key = call["pageProxyId"].take();
            let sid = key.as_str().unwrap_or_default();
            // Never let one stalled device block every other tab. A
            // failed dispatch must reject the exact pending request.
            let status = if call["method"] == "Inspector.disconnect" {
                // Stop accepting work immediately. Only the exchange
                // task can retire the slot after its last event. Two
                // concurrent closes must both deliver a detach event.
                if let Some(tx) = tabs.get_mut(sid) {
                    tx.take();
                }
                json!({"id":id,"pageProxyId":sid,"result":{}})
            } else if let Some(Some(tx)) = tabs.get(sid) {
                call.as_object_mut().unwrap().remove("pageProxyId");
                if tx.try_send(call).is_ok() {
                    continue;
                }
                json!({"id":id,"pageProxyId":sid,"error":{"message":"Web Inspector page closed or busy"}})
            } else {
                json!({"id":id,"pageProxyId":sid,"error":{"message":"no such Web Inspector page"}})
            };
            if events.send(Ok(status)).await.is_err() {
                break;
            }
        }
    });
    inspector
}

async fn exchange(
    mut socket: impl Transport,
    sid: &str,
    mut calls: mpsc::Receiver<Value>,
    events: &mpsc::Sender<Result<Value>>,
) -> Result<()> {
    loop {
        tokio::select! {
            _=events.closed()=>break,
            call=calls.recv()=>{
                let Some(call)=call else{break};
                timeout(Duration::from_secs(10),async {
                    Transport::send(&mut socket,call).await?;
                    Transport::flush(&mut socket).await
                }).await??;
            }
            message=Transport::receive(&mut socket)=>{
                let Some(mut msg)=message? else{break};
                // Stock inspectors expose only the outer Target domain.
                // Shell lifecycle messages are generated locally.
                if !msg["id"].is_u64() && !matches!(msg["method"].as_str(),Some("Target.targetCreated"|"Target.targetDestroyed"|"Target.didCommitProvisionalTarget"|"Target.dispatchMessageFromTarget")){continue}
                msg["pageProxyId"]=json!(sid);
                events.send(Ok(msg)).await?;
            }
        }
    }
    let _ = timeout(Duration::from_millis(250), Transport::close(&mut socket)).await;
    Ok(())
}

impl Client {
    // Retain the dispatcher as an inspector object in exactly one
    // document. Sending the argument by value keeps input out of
    // executable source, including text containing quotes or newlines.
    pub(super) async fn view_input(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let (world, existing) = self.page(sid, |page| {
            let current = page.world(&page.native, "")?;
            Ok((
                current,
                page.view_input
                    .as_ref()
                    .filter(|(id, _)| *id == current)
                    .map(|(_, obj)| obj.clone()),
            ))
        })?;
        let object = if let Some(object) = existing {
            object
        } else {
            let data = self
                .render(
                    sid,
                    "Runtime.evaluate",
                    json!({"expression":concat!(include_str!("webview_input.js"),"(", include_str!("../frame-map.js"),")")}),
                )
                .await?;
            let object = text(&data["result"], "objectId")?.to_owned();
            self.page(sid, |page| {
                ensure!(
                    page.world(&page.native, "")? == world,
                    "document changed before input"
                );
                page.view_input = Some((world, object.clone()));
                Ok(())
            })?;
            object
        };
        let data=self.render(sid,"Runtime.callFunctionOn",json!({
            "objectId":object,"functionDeclaration":"function(kind,event){return this(kind,event)}",
            "arguments":[{"value":method},{"value":p}],"returnByValue":true,"emulateUserGesture":true
        })).await?;
        ensure!(
            data["wasThrown"] != true && data["result"]["value"] == true,
            "Web Inspector could not dispatch input"
        );
        Ok(json!({}))
    }
    pub(super) async fn view_root(&self, method: &str, p: &Value) -> Result<Value> {
        match method {
            "Browser.getVersion" => Ok(json!({"product":"WebKit"})),
            "Target.setAutoAttach" => self.root("Inspector.connect", json!({})).await,
            "Target.closeTarget" => self.close_view(text(p, "targetId")?).await,
            "Storage.getCookies" => self.read_cookies(json!({}), &Value::Null).await,
            "Storage.setCookies" => self.write_cookies(json!({}), &p["cookies"]).await,
            "Storage.clearCookies" => self.clear_view_cookies().await,
            _ => bail!("{method} is unavailable on a page-only Web Inspector connection"),
        }
    }
    // The stock Page domain has no navigation command. A successful
    // assignment is not a commit. Pair it with this proxy's next main
    // frame event, including when the renderer is swapped in between.
    pub(super) async fn view_navigate(&self, sid: &str, p: &Value) -> Result<Value> {
        ensure!(
            p.get("referrer").is_none(),
            "Web Inspector navigation cannot set a referrer"
        );
        let url = Url::parse(text(p, "url")?)?;
        ensure!(
            matches!(url.scheme(), "http" | "https" | "data") || url.as_str() == "about:blank",
            "unsupported navigation scheme"
        );
        self.page(sid, |page| {
            ensure!(
                p.get("frameId").is_none_or(|f| *f == page.native),
                "Web Inspector only navigates the main frame"
            );
            Ok(())
        })?;
        if url.scheme() != "data" {
            return self.view_load(sid, &url, false).await;
        }
        // Top-level data: navigation is blocked on stock WebKit. Never
        // write the supplied HTML into the website's existing origin.
        // Materialize a local Blob in a fresh opaque document. WebKit
        // still handles MIME types, encodings and the final load events.
        let blank = self
            .view_load(sid, &Url::parse("about:blank")?, false)
            .await?;
        let mut fresh = self.clone();
        fresh.renderer = Some(self.state(|s| {
            let page = s
                .pages
                .get(sid)
                .context("page closed before data navigation")?;
            let frame = page
                .frames
                .get(&page.root)
                .context("missing Web Inspector frame")?;
            ensure!(
                frame["loaderId"] == blank["loaderId"] && frame["url"] == "about:blank",
                "document changed before data navigation"
            );
            Ok::<_, anyhow::Error>(page.target.clone())
        })?);
        let target = serde_json::to_string(url.as_str())?;
        let prepare = format!(
            r#"(async()=>{{
            if(location.href!=="about:blank"||globalThis.origin!=="null")throw Error("Expected an opaque document")
            const body=await (await fetch({target})).blob()
            return URL.createObjectURL(body)
        }})()"#
        );
        let started = fresh
            .render(sid, "Runtime.evaluate", json!({"expression":prepare}))
            .await?;
        let promise = text(&started["result"], "objectId")?;
        let response = fresh
            .render(
                sid,
                "Runtime.awaitPromise",
                json!({"promiseObjectId":promise,"returnByValue":true}),
            )
            .await;
        let _ = fresh
            .render(sid, "Runtime.releaseObject", json!({"objectId":promise}))
            .await;
        let data = response?;
        let address = text(&data["result"], "value")
            .context("Web Inspector cannot create an opaque data document")?;
        ensure!(
            address.starts_with("blob:null/"),
            "unexpected Web Inspector data origin"
        );
        fresh.page(sid, |page| {
            ensure!(
                page.frames
                    .get(&page.root)
                    .is_some_and(|f| f["loaderId"] == blank["loaderId"]),
                "document changed before data navigation"
            );
            Ok(())
        })?;
        fresh.view_load(sid, &Url::parse(address)?, true).await
    }

    async fn view_load(&self, sid: &str, url: &Url, replace: bool) -> Result<Value> {
        let (tx, mut committed) = tokio::sync::oneshot::channel();
        let same = self.page(sid, |page| {
            ensure!(
                page.navigation.as_ref().is_none_or(|tx| tx.is_closed()),
                "navigation already pending"
            );
            page.navigation = Some(tx);
            let old = page.frames.get(&page.root).and_then(|f| f["url"].as_str());
            Ok(url.fragment().is_some()
                && old.is_some_and(|s| s.split('#').next() == url.as_str().split('#').next()))
        })?;
        let target = serde_json::to_string(url.as_str())?;
        let action = if replace { "replace" } else { "assign" };
        let eval=self.render(sid,"Runtime.evaluate",json!({
            "expression":format!("(location.{action}({target}),location.href)"),"returnByValue":true,"emulateUserGesture":true
        }));
        timeout(Duration::from_secs(30),async{
            tokio::select!{
                biased;
                result=&mut committed=>return result.context("page closed before navigation"),
                result=eval=>{
                    // A process swap can revoke the old evaluation
                    // just before its replacement commits. The proxy
                    // still owns the pending main-frame navigation.
                    let reply=match result {
                        Err(_) if self.state(|s| s.pages.get(sid).is_some_and(|page| self.renderer.as_ref().is_some_and(|old| *old!=page.target))) =>
                            return committed.await.context("page closed before navigation"),
                        reply=>reply?
                    };
                    ensure!(reply["wasThrown"]!=true,"Web Inspector navigation failed");
                    // Some devices never publish same-document changes.
                    // Accept only a synchronous confirmed hash transition.
                    if same && reply["result"]["value"]==url.as_str(){
                        self.state(|s|{
                            let page=s.pages.get(sid).context("page closed during navigation")?;
                            if page.navigation.is_some(){
                                s.document(sid,"Page.navigatedWithinDocument",json!({"frameId":page.root,"url":url.as_str()}),false)?;
                            }
                            Ok::<_,anyhow::Error>(())
                        })?;
                    }
                }
            }
            committed.await.context("page closed before navigation")
        }).await.context("Web Inspector navigation did not commit")?
    }

    pub(super) async fn view_history(&self, sid: &str, method: &str) -> Result<Value> {
        let (allowed, action) = if method == "Page.goForward" {
            ("canGoForward", "forward")
        } else {
            ("canGoBack", "back")
        };
        let result=self.render(sid,"Runtime.evaluate",json!({
            "expression":format!("(()=>{{const ok=window.navigation?.{allowed}??(history.length>1);if(ok)history.{action}();return ok}})()"),
            "returnByValue":true,"emulateUserGesture":true
        })).await?;
        Ok(json!({"success":result["result"]["value"]==true}))
    }
    pub(super) async fn close_view(&self, sid: &str) -> Result<Value> {
        // Only an explicit page-close command asks the document to
        // close. WebKit can refuse window.close on user-created tabs.
        // Disconnect from this page even when it chooses to stay open.
        self.page(sid, |_| Ok(()))?;
        let _ = timeout(
            Duration::from_secs(1),
            self.render(
                sid,
                "Runtime.evaluate",
                json!({"expression":"window.close()","emulateUserGesture":true}),
            ),
        )
        .await;
        if self.state(|s| s.pages.contains_key(sid)) {
            let _ = self.proxy(sid, "Inspector.disconnect", json!({})).await;
        }
        Ok(json!({}))
    }
}

// A test-only relay exposes the real renderer through one page socket.
// It drops the shell envelope and cannot provide Playwright.* commands
// or the patched input, navigation and isolated world APIs.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{Locator, launch::Endpoint};
    use std::collections::BTreeMap;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_tungstenite::accept_async;

    async fn http(listener: &TcpListener, body: &str, kind: &str) -> Result<String> {
        let (mut tcp, _) = listener.accept().await?;
        let mut data = vec![0; 8192];
        let mut pos = 0;
        while !data[..pos].windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tcp.read(&mut data[pos..]).await?;
            ensure!(n > 0, "incomplete request");
            pos += n;
        }
        tcp.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
        Ok(String::from_utf8(data[..pos].to_vec())?)
    }

    #[tokio::test]
    async fn discovery_refuses_foreign_page_before_handshake() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/device", listener.local_addr()?);
        let request = http(
            &listener,
            r#"[{"webSocketDebuggerUrl":"ws://example.invalid/page"}]"#,
            "application/json",
        );
        let (head, result) = tokio::join!(
            request,
            Browser::connect_webkit(&endpoint, Default::default())
        );
        ensure!(
            head?.starts_with("GET /device/json "),
            "wrong discovery path"
        );
        assert!(
            result
                .err()
                .context("unexpected connection")?
                .to_string()
                .contains("changed origin")
        );
        Ok(())
    }

    // Two devices can use the same target and command IDs. Neither a
    // foreign reply nor the first disconnect may retire the other page.
    #[tokio::test]
    async fn concurrent_disconnects_keep_page_ownership() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("ws://{}", listener.local_addr()?);
        let mut sockets = vec![];
        let mut peers = vec![];
        for _ in 0..2 {
            let (client, server) = tokio::join!(connect_async(&endpoint), async {
                let (stream, _) = listener.accept().await?;
                Ok::<_, anyhow::Error>(accept_async(stream).await?)
            });
            sockets.push(client?.0);
            peers.push(server?);
        }
        let mut inspector = webviews(sockets);
        let sender = inspector.client.output.clone();
        sender
            .send(json!({"method":"Inspector.connect","id":1}))
            .await?;
        let run = async {
            let result = inspector
                .input
                .recv()
                .await
                .context("connection failed")??;
            assert_eq!(result["id"], 1);
            // Only the local socket map supplies a page proxy ID. A
            // renderer cannot announce the destruction of its sibling.
            Transport::send(
                &mut peers[0],
                json!({"method":"Playwright.pageProxyDestroyed","params":{"pageProxyId":"view-1"}}),
            )
            .await?;
            Transport::send(
                &mut peers[0],
                json!({"id":2,"pageProxyId":"view-1","result":{}}),
            )
            .await?;
            Transport::flush(&mut peers[0]).await?;
            let reply = inspector.input.recv().await.context("missing reply")??;
            assert_eq!(reply["id"], 2);
            assert_eq!(reply["pageProxyId"], "view-0");
            for i in 0..2 {
                sender.send(json!({"method":"Inspector.disconnect","id":i+3,"pageProxyId":format!("view-{i}")})).await?;
            }
            let mut detach = vec![];
            while let Some(message) = inspector.input.recv().await {
                let message = message?;
                if message["method"] == "Playwright.pageProxyDestroyed" {
                    detach.push(text(&message["params"], "pageProxyId")?.to_owned())
                }
            }
            detach.sort();
            assert_eq!(detach, ["view-0", "view-1"]);
            Ok(())
        };
        timeout(Duration::from_secs(3), run).await?
    }

    async fn relay(listener: TcpListener, pipe: &mut Pipe) -> Result<()> {
        let endpoint = format!("ws://{}/devtools/page/1", listener.local_addr()?);
        let discovery = json!([{"webSocketDebuggerUrl":endpoint}]).to_string();
        let request = http(&listener, &discovery, "application/json").await?;
        ensure!(
            request.starts_with("GET /json ") && request.contains("x-fixture: view"),
            "invalid discovery request"
        );
        let mut socket = accept_async(listener.accept().await?.0).await?;
        pipe.output
            .send(json!({"id":0,"method":"Playwright.enable","params":{}}))
            .await?;
        let mut page = None;
        loop {
            tokio::select! {
                message=Transport::receive(&mut socket)=>{
                    let Some(mut call)=message? else{break};
                    let method=text(&call,"method")?;
                    ensure!(method.starts_with("Target."),"unexpected shell call {method}");
                    call["pageProxyId"]=page.clone().context("no page announced")?;
                    pipe.output.send(call).await?;
                }
                message=pipe.input.recv()=>{
                    let mut reply=message.context("WebKit exited")??;
                    if reply["method"]=="Playwright.pageProxyCreated"{
                        page=Some(reply["params"]["pageProxyId"].clone());
                        continue;
                    }
                    if reply["id"]==0 || reply["method"].as_str().is_some_and(|m|m.starts_with("Playwright.")){continue}
                    reply.as_object_mut().unwrap().remove("pageProxyId");
                    Transport::send(&mut socket,reply).await?;
                    Transport::flush(&mut socket).await?;
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CH_TEST_WEBKIT pointing to a WebKit inspector build"]
    async fn webview_page_socket() -> Result<()> {
        let launch = Launch {
            browser: Engine::WebKit,
            executable: Some(
                std::env::var_os("CH_TEST_WEBKIT")
                    .context("set CH_TEST_WEBKIT")?
                    .into(),
            ),
            ..Default::default()
        };
        let (mut process, Endpoint::Pipe(mut pipe)) = launch.start(true).await? else {
            bail!("expected WebKit pipe")
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let origin = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/page", origin.local_addr()?);
        let run = async {
            let opts = CdpOptions {
                headers: BTreeMap::from([("X-Fixture".into(), "view".into())]),
                ..Default::default()
            };
            let mut browser = Browser::connect_webkit(&endpoint, opts).await?;
            assert_eq!(browser.engine(), Engine::WebKit);
            assert_eq!(browser.tabs().len(), 1);
            assert!(browser.new_page(None).await.is_err());
            let page = browser.page(None)?;
            assert_eq!(page.evaluate("Promise.resolve(6*7)").await?, 42);
            let (head, nav) = tokio::join!(
                http(
                    &origin,
                    "<title>View</title><input><button onclick='document.title=this.textContent'>Apply</button><iframe srcdoc='<b>first</b>'></iframe><iframe id=second srcdoc='<b>second</b>'></iframe>",
                    "text/html"
                ),
                page.goto(&url)
            );
            ensure!(head?.starts_with("GET /page "), "unexpected navigation");
            nav?;
            assert_eq!(page.title().await?, "View");
            let button = Locator::role("button", Some("Apply"));
            assert_eq!(page.count(&button).await?, 1);
            page.fill(&Locator::role("textbox", None), "first").await?;
            page.press("End").await?;
            page.type_text("!", 0).await?;
            assert_eq!(
                page.evaluate("document.querySelector('input').value")
                    .await?,
                "first!"
            );
            page.click(&button).await?;
            assert_eq!(page.title().await?, "Apply");
            let child = page.frame(&Locator::css("#second")).await?;
            assert_eq!(child.evaluate("document.body.innerText").await?, "second");
            page.goto(&format!("{url}#next")).await?;
            assert_eq!(page.evaluate("location.hash").await?, "#next");
            browser.execute(json!({"action":"cookie-add","cookies":[{"name":"view","value":"a","url":url}]})).await?;
            assert_eq!(
                browser.page(None)?.evaluate("document.cookie").await?,
                "view=a"
            );
            let jar = browser.execute(json!({"action":"cookie-list"})).await?;
            assert_eq!(jar["result"][0]["name"], "view");
            browser.execute(json!({"action":"cookie-clear"})).await?;
            assert_eq!(browser.page(None)?.evaluate("document.cookie").await?, "");
            assert!(browser.execute(json!({"action":"cookie-add","cookies":[{"name":"view","value":"b","url":"https://example.invalid/"}]})).await.is_err());
            let image = browser.execute(json!({"action":"screenshot"})).await?;
            ensure!(
                image["result"]["base64"]
                    .as_str()
                    .is_some_and(|b| b.starts_with("iVBOR")),
                "missing screenshot"
            );
            for (format, prefix) in [("jpeg", "/9j/"), ("webp", "UklGR")] {
                let image = browser.execute(json!({"action":"screenshot","type":format,"quality":82,"scale":"css","clip":{"x":0,"y":0,"width":64,"height":48}})).await?;
                ensure!(
                    image["result"]["base64"]
                        .as_str()
                        .is_some_and(|v| v.starts_with(prefix)),
                    "expected {format} screenshot"
                );
            }
            // Use the same callback path for a child and a document
            // loaded after installation. The page cannot select a run,
            // delivery world, or ticket with its argument data.
            let run = uuid::Uuid::new_v4();
            let binding = browser
                .execute(
                    json!({"action":"expose-binding","name":"complete","_script":run.to_string()}),
                )
                .await?;
            browser.execute(json!({"action":"route","pattern":"**/mock","body":"<title>Mock document</title><script>window.answer=complete('fresh')</script>","contentType":"text/html"})).await?;
            for first in [true, false] {
                if first {
                    let frame = browser.page(None)?.frame(&Locator::css("#second")).await?;
                    frame
                        .evaluate("void(window.answer=complete('child'))")
                        .await?;
                } else {
                    let page = browser.page(None)?;
                    page.goto(&format!("{url}/mock")).await?;
                    assert_eq!(page.title().await?, "Mock document");
                }
                timeout(
                    Duration::from_secs(4),
                    browser.wire.wait(|s| s.calls.waiting(run).then_some(())),
                )
                .await
                .context("waiting for WebView callback")??;
                let call = browser
                    .wire
                    .state(|s| s.calls.take(run))
                    .context("missing callback")?;
                assert_eq!(call["handler"], binding["result"]["identifier"]);
                assert_eq!(
                    call["args"][1][0][1][1],
                    if first { "child" } else { "fresh" }
                );
                browser.execute(json!({"action":"binding-answer","_script":run.to_string(),"ticket":call["ticket"],"arg":["value",42],"error":null})).await?;
                let mut result = browser.page(None)?;
                if first {
                    result = result.frame(&Locator::css("#second")).await?;
                }
                assert_eq!(result.evaluate("window.answer").await?, 42);
            }
            browser.execute(json!({"action":"remove-init-script","identifier":binding["result"]["identifier"],"_script":run.to_string()})).await?;
            assert_eq!(
                browser.page(None)?.evaluate("typeof complete").await?,
                "undefined"
            );
            let page = browser.page(None)?;
            timeout(
                Duration::from_secs(5),
                page.goto("data:text/html,%3Ctitle%3EPage%3C/title%3E"),
            )
            .await
            .context("Web Inspector data navigation")??;
            assert_eq!(page.title().await?, "Page");
            assert_eq!(page.evaluate("globalThis.origin").await?, "null");
            browser.close().await
        };
        let (client, peer) = tokio::join!(
            timeout(Duration::from_secs(50), run),
            timeout(Duration::from_secs(55), relay(listener, &mut pipe))
        );
        let _ = pipe
            .output
            .send(json!({"id":0,"method":"Playwright.close","params":{}}))
            .await;
        timeout(Duration::from_secs(10), process.leader.wait()).await??;
        peer??;
        client?
    }
}
