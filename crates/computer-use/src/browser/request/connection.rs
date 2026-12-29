//! Observe the actual connection used by Hyper. Looking up a hostname
//! again after a request can give a different address, and a second TLS
//! handshake would not describe a pooled or resumed connection.
use crate::browser::Proxy;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use hyper::{
    Uri,
    rt::{Read, ReadBufCursor, Write},
};
use hyper_rustls::{ConfigBuilderExt, HttpsConnector, MaybeHttpsStream};
use hyper_util::{
    client::legacy::connect::{
        Connected, Connection, HttpConnector, HttpInfo,
        dns::{GaiAddrs, GaiResolver, Name},
        proxy::{SocksV4, SocksV5, Tunnel},
    },
    rt::TokioIo,
};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
    time::{Instant, SystemTime},
};
use tokio::net::TcpStream;
use tower_service::Service;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Socket = TokioIo<TcpStream>;

/// One pair of markers per connection attempt, including when Hyper races
/// a pooled socket with a new connection. Only the winning socket's
/// extensions ever reach a response.
#[derive(Default)]
struct Phases {
    dns: OnceLock<Instant>,
    tcp: OnceLock<Instant>,
}

#[derive(Clone)]
struct Dial(Arc<Phases>);

impl Service<Name> for Dial {
    type Response = GaiAddrs;
    type Error = io::Error;
    type Future = BoxFuture<'static, io::Result<GaiAddrs>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, name: Name) -> Self::Future {
        let phases = self.0.clone();
        let lookup = GaiResolver::new().call(name);
        Box::pin(async move {
            let addresses = lookup.await?;
            phases.dns.get_or_init(Instant::now);
            Ok(addresses)
        })
    }
}

impl Service<Uri> for Dial {
    type Response = Socket;
    type Error = Error;
    type Future = BoxFuture<'static, Result<Socket, Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, uri: Uri) -> Self::Future {
        let phases = self.0.clone();
        let mut http = HttpConnector::new_with_resolver(self.clone());
        http.enforce_http(false);
        let connect = http.call(uri);
        Box::pin(async move {
            let socket = connect.await?;
            phases.tcp.get_or_init(Instant::now);
            Ok(socket)
        })
    }
}

// Route the raw socket before applying the destination TLS handshake.
// An HTTPS proxy has its own independent handshake. CONNECT credentials
// disappear at the end of the tunnel negotiation, even for HTTP targets.
struct Route {
    dial: Dial,
    proxy: Option<Arc<Proxy>>,
    tls: Arc<rustls::ClientConfig>,
}

impl Service<Uri> for Route {
    type Response = MaybeHttpsStream<Socket>;
    type Error = Error;
    type Future = BoxFuture<'static, Result<Self::Response, Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, uri: Uri) -> Self::Future {
        let mut dial = self.dial.clone();
        let proxy = self.proxy.clone();
        let tls = self.tls.clone();
        Box::pin(async move {
            let Some(proxy) = proxy.filter(|p| !p.bypasses(uri.host().unwrap_or_default())) else {
                return Ok(MaybeHttpsStream::Http(dial.call(uri).await?));
            };
            let server: Uri = proxy.server.parse()?;
            match server.scheme_str() {
                Some("socks4") => {
                    let mut socks = SocksV4::new(server, dial).local_dns(false);
                    Ok(MaybeHttpsStream::Http(socks.call(uri).await?))
                }
                Some("socks5") => {
                    let mut socks = SocksV5::new(server, dial).local_dns(false);
                    Ok(MaybeHttpsStream::Http(socks.call(uri).await?))
                }
                _ => {
                    let mut tunnel = Tunnel::new(server, HttpsConnector::from((dial, tls)));
                    if let Some(user) = &proxy.username {
                        let password = proxy.password.as_deref().unwrap_or_default();
                        let auth = STANDARD.encode(format!("{user}:{password}"));
                        tunnel = tunnel.with_auth(format!("Basic {auth}").parse()?);
                    }
                    Ok(tunnel.call(uri).await?)
                }
            }
        })
    }
}

