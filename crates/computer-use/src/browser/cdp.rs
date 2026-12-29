//! Chromium's HTTP discovery document and the browser WebSocket belong
//! to one user-approved connection. No redirects, browser cookies or
//! credentials from the script's API request context are involved.
mod attachment;
use super::{Browser, request, wire::Wire};
use anyhow::{Context, Result, ensure};
pub use attachment::ChromiumAttachment;
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Request,
    body::Bytes,
    header::{HeaderName, HeaderValue},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use url::Url;

/// Settings for a trusted HTTP discovery or WebSocket endpoint. The
/// timeout includes discovery, the handshake and target attachment.
/// Deliberately omit Debug so header values cannot leak into a log.
#[derive(Clone)]
pub struct CdpOptions {
    pub headers: BTreeMap<String, String>,
    pub timeout: Duration,
    /// The browser and the embedding host share a filesystem. When
    /// false, file uploads send bytes and never disclose host paths.
    pub is_local: bool,
    /// Leave the shared profile's download policy untouched. Private
    /// contexts created on a local connection still manage their files.
    pub no_defaults: bool,
    pub artifacts: super::ArtifactDirectories,
}
impl Default for CdpOptions {
    fn default() -> Self {
        Self {
            headers: BTreeMap::new(),
            timeout: Duration::from_secs(30),
            is_local: false,
            no_defaults: false,
            artifacts: Default::default(),
        }
    }
}

pub(super) fn headers(fields: &BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (key, text) in fields {
        let name = HeaderName::from_bytes(key.as_bytes()).context("invalid browser header name")?;
        ensure!(
            !matches!(
                name.as_str(),
                "host"
                    | "connection"
                    | "upgrade"
                    | "content-length"
                    | "transfer-encoding"
                    | "expect"
                    | "origin"
            ) && !name.as_str().starts_with("sec-websocket-"),
            "reserved browser header {name}"
        );
        let mut value = HeaderValue::from_str(text).context("invalid browser header value")?;
        value.set_sensitive(true);
        ensure!(
            headers.insert(name, value).is_none(),
            "duplicate browser header"
        )
    }
    Ok(headers)
}

pub(super) fn validate(url: &Url) -> Result<()> {
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "expected a browser address without user information or fragment"
    );
    Ok(())
}

pub(super) async fn discovery(mut endpoint: Url, path: &str, headers: &HeaderMap) -> Result<Value> {
    endpoint.set_path(&format!("{}/{path}", endpoint.path().trim_end_matches('/')));
    let mut request = Request::get(endpoint.as_str()).body(Full::new(Bytes::new()))?;
    *request.headers_mut() = headers.clone();
    let response = request::transport()
        .request(request)
        .await
        .context("browser discovery failed")?;
    ensure!(
        response.status().is_success(),
        "browser discovery returned HTTP {}",
        response.status()
    );
    let mut body = response.into_body();
    let mut data = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(bytes) = frame?.into_data() {
            ensure!(
                data.len() + bytes.len() <= 65536,
                "browser discovery response too large"
            );
            data.extend_from_slice(&bytes)
        }
    }
    Ok(serde_json::from_slice(&data)?)
}

async fn discover(endpoint: Url, headers: &HeaderMap) -> Result<Url> {
    let info = discovery(endpoint.clone(), "json/version", headers).await?;
    let socket = Url::parse(
        info["webSocketDebuggerUrl"]
            .as_str()
            .context("no browser WebSocket")?,
    )?;
    check_socket(&endpoint, &socket)?;
    Ok(socket)
}

pub(super) fn check_socket(endpoint: &Url, socket: &Url) -> Result<()> {
    validate(socket)?;
    // A proxy may advertise a different authority or downgrade TLS.
    // In that case the host can supply the actual WebSocket explicitly.
    let same_host = socket.host() == endpoint.host()
        || [socket.host_str(), endpoint.host_str()]
            .iter()
            .all(|s| matches!(s, Some("127.0.0.1" | "localhost" | "[::1]")));
    ensure!(
        same_host
            && socket.port_or_known_default() == endpoint.port_or_known_default()
            && matches!(
                (endpoint.scheme(), socket.scheme()),
                ("http", "ws") | ("https", "wss")
            ),
        "CDP discovery changed origin. Supply the trusted browser WebSocket directly"
    );
    Ok(())
}

