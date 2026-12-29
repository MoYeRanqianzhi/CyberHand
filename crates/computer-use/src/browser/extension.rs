//! A one-use rendezvous for the two browser extensions. Only the requested
//! extension origin may claim the unpredictable loopback path. After the
//! upgrade the listening socket goes away. There is no HTTP command server.
use super::{Browser, Engine, launch, wire::Wire};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{ErrorResponse, Request, Response},
};
use url::Url;
use uuid::Uuid;

/// Supported extension protocols. Both exchange flattened CDP messages.
/// A caller must opt in to an extension, never escalate a rejected command
/// by falling back to a browser-wide debugging endpoint.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Extension {
    CyberHand,
    Playwright,
}

impl Extension {
    /// Export an unpacked build without an installer, network connection
    /// or access to any browser profile. Refuse even an empty existing
    /// directory so no one can substitute a manifest or service worker.
    pub fn export(destination: &Path) -> Result<()> {
        use std::{fs, io::Write};
        fs::create_dir(destination).context("choose a new extension directory")?;
        for (name, contents) in [
            ("bridge.js", include_str!("extension/bridge.js")),
            ("access.js", include_str!("extension/access.js")),
            ("access.css", include_str!("extension/access.css")),
            ("connect.html", include_str!("extension/connect.html")),
            ("manifest.json", include_str!("extension/manifest.json")),
        ] {
            fs::File::create_new(destination.join(name))?.write_all(contents.as_bytes())?;
        }
        Ok(())
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::CyberHand => "afefmomlmpimlfoknobainkeckoidkon",
            Self::Playwright => "mmlmfjhmonkocbjadbfplnigmagldckm",
        }
    }
}

impl Browser {
    /// Close only the tabs currently granted to this extension session.
    /// Resolve each original tab ID again before closing. Never enumerate
    /// the user's other tabs or substitute a replacement attachment.
    pub async fn close_extension_tabs(&mut self) -> Result<usize> {
        anyhow::ensure!(
            self.extension().is_some(),
            "only an extension connection can close its granted tabs"
        );
        let tabs = self.tabs();
        for tab in &tabs {
            Box::pin(self.close_page(&tab.id)).await?;
        }
        Ok(tabs.len())
    }
}

/// Parameters shown on the browser's own consent page. The name is a
/// display hint only. The transport and attachment IDs determine ownership.
#[derive(Clone, Debug, Default)]
pub struct Approval {
    pub name: String,
    pub color: Option<String>,
    pub background: bool,
    pub no_tab_group: bool,
    pub close_tabs_on_disconnect: bool,
    pub resume_group: bool,
}

impl Approval {
    /// Interpret only the extension's display and tab group options.
    /// A script without the host's group grant can adjust presentation
    /// but cannot resume an existing group or close tabs on disconnect.
    /// The caller's identity remains visible alongside a supplied label.
    pub fn apply_headers(
        &mut self,
        headers: std::collections::BTreeMap<String, String>,
        allow_group_control: bool,
    ) -> Result<Option<String>> {
        let mut title = None;
        for (name, value) in headers {
            match name
                .to_ascii_lowercase()
                .strip_prefix("x-playwright-extension-")
            {
                Some("tab-group") => self.no_tab_group = !value.parse::<bool>()?,
                Some("tab-group-color") => self.color = Some(value),
                Some("background") => self.background = value.parse()?,
                Some("tab-group-title") if allow_group_control => title = Some(value),
                Some("client-name" | "tab-group-title") => {
                    self.name = format!("{} · {value}", self.name)
                }
                Some("resume-session") if allow_group_control => {
                    self.resume_group = value.parse()?
                }
                Some("close-tabs-on-disconnect") if allow_group_control => {
                    self.close_tabs_on_disconnect = value.parse()?
                }
                _ => bail!("unsupported extension option. The browser must approve sharing tabs"),
            }
        }
        Ok(title)
    }
}

/// An invitation may be opened by a trusted embedder or by [Self::open].
/// Its URL contains a short-lived capability. Do not log it, send it to
/// a model or expose it as part of an ordinary browser snapshot.
pub struct Invitation {
    listener: TcpListener,
    path: String,
    origin: String,
    page: Url,
    extension: Extension,
}

impl Invitation {
    pub async fn new(extension: Extension, options: Approval) -> Result<Self> {
        Self::for_group(extension, options, None).await
    }

