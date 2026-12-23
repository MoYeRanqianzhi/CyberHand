//! A separate HTTP issuer and a simulated browser on loopback. These
//! fixtures never consult a system account or start a desktop session.
use super::*;
use crate::config::Config;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{Instant, timeout},
};

struct Server {
    listener: TcpListener,
    base: String,
    model: Model,
    tmp: tempfile::TempDir,
}

struct Request {
    socket: TcpStream,
    form: HashMap<String, String>,
}

impl Request {
    async fn reply(mut self, status: u16, body: Value) -> Result<()> {
        let body = body.to_string();
        self.socket.write_all(format!("HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await?;
        Ok(())
    }
}

impl Server {
    async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let tmp = tempfile::tempdir()?;
        fs::write(tmp.path().join("models.json"),json!({"providers":{"lab":{"models":[{
            "id":"work","type":"skydive","skydive_backend_url":format!("{base}/api"),
            "input":["text","live_video","live_audio"],"output":["text","live_audio"],
            "skydive_oauth":{"issuer":format!("{base}/tenant"),"client_id":"registered","scope":"desktop offline_access"}
        }]}}}).to_string())?;
        let model = Config::read(tmp.path())?.models.remove("lab/work").unwrap();
        Ok(Self {
            listener,
            base,
            model,
            tmp,
        })
    }

    async fn accept(&self, request: &str, key: Option<&str>) -> Result<Request> {
        let (socket, _) = timeout(Duration::from_secs(10), self.listener.accept()).await??;
        let mut r = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            ensure!(r.read_line(&mut headers).await? > 0 && headers.len() < 16384);
        }
        ensure!(headers.starts_with(&format!("{request} HTTP/1.1\r\n")));
        let mut length = 0;
        let mut sent = None;
        for header in headers.lines().skip(1) {
            if let Some((name, value)) = header.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "authorization" => sent = Some(value.trim()),
                    "content-length" => length = value.trim().parse()?,
                    "cookie" => bail!("unexpected cookie"),
                    _ => {}
                }
            }
        }
        ensure!(sent == key.map(|k| format!("Bearer {k}")).as_deref());
        ensure!(length <= 65536);
        let mut bytes = vec![0; length];
        r.read_exact(&mut bytes).await?;
        let mut url = Url::parse(&self.base)?;
        url.set_query(Some(std::str::from_utf8(&bytes)?));
        let form = url.query_pairs().into_owned().collect();
        Ok(Request {
            socket: r.into_inner(),
            form,
        })
    }

    fn metadata(&self) -> Value {
        json!({
            "issuer":format!("{}/tenant",self.base),
            "authorization_endpoint":format!("{}/authorize",self.base),
            "authorization_response_iss_parameter_supported":true,
            "token_endpoint":format!("{}/exchange",self.base),
            "device_authorization_endpoint":format!("{}/device",self.base),
            "code_challenge_methods_supported":["S256"]
        })
    }

    async fn discovery(&self) -> Result<()> {
        self.accept("GET /.well-known/oauth-authorization-server/tenant", None)
            .await?
            .reply(200, self.metadata())
            .await
    }

    fn grant(&self, token: &str) -> Value {
        json!({"access_token":token,"token_type":"bearer","refresh_token":format!("r-{token}"),
            "expires_in":3600,"account_id":"sample","sub":"synthetic"})
    }

    async fn browser(&self, consent: bool) -> Result<()> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let client = login(self.tmp.path(), &self.model, false, |prompt| {
            let Prompt::Browser { url, .. } = prompt else {
                bail!("expected browser")
            };
            tx.send(url)?;
            Ok(true)
        });
        let issuer = async {
            self.discovery().await?;
            let url = rx.recv().await.context("no browser")?;
            assert_eq!(url.path(), "/authorize");
            let fields: HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(fields["response_type"], "code");
            assert_eq!(fields["client_id"], "registered");
            assert_eq!(fields["scope"], "desktop offline_access");
            assert_eq!(fields["code_challenge_method"], "S256");
            assert!(!fields.contains_key("code_verifier"));
            let state = &fields["state"];
            assert!(state.len() >= 43);
            let redirect = Url::parse(&fields["redirect_uri"])?;
            let browser = http(true)?;
            let origin = format!("{}/tenant", self.base);
            let send = |state: &str, iss: &str| {
                let mut url = redirect.clone();
                url.query_pairs_mut()
                    .append_pair("state", state)
                    .append_pair("iss", iss)
                    .append_pair(
                        if consent { "code" } else { "error" },
                        if consent {
                            "local+code"
                        } else {
                            "access_denied"
                        },
                    );
                browser.get(url)
            };
            // A wrong tab, issuer or duplicate parameter must not consume
            // the listener. A speculative browser connection stays idle.
            let _idle = TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).await?;
            for bad in [
                send("wrong", &origin),
                send(state, &self.base),
                send(state, &origin).query(&[("state", "duplicate")]),
                send(state, &origin).header("host", "other.invalid"),
                send(state, &origin).query(&[("code", "duplicate")]),
            ] {
                assert_eq!(bad.send().await?.status().as_u16(), 400);
            }
            let reply = send(state, &origin).send().await?;
            assert_eq!(reply.status().as_u16(), 200);
            assert_eq!(reply.headers()["cache-control"], "no-store");
            assert!(!reply.text().await?.contains("local+code"));
            if consent {
                let exchange = self.accept("POST /exchange", None).await?;
                let form = &exchange.form;
                assert_eq!(form["grant_type"], "authorization_code");
                assert_eq!(form["client_id"], "registered");
                assert_eq!(form["redirect_uri"], redirect.as_str());
                assert_eq!(form["code"], "local+code");
                assert_eq!(form.len(), 5);
                assert_eq!(
                    URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
                    fields["code_challenge"]
                );
                exchange.reply(200, self.grant("initial")).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (result, served) = timeout(Duration::from_secs(5), async {
            tokio::join!(client, issuer)
        })
        .await?;
        served?;
        if consent {
            result?
        } else {
            assert_eq!(result.unwrap_err().to_string(), "Skydive sign-in declined")
        }
        Ok(())
    }

    async fn renew(&self, old: &str, next: Value) -> Result<()> {
        self.discovery().await?;
        let req = self.accept("POST /exchange", None).await?;
        assert_eq!(req.form.len(), 3);
        assert_eq!(req.form["grant_type"], "refresh_token");
        assert_eq!(req.form["client_id"], "registered");
        assert_eq!(req.form["refresh_token"], format!("r-{old}"));
        req.reply(200, next).await
    }

    async fn assign(&self, key: &str) -> Result<()> {
        self.accept("GET /api/tbo/primary", Some(key))
            .await?
            .reply(
                200,
                json!({"url":format!("{}/rtc",self.base),"model":"service-assignment"}),
            )
            .await
    }
}