#[derive(Clone)]
pub(in crate::browser) struct Connector {
    pub(super) identities: super::identity::Certificates,
    tls: Arc<rustls::ClientConfig>,
    proxy_tls: Option<Arc<rustls::ClientConfig>>,
    proxy: Option<Arc<Proxy>>,
    pub(super) names: Arc<super::headers::Spellings>,
}

pub(super) fn tls_builder() -> rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier> {
    // Select the same bundled provider as the browser WebSocket
    // without mutating the host application's process-wide default.
    #[allow(deprecated, reason = "ring is bundled for both transports")]
    let provider = rustls::crypto::ring::default_provider();
    rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("supported TLS versions")
}
pub(super) fn destination_protocols() -> Vec<Vec<u8>> {
    vec![b"h2".to_vec(), b"http/1.1".to_vec()]
}

impl Connector {
    fn route(&self, phases: Arc<Phases>) -> Route {
        Route {
            dial: Dial(phases),
            proxy: self.proxy.clone(),
            tls: self.proxy_tls.clone().unwrap_or_else(|| self.tls.clone()),
        }
    }

    // Browser HTTPS connections supply their own TLS after CONNECT.
    // Only an optional upstream proxy handshake belongs on this side.
    pub(in crate::browser) async fn open_route(
        &self,
        uri: Uri,
    ) -> anyhow::Result<
        impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static + use<>,
    > {
        let socket = self
            .route(Default::default())
            .call(uri)
            .await
            .map_err(anyhow::Error::from_boxed)?;
        Ok(TokioIo::new(socket))
    }

    pub(in crate::browser) fn new() -> Self {
        let mut config = tls_builder().with_webpki_roots().with_no_client_auth();
        config.alpn_protocols = destination_protocols();
        Self {
            tls: Arc::new(config),
            proxy_tls: None,
            identities: Default::default(),
            proxy: None,
            names: Default::default(),
        }
    }
    pub(in crate::browser) fn with_proxy(mut self, proxy: Option<Arc<Proxy>>) -> Self {
        // The API checks each redirect itself and connects only to the
        // configured upstream. Never send the browser's local credentials.
        let proxy = proxy.and_then(|p| match &p.guard {
            Some(filter) => filter.upstream.clone(),
            None => Some(p),
        });
        // CONNECT uses an HTTP/1.1 request line even when the service
        // inside the tunnel negotiates HTTP/2. Keep proxy ALPN and
        // resumptions independent from every destination.
        self.proxy_tls = proxy
            .as_ref()
            .filter(|p| p.server.starts_with("https://"))
            .map(|_| {
                let mut tls = tls_builder().with_webpki_roots().with_no_client_auth();
                tls.alpn_protocols = vec![b"http/1.1".to_vec()];
                Arc::new(tls)
            });
        self.proxy = proxy;
        self
    }
}

fn security(tls: &rustls::ClientConnection) -> Option<Value> {
    use rustls::ProtocolVersion;
    let protocol = match tls.protocol_version()? {
        ProtocolVersion::TLSv1_3 => "TLSv1.3",
        ProtocolVersion::TLSv1_2 => "TLSv1.2",
        _ => return None,
    };
    // rustls retains the verified chain even for a resumed session.
    let cert = tls.peer_certificates()?.first()?;
    let (_, cert) = x509_parser::parse_x509_certificate(cert.as_ref()).ok()?;
    let name = |n: &x509_parser::x509::X509Name<'_>| {
        n.iter_common_name()
            .find_map(|cn| cn.as_str().ok())
            .unwrap_or_default()
            .to_owned()
    };
    Some(
        json!({"protocol":protocol,"issuer":name(cert.issuer()),"subjectName":name(cert.subject()),
        "validFrom":cert.validity().not_before.timestamp(),"validTo":cert.validity().not_after.timestamp()}),
    )
}

struct ConnectedAt {
    dns: Option<Instant>,
    tcp: Instant,
    ready: Instant,
    security: Option<Value>,
    names: std::sync::Mutex<Arc<[String]>>,
}

// The pool copies connection extras into each response just before it
// releases the socket. Freeze the names at that boundary. For a 204 the
// next request can finish on another thread before the first caller
// even starts processing the response.
enum HeaderNames {
    Connection(Arc<ConnectedAt>),
    Response(Arc<[String]>),
}
impl Clone for HeaderNames {
    fn clone(&self) -> Self {
        Self::Response(match self {
            Self::Connection(info) => info.names.lock().unwrap().clone(),
            Self::Response(names) => names.clone(),
        })
    }
}

