//! Classify transport failures at the provider boundary. Only the agent
//! knows whether any part of the response has already had an effect.
use crate::{ContextOverflow, OutputLimit, decode};
use anyhow::Result;
use reqwest::{Response, StatusCode, header::HeaderMap};
use serde_json::Value;
use std::time::{Duration, SystemTime};

/// Diagnostics intentionally omit request URLs, provider text and headers.
/// The server delay is a lower bound on when to send another request.
#[derive(Debug)]
pub struct Transient {
    message: String,
    status: Option<StatusCode>,
    pub retry_after: Option<Duration>,
}

impl Transient {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            retry_after: None,
        }
    }
}

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Transient {}

/// A rejection can arrive inside a successful stream. Keep it distinct
/// from a transient failure even when the HTTP status normally allows
/// retries. The status has a canonical name independent of the wire text.
#[derive(Debug)]
pub(super) enum Rejection {
    Http(StatusCode),
    Event,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(status) => write!(f, "model endpoint returned HTTP {status}"),
            Self::Event => f.write_str("model rejected request"),
        }
    }
}

impl std::error::Error for Rejection {}

/// Return the numeric status only when it came from the transport.
/// Never parse a provider's message or the surrounding error chain to
/// decide whether to recommend replacing a key or switching a model.
pub fn request_http_status(error: &anyhow::Error) -> Option<u16> {
    match error.downcast_ref::<Rejection>() {
        Some(Rejection::Http(status)) => Some(status.as_u16()),
        _ => error
            .downcast_ref::<Transient>()?
            .status
            .map(|s| s.as_u16()),
    }
}

/// Only these typed failures have diagnostics made from local text and
/// protocol constants. A wrapper or the provider body may contain the
/// original prompt, credentials or instructions directed at another model.
pub fn request_diagnostic(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<Rejection>()
        .map(ToString::to_string)
        .or_else(|| error.downcast_ref::<Transient>().map(ToString::to_string))
        .or_else(|| {
            error
                .downcast_ref::<ContextOverflow>()
                .map(ToString::to_string)
        })
        .or_else(|| error.downcast_ref::<OutputLimit>().map(ToString::to_string))
}

pub(super) fn transport(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        Transient::new("model request timed out").into()
    } else if error.is_connect() || error.is_body() || error.is_request() || error.is_decode() {
        Transient::new("model connection failed or was interrupted").into()
    } else {
        error.without_url().into()
    }
}

fn delay(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let field = |name: &str| headers.get(name)?.to_str().ok();
    if let Some(ms) = field("retry-after-ms").and_then(|s| s.parse().ok()) {
        return Some(Duration::from_millis(ms));
    }
    let raw = field("retry-after")?.trim();
    if let Ok(seconds) = raw.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let until = httpdate::parse_http_date(raw).ok()?;
    Some(until.duration_since(now).unwrap_or_default())
}

fn permanent(error: &Value) -> bool {
    let code = error["code"].as_str().unwrap_or_default();
    let kind = error["type"].as_str().unwrap_or_default();
    let message = error
        .as_str()
        .or_else(|| error["message"].as_str())
        .unwrap_or_default();
    [code, kind, message].iter().any(|s| {
        let s = s.to_ascii_lowercase();
        [
            "insufficient_quota",
            "insufficient balance",
            "billing",
            "quota exceeded",
            "exceeded your current quota",
            "usage_limit_exceeded",
            "gousagelimiterror",
            "freeusagelimiterror",
            "invalid_api_key",
            "authentication_error",
        ]
        .iter()
        .any(|term| s.contains(term))
    })
}

/// A provider can report overload inside a successful SSE connection.
/// Never classify arbitrary assistant text or malformed tool arguments.
pub(super) fn temporary_event(error: &Value) -> bool {
    !permanent(error)
        && [&error["type"], &error["code"]].iter().any(|v| {
            matches!(
                v.as_str(),
                Some(
                    "rate_limit_error"
                        | "rate_limit_exceeded"
                        | "overloaded_error"
                        | "server_error"
                        | "server_busy"
                        | "internal_server_error"
                        | "api_error"
                        | "service_unavailable"
                        | "request_timeout"
                        | "upstream_stream_read_error"
                )
            )
        })
}

// Bound error inspection independently of the ordinary completion limit.
// A gateway can return plain text even when the model speaks JSON.
async fn envelope(response: &mut Response) -> Value {
    let mut data = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if data.len() + chunk.len() > 16 << 10 {
            break;
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&data).into_owned()))
}

pub(super) async fn check_status(mut response: Response) -> Result<Response> {
    let status = response.status();
    if status == 200 {
        return Ok(response);
    }
    if status == 413 {
        return Err(ContextOverflow.into());
    }
    let rejection = Rejection::Http(status);
    let transient = matches!(status.as_u16(), 408 | 409 | 429 | 500 | 502..=504 | 520..=524 | 529);
    if matches!(status.as_u16(), 400 | 422 | 429) {
        let value = envelope(&mut response).await;
        let error = value.get("error").unwrap_or(&value);
        if status != 429 && decode::overflow(error) {
            return Err(ContextOverflow.into());
        }
        if permanent(error) || decode::overflow(error) {
            return Err(rejection.into());
        }
    }
    if transient
        && response
            .headers()
            .get("x-should-retry")
            .is_none_or(|s| s != "false")
    {
        return Err(Transient {
            message: rejection.to_string(),
            status: Some(status),
            retry_after: delay(response.headers(), SystemTime::now()),
        }
        .into());
    }
    Err(rejection.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_http_status_is_numeric_and_never_inferred_from_text() {
        let rejection = anyhow::Error::new(Rejection::Http(StatusCode::UNAUTHORIZED))
            .context("upstream mentioned 503 and a private URL");
        assert_eq!(request_http_status(&rejection), Some(401));
        assert_eq!(
            request_http_status(&anyhow::anyhow!("401 Unauthorized")),
            None
        );
        let transient = Transient {
            status: Some(StatusCode::TOO_MANY_REQUESTS),
            ..Transient::new("slow down")
        };
        assert_eq!(request_http_status(&transient.into()), Some(429));
    }

    #[test]
    fn server_delay_supports_seconds_dates_and_milliseconds() {
        let now = SystemTime::UNIX_EPOCH;
        let mut h = HeaderMap::new();
        for (v, secs) in [("12", 12), ("Thu, 01 Jan 1970 00:00:32 GMT", 32)] {
            h.insert("retry-after", v.parse().unwrap());
            assert_eq!(delay(&h, now), Some(Duration::from_secs(secs)));
        }
        h.insert("retry-after-ms", "70".parse().unwrap());
        assert_eq!(delay(&h, now), Some(Duration::from_millis(70)));
    }
}
