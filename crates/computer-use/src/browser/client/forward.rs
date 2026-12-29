//! Playwright exposes selected test services to a trusted remote browser.
//! Check every request on the client as well as sending the selector in
//! the handshake. No ambient service or listener outlives this transport.
use super::state::State;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashMap, net::IpAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

enum Host {
    Any,
    Loopback,
    Address(IpAddr),
    Domain(Regex),
}

/// A host pattern never matches an IP by substring. Numeric addresses
/// and the special loopback rule have their own exact matching rules.
pub(in crate::browser) struct Rules(Vec<(Host, Option<u16>)>);
impl Rules {
    pub fn parse(pattern: &str) -> Result<Self> {
        ensure!(
            !pattern.is_empty() && pattern.len() <= 4096,
            "invalid exposeNetwork pattern length"
        );
        let mut rules = Vec::new();
        for token in pattern.split(',') {
            ensure!(
                rules.len() < 128 && !token.is_empty(),
                "invalid exposeNetwork rule list"
            );
            let (name, port) = if token.ends_with(']') {
                (token, None)
            } else if let Some((name, port)) = token.rsplit_once(':') {
                ensure!(
                    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()),
                    "invalid exposeNetwork port"
                );
                let port = port
                    .parse::<u16>()
                    .ok()
                    .filter(|v| *v != 0)
                    .context("invalid exposeNetwork port")?;
                (name, Some(port))
            } else {
                (token, None)
            };
            let host = match name {
                "*" => Host::Any,
                "<loopback>" => Host::Loopback,
                _ if name.starts_with('[') && name.ends_with(']') => Host::Address(IpAddr::V6(
                    name[1..name.len() - 1]
                        .parse()
                        .context("invalid exposeNetwork IPv6 address")?,
                )),
                _ if name.parse::<std::net::Ipv4Addr>().is_ok() => Host::Address(name.parse()?),
                _ => {
                    ensure!(valid_domain(name, true), "invalid exposeNetwork host");
                    let mut pattern = String::from("(?i)^");
                    if name.starts_with('.') {
                        pattern.push_str(".*")
                    }
                    pattern.push_str(
                        &name
                            .split('*')
                            .map(regex::escape)
                            .collect::<Vec<_>>()
                            .join(".*"),
                    );
                    pattern.push('$');
                    Host::Domain(Regex::new(&pattern)?)
                }
            };
            rules.push((host, port))
        }
        Ok(Self(rules))
    }

    pub(in crate::browser) fn permits(&self, host: &str, port: u16) -> bool {
        let ip = host.parse::<IpAddr>().ok();
        if ip.is_none() && !valid_domain(host, false) {
            return false;
        }
        self.0.iter().any(|(rule, only)| {
            only.is_none_or(|n| n == port)
                && match rule {
                    Host::Address(addr) => ip == Some(*addr),
                    Host::Domain(re) => ip.is_none() && re.is_match(host),
                    Host::Any => true,
                    Host::Loopback => {
                        host == "localhost"
                            || host.ends_with(".localhost")
                            || ip == Some(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
                            || ip == Some(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST))
                    }
                }
        })
    }
}

fn valid_domain(name: &str, pattern: bool) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') || (pattern && b == b'*')
        })
}

struct Socket {
    generation: Uuid,
    write: mpsc::Sender<Vec<u8>>,
    task: JoinHandle<()>,
}
impl Drop for Socket {
    fn drop(&mut self) {
        // Includes DNS, connect, blocked writes and pending data.
        self.task.abort();
    }
}

// A closed UID can be reused while its last queued bytes are in flight.
// The local generation is never supplied by the wire peer.
struct Packet {
    uid: String,
    generation: Uuid,
    method: &'static str,
    params: Value,
}

pub(in crate::browser) struct Forward {
    object: String,
    guid: String,
    rules: Rules,
    sockets: HashMap<String, Socket>,
    tx: mpsc::Sender<Packet>,
    rx: mpsc::Receiver<Packet>,
}

fn command(guid: &str, method: &str, params: Value) -> Value {
    json!({"id":Uuid::new_v4().simple().to_string(),"guid":guid,"method":method,
        "params":params,"metadata":{"internal":true,"apiName":"","timeout":0}})
}

impl Forward {
    pub(super) fn new(state: &State, playwright: &str, rules: Rules) -> Result<Self> {
        let pw = state.object(state.guid(playwright, "Playwright")?, "Playwright")?;
        let object = state
            .target(&pw.init, "socksSupport", "SocksSupport")
            .context("Playwright endpoint does not support exposeNetwork")?
            .id
            .clone();
        let guid = state.guid(&object, "SocksSupport")?.to_owned();
        Ok(Self::channel(object, guid, rules))
    }