impl Browser {
    /// Attach to a browser WebSocket without taking process ownership.
    /// The embedding host supplies the address. A page cannot select it.
    pub async fn connect(url: &str) -> Result<Self> {
        Self::connect_native(url, false, None).await
    }

    /// Connect to an HTTP(S) discovery root or a WS(S) browser endpoint.
    /// Closing the resulting browser disconnects only this client.
    pub async fn connect_over_cdp(endpoint: &str, options: CdpOptions) -> Result<Self> {
        let limit = options.timeout;
        let task = async {
            let mut url = Url::parse(endpoint)?;
            validate(&url)?;
            let headers = headers(&options.headers)?;
            if matches!(url.scheme(), "http" | "https") {
                url = discover(url, &headers).await?;
            }
            let browser = Self::handshake(url, headers, false, None).await?;
            browser.configure_attachment(options).await
        };
        if limit.is_zero() {
            task.await
        } else {
            tokio::time::timeout(limit, task)
                .await
                .context("browser connection timed out")?
        }
    }

    /// Attach to a Chromium browser through an already authorized,
    /// message-oriented stream. The host owns discovery and any handshake
    /// headers. Use [Browser::connect_webkit_transport] for a page inspector.
    pub async fn connect_cdp_transport(
        stream: impl super::CdpTransport,
        options: CdpOptions,
    ) -> Result<Self> {
        ensure!(
            options.headers.is_empty(),
            "set headers when opening the CDP transport"
        );
        let limit = options.timeout;
        let task = async move {
            Self::from_cdp(Wire::start(stream), false, None)
                .await?
                .configure_attachment(options)
                .await
        };
        if limit.is_zero() {
            task.await
        } else {
            tokio::time::timeout(limit, task)
                .await
                .context("browser connection timed out")?
        }
    }

    // Some WebViews acknowledge Runtime.enable without replaying the
    // existing main world. Request a fresh replay only for that exact
    // attachment. A newer tab with the same native ID cannot inherit it.
    pub(super) async fn restore_web_view(&self, id: &str) -> Result<()> {
        let page = self.page(Some(id))?;
        let session = &page.session;
        let ready = |s: &super::events::State| {
            s.find(session)
                .is_none_or(|t| t.worlds.contains_key(&t.native))
                .then_some(())
        };
        // A response on the renderer session also lets the initial
        // Runtime.enable finish before deciding a replay is necessary.
        if self.wire.state(|s| ready(s)).is_some() {
            return Ok(());
        }
        self.wire.call(session, "Runtime.enable", json!({})).await?;
        for _ in 0..10 {
            if self.wire.state(|s| ready(s)).is_some() {
                break;
            }
            // Submit both messages together. The attachment deadline may
            // cancel the wait at any point without leaving Runtime off.
            self.wire.release_all(vec![
                (session.clone(), "Runtime.disable", json!({})),
                (session.clone(), "Runtime.enable", json!({})),
            ]);
            if let Ok(result) =
                tokio::time::timeout(Duration::from_millis(250), self.wire.wait(ready)).await
            {
                return result;
            }
        }
        Ok(())
    }

    // The same local-file grant and default-profile policy apply after
    // discovery or when the embedding application opens the transport.
    async fn configure_attachment(mut self, options: CdpOptions) -> Result<Self> {
        self.wire.state(|s| s.local_files = options.is_local);
        self.artifacts = options.artifacts;
        if options.is_local && !options.no_defaults {
            self.init_downloads("").await?;
        }
        Ok(self)
    }

    pub(super) async fn connect_native(
        url: &str,
        owned: bool,
        policy: Option<super::OriginPolicy>,
    ) -> Result<Self> {
        let parsed = Url::parse(url)?;
        validate(&parsed)?;
        tokio::time::timeout(
            Duration::from_secs(10),
            Box::pin(Self::handshake(parsed, HeaderMap::new(), owned, policy)),
        )
        .await
        .context("browser connection timed out")?
    }

