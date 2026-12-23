//! A short-lived native-app redirect listener. Only the system browser
//! sees the authorization URL. The verifier stays inside the login task.
use super::oauth::Issuer;
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use zeroize::Zeroizing;

const PATH: &str = "/oauth/callback";

pub(super) struct Browser {
    listener: TcpListener,
    authority: String,
    pub redirect: String,
    pub verifier: Zeroizing<String>,
    state: String,
    pub url: Url,
}

impl Browser {
    pub async fn bind(mut url: Url, issuer: &Issuer<'_>) -> Result<Self> {
        let auth = issuer.registration;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, auth.redirect_port)).await?;
        let authority = listener.local_addr()?.to_string();
        let redirect = format!("http://{authority}{PATH}");
        let secret = || URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let verifier = Zeroizing::new(secret());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = secret();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &auth.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("state", &state);
        if !auth.scope.is_empty() {
            url.query_pairs_mut().append_pair("scope", &auth.scope);
        }
        Ok(Self {
            listener,
            authority,
            redirect,
            verifier,
            state,
            url,
        })
    }

    pub async fn code(&self, issuer: &Issuer<'_>) -> Result<Zeroizing<String>> {
        // Browsers can preconnect before sending the real navigation.
        // Keep a small number of reads, all owned by this future so
        // cancellation closes every socket and leaves no background task.
        let mut pending = FuturesUnordered::new();
        loop {
            tokio::select! {
                socket = self.listener.accept(), if pending.len() < 8 => {
                    let (stream, _) = socket?;
                    pending.push(timeout(Duration::from_secs(3),self.receive(stream,issuer)));
                },
                Some(result) = pending.next(), if !pending.is_empty() => {
                    if let Ok(Some(code)) = result {
                        return code;
                    }
                },
            }
        }
    }

    async fn receive(
        &self,
        mut socket: TcpStream,
        issuer: &Issuer<'_>,
    ) -> Option<Result<Zeroizing<String>>> {
        let mut bytes = Zeroizing::new(vec![0; 16 * 1024]);
        let mut n = 0;
        let result = loop {
            let count = socket.read(&mut bytes[n..]).await.ok()?;
            if count == 0 {
                return None;
            }
            n += count;
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut req = httparse::Request::new(&mut headers);
            match req.parse(&bytes[..n]) {
                Ok(httparse::Status::Partial) if n < bytes.len() => continue,
                Ok(httparse::Status::Complete(end)) if end == n => break self.parse(&req, issuer),
                _ => break None,
            }
        };
        // Return only constant text, never an error description, a code
        // or a reflected request parameter. The app confirms token exchange.
        let (status, message) = if result.is_some() {
            (
                "200 OK",
                "Return to CyberHand to check sign-in. You can close this tab.",
            )
        } else {
            ("400 Bad Request", "Invalid sign-in response.")
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
            message.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        result
    }

    fn parse(
        &self,
        req: &httparse::Request<'_, '_>,
        issuer: &Issuer<'_>,
    ) -> Option<Result<Zeroizing<String>>> {
        let mut hosts = req
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("host"));
        if req.method != Some("GET")
            || hosts.next()?.value != self.authority.as_bytes()
            || hosts.next().is_some()
            || req.headers.iter().any(|h| {
                h.name.eq_ignore_ascii_case("transfer-encoding")
                    || h.name.eq_ignore_ascii_case("content-length")
            })
        {
            return None;
        }
        let path = req.path?;
        let query = path.strip_prefix(PATH)?.strip_prefix('?')?;
        if query.contains('#') {
            return None;
        }
        let url = Url::parse(&format!("{}?{query}", self.redirect)).ok()?;
        let (mut state, mut code, mut error, mut iss) = (None, None, None, None);
        for (key, value) in url.query_pairs() {
            let field = match key.as_ref() {
                "state" => &mut state,
                "code" => &mut code,
                "error" => &mut error,
                "iss" => &mut iss,
                _ => continue,
            };
            if field.replace(value).is_some() {
                return None;
            }
        }
        if state? != self.state
            || (issuer.require_iss && iss.is_none())
            || iss.is_some_and(|v| v != issuer.registration.issuer)
            || code.is_some() == error.is_some()
        {
            return None;
        }
        if error.is_some() {
            return Some(Err(anyhow::anyhow!("Skydive sign-in declined")));
        }
        let code = code?;
        if code.is_empty() || code.len() > 4096 || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        Some(Ok(Zeroizing::new(code.into_owned())))
    }
}