struct HttpIo {
    socket: TokioIo<MaybeHttpsStream<MaybeHttpsStream<Socket>>>,
    http2: bool,
    incoming: super::headers::Incoming,
    outgoing: super::headers::Outgoing,
    meta: Arc<ConnectedAt>,
}

impl tokio::io::AsyncRead for HttpIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.socket).poll_read(cx, buf))?;
        if !self.http2
            && let Some(names) = self.incoming.observe(&buf.filled()[before..])
        {
            *self.meta.names.lock().unwrap() = names.into();
        }
        Poll::Ready(Ok(()))
    }
}
impl tokio::io::AsyncWrite for HttpIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.as_mut().get_mut();
        // Header casing only applies to text framing. The peer and
        // Hyper own the entire binary HTTP/2 stream including HPACK.
        if this.http2 {
            return Pin::new(&mut this.socket).poll_write(cx, buf);
        }
        this.incoming.begin();
        let data = this.outgoing.bytes(buf)?;
        let n = std::task::ready!(Pin::new(&mut this.socket).poll_write(cx, data))?;
        this.outgoing.sent(n);
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

pub(in crate::browser) struct Stream {
    socket: TokioIo<HttpIo>,
}
impl Service<Uri> for Connector {
    type Response = Stream;
    type Error = Error;
    type Future = BoxFuture<'static, Result<Stream, Error>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, uri: Uri) -> Self::Future {
        let phases = Arc::new(Phases::default());
        let route = self.route(phases.clone());
        let tls = self
            .identities
            .select(&uri)
            .unwrap_or_else(|| self.tls.clone());
        let mut connector = HttpsConnector::from((route, tls));
        let names = self.names.clone();
        let connect = connector.call(uri);
        Box::pin(async move {
            let socket = connect.await?;
            let ready = Instant::now();
            let security = match &socket {
                MaybeHttpsStream::Http(_) => None,
                MaybeHttpsStream::Https(stream) => security(stream.inner().get_ref().1),
            };
            let meta = Arc::new(ConnectedAt {
                dns: phases.dns.get().copied(),
                tcp: *phases.tcp.get().unwrap(),
                ready,
                security,
                names: Default::default(),
            });
            Ok(Stream {
                socket: TokioIo::new(HttpIo {
                    http2: socket.connected().is_negotiated_h2(),
                    socket: TokioIo::new(socket),
                    incoming: Default::default(),
                    outgoing: super::headers::Outgoing::new(names),
                    meta,
                }),
            })
        })
    }
}
impl Connection for Stream {
    fn connected(&self) -> Connected {
        let io = self.socket.inner();
        io.socket
            .inner()
            .connected()
            .extra(io.meta.clone())
            .extra(HeaderNames::Connection(io.meta.clone()))
    }
}

impl Read for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
impl Write for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

// Even identical status codes can have distinct application-specific
// reason phrases. Only use names captured with this response.
pub(super) fn metadata<B>(response: &hyper::Response<B>) -> (String, Vec<(String, String)>) {
    let names = response
        .extensions()
        .get::<HeaderNames>()
        .and_then(|names| match names {
            HeaderNames::Response(raw) => Some(raw.as_ref()),
            _ => None,
        })
        .unwrap_or_default();
    let reason = response
        .extensions()
        .get::<hyper::ext::ReasonPhrase>()
        .map(|r| String::from_utf8_lossy(r.as_bytes()).into_owned())
        .unwrap_or_else(|| response.status().canonical_reason().unwrap_or("").into());
    (reason, super::headers::ordered(response.headers(), names))
}

