//! A single normalized proxy policy feeds both the native browser and
//! its API client. Credentials never form part of an address, browser
//! argument, request to the origin, or debug representation.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};
use url::Url;

/// HTTP, HTTPS, SOCKS4 or SOCKS5 proxy for an isolated context. An
/// address without a scheme uses HTTP. Comma-separated bypass entries
/// match hosts and their subdomains in the API transport.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Input")]
pub struct Proxy {
    pub(super) server: String,
    pub(super) bypass: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) password: Option<String>,
    // An ephemeral origin filter belongs to the browser/context only.
    // Its lifetime must not depend on a connected script or API request.
    #[serde(skip)]
    pub(super) guard: Option<Arc<super::server::Guard>>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("server", &self.server)
            .field("bypass", &self.bypass)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Input {
    Address(String),
    Settings {
        server: String,
        bypass: Option<String>,
        username: Option<String>,
        password: Option<String>,
    },
}

impl TryFrom<Input> for Proxy {
    type Error = anyhow::Error;

    fn try_from(input: Input) -> Result<Self> {
        match input {
            Input::Address(server) => Self::new(&server, "", None, None),
            Input::Settings {
                server,
                bypass,
                username,
                password,
            } => Self::new(
                &server,
                bypass.as_deref().unwrap_or_default(),
                username,
                password,
            ),
        }
    }
}

impl Proxy {
    /// Parse a server address and separate credentials at the host
    /// boundary. Browser SOCKS implementations cannot authenticate.
    pub fn new(
        server: &str,
        bypass: &str,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<Self> {
        let server = server.trim();
        ensure!(
            !server.chars().any(char::is_whitespace) && !server.contains(['@', '\\']),
            "use a proxy server address without embedded credentials"
        );
        let url = if server.contains("://") {
            Url::parse(server)
        } else {
            Url::parse(&format!("http://{server}"))
        }
        .context("invalid proxy server")?;
        ensure!(
            matches!(url.scheme(), "http" | "https" | "socks4" | "socks5")
                && url.has_host()
                && url.port() != Some(0)
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none(),
            "expected an HTTP, HTTPS, SOCKS4 or SOCKS5 proxy server without a path"
        );
        ensure!(
            password.is_none() || username.is_some(),
            "proxy password requires a username"
        );
        if let Some(user) = &username {
            ensure!(
                !url.scheme().starts_with("socks"),
                "SOCKS proxy authentication is unsupported by browsers"
            );
            ensure!(
                !user.contains(':')
                    && !user.chars().any(char::is_control)
                    && !password
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .any(char::is_control),
                "invalid proxy credentials"
            );
        }
        let mut rules = Vec::new();
        for rule in bypass.split(',').map(str::trim).filter(|r| !r.is_empty()) {
            ensure!(
                !rule.contains(';') && !rule.chars().any(|c| c.is_control() || c.is_whitespace()),
                "invalid proxy bypass entry"
            );
            rules.push(rule.to_ascii_lowercase());
        }
        let host = url.host_str().context("proxy host required")?;
        let port = url.port_or_known_default().unwrap_or(1080);
        let server = format!("{}://{host}:{port}", url.scheme());
        server
            .parse::<hyper::Uri>()
            .context("invalid proxy server")?;
        Ok(Self {
            server,
            bypass: rules.join(","),
            guard: None,
            username,
            password,
        })
    }

    pub(super) fn bypasses(&self, host: &str) -> bool {
        // URL canonicalization already lowercases DNS hosts. Match only
        // on a label boundary, never "notexample.test" for "example.test".
        let host = host.trim_end_matches('.');
        self.bypass.split(',').any(|entry| {
            let rule = entry.trim_end_matches('.');
            let domain = rule
                .strip_prefix("*.")
                .or_else(|| rule.strip_prefix('.'))
                .unwrap_or(rule);
            !domain.is_empty()
                && (rule == "*"
                    || host == domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|head| head.ends_with('.')))
        })
    }

    // Chromium excludes loopback even with an explicit proxy. Opt in
    // unless the caller chose one of the loopback exceptions.
    pub(super) fn chromium_bypass(&self) -> String {
        let mut rules: Vec<_> = self
            .bypass
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with('.') {
                    format!("*{s}")
                } else {
                    s.to_owned()
                }
            })
            .collect();
        if !rules.iter().any(|r| {
            matches!(
                r.as_str(),
                "localhost" | "127.0.0.1" | "::1" | "[::1]" | "[::]" | "<loopback>" | "<-loopback>"
            )
        }) {
            rules.push("<-loopback>".into());
        }
        rules.join(";")
    }

    // The Windows WebKit shell uses libcurl. Its SOCKS5 spelling
    // selects local DNS unless the explicit remote form is used.
    pub(super) fn webkit_server(&self) -> String {
        if cfg!(windows) {
            self.server.replacen("socks5://", "socks5h://", 1)
        } else {
            self.server.clone()
        }
    }

    pub(super) fn firefox_options(&self) -> Value {
        let url = Url::parse(&self.server).expect("validated proxy");
        let kind = match url.scheme() {
            "socks5" => "socks",
            scheme => scheme,
        };
        let mut params = json!({"type":kind,"host":url.host_str(),"port":url.port_or_known_default(),
            "bypass":self.bypass.split(',').filter(|v|!v.is_empty()).collect::<Vec<_>>()});
        if let Some(credentials) = self.auth() {
            params["username"] = credentials["username"].clone();
            params["password"] = credentials["password"].clone();
        }
        params
    }

    pub(super) fn auth(&self) -> Option<Value> {
        Some(
            json!({"username":self.username.as_ref()?,"password":self.password.as_deref().unwrap_or_default()}),
        )
    }

    pub(super) fn context_options(&self, engine: super::Engine, params: &mut Value) {
        match engine {
            super::Engine::Firefox => params["proxy"] = self.firefox_options(),
            super::Engine::WebKit => {
                params["proxyServer"] = json!(self.webkit_server());
                if !self.bypass.is_empty() {
                    params["proxyBypassList"] = json!(self.bypass)
                }
            }
            _ => {
                params["proxyServer"] = json!(self.server);
                params["proxyBypassList"] = json!(self.chromium_bypass());
            }
        }
    }
}