    /// Keep the controller identity on the approval screen even when
    /// the visible tab group has a stable, host-selected title. A title
    /// can suggest tabs to the user but never grants access to them.
    pub async fn for_group(
        extension: Extension,
        options: Approval,
        title: Option<&str>,
    ) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let path = format!("/extension/{}", Uuid::new_v4());
        let origin = format!("chrome-extension://{}", extension.id());
        let mut page = Url::parse(&format!("{origin}/connect.html"))?;
        let label = if options.name.is_empty() {
            "CyberHand"
        } else {
            &options.name
        };
        ensure!(
            label.len() <= 160 && !label.chars().any(char::is_control),
            "invalid controller label"
        );
        {
            let mut query = page.query_pairs_mut();
            query.append_pair(
                "mcpRelayUrl",
                &format!("ws://{}{path}", listener.local_addr()?),
            );
            query.append_pair("client", &json!({"name":label}).to_string());
            query.append_pair("protocolVersion", "3");
            if options.no_tab_group {
                query.append_pair("tabGroup", "false");
            } else {
                let title = title.unwrap_or(label);
                ensure!(
                    !title.trim().is_empty()
                        && title.len() <= 160
                        && !title.chars().any(char::is_control),
                    "invalid tab group title"
                );
                query.append_pair("tabGroupTitle", title);
            }
            if let Some(color) = options.color {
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
                query.append_pair("tabGroupColor", &color);
            }
            if options.background {
                query.append_pair("background", "true");
            }
            if options.close_tabs_on_disconnect {
                query.append_pair("closeTabsOnDisconnect", "true");
            }
            if options.resume_group {
                query.append_pair("resumeSession", "true");
            }
        }
        Ok(Self {
            listener,
            path,
            origin,
            page,
            extension,
        })
    }

    pub fn url(&self) -> &str {
        self.page.as_str()
    }

    /// Open just the consent page. Closing this connection must not exit
    /// an existing browser or take ownership of the user's whole profile.
    pub fn open(
        &self,
        engine: Engine,
        executable: Option<&Path>,
        profile: &str,
        data: Option<&Path>,
    ) -> Result<()> {
        ensure!(
            !matches!(engine, Engine::Firefox | Engine::WebKit),
            "browser extensions require Chromium"
        );
        ensure!(
            !profile.is_empty()
                && !matches!(profile, "." | "..")
                && !profile.contains(['/', '\\', ':'])
                && !profile.chars().any(char::is_control),
            "invalid browser profile directory"
        );
        let exe = match executable {
            Some(path) => path.to_owned(),
            None => engine.executable_for(true)?,
        };
        let mut cmd = launch::command(&exe)?;
        if let Some(dir) = data {
            ensure!(dir.is_absolute(), "expected absolute profile root");
            cmd.arg(format!(
                "--user-data-dir={}",
                dir.to_str().context("profile must be UTF-8")?
            ));
        }
        let mut child = cmd
            .arg(format!("--profile-directory={profile}"))
            .arg(self.url())
            .spawn()?;
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(())
    }

    pub async fn accept(self, limit: Duration) -> Result<Browser> {
        self.accept_with_artifacts(limit, Default::default()).await
    }

    /// Use the same host-selected trace and video destinations as a
    /// direct connection. No output path is sent to the extension and
    /// the attachment never changes the user's default download policy.
    pub async fn accept_with_artifacts(
        self,
        limit: Duration,
        artifacts: super::ArtifactDirectories,
    ) -> Result<Browser> {
        timeout(limit,async move {
            let socket = loop {
                let (stream,addr) = self.listener.accept().await?;
                if !addr.ip().is_loopback() { continue; }
                // A web page can open a loopback WebSocket. Verify both
                // its browser-supplied Origin and the random path before
                // accepting even the first byte of an extension message.
                let check = |request: &Request, response: Response| {
                    if request.uri().path_and_query().map(|s|s.as_str()) != Some(self.path.as_str())
                        || request.headers().get("Origin").and_then(|v|v.to_str().ok()) != Some(self.origin.as_str()) {
                        let mut denied = ErrorResponse::new(None);
                        *denied.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
                        return Err(denied)
                    }
                    Ok(response)
                };
                if let Ok(Ok(socket)) = timeout(Duration::from_secs(2),accept_hdr_async(stream,check)).await { break socket; }
            };
            drop(self.listener);
            let mut browser = Browser::from_wire(Wire::websocket(socket), false).await?;
            browser.extension = Some(self.extension);
            browser.artifacts = artifacts;
            Ok::<_,anyhow::Error>(browser)
        }).await.context("no approved extension connection. Check installation, browser profile and the consent page")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Launch;
    use std::{env, path::PathBuf};
    use tokio::time::sleep;

    #[test]
    fn manifest_identity() -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use sha2::{Digest, Sha256};
        let temp = tempfile::tempdir()?;
        let dest = temp.path().join("browser");
        Extension::export(&dest)?;
        assert!(Extension::export(&dest).is_err());
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dest.join("manifest.json"))?)?;
        let digest = Sha256::digest(STANDARD.decode(manifest["key"].as_str().unwrap())?);
        let id: String = digest[..16]
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 15])
            .map(|n| (b'a' + n) as char)
            .collect();
        assert_eq!(id, Extension::CyberHand.id());
        Ok(())
    }

    async fn manage(page: &super::super::Page<'_>, action: &str) -> Result<()> {
        // An unpacked extension in the disposable fixture is the only UI
        // this helper operates. Wait for the actual button after each render.
        let script = format!(
            "(()=>{{const b=Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='{action}'&&!b.disabled&&b.getClientRects().length); if(b)b.click();return !!b}})()"
        );
        timeout(Duration::from_secs(5), async {
            while !matches!(
                page.evaluate(&script).await,
                Ok(serde_json::Value::Bool(true))
            ) {
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .with_context(|| format!("missing extension button {action}"))?;
        Ok(())
    }

    // Never launch a user's profile. This browser hosts only the fixture
    // and an unpacked copy of the extension in a fresh data directory.
    async fn exercise(extension: Extension, path: PathBuf) -> Result<()> {
        let mut fixture = Browser::launch(Launch {
            executable: Some(
                env::var_os("CH_TEST_BROWSER")
                    .context("set CH_TEST_BROWSER to Chrome for Testing")?
                    .into(),
            ),
            extensions: vec![path],
            ..Launch::default()
        })
        .await?;
        let invite = Invitation::new(
            extension,
            Approval {
                name: "Harness A · blue".into(),
                ..Approval::default()
            },
        )
        .await?;
        let approval = fixture.new_page(None).await?;
        let ui = fixture.page(Some(&approval))?;
        ui.call("Page.navigate", json!({"url":invite.url()}))
            .await?;
        timeout(Duration::from_secs(10),async {
            loop {
                let ready = ui.evaluate("Array.from(document.querySelectorAll('button')).some(b=>b.textContent.trim()==='Allow'&&!b.disabled&&b.getClientRects().length)").await;
                if matches!(ready, Ok(serde_json::Value::Bool(true))) {break;}
                sleep(Duration::from_millis(50)).await;
            }
        }).await.with_context(|| "extension consent form unavailable")?;
        let consent = ui.evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='Allow').click()");
        let (_, browser) = tokio::join!(consent, invite.accept(Duration::from_secs(10)));
        let mut browser = match browser {
            Ok(b) => b,
            Err(e) => {
                let detail = ui
                    .evaluate("document.querySelector('#error, .status-banner')?.textContent")
                    .await;
                return Err(e.context(format!("extension UI: {detail:?}")));
            }
        };
        assert_eq!(browser.tabs().len(), 1);
        let first = browser.page(None)?;
        // The debugger extension can navigate ordinary web origins. Chrome
        // restricts top-level data: navigation from an extension initiator.
        let site = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", site.local_addr()?);
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let (mut request, _) = site.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = request.read(&mut buf).await;
                    let _ = request.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<title>Granted</title>").await;
                });
            }
        });
        first.goto(&url).await?;
        assert_eq!(first.title().await?, "Granted");
        use crate::browser::ClockAction;
        first.clock(ClockAction::PauseAt(1100)).await?;
        assert!(browser.credentials(None).is_err());
        assert_eq!(first.evaluate("Date.now()").await?, 1100);
        assert!(
            browser
                .context_clock(None, ClockAction::Read)
                .await
                .is_err()
        );
        // Exercise the same page-scoped collection through each
        // approved bridge without a browser-wide debugger connection.
        use crate::browser::{CoverageKind, CoverageReport};
        first
            .start_coverage(CoverageKind::Css, Default::default())
            .await?;
        first
            .evaluate(
                r#"(() => {const s = document.createElement('style');
            s.textContent = 'body{color:red} /*# sourceURL=granted.css */';
            document.head.append(s);return getComputedStyle(document.body).color})()"#,
            )
            .await?;
        let CoverageReport::Css(styles) = first.stop_coverage(CoverageKind::Css).await? else {
            unreachable!()
        };
        assert!(
            styles
                .iter()
                .any(|s| s.url == "granted.css" && !s.ranges.is_empty())
        );
        let original = first.id().to_owned();
        let new_id = browser.new_page(None).await?;
        assert_ne!(original, new_id);
        let other = browser.page(Some(&new_id))?;
        assert!(other.clock(ClockAction::Read).await?.is_none());
        assert_ne!(other.evaluate("Date.now()").await?, 1100);
        browser.close_page(&new_id).await?;
        assert!(browser.page(Some(&new_id)).is_err());
        if extension == Extension::CyberHand {
            let visible = browser.page(Some(&original))?;
            visible.clock(ClockAction::Reset).await?;
            assert_ne!(visible.evaluate("Date.now()").await?, 1100);
            assert!(
                visible
                    .call("Network.getCookies", json!({"urls":[url]}))
                    .await
                    .is_err()
            );
            assert!(
                visible
                    .call("DOM.setFileInputFiles", json!({"files":[]}))
                    .await
                    .unwrap_err()
                    .root_cause()
                    .to_string()
                    .contains("Not granted")
            );
            manage(&ui, "Pause").await?;
            timeout(
                Duration::from_secs(3),
                browser
                    .wire
                    .wait(|s| s.find(&visible.session).is_none().then_some(())),
            )
            .await??;
            assert!(visible.evaluate("document.title").await.is_err());
            manage(&ui, "Resume").await?;
            let replacement = timeout(
                Duration::from_secs(3),
                browser.wire.wait(|s| {
                    s.targets
                        .iter()
                        .find(|t| t.info.kind == "page")
                        .map(|t| t.info.id.clone())
                }),
            )
            .await??;
            assert_ne!(original, replacement);
            assert_eq!(browser.page(Some(&replacement))?.title().await?, "Granted");
            manage(&ui, "Revoke").await?;
            timeout(
                Duration::from_secs(3),
                browser.wire.wait(|s| s.targets.is_empty().then_some(())),
            )
            .await??;
            assert!(browser.page(Some(&replacement)).is_err());
            manage(&ui, "Disconnect").await?;
        } else {
            assert_eq!(browser.close_extension_tabs().await?, 1);
            assert!(browser.tabs().is_empty());
        }
        browser.close().await?;
        assert!(fixture.connected());
        server.abort();
        fixture.close().await
    }

    #[tokio::test]
    #[ignore = "set CH_TEST_PLAYWRIGHT_EXTENSION and CH_TEST_BROWSER"]
    async fn playwright_extension() -> Result<()> {
        exercise(
            Extension::Playwright,
            env::var_os("CH_TEST_PLAYWRIGHT_EXTENSION")
                .context("missing extension fixture")?
                .into(),
        )
        .await
    }

    #[tokio::test]
    #[ignore = "set CH_TEST_BROWSER to Chrome for Testing"]
    async fn named_group_requires_fresh_consent() -> Result<()> {
        let mut fixture = Browser::launch(Launch {
            executable: Some(
                env::var_os("CH_TEST_BROWSER")
                    .context("missing test browser")?
                    .into(),
            ),
            extensions: vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/browser/extension")],
            ..Launch::default()
        })
        .await?;
        let id = fixture.new_page(None).await?;
        let ui = fixture.page(Some(&id))?;
        for owner in ["First controller", "Second controller"] {
            let invitation = Invitation::for_group(
                Extension::CyberHand,
                Approval {
                    name: owner.into(),
                    resume_group: true,
                    ..Default::default()
                },
                Some("Local sample"),
            )
            .await?;
            ui.call("Page.navigate", json!({"url":invitation.url()}))
                .await?;
            if owner == "Second controller" {
                // A matching title can offer selection but cannot check a
                // box or establish a connection without a new grant.
                timeout(Duration::from_secs(5),async {
                    loop {
                        if matches!(ui.evaluate("!!Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Select previous group')").await, Ok(serde_json::Value::Bool(true))) {break;}
                        sleep(Duration::from_millis(40)).await;
                    }
                }).await.context("no group offered after detach")?;
                assert_eq!(
                    ui.evaluate("document.querySelectorAll('input[name=tab]:checked').length")
                        .await?,
                    0
                );
                manage(&ui, "Select previous group").await?;
                assert_eq!(
                    ui.evaluate("document.querySelectorAll('input[name=tab]:checked').length")
                        .await?,
                    1
                );
            }
            let (consent, attached) = tokio::join!(
                manage(&ui, "Allow"),
                invitation.accept(Duration::from_secs(8))
            );
            consent?;
            let browser = attached?;
            assert_eq!(browser.tabs().len(), 1);
            if owner == "First controller" {
                browser
                    .page(None)?
                    .evaluate("document.title='Original tab'")
                    .await?;
            } else {
                assert_eq!(browser.page(None)?.title().await?, "Original tab");
            }
            browser.close().await?;
            timeout(Duration::from_secs(5),async {
                loop {
                    if matches!(ui.evaluate("chrome.tabGroups.query({color:'grey'}).then(groups=>groups.some(g=>g.title==='Local sample'))").await,Ok(serde_json::Value::Bool(true))) {break;}
                    sleep(Duration::from_millis(40)).await;
                }
            }).await.context("group not parked after disconnect")?;
        }
        fixture.close().await
    }

    #[tokio::test]
    #[ignore = "set CH_TEST_BROWSER to Chrome for Testing"]
    async fn cyberhand_extension() -> Result<()> {
        exercise(
            Extension::CyberHand,
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/browser/extension"),
        )
        .await
    }
}
