//! Native public-client grants. Authorization, device and token URLs
//! come from a pinned issuer. Neither login nor refresh uses a browser
//! session, cookies, or credentials imported from another application.
use super::{
    HTTP_TIMEOUT, Model, Store, body,
    callback::Browser,
    http, http_endpoint, now,
    store::{Login, Writer},
};
use crate::config::SkydiveOAuth;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use tokio::{
    runtime::Builder,
    sync::{Semaphore, oneshot},
    time::{sleep, timeout},
};
use uuid::Uuid;
use zeroize::Zeroizing;

/// A local UI may launch the browser or show the URL for manual opening.
/// Never forward these prompts through the remote-control protocol.
pub enum Prompt {
    Browser {
        url: Url,
        device_available: bool,
    },
    Device {
        verification_uri: Url,
        user_code: String,
    },
}

pub(super) struct Issuer<'a> {
    pub registration: &'a SkydiveOAuth,
    pub require_iss: bool,
    client: Client,
    base: Url,
    token: Url,
    browser: Option<Url>,
    device: Option<Url>,
}

// Do not let a metadata document, redirect or device challenge choose a
// different authority for a browser, bearer credential or refresh token.
fn endpoint(base: &Url, raw: &str) -> Result<Url> {
    ensure!(
        raw.len() <= 2048 && !raw.contains(char::is_whitespace),
        "Invalid Skydive OAuth endpoint"
    );
    let (url, _) = http_endpoint(raw)
        .ok()
        .context("Invalid Skydive OAuth endpoint")?;
    ensure!(
        url.origin() == base.origin(),
        "Skydive OAuth origin changed"
    );
    Ok(url)
}

impl<'a> Issuer<'a> {
    async fn read(registration: &'a SkydiveOAuth) -> Result<Self> {
        let (base, local) = http_endpoint(&registration.issuer)?;
        let client = http(local)?;
        // RFC 8414 inserts the well-known suffix before an issuer path.
        // OIDC appends it instead. A refusal or malformed document is
        // authoritative and must never trigger another discovery request.
        let mut metadata = base.clone();
        metadata.set_path(&format!(
            "/.well-known/oauth-authorization-server{}",
            base.path().trim_end_matches('/')
        ));
        let get = |url: Url| client.get(url).send();
        let mut response = get(metadata)
            .await
            .ok()
            .context("Skydive issuer unavailable")?;
        if response.status().as_u16() == 404 {
            let mut oidc = base.clone();
            oidc.set_path(&format!(
                "{}/.well-known/openid-configuration",
                base.path().trim_end_matches('/')
            ));
            response = get(oidc).await.ok().context("Skydive issuer unavailable")?;
        }
        ensure!(
            response.status().as_u16() == 200,
            "Skydive issuer unavailable"
        );
        let data = body(response).await?;
        ensure!(
            data["issuer"] == registration.issuer,
            "Skydive OAuth issuer mismatch"
        );
        let read = |name: &str| {
            data.get(name)
                .map(|v| endpoint(&base, v.as_str().context("Invalid Skydive OAuth endpoint")?))
                .transpose()
        };
        let token = read("token_endpoint")?.context("Missing Skydive token endpoint")?;
        let device = read("device_authorization_endpoint")?;
        let browser = if data
            .get("code_challenge_methods_supported")
            .is_none_or(|v| {
                v.as_array()
                    .is_some_and(|methods| methods.iter().any(|m| m == "S256"))
            }) {
            read("authorization_endpoint")?
        } else {
            None
        };
        let require_iss = data["authorization_response_iss_parameter_supported"] == true;
        Ok(Self {
            registration,
            require_iss,
            client,
            base,
            token,
            browser,
            device,
        })
    }

    async fn post(client: &Client, url: &Url, fields: &[(&str, &str)]) -> Result<(u16, Value)> {
        let response = client
            .post(url.clone())
            .form(fields)
            .send()
            .await
            .ok()
            .context("Skydive issuer unavailable")?;
        let status = response.status().as_u16();
        ensure!(
            matches!(status, 200 | 400 | 401 | 403),
            "Skydive issuer unavailable"
        );
        Ok((status, body(response).await?))
    }