    // A JsonPipe keeps the nested client's object table outside Rust.
    // Its only local responsibility is the granted network channel.
    pub(in crate::browser) fn channel(object: String, guid: String, rules: Rules) -> Self {
        let (tx, rx) = mpsc::channel(32);
        Self {
            object,
            guid,
            rules,
            tx,
            rx,
            sockets: HashMap::new(),
        }
    }
    pub(super) fn live(&self, state: &State) -> bool {
        state
            .guid(&self.object, "SocksSupport")
            .is_ok_and(|guid| guid == self.guid)
    }

    // The reader must remain free to process browser replies while a
    // service stalls. A full per-socket queue affects only that request.
    pub fn incoming(&mut self, message: &Value) -> Result<Option<Value>> {
        if message["guid"] != self.guid {
            return Ok(None);
        }
        let p = &message["params"];
        let uid = p["uid"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .context("invalid network socket id")?;
        match message["method"].as_str() {
            Some("socksClosed") => {
                self.sockets.remove(uid);
            }
            Some("socksData") => {
                let Some(socket) = self.sockets.get(uid) else {
                    return Ok(None);
                };
                let data = p["data"].as_str().context("invalid network payload")?;
                if data.len() > 128 << 10 || socket.write.try_send(STANDARD.decode(data)?).is_err()
                {
                    self.sockets.remove(uid);
                    return Ok(Some(command(
                        &self.guid,
                        "socksError",
                        json!({"uid":uid,"error":"socket input limit"}),
                    )));
                }
            }
            Some("socksRequested") => {
                let host = p["host"]
                    .as_str()
                    .filter(|s| s.len() <= 255 && s.is_ascii())
                    .context("invalid network host")?;
                let host = host
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(host)
                    .to_ascii_lowercase();
                let port = p["port"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .context("invalid network port")?;
                ensure!(
                    !self.sockets.contains_key(uid),
                    "duplicate network socket id"
                );
                if !self.rules.permits(&host, port) || self.sockets.len() >= 32 {
                    return Ok(Some(command(
                        &self.guid,
                        "socksFailed",
                        json!({"uid":uid,"errorCode":"ERULESET"}),
                    )));
                }
                // Playwright's reserved alias is checked as supplied.
                // Loopback names must never leave the local resolver.
                let host = if host == "local.playwright" || host.ends_with(".localhost") {
                    "localhost".to_string()
                } else {
                    host
                };
                let (write, rx) = mpsc::channel(8);
                let generation = Uuid::new_v4();
                let task = tokio::spawn(serve(
                    self.tx.clone(),
                    uid.to_owned(),
                    generation,
                    host,
                    port,
                    rx,
                ));
                self.sockets.insert(
                    uid.to_owned(),
                    Socket {
                        generation,
                        write,
                        task,
                    },
                );
            }
            _ => bail!("unknown network event"),
        }
        Ok(None)
    }
    pub async fn next(current: &mut Option<Box<Self>>) -> Value {
        let Some(this) = current else {
            return std::future::pending().await;
        };
        loop {
            let Some(packet) = this.rx.recv().await else {
                unreachable!("sender held by the connection")
            };
            let Some(socket) = this.sockets.get(&packet.uid) else {
                continue;
            };
            if socket.generation != packet.generation {
                continue;
            }
            if matches!(packet.method, "socksEnd" | "socksError" | "socksFailed") {
                this.sockets.remove(&packet.uid);
            }
            return command(&this.guid, packet.method, packet.params);
        }
    }
}

/// One bounded reader and writer per active request. The two directions
/// progress independently, including an early response to a large upload.
async fn serve(
    tx: mpsc::Sender<Packet>,
    uid: String,
    generation: Uuid,
    host: String,
    port: u16,
    mut input: mpsc::Receiver<Vec<u8>>,
) {
    let send = |method, params| {
        tx.send(Packet {
            uid: uid.clone(),
            generation,
            method,
            params,
        })
    };
    let socket = match timeout(
        Duration::from_secs(15),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(socket)) => socket,
        failure => {
            let code = match failure {
                Err(_) => "ETIMEDOUT",
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
                _ => "EHOSTUNREACH",
            };
            let _ = send("socksFailed", json!({"uid":uid,"errorCode":code})).await;
            return;
        }
    };
    let result = async {
        let local = socket.local_addr()?;
        send(
            "socksConnected",
            json!({"uid":uid,"host":local.ip().to_string(),"port":local.port()}),
        )
        .await?;
        let (mut reader, mut writer) = socket.into_split();
        let read = async {
            let mut bytes = vec![0; 32 << 10];
            loop {
                let n = reader.read(&mut bytes).await?;
                if n == 0 {
                    return Ok::<(), anyhow::Error>(());
                }
                send(
                    "socksData",
                    json!({"uid":uid,"data":STANDARD.encode(&bytes[..n])}),
                )
                .await?;
            }
        };
        let write = async {
            while let Some(data) = input.recv().await {
                writer.write_all(&data).await?;
            }
            Ok(())
        };
        tokio::select! {result=read=>result,result=write=>result}
    }
    .await;
    if result.is_ok() {
        let _ = send("socksEnd", json!({"uid":uid})).await;
    } else {
        let _ = send("socksError", json!({"uid":uid,"error":"socket I/O failed"})).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn patterns_keep_ports_addresses_and_domain_names_separate() -> Result<()> {
        let rules = Rules::parse("<loopback>:3000,.dev.test:81,api*.test,10.0.0.1,[::1]:443")?;
        assert!(rules.permits("localhost", 3000));
        assert!(rules.permits("app.localhost", 3000));
        assert!(rules.permits("127.0.0.1", 3000));
        assert!(!rules.permits("localhost", 443));
        assert!(!rules.permits("badlocalhost", 3000));
        assert!(rules.permits("::1", 443));
        assert!(rules.permits("10.0.0.1", 82));
        assert!(rules.permits("a.dev.test", 81));
        assert!(!rules.permits("dev.test", 81));
        assert!(rules.permits("api1.test", 80));
        assert!(!Rules::parse("127.*")?.permits("127.0.0.1", 3000));
        for invalid in ["", ",*", "a,", "a:0", "[a]", "https://x", "a:65536", "a\n"] {
            assert!(Rules::parse(invalid).is_err(), "{invalid:?}");
        }
        Ok(())
    }

    // Use identical object and socket names on two transports. A peer
    // cannot select the other connection's grant or receive its bytes.
    #[tokio::test]
    async fn streams_belong_to_the_negotiated_object_until_disconnect() -> Result<()> {
        fn connection(port: u16) -> Result<Box<Forward>> {
            let mut state = State::default();
            let rules = || Rules::parse(&format!("127.0.0.1:{port}"));
            state.event(json!({"guid":"","method":"__create__","params":{
                "guid":"pw","type":"Playwright","initializer":{"socksSupport":{"guid":"s"}}}}))?;
            let id = state.object("pw", "Playwright")?.id.clone();
            assert!(Forward::new(&state, &id, rules()?).is_err());
            state.event(json!({"guid":"pw","method":"__create__","params":{
                "guid":"s","type":"SocksSupport","initializer":{}}}))?;
            Ok(Box::new(Forward::new(&state, &id, rules()?)?))
        }
        timeout(Duration::from_secs(5), async {
            let a = TcpListener::bind("127.0.0.1:0").await?;
            let b = TcpListener::bind("127.0.0.1:0").await?;
            let request = |port| {
                json!({"guid":"s","method":"socksRequested",
                "params":{"uid":"same","host":"127.0.0.1","port":port}})
            };
            let mut left = connection(a.local_addr()?.port())?;
            let mut right = connection(b.local_addr()?.port())?;
            let denied = left.incoming(&request(b.local_addr()?.port()))?.unwrap();
            assert_eq!(denied["params"]["errorCode"], "ERULESET");
            left.incoming(&request(a.local_addr()?.port()))?;
            right.incoming(&request(b.local_addr()?.port()))?;
            let mut left = Some(left);
            let mut right = Some(right);
            let (mut first, _) = a.accept().await?;
            let (mut second, _) = b.accept().await?;
            for channel in [&mut left, &mut right] {
                assert_eq!(Forward::next(channel).await["method"], "socksConnected");
            }
            left.as_mut()
                .unwrap()
                .incoming(&json!({"guid":"s","method":"socksClosed",
                "params":{"uid":"same"}}))?;
            assert_eq!(first.read(&mut [0]).await?, 0);
            right
                .as_mut()
                .unwrap()
                .incoming(&json!({"guid":"s","method":"socksData",
                "params":{"uid":"same","data":"YQ=="}}))?;
            assert_eq!(second.read_u8().await?, b'a');
            second.write_all(b"b").await?;
            let packet = Forward::next(&mut right).await;
            assert_eq!(packet["params"], json!({"uid":"same","data":"Yg=="}));
            drop(right);
            assert_eq!(second.read(&mut [0]).await?, 0);
            Ok(())
        })
        .await?
    }
}
