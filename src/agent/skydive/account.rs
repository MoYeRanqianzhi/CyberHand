//! Resolve a Skydive deployment without touching the desktop. Discovery
//! and usage requests contain neither an SDP offer nor conversation data.
//! Only the selected deployment can receive the credential used here.
mod callback;
mod oauth;
#[cfg(test)]
mod sign_in_tests;
mod store;

pub use oauth::{Prompt, finish_refreshes, login};

use crate::config::{Model, Route};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_model_api::{Client, http_endpoint};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderValue},
    redirect::Policy,
};
use serde::Serialize;
use serde_json::Value;
use std::{path::Path, time::Duration};
use store::{Store, now};

/// Offline status exposes neither server identities nor any part of the
/// grant. A locally usable login still needs a successful service probe.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Anonymous,
    Environment,
    MissingKey,
    SignedOut,
    SignedIn,
    RefreshDue,
    Expired,
}

pub fn status(home: &Path, model: &Model) -> Result<Status> {
    if model.skydive_oauth.is_none() {
        return Ok(match model.key(home) {
            Ok(Some(_)) => Status::Environment,
            Ok(None) => Status::Anonymous,
            Err(_) => Status::MissingKey,
        });
    }
    let Some(login) = Store::new(home, model)?.load()? else {
        return Ok(Status::SignedOut);
    };
    let time = now()?;
    Ok(
        if login.refresh.is_some() && login.refresh_at.is_some_and(|t| t <= time) {
            Status::RefreshDue
        } else if login.expires_at.is_some_and(|t| t <= time) {
            Status::Expired
        } else {
            Status::SignedIn
        },
    )
}

/// Remove only this profile's local OAuth grant. A system browser may
/// remain signed in, and an already established RTC connection is separate.
pub async fn logout(home: &Path, model: &Model) -> Result<()> {
    let store = Store::new(home, model)?;
    let writer = store.lock(false).await?;
    if store.load()?.is_some() {
        writer.save(None)?;
    }
    Ok(())
}

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