#[tokio::test]
async fn browser_pkce_rotation_and_sign_out_do_not_share_another_login() -> Result<()> {
    let s = Server::start().await?;
    let home = s.tmp.path();
    assert_eq!(status(home, &s.model)?, Status::SignedOut);
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let first = store.load()?.unwrap().grant_id;
    assert_eq!(status(home, &s.model)?, Status::SignedIn);
    s.browser(false).await?;
    assert_eq!(store.load()?.unwrap().grant_id, first);
    let backend = async {
        s.accept("GET /api/tbo/primary", Some("initial"))
            .await?
            .reply(401, json!({"diagnostic":"private"}))
            .await?;
        s.renew("initial", s.grant("replacement")).await?;
        s.assign("replacement").await
    };
    let (client, ()) = tokio::try_join!(connect(home, &s.model, None), backend)?;
    assert_eq!(client.model(), "service-assignment");
    assert_eq!(
        client.headers("test")?["authorization"],
        "Bearer replacement"
    );
    let saved = store.load()?.unwrap();
    assert_eq!(saved.refresh.as_deref(), Some("r-replacement"));
    assert_eq!(saved.grant_id, first);
    s.browser(true).await?;
    assert_ne!(store.load()?.unwrap().grant_id, first);
    logout(home, &s.model).await?;
    assert_eq!(status(home, &s.model)?, Status::SignedOut);
    let result = connect(home, &s.model, None).await;
    assert_eq!(
        result.err().unwrap().to_string(),
        "Skydive sign-in required"
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_refresh_is_single_use_and_changed_workspace_fails_closed() -> Result<()> {
    let s = Server::start().await?;
    let home = s.tmp.path();
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let expire = async || -> Result<()> {
        let mut login = store.load()?.unwrap();
        login.expires_at = Some(1);
        login.refresh_at = Some(1);
        store.lock(false).await?.save(Some(&login))
    };
    expire().await?;
    let backend = async {
        s.renew("initial", s.grant("next")).await?;
        s.assign("next").await?;
        s.assign("next").await
    };
    let (a, b, ()) = tokio::try_join!(
        connect(home, &s.model, None),
        connect(home, &s.model, None),
        backend
    )?;
    for client in [a, b] {
        assert_eq!(client.headers("test")?["authorization"], "Bearer next");
    }
    expire().await?;
    let mut changed = s.grant("untrusted");
    changed["account_id"] = "other".into();
    let (error, served) = tokio::join!(connect(home, &s.model, None), s.renew("next", changed));
    served?;
    assert_eq!(error.err().unwrap().to_string(), "Skydive account changed");
    assert_eq!(store.load()?.unwrap().access, "next");
    Ok(())
}

#[tokio::test]
async fn cancelled_lookup_finishes_only_the_in_flight_refresh() -> Result<()> {
    let s = Server::start().await?;
    let home = s.tmp.path();
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let mut previous = store.load()?.unwrap();
    previous.expires_at = Some(1);
    previous.refresh_at = Some(1);
    store.lock(false).await?.save(Some(&previous))?;

    // The issuer has consumed its single-use refresh token. Cancel the
    // caller before it has received the new one, then let the issuer reply.
    let request = tokio::select! {
        _ = probe(home, &s.model) => bail!("probe ended before refresh"),
        request = async {
            s.discovery().await?;
            s.accept("POST /exchange", None).await
        } => request?,
    };
    assert_eq!(request.form["refresh_token"], "r-initial");
    request.reply(200, s.grant("rotated")).await?;
    let _lease = timeout(Duration::from_secs(4), store.lock(true)).await??;
    let saved = store.load()?.unwrap();
    assert_eq!(saved.refresh.as_deref(), Some("r-rotated"));
    assert_eq!(saved.grant_id, previous.grant_id);
    // Neither service discovery nor usage may continue after dismissal.
    assert!(
        timeout(Duration::from_millis(100), s.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn only_a_rejected_refresh_grant_signs_the_profile_out() -> Result<()> {
    let s = Server::start().await?;
    let home = s.tmp.path();
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let mut previous = store.load()?.unwrap();
    previous.expires_at = Some(1);
    previous.refresh_at = Some(1);
    store.lock(false).await?.save(Some(&previous))?;
    for (status_code, error, expected) in [
        (503, "invalid_grant", "Skydive issuer unavailable"),
        (400, "invalid_client", "Skydive authorization failed"),
        (400, "invalid_grant", "Skydive sign-in required"),
    ] {
        assert_eq!(status(home, &s.model)?, Status::RefreshDue);
        let issuer = async {
            s.discovery().await?;
            let req = s.accept("POST /exchange", None).await?;
            assert_eq!(req.form["refresh_token"], "r-initial");
            req.reply(
                status_code,
                json!({"error":error,"error_description":"private"}),
            )
            .await
        };
        let (result, served) = tokio::join!(connect(home, &s.model, None), issuer);
        served?;
        assert_eq!(format!("{:#}", result.err().unwrap()), expected);
    }
    assert_eq!(status(home, &s.model)?, Status::SignedOut);
    let result = timeout(Duration::from_secs(1), probe(home, &s.model)).await?;
    assert_eq!(result.unwrap_err().to_string(), "Skydive sign-in required");
    Ok(())
}

#[tokio::test]
async fn oidc_fallback_ends_an_expired_device_prompt_without_polling_or_losing_login() -> Result<()>
{
    let s = Server::start().await?;
    let home = s.tmp.path();
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let grant_id = store.load()?.unwrap().grant_id;
    let mut prompts = 0;
    let client = login(home, &s.model, false, |prompt| {
        prompts += 1;
        assert!(matches!(prompt, Prompt::Device { .. }));
        Ok(true)
    });
    let issuer = async {
        s.accept("GET /.well-known/oauth-authorization-server/tenant", None)
            .await?
            .reply(404, json!({}))
            .await?;
        let mut metadata = s.metadata();
        metadata["code_challenge_methods_supported"] = json!(["plain"]);
        s.accept("GET /tenant/.well-known/openid-configuration", None)
            .await?
            .reply(200, metadata)
            .await?;
        s.accept("POST /device", None).await?.reply(200, json!({
            "user_code":"ABC-DEF", "device_code":"private", "verification_uri":format!("{}/confirm",s.base),
            "interval":5, "expires_in":1
        })).await?;
        ensure!(
            timeout(Duration::from_millis(1200), s.listener.accept())
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    };
    let (result, served) = timeout(Duration::from_secs(5), async {
        tokio::join!(client, issuer)
    })
    .await?;
    served?;
    assert_eq!(prompts, 1);
    assert_eq!(result.unwrap_err().to_string(), "Skydive sign-in expired");
    assert_eq!(store.load()?.unwrap().grant_id, grant_id);
    Ok(())
}

#[tokio::test]
async fn device_fallback_uses_private_code_and_obeys_server_backoff() -> Result<()> {
    let s = Server::start().await?;
    let mut prompts = 0;
    let client = login(s.tmp.path(), &s.model, false, |prompt| {
        prompts += 1;
        match prompt {
            Prompt::Browser {
                device_available, ..
            } => {
                assert!(device_available);
                Ok(false)
            }
            Prompt::Device {
                verification_uri,
                user_code,
            } => {
                assert_eq!(verification_uri.path(), "/approve");
                assert_eq!(user_code, "ABC-DEF");
                Ok(true)
            }
        }
    });
    let issuer = async {
        s.discovery().await?;
        let request = s.accept("POST /device", None).await?;
        assert_eq!(request.form["scope"], "desktop offline_access");
        assert_eq!(request.form["client_id"], "registered");
        request.reply(200,json!({
            "user_code":"ABC-DEF","device_code":"private-code","verification_uri":format!("{}/approve",s.base),
            "interval":1,"expires_in":60
        })).await?;
        for (delay, response) in [(1, "authorization_pending"), (1, "slow_down"), (6, "ok")] {
            let start = Instant::now();
            let token = s.accept("POST /exchange", None).await?;
            assert!(start.elapsed() + Duration::from_millis(50) >= Duration::from_secs(delay));
            assert_eq!(token.form.len(), 3);
            assert_eq!(token.form["device_code"], "private-code");
            assert_eq!(
                token.form["grant_type"],
                "urn:ietf:params:oauth:grant-type:device_code"
            );
            if response == "ok" {
                token.reply(200, s.grant("device")).await?;
            } else {
                token.reply(400, json!({"error":response})).await?;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(client, issuer)?;
    assert_eq!(prompts, 2);
    assert_eq!(status(s.tmp.path(), &s.model)?, Status::SignedIn);
    Ok(())
}

#[tokio::test]
async fn metadata_mismatch_and_cancelled_login_never_replace_a_grant() -> Result<()> {
    let s = Server::start().await?;
    let home = s.tmp.path();
    s.browser(true).await?;
    let store = Store::new(home, &s.model)?;
    let grant_id = store.load()?.unwrap().grant_id;
    for key in [
        "issuer",
        "authorization_endpoint",
        "token_endpoint",
        "device_authorization_endpoint",
    ] {
        let mut metadata = s.metadata();
        metadata[key] = "https://unrelated.invalid/private".into();
        let client = login(home, &s.model, false, |_| panic!("untrusted prompt"));
        let issuer = async {
            s.accept("GET /.well-known/oauth-authorization-server/tenant", None)
                .await?
                .reply(200, metadata)
                .await
        };
        let (result, served) = tokio::join!(client, issuer);
        served?;
        let message = format!("{:#}", result.unwrap_err());
        assert!(!message.contains("unrelated"));
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let redirect = {
        let login = login(home, &s.model, false, |prompt| {
            let Prompt::Browser { url, .. } = prompt else {
                bail!("expected browser")
            };
            tx.send(url)?;
            Ok(true)
        });
        tokio::select! {
            result=login=>bail!("unexpected login completion {result:?}"),
            url=async {s.discovery().await?;rx.recv().await.context("missing login URL")}=>url?,
        }
    };
    let fields: HashMap<_, _> = redirect.query_pairs().into_owned().collect();
    let redirect = Url::parse(&fields["redirect_uri"])?;
    assert!(
        TcpListener::bind(("127.0.0.1", redirect.port().unwrap()))
            .await
            .is_ok()
    );
    assert_eq!(store.load()?.unwrap().grant_id, grant_id);
    store.lock(false).await?;
    Ok(())
}