    async fn handshake(
        url: Url,
        headers: HeaderMap,
        owned: bool,
        policy: Option<super::OriginPolicy>,
    ) -> Result<Self> {
        ensure!(
            matches!(url.scheme(), "ws" | "wss"),
            "expected a browser WebSocket URL"
        );
        let mut request = url.as_str().into_client_request()?;
        request.headers_mut().extend(headers);
        let (socket, _) = Box::pin(tokio_tungstenite::connect_async(request)).await?;
        let wire = Wire::websocket(socket);
        Self::from_cdp(wire, owned, policy).await
    }

    pub(super) async fn from_cdp(
        wire: Wire,
        owned: bool,
        policy: Option<super::OriginPolicy>,
    ) -> Result<Self> {
        wire.state(|s| s.origin_policy = policy);
        // Discovery is browser-wide, including incognito targets created
        // by unrelated clients. Establish the default identity before
        // subscribing. On older channels take the page snapshot first,
        // then exclude all non-default contexts and verify the candidate
        // still exists. Never learn the default from the next popup.
        let contexts = wire
            .call("", "Target.getBrowserContexts", json!({}))
            .await?;
        let default = if let Some(key) = contexts["defaultBrowserContextId"].as_str() {
            key.to_owned()
        } else {
            legacy_default(&wire).await?
        };
        wire.state(|s| s.cdp_default = Some(default));
        // TargetInfo changes (title, same-document URLs and worker URLs)
        // are published independently of auto-attachment. Extensions
        // supply their own filtered stream of approved targets instead.
        wire.call("", "Target.setDiscoverTargets",json!({
            "discover":true,
            "filter":[{"type":"page"},{"type":"worker"},{"type":"shared_worker"},{"type":"service_worker"}]
        })).await?;
        Self::from_wire(wire, owned).await
    }
}