fn http(local: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("CyberHand/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .timeout(HTTP_TIMEOUT);
    if local {
        builder = builder.no_proxy();
    }
    builder.build().context("Skydive HTTP setup failed")
}

// Account responses can echo the credential, private URLs or a server's
// account directory. Keep only explicitly selected fields, even on error.
async fn body(mut response: reqwest::Response) -> Result<Value> {
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .ok()
        .context("Skydive response interrupted")?
    {
        ensure!(
            bytes.len() + chunk.len() <= 256 * 1024,
            "Skydive response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .ok()
        .context("Invalid Skydive account response")
}

#[derive(Debug)]
struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Skydive authentication failed")
    }
}

impl std::error::Error for Unauthorized {}

struct Backend {
    url: Url,
    http: reqwest::Client,
    headers: HeaderMap,
}

impl Backend {
    fn new(model: &Model, key: Option<&str>) -> Result<Self> {
        ensure!(
            !model.skydive_backend_url.is_empty(),
            "No Skydive account backend configured"
        );
        let (url, local) = http_endpoint(&model.skydive_backend_url)?;
        let mut headers = HeaderMap::new();
        if let Some(key) = key {
            let mut value = HeaderValue::from_str(&format!("Bearer {key}"))?;
            value.set_sensitive(true);
            headers.insert("authorization", value);
        }
        Ok(Self {
            url,
            http: http(local)?,
            headers,
        })
    }

    async fn get(&self, path: &'static str) -> Result<Value> {
        let url = format!("{}/{}", self.url.as_str().trim_end_matches('/'), path);
        let response = self
            .http
            .get(url)
            .headers(self.headers.clone())
            .send()
            .await
            .ok()
            .context("Skydive backend unavailable")?;
        match response.status().as_u16() {
            200 => body(response).await,
            401 => Err(Unauthorized.into()),
            403 => bail!("Skydive access denied"),
            404 => bail!("Skydive endpoint unavailable"),
            429 => bail!("Skydive rate limit reached"),
            _ => bail!("Skydive backend unavailable"),
        }
    }

    async fn discover(&self) -> Result<(Url, Option<String>)> {
        let data = self.get("tbo/primary").await?;
        assignment(&self.url, &data)
    }
}

fn assignment(base: &Url, data: &Value) -> Result<(Url, Option<String>)> {
    let field = |paths: &[&str]| {
        paths
            .iter()
            .filter_map(|path| data.pointer(path)?.as_str())
            .map(str::trim)
            .find(|s| !s.is_empty())
    };
    let raw = field(&["/url", "/signaling_url", "/engine/url"])
        .context("Skydive service not assigned")?;
    // A typed service URL describes the same HTTP exchange. Never follow
    // a redirect, change port, or trust a new origin supplied by a peer.
    let normalized = if let Some(rest) = raw.strip_prefix("https+skydive-v1://") {
        format!("https://{rest}")
    } else if let Some(rest) = raw.strip_prefix("http+skydive-v1://") {
        format!("http://{rest}")
    } else {
        raw.to_owned()
    };
    let (url, _) = http_endpoint(&normalized)
        .ok()
        .context("Invalid Skydive service address")?;
    ensure!(
        url.origin() == base.origin(),
        "Skydive service origin changed"
    );
    let model = field(&[
        "/model",
        "/default_model",
        "/engine/model",
        "/engine/default_model",
    ]);
    ensure!(
        model.is_none_or(|s| s.len() <= 256 && !s.contains(char::is_control)),
        "Invalid Skydive deployment ID"
    );
    Ok((url, model.map(str::to_owned)))
}

/// A point-in-time allowance. Missing readings stay unknown. They grant
/// neither permission to spend credits nor permission to start a call.
#[derive(Debug, Serialize, PartialEq)]
pub struct Usage {
    pub limited: Option<bool>,
    pub primary: Option<Window>,
    pub secondary: Option<Window>,
    pub credits: Option<f64>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Window {
    pub used_percent: f64,
    pub seconds: Option<u64>,
    pub reset_at: Option<u64>,
    pub reset_after_seconds: Option<u64>,
    pub trial: bool,
}

fn window(data: &Value) -> Option<Window> {
    // Overage consumes the whole bar. Negative or absent readings still
    // mean unknown, and only the backend can declare a spending limit.
    let used_percent = data["used_percent"].as_f64().filter(|p| *p >= 0.0)?;
    Some(Window {
        used_percent: used_percent.min(100.0),
        seconds: data["limit_window_seconds"].as_u64(),
        reset_at: data["reset_at"].as_u64(),
        reset_after_seconds: data["reset_after_seconds"].as_u64(),
        trial: data["is_trial"] == true,
    })
}

fn usage(data: &Value) -> Usage {
    let limits = data
        .get("skydive_rate_limit")
        .filter(|v| !v.is_null())
        .unwrap_or(&data["rate_limit"]);
    let limited = match (
        limits["limit_reached"].as_bool(),
        limits["allowed"].as_bool(),
    ) {
        (Some(true), _) | (_, Some(false)) => Some(true),
        (Some(false), _) | (_, Some(true)) => Some(false),
        _ => data["rate_limit_reached"].as_bool(),
    };
    let balance = &data["credits"]["balance"];
    Usage {
        limited,
        primary: window(&limits["primary_window"]),
        secondary: window(&limits["secondary_window"]),
        credits: balance
            .as_f64()
            .or_else(|| balance.as_str()?.trim().parse().ok())
            .filter(|v| v.is_finite() && *v >= 0.0),
    }
}

// A rejected read may refresh and retry once. Signaling itself may
// already have created a call and must never be replayed in this path.
async fn authorized<T>(
    home: &Path,
    model: &Model,
    lookup: impl AsyncFn(&Backend) -> Result<T>,
) -> Result<(oauth::Access, T)> {
    ensure!(
        !model.skydive_backend_url.is_empty(),
        "No Skydive account backend configured"
    );
    let mut access = oauth::access(home, model, None).await?;
    let mut result = lookup(&Backend::new(model, access.key())?).await;
    if access.partition.is_some() && result.as_ref().is_err_and(|e| e.is::<Unauthorized>()) {
        access = oauth::access(home, model, Some(&access)).await?;
        result = lookup(&Backend::new(model, access.key())?).await;
    }
    Ok((access, result?))
}

/// Check access and quota without creating a call. Do not expose backend
/// strings, identifiers or signaling addresses to CLI transcripts or IPC.
pub async fn probe(home: &Path, model: &Model) -> Result<Usage> {
    let (_, usage) = authorized(home, model, async |backend| {
        let (_, allowance) =
            tokio::try_join!(backend.discover(), backend.get("wham/usage?source=skydive"))?;
        Ok(usage(&allowance))
    })
    .await?;
    Ok(usage)
}

pub(crate) async fn connect(
    home: &Path,
    model: &Model,
    effort: Option<&str>,
) -> Result<(Client, Option<[u8; 16]>)> {
    let mut resolved;
    let (target, access) = if model.skydive_backend_url.is_empty() {
        (model, oauth::access(home, model, None).await?)
    } else {
        let (access, (endpoint, name)) = authorized(home, model, Backend::discover).await?;
        resolved = model.clone();
        resolved.skydive_url = endpoint.into();
        resolved.id = name.unwrap_or_default();
        (&resolved, access)
    };
    Ok((
        Client::for_route(target, Route::Skydive, effort, access.key())?,
        access.partition,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn discovery_pins_the_service_origin_and_never_invents_a_model() -> Result<()> {
        let base = Url::parse("https://lab.invalid/backend")?;
        let (url, model) = assignment(
            &base,
            &json!({"engine":{"url":"https+skydive-v1://lab.invalid/rtc"}}),
        )?;
        assert_eq!(url.as_str(), "https://lab.invalid/rtc");
        assert_eq!(model, None);
        let (_, model) = assignment(
            &base,
            &json!({"signaling_url":url.as_str(),"default_model":"granted"}),
        )?;
        assert_eq!(model.as_deref(), Some("granted"));
        for url in [
            "https://example.invalid/rtc",
            "https://lab.invalid:444/rtc",
            "http://lab.invalid/rtc",
            "https://lab.invalid/rtc?private",
            "https://user@lab.invalid/rtc",
            "wss://lab.invalid/rtc",
            "",
        ] {
            assert!(assignment(&base, &json!({"url":url})).is_err());
        }
        Ok(())
    }

    #[test]
    fn trial_and_unknown_allowances_are_not_language_api_usage() {
        let value = usage(&json!({
            "credits":{"balance":"4.25"},
            "rate_limit":{"limit_reached":true,"primary_window":{"used_percent":100}},
            "skydive_rate_limit":{"allowed":true,"primary_window":{"used_percent":34.5,"is_trial":true},
                "secondary_window":{"used_percent":1000}}
        }));
        assert_eq!(value.limited, Some(false));
        assert_eq!(value.credits, Some(4.25));
        assert!(
            usage(&json!({"credits":{"balance":"NaN"}}))
                .credits
                .is_none()
        );
        let trial = value.primary.unwrap();
        assert!(trial.trial);
        assert_eq!(trial.used_percent, 34.5);
        assert_eq!(value.secondary.unwrap().used_percent, 100.0);
        for invalid in [json!(-1), json!("12"), Value::Null] {
            assert!(window(&json!({"used_percent":invalid})).is_none());
        }
        assert_eq!(usage(&json!({})).limited, None);
        assert_eq!(
            usage(&json!({"rate_limit":{"allowed":false,"limit_reached":false}})).limited,
            Some(true)
        );
    }
}