impl super::Browser {
    // The default context may already have a blank page. A named context
    // has no pages yet. Install both policies before exposing either to
    // scripts so an early request cannot use the wrong connection pool.
    pub(super) async fn install_proxy(&self, context: &str, proxy: Arc<Proxy>) -> Result<()> {
        self.install_network(context, move |defaults, engine| {
            defaults.routes.proxy = Some((engine, proxy));
        })
        .await
    }

    pub(super) async fn install_network(
        &self,
        context: &str,
        update: impl FnOnce(&mut super::context::Defaults, super::Engine),
    ) -> Result<()> {
        let effects = self.wire.state(|s| {
            let defaults = s.defaults.entry(context.to_owned()).or_default();
            update(defaults, s.engine);
            let routes = &mut defaults.routes;
            let mut commands = Vec::new();
            if routes.active() || routes.needs_webkit_auth() {
                for target in s.targets.iter_mut().filter(|t| {
                    t.info.context == context
                        && matches!(t.info.kind.as_str(), "page" | "iframe" | "service_worker")
                }) {
                    target.routes.inherit(routes);
                    let session = &target.session;
                    if target.routes.needs_webkit_auth() {
                        commands.push((
                            session.clone(),
                            "Inspector.auth",
                            target.routes.webkit_auth(),
                        ));
                    }
                    if target.routes.active() {
                        commands.push((session.clone(), "Fetch.enable", target.routes.enable()));
                        commands.push((
                            session.clone(),
                            "Network.setCacheDisabled",
                            json!({"cacheDisabled":true}),
                        ));
                    }
                }
            }
            commands
        });
        for (session, method, params) in effects {
            self.wire.call(&session, method, params).await?;
        }
        Ok(())
    }
}

// The wire may report actual hop headers after an authentication retry.
// Discard them before handing the event to scripts, HAR and trace writers.
// The raw text variant duplicates the fields without a safe editing API.
pub(super) fn filter_headers(event: &mut Value) {
    let Some(method) = event["method"].as_str() else {
        return;
    };
    let fields = &match method {
        "Network.requestWillBeSent"
        | "Fetch.requestPaused"
        | "Network.webSocketWillSendHandshakeRequest" => ("request", "headers"),
        "Network.requestWillBeSentExtraInfo" => ("", "headers"),
        "Network.responseReceived" | "Network.webSocketHandshakeResponseReceived" => {
            ("response", "requestHeaders")
        }
        _ => return,
    };
    let params = &mut event["params"];
    let group = if fields.0.is_empty() {
        params
    } else {
        let Some(row) = params.get_mut(fields.0) else {
            return;
        };
        row
    };
    if let Some(headers) = group.get_mut(fields.1).and_then(Value::as_object_mut) {
        headers.retain(|k, _| !k.eq_ignore_ascii_case("proxy-authorization"));
    }
    if let Some(text) = group["requestHeadersText"].as_str()
        && text.lines().any(|l| {
            l.split_once(':')
                .is_some_and(|(k, _)| k.eq_ignore_ascii_case("proxy-authorization"))
        })
    {
        group.as_object_mut().unwrap().remove("requestHeadersText");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proxy_auth_is_never_an_origin_header() {
        let mut event = json!({"method":"Network.responseReceived","params":{"response":{
            "requestHeaders":{"Proxy-Authorization":"private","Authorization":"website"},
            "requestHeadersText":"GET / HTTP/1.1\r\nproxy-Authorization: private\r\n\r\n"
        }}});
        filter_headers(&mut event);
        assert_eq!(
            event["params"]["response"],
            json!({"requestHeaders":{"Authorization":"website"}})
        );
    }

    #[test]
    fn addresses_and_label_boundaries() {
        let proxy: Proxy = serde_json::from_value(json!({
            "server":" localhost:4455 ", "bypass":" .EXAMPLE.test , 127.0.0.1,,[::1] ",
            "username":"person","password":"secret"
        }))
        .unwrap();
        assert_eq!(proxy.server, "http://localhost:4455");
        for host in ["example.test", "deep.example.test.", "127.0.0.1", "[::1]"] {
            assert!(proxy.bypasses(host));
        }
        assert!(!proxy.bypasses("notexample.test"));
        assert!(!proxy.bypasses("example.test.other"));
        assert!(!format!("{proxy:?}").contains("secret"));
        assert_eq!(
            Proxy::new("socks5://[::1]", "", None, None).unwrap().server,
            "socks5://[::1]:1080"
        );
        for server in [
            "ftp://host",
            "http://user:pass@host",
            "host:0",
            "host/other",
            "host?q",
        ] {
            assert!(Proxy::new(server, "", None, None).is_err());
        }
    }
}