    async fn interactive(
        &self,
        device_only: bool,
        mut prompt: impl FnMut(Prompt) -> Result<bool>,
    ) -> Result<Value> {
        if !device_only && let Some(url) = &self.browser {
            match Browser::bind(url.clone(), self).await {
                Ok(browser) => {
                    if prompt(Prompt::Browser {
                        url: browser.url.clone(),
                        device_available: self.device.is_some(),
                    })? {
                        let code = browser.code(self).await?;
                        let response = Self::post(
                            &self.client,
                            &self.token,
                            &[
                                ("grant_type", "authorization_code"),
                                ("client_id", &self.registration.client_id),
                                ("redirect_uri", &browser.redirect),
                                ("code", &code),
                                ("code_verifier", &browser.verifier),
                            ],
                        )
                        .await?;
                        return token_response(response);
                    }
                    ensure!(self.device.is_some(), "Skydive browser unavailable");
                }
                Err(_) if self.device.is_none() => bail!("Skydive callback unavailable"),
                Err(_) => {}
            }
        }
        let url = self
            .device
            .as_ref()
            .context("Skydive device login unavailable")?;
        let mut fields = vec![("client_id", self.registration.client_id.as_str())];
        if !self.registration.scope.is_empty() {
            fields.push(("scope", &self.registration.scope));
        }
        let (status, challenge) = Self::post(&self.client, url, &fields).await?;
        ensure!(status == 200, "Skydive device login refused");
        let verify = endpoint(
            &self.base,
            challenge["verification_uri"]
                .as_str()
                .context("Missing verification URI")?,
        )?;
        let user_code = challenge["user_code"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            })
            .context("Invalid Skydive device code")?;
        let device_code = opaque(&challenge["device_code"])?;
        let expires = challenge["expires_in"]
            .as_u64()
            .filter(|v| *v > 0)
            .context("Invalid Skydive device lifetime")?;
        let mut interval = match challenge.get("interval") {
            None => 5,
            Some(v) => v
                .as_u64()
                .filter(|v| *v > 0)
                .context("Invalid Skydive polling interval")?,
        };
        // Only the short human-readable code is presented. It never
        // appears in the token request, and the device code stays private.
        ensure!(
            prompt(Prompt::Device {
                verification_uri: verify,
                user_code: user_code.into()
            })?,
            "Skydive sign-in cancelled"
        );
        timeout(Duration::from_secs(expires.min(900)), async {
            loop {
                // RFC 8628 requires the initial delay as well as a permanent
                // five-second increase after each slow_down response.
                sleep(Duration::from_secs(interval.min(901))).await;
                let request = self
                    .client
                    .post(self.token.clone())
                    .form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                        ("client_id", &self.registration.client_id),
                        ("device_code", device_code),
                    ])
                    .send()
                    .await;
                let response = match request {
                    Ok(response) => response,
                    Err(e) if e.is_timeout() => {
                        interval = interval.saturating_mul(2);
                        continue;
                    }
                    Err(_) => bail!("Skydive issuer unavailable"),
                };
                let status = response.status().as_u16();
                let data = body(response).await?;
                match (status, data["error"].as_str()) {
                    (400, Some("authorization_pending")) => continue,
                    (400, Some("slow_down")) => interval = interval.saturating_add(5),
                    _ => return token_response((status, data)),
                }
            }
        })
        .await
        .context("Skydive sign-in expired")?
    }

    async fn renew(self, previous: Login, writer: Writer) -> Result<Login> {
        // A refresh grant can be consumed before the response arrives.
        // From dispatch to atomic replacement the lease must survive
        // cancellation of the lookup and destruction of its Tokio runtime.
        // No discovery, usage query or call runs on this worker.
        let permit = REFRESHES.acquire().await?;
        let (send, receive) = oneshot::channel();
        let token = self.token;
        let client_id = self.registration.client_id.clone();
        std::thread::Builder::new()
            .name("skydive-refresh".into())
            .spawn(move || {
                let _permit = permit;
                if send.is_closed() {
                    return;
                }
                let result = Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| rt.block_on(Self::exchange(token, client_id, previous, writer)));
                let _ = send.send(result);
            })?;
        receive.await.context("Skydive refresh stopped")?
    }

    async fn exchange(
        token: Url,
        client_id: String,
        previous: Login,
        writer: Writer,
    ) -> Result<Login> {
        // A pooled connection from metadata discovery would depend on the
        // caller's reactor. Create this one on the independent runtime.
        let (_, local) = http_endpoint(token.as_str())?;
        let refresh = previous
            .refresh
            .as_deref()
            .context("Skydive sign-in required")?;
        let response = Self::post(
            &http(local)?,
            &token,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &client_id),
                ("refresh_token", refresh),
            ],
        )
        .await?;
        // Only an explicit rejection of the refresh grant invalidates
        // the saved login. A timeout, issuer outage, or malformed reply
        // leaves it in place for a later attempt.
        if matches!(response.0, 400 | 401) && response.1["error"] == "invalid_grant" {
            writer.save(None)?;
            bail!("Skydive sign-in required");
        }
        let data = token_response(response)?;
        let renewed = grant(&data, Some(&previous))?;
        writer.save(Some(&renewed))?;
        Ok(renewed)
    }
}

// A profile's file lease prevents parallel redemptions of the same grant.
// Bound the total number of independent runtimes across different profiles.
const MAX_REFRESHES: usize = 4;
static REFRESHES: Semaphore = Semaphore::const_new(MAX_REFRESHES);

/// After cancelling all account and call tasks, let an already submitted
/// refresh finish before the host process exits. Run outside an async
/// runtime. Idle shutdown allocates nothing and does not create a thread.
pub fn finish_refreshes() {
    if REFRESHES.available_permits() < MAX_REFRESHES
        && let Ok(runtime) = Builder::new_current_thread().enable_time().build()
    {
        runtime.block_on(async {
            let _ = timeout(
                HTTP_TIMEOUT + Duration::from_secs(1),
                REFRESHES.acquire_many(MAX_REFRESHES as u32),
            )
            .await;
        });
    }
}