pub(in crate::browser) struct Hop {
    start: Instant,
    pub time: Value,
    pub addr: Option<std::net::SocketAddr>,
    pub security: Option<Value>,
}
impl Hop {
    pub fn start() -> Self {
        let start = Instant::now();
        let wall = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            start,
            time: json!({"startTime":wall.as_secs_f64()*1000.,
            "domainLookupStart":-1,"domainLookupEnd":-1,"connectStart":-1,"connectEnd":-1,
            "secureConnectionStart":-1,"requestStart":0,"responseStart":-1,"responseEnd":-1}),
            addr: None,
            security: None,
        }
    }
    pub fn headers<B>(&mut self, response: &hyper::Response<B>) {
        let extensions = response.extensions();
        let elapsed = |at: Instant| at.saturating_duration_since(self.start).as_secs_f64() * 1000.;
        let t = &mut self.time;
        t["responseStart"] = json!(elapsed(Instant::now()));
        self.addr = extensions.get::<HttpInfo>().map(HttpInfo::remote_addr);
        let Some(c) = extensions.get::<Arc<ConnectedAt>>() else {
            return;
        };
        self.security = c.security.clone();
        // Do not charge DNS, TCP or TLS for an already connected socket.
        if c.ready < self.start {
            return;
        }
        if let Some(dns) = c.dns {
            t["domainLookupStart"] = json!(0);
            t["domainLookupEnd"] = json!(elapsed(dns));
        }
        t["connectStart"] = json!(c.dns.map(elapsed).unwrap_or(0.));
        if c.security.is_some() {
            t["secureConnectionStart"] = json!(elapsed(c.tcp))
        }
        t["connectEnd"] = json!(elapsed(c.ready));
        t["requestStart"] = t["connectEnd"].clone();
    }
    pub fn finish(&mut self) {
        self.time["responseEnd"] = json!(self.start.elapsed().as_secs_f64() * 1000.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivatePkcs8KeyDer;
    use std::io::{BufRead, BufReader, Read, Write};

    #[tokio::test]
    async fn socks_resolves_the_destination_at_the_proxy() {
        // Use a reserved name. A local resolver could never produce the
        // domain request that this peer expects on either protocol.
        for version in [4, 5] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let peer = std::thread::spawn(move || {
                let (mut io, _) = listener.accept().unwrap();
                io.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let receive = |io: &mut std::net::TcpStream, expected: &[u8]| {
                    let mut bytes = vec![0; expected.len()];
                    io.read_exact(&mut bytes).unwrap();
                    assert_eq!(bytes, expected);
                };
                if version == 5 {
                    receive(&mut io, &[5, 1, 0]);
                    io.write_all(&[5, 0]).unwrap();
                    receive(&mut io, b"\x05\x01\x00\x03\x0bapi.invalid\x00\x50");
                    io.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]).unwrap();
                } else {
                    receive(
                        &mut io,
                        b"\x04\x01\x00\x50\x00\x00\x00\xff\x00api.invalid\x00",
                    );
                    io.write_all(&[0, 90, 0, 80, 127, 0, 0, 1]).unwrap();
                }
                let mut io = BufReader::new(io);
                let mut line = String::new();
                io.read_line(&mut line).unwrap();
                assert_eq!(line, "GET /test HTTP/1.1\r\n");
                while line != "\r\n" {
                    line.clear();
                    assert!(io.read_line(&mut line).unwrap() > 0);
                }
                io.get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .unwrap();
            });
            let api = super::super::ApiRequestContext::new(
                json!({"proxy":{"server": format!("socks{version}://{address}")}}),
            )
            .unwrap();
            let res = api
                .fetch("http://api.invalid/test", &json!({"timeout":5000}))
                .await
                .unwrap();
            assert_eq!(res.body, b"ok");
            assert_eq!(res.server_addr, Some(address));
            peer.join().unwrap();
        }
    }

    /// A private CA is trusted only by this test client. Use the real
    /// connector, including certificate verification and socket reuse.
    #[tokio::test]
    async fn tls_peer_and_timings_follow_the_selected_socket() {
        check_tls(false, false).await;
        check_tls(false, true).await;
        check_tls(true, true).await;
    }

    async fn check_tls(tunnel: bool, mutual: bool) {
        let keys = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "local fixture");
        let cert = params.self_signed(&keys).unwrap();
        #[allow(deprecated, reason = "test the bundled provider")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        // Both the proxy and the target request a certificate. A
        // connection to another port must still be anonymous.
        let identity = rcgen::generate_simple_self_signed(vec!["client.test".into()]).unwrap();
        let client_der = identity.cert.der().clone();
        let mut trusted = rustls::RootCertStore::empty();
        trusted.add(client_der.clone()).unwrap();
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(trusted),
            provider.clone(),
        )
        .allow_unauthenticated()
        .build()
        .unwrap();
        let mut config = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![cert.der().clone()],
                PrivatePkcs8KeyDer::from(keys.serialize_der()).into(),
            )
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let mut client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.alpn_protocols = vec![b"http/1.1".to_vec()];
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!(
            "https://localhost:{}",
            if tunnel { 443 } else { address.port() }
        );
        let mut entry = json!({"origin":origin,"ca":STANDARD.encode(cert.der())});
        if mutual {
            entry["cert"] = json!(STANDARD.encode(&client_der));
            entry["key"] = json!(STANDARD.encode(identity.key_pair.serialize_der()));
        }
        let identities = super::super::identity::Certificates::parse(&json!([entry])).unwrap();
        let other = format!(
            "https://localhost:{}",
            if tunnel { address.port() } else { 443 }
        );
        assert!(identities.select(&other.parse().unwrap()).is_none());
        assert!(
            identities
                .select(&origin.replace("https:", "http:").parse().unwrap())
                .is_none()
        );
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let config = Arc::new(config);
            let conn = rustls::ServerConnection::new(config.clone()).unwrap();
            // Run a second independent TLS handshake inside a real
            // CONNECT tunnel. Never attempt a connection to port 443.
            trait SocketIo: Read + Write {}
            impl<T: Read + Write> SocketIo for T {}
            let socket: Box<dyn SocketIo> = if tunnel {
                let outer = rustls::ServerConnection::new(config).unwrap();
                let mut stream = BufReader::new(rustls::StreamOwned::new(outer, socket));
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                assert_eq!(line, "CONNECT localhost:443 HTTP/1.1\r\n");
                assert!(stream.get_ref().conn.peer_certificates().is_none());
                assert_eq!(
                    stream.get_ref().conn.alpn_protocol(),
                    Some(&b"http/1.1"[..])
                );
                while line != "\r\n" {
                    line.clear();
                    assert!(stream.read_line(&mut line).unwrap() > 0);
                }
                stream
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
                    .unwrap();
                stream.get_mut().flush().unwrap();
                Box::new(stream.into_inner())
            } else {
                Box::new(socket)
            };
            let mut io = BufReader::new(rustls::StreamOwned::new(conn, socket));
            for _ in 0..2 {
                loop {
                    let mut line = String::new();
                    assert!(io.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                assert_eq!(
                    io.get_ref().conn.peer_certificates(),
                    mutual.then(|| std::slice::from_ref(&client_der))
                );
                io.get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .unwrap();
                io.get_mut().flush().unwrap();
            }
        });
        let mut api = super::super::ApiRequestContext::new(json!({})).unwrap();
        api.client = super::super::Transport::new(Connector {
            tls: Arc::new(client.clone()),
            proxy_tls: tunnel.then(|| Arc::new(client)),
            identities,
            proxy: tunnel.then(|| {
                Arc::new(
                    Proxy::new(
                        &format!("https://localhost:{}", address.port()),
                        "",
                        None,
                        None,
                    )
                    .unwrap(),
                )
            }),
            names: Default::default(),
        });
        let url = format!("{origin}/");
        for i in 0..2 {
            let r = api.fetch(&url, &json!({"timeout":5000})).await.unwrap();
            assert_eq!(r.server_addr, Some(address));
            let info = r.security_details.unwrap();
            assert_eq!(info["subjectName"], "local fixture");
            assert_eq!(info["issuer"], "local fixture");
            assert_eq!(info["protocol"], "TLSv1.3");
            assert!(info["validTo"].as_i64().unwrap() > info["validFrom"].as_i64().unwrap());
            let phase = r.timing["secureConnectionStart"].as_f64().unwrap();
            if i == 0 {
                assert!(r.timing["connectStart"].as_f64().unwrap() <= phase);
                assert!(r.timing["connectEnd"].as_f64().unwrap() >= phase);
            } else {
                assert_eq!(phase, -1.);
            }
        }
        server.join().unwrap();
    }
}