async fn legacy_default(wire: &Wire) -> Result<String> {
    let targets = wire
        .call("", "Target.getTargets", json!({"filter":[{"type":"page"}]}))
        .await?;
    let Some(rows) = targets["targetInfos"].as_array().filter(|v| !v.is_empty()) else {
        return Ok(String::new());
    };
    let contexts = wire
        .call("", "Target.getBrowserContexts", json!({}))
        .await?;
    let isolated = contexts["browserContextIds"]
        .as_array()
        .context("missing context identities")?;
    for info in rows {
        if info["type"] != "page" || isolated.contains(&info["browserContextId"]) {
            continue;
        }
        let Ok(verified) = wire
            .call(
                "",
                "Target.getTargetInfo",
                json!({"targetId": info["targetId"]}),
            )
            .await
        else {
            continue;
        };
        if verified["targetInfo"]["browserContextId"] == info["browserContextId"] {
            return Ok(info["browserContextId"]
                .as_str()
                .unwrap_or_default()
                .to_owned());
        }
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request as Upgrade, Response},
        },
    };

    #[tokio::test]
    #[ignore = "requires CH_TEST_BROWSER"]
    async fn local_default_capture_is_exclusive_and_released_on_detach() -> Result<()> {
        use crate::browser::{Launch, launch::Endpoint};
        let launch = Launch {
            executable: Some(
                std::env::var_os("CH_TEST_BROWSER")
                    .context("CH_TEST_BROWSER")?
                    .into(),
            ),
            ..Default::default()
        };
        // Start just the browser process. No client owns the initial
        // profile's download policy until the first CDP attachment.
        let (mut process, Endpoint::WebSocket(url)) = launch.start(true).await? else {
            unreachable!()
        };
        let options = CdpOptions {
            is_local: true,
            ..Default::default()
        };
        let first = Browser::connect_over_cdp(&url, options.clone()).await?;
        assert!(first.is_local() && !first.owned());
        let page = first.page(None)?;
        page.evaluate("(()=>{const a=document.createElement('a');a.href='data:text/plain,first';a.download='note.txt';a.click()})()").await?;
        let path = tokio::time::timeout(Duration::from_secs(10), async {
            let id = first
                .wire
                .wait(|s| s.downloads.first().map(|r| r.info.id.clone()))
                .await?;
            page.download_path(&id).await
        })
        .await??;
        assert_eq!(std::fs::read(&path)?, b"first");
        let failure = Browser::connect_over_cdp(&url, options.clone())
            .await
            .err()
            .context("second owner")?;
        assert!(failure.to_string().contains("noDefaults"));
        let observer = Browser::connect_over_cdp(
            &url,
            CdpOptions {
                no_defaults: true,
                ..options.clone()
            },
        )
        .await?;
        assert!(observer.download_dirs.is_empty());
        first.close().await?;
        assert!(!path.exists());
        let next = Browser::connect_over_cdp(&url, options).await?;
        next.close().await?;
        let _ = observer.wire.call("", "Browser.close", json!({})).await;
        tokio::time::timeout(Duration::from_secs(10), process.leader.wait()).await??;
        Ok(())
    }

    async fn version(listener: &TcpListener, endpoint: &str) -> Result<String> {
        let (socket, _) = listener.accept().await?;
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            ensure!(
                reader.read_line(&mut request).await? != 0,
                "incomplete HTTP headers"
            );
        }
        let json = json!({"webSocketDebuggerUrl":endpoint}).to_string();
        reader
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                    json.len()
                )
                .as_bytes(),
            )
            .await?;
        Ok(request)
    }

    #[tokio::test]
    async fn cdp_headers_reach_discovery_and_upgrade_without_escaping_the_origin() -> Result<()> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let address = server.local_addr()?;
        let host = tokio::spawn(async move {
            let request = version(&server, &format!("ws://{address}/approved")).await?;
            assert!(request.starts_with("GET /prefix/json/version?client=lab HTTP/1.1\r\n"));
            assert!(request.contains("x-fixture: ok\r\n"));
            let (tcp, _) = server.accept().await?;
            let mut ws = accept_hdr_async(tcp, |request: &Upgrade, reply: Response| {
                assert_eq!(request.uri().path(), "/approved");
                assert_eq!(request.headers()["x-fixture"], "ok");
                Ok(reply)
            })
            .await?;
            while let Some(msg) = ws.next().await {
                let msg = msg?;
                if msg.is_close() {
                    break;
                }
                let call: Value = serde_json::from_str(msg.to_text()?)?;
                let result = if call["method"] == "Browser.getVersion" {
                    json!({"product":"Fixture/1.0","userAgent":"Test"})
                } else {
                    json!({})
                };
                ws.send(Message::text(
                    json!({"id":call["id"],"result":result}).to_string(),
                ))
                .await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        let opts = CdpOptions {
            headers: BTreeMap::from([("X-Fixture".into(), "ok".into())]),
            timeout: Duration::from_secs(3),
            ..Default::default()
        };
        let client = Browser::connect_over_cdp(
            &format!("http://{address}/prefix/?client=lab"),
            opts.clone(),
        )
        .await?;
        assert!(!client.owned());
        assert_eq!(client.product(), "Fixture/1.0");
        client.close().await?;
        tokio::time::timeout(Duration::from_secs(3), host).await???;

        let server = TcpListener::bind("127.0.0.1:0").await?;
        let root = format!("http://{}", server.local_addr()?);
        let foreign = TcpListener::bind("127.0.0.1:0").await?;
        let target = format!("ws://{}/other", foreign.local_addr()?);
        let (result, reply) = tokio::join!(
            Browser::connect_over_cdp(&root, opts),
            version(&server, &target)
        );
        reply?;
        assert!(result.err().unwrap().to_string().contains("changed origin"));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), foreign.accept())
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn reject_unsafe_handshake_fields_and_bound_discovery_waits() -> Result<()> {
        for name in [
            "Connection",
            "Content-Length",
            "Sec-WebSocket-Key",
            "Host",
            "Origin",
            "bad\r\nname",
        ] {
            assert!(headers(&BTreeMap::from([(name.into(), "updated".into())])).is_err());
        }
        assert!(headers(&BTreeMap::from([("x-test".into(), "a\r\nb".into())])).is_err());
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let root = format!("http://{}", server.local_addr()?);
        let opts = CdpOptions {
            timeout: Duration::from_millis(100),
            ..Default::default()
        };
        let result = Browser::connect_over_cdp(&root, opts).await;
        assert!(result.err().unwrap().to_string().contains("timed out"));
        Ok(())
    }
}