fn token_response((status, data): (u16, Value)) -> Result<Value> {
    match (status, data.get("error")) {
        (200, None) => Ok(data),
        (_, Some(error)) if error == "access_denied" => bail!("Skydive sign-in declined"),
        (_, Some(error)) if error == "expired_token" => bail!("Skydive sign-in expired"),
        (_, Some(error)) if error == "invalid_grant" => bail!("Skydive sign-in required"),
        _ => bail!("Skydive authorization failed"),
    }
}

fn opaque(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 32768 && s.bytes().all(|b| b.is_ascii_graphic()))
        .context("Invalid Skydive token response")
}

fn grant(data: &Value, previous: Option<&Login>) -> Result<Login> {
    ensure!(
        data["token_type"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("Bearer")),
        "Invalid Skydive token type"
    );
    let access = opaque(&data["access_token"])?;
    let refresh = data
        .get("refresh_token")
        .map(opaque)
        .transpose()?
        .map(str::to_owned)
        .or_else(|| previous.and_then(|p| p.refresh.clone()));
    let (expires_at, refresh_at) = if let Some(seconds) = data.get("expires_in") {
        let lifetime = seconds
            .as_u64()
            .filter(|&s| s > 0)
            .context("Invalid Skydive token lifetime")?;
        let end = now()?
            .checked_add(lifetime)
            .context("Invalid Skydive token lifetime")?;
        (Some(end), Some(end - (lifetime / 5).min(60)))
    } else {
        (None, None)
    };
    // Only the configured issuer can assert these fields. Treat access
    // tokens as opaque. In particular an unverified JWT payload cannot
    // establish an identity or authorize a workspace change during renewal.
    let claims = ["sub", "account_id", "workspace_id"].map(|name| data.get(name));
    let identity = if claims.iter().any(Option::is_some) {
        for field in claims.iter().flatten() {
            opaque(field)?;
        }
        Some(Sha256::digest(serde_json::to_vec(&claims)?).into())
    } else {
        None
    };
    if let Some(old) = previous {
        ensure!(identity == old.identity, "Skydive account changed");
    }
    Ok(Login {
        access: access.into(),
        refresh,
        expires_at,
        refresh_at,
        identity,
        grant_id: previous.map_or_else(|| *Uuid::new_v4().as_bytes(), |p| p.grant_id),
    })
}

/// Begin an explicit local sign-in. Return false for a browser prompt to
/// fall back to device authorization. Dropping the future cancels either
/// flow and leaves any previous login intact.
pub async fn login(
    home: &Path,
    model: &Model,
    device_only: bool,
    prompt: impl FnMut(Prompt) -> Result<bool>,
) -> Result<()> {
    let store = Store::new(home, model)?;
    let writer = store.lock(false).await?;
    let issuer = Issuer::read(
        model
            .skydive_oauth
            .as_ref()
            .context("Skydive OAuth not configured")?,
    )
    .await?;
    let response = timeout(
        Duration::from_secs(900),
        issuer.interactive(device_only, prompt),
    )
    .await
    .context("Skydive sign-in expired")??;
    writer.save(Some(&grant(&response, None)?))
}

pub(super) struct Access {
    pub key: Option<Zeroizing<String>>,
    pub grant_id: Option<[u8; 16]>,
}

impl Access {
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref().map(|v| v.as_str())
    }
}

// HTTP 401 on an idempotent backend lookup can invalidate an otherwise
// current token. Re-read under the lease before renewing it. If another
// worker already rotated the grant, reuse it only for the same login.
pub(super) async fn access(
    home: &Path,
    model: &Model,
    rejected: Option<&Access>,
) -> Result<Access> {
    let Some(registration) = &model.skydive_oauth else {
        return Ok(Access {
            key: model
                .key(home)
                .ok()
                .context("Skydive API key unavailable")?
                .map(Zeroizing::new),
            grant_id: None,
        });
    };
    let store = Store::new(home, model)?;
    let writer = store.lock(true).await?;
    let mut grant = store.load()?.context("Skydive sign-in required")?;
    let force = if let Some(old) = rejected {
        ensure!(
            old.grant_id == Some(grant.grant_id),
            "Skydive account changed"
        );
        old.key() == Some(grant.access.as_str())
    } else {
        false
    };
    let time = now()?;
    if force
        || grant.expires_at.is_some_and(|end| end <= time)
        || (grant.refresh.is_some() && grant.refresh_at.is_some_and(|t| t <= time))
    {
        ensure!(grant.refresh.is_some(), "Skydive sign-in required");
        let issuer = Issuer::read(registration).await?;
        grant = issuer.renew(grant, writer).await?;
    }
    Ok(Access {
        key: Some(Zeroizing::new(std::mem::take(&mut grant.access))),
        grant_id: Some(grant.grant_id),
    })
}
