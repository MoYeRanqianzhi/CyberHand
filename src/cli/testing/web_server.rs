//! Development servers belong to the test invocation, never to an
//! interpreter. A reused endpoint has no process handle and cannot be
//! signalled by cleanup, even if a later server fails during startup.
use super::{
    config::{self, Options},
    reporter::{self, Stream},
};
use crate::agent::{CommandGroup, service_command};
use anyhow::{Context, Result, bail, ensure};
use regex::{Regex, RegexBuilder};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::TcpStream,
    process::Child,
    sync::mpsc,
    task::JoinSet,
    time::{Instant, timeout_at},
};

pub(super) type Environment = BTreeMap<String, String>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    command: String,
    cwd: Option<PathBuf>,
    port: Option<u16>,
    url: Option<String>,
    name: Option<String>,
    timeout: Option<u32>,
    graceful_shutdown: Option<Shutdown>,
    #[serde(default)]
    env: Environment,
    #[serde(default)]
    reuse_existing_server: bool,
    #[serde(rename = "ignoreHTTPSErrors", default)]
    ignore_https_errors: bool,
    stdout: Option<Output>,
    stderr: Option<Output>,
    #[serde(default)]
    wait: Wait,
}

#[derive(Deserialize, Default)]
struct Wait {
    stdout: Option<Value>,
    stderr: Option<Value>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Output {
    Pipe,
    Ignore,
}

#[derive(Deserialize, Clone, Copy)]
struct Shutdown {
    signal: Signal,
    #[serde(default)]
    timeout: u32,
}

#[derive(Deserialize, Clone, Copy)]
enum Signal {
    #[serde(rename = "SIGINT")]
    Interrupt,
    #[serde(rename = "SIGTERM")]
    Terminate,
}

pub(super) struct Spec {
    config: Config,
    endpoint: Option<Endpoint>,
    stdout: Option<Regex>,
    stderr: Option<Regex>,
}

fn pattern(value: Option<&Value>) -> Result<Option<Regex>> {
    let Some(value) = value else { return Ok(None) };
    let source = value
        .as_str()
        .or_else(|| value["$regex"].as_str())
        .context("expected a webServer.wait regular expression")?;
    let flags = value["flags"].as_str().unwrap_or_default();
    ensure!(
        flags.chars().all(|f| "gimsu".contains(f)),
        "unsupported webServer.wait flags"
    );
    Ok(Some(
        RegexBuilder::new(source)
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .size_limit(1 << 20)
            .build()?,
    ))
}

/// Preserve the singleton syntax for the legacy baseURL default. An
/// array with one element deliberately has different semantics.
pub(super) fn specs(input: &Value) -> Result<(Vec<Spec>, Option<String>)> {
    let items = match input {
        Value::Null => return Ok((vec![], None)),
        Value::Array(entries) => entries.as_slice(),
        _ => std::slice::from_ref(input),
    };
    ensure!(
        items.len() <= 16,
        "at most 16 web servers per configuration"
    );
    let mut result = vec![];
    let mut base = None;
    for item in items {
        let config: Config =
            serde_json::from_value(item.clone()).context("invalid webServer configuration")?;
        ensure!(
            !config.command.trim().is_empty() && !config.command.contains('\0'),
            "expected nonempty webServer.command"
        );
        // Windows closes the process job at teardown. There is no
        // equivalent SIGINT or SIGTERM delivery to a background job.
        #[cfg(windows)]
        if let Some(Shutdown { signal, timeout }) = config.graceful_shutdown {
            let _ = (signal, timeout);
        }
        if let Some(cwd) = &config.cwd {
            config::relative(cwd)?;
        }
        if let Some(name) = &config.name {
            ensure!(
                !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
                "invalid webServer.name"
            );
        }
        for (key, value) in &config.env {
            ensure!(
                !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
                "invalid webServer.env"
            );
        }
        let endpoint = match (&config.url, config.port) {
            (Some(_), Some(_)) => bail!("choose either webServer.url or webServer.port"),
            (_, Some(port)) => {
                ensure!(port != 0, "invalid webServer.port");
                if !input.is_array() {
                    base = Some(format!("http://localhost:{port}"));
                }
                Some(Endpoint::Port(port))
            }
            (Some(url), None) => {
                let url = Url::parse(url).context("invalid webServer.url")?;
                ensure!(
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty()
                        && url.password().is_none(),
                    "expected an HTTP(S) webServer.url without credentials"
                );
                Some(Endpoint::Url(url))
            }
            _ => None,
        };
        result.push(Spec {
            endpoint,
            stdout: pattern(config.wait.stdout.as_ref())?,
            stderr: pattern(config.wait.stderr.as_ref())?,
            config,
        });
    }
    Ok((result, base))
}

enum Endpoint {
    Port(u16),
    Url(Url),
}

impl Endpoint {
    // A bare port tests both loopback families. An HTTP target must
    // actually answer, including redirects and the common index fallback.
    async fn ready(&self, client: Option<&Client>) -> bool {
        match self {
            Self::Port(port) => {
                TcpStream::connect(("127.0.0.1", *port)).await.is_ok()
                    || TcpStream::connect(("::1", *port)).await.is_ok()
            }
            Self::Url(url) => {
                let request = |url: Url| async move {
                    client
                        .unwrap()
                        .get(url)
                        .send()
                        .await
                        .ok()
                        .map(|r| r.status().as_u16())
                };
                let mut status = request(url.clone()).await;
                if status == Some(404) && url.path() == "/" {
                    let mut index = url.clone();
                    index.set_path("/index.html");
                    status = request(index).await;
                }
                matches!(status, Some(200..=403))
            }
        }
    }
}

impl Spec {
    fn label(&self) -> &str {
        self.config.name.as_deref().unwrap_or("WebServer")
    }

    async fn launch(
        &self,
        options: &Options,
        stream: &Stream,
    ) -> Result<Option<(Owned, Environment)>> {
        let cfg = &self.config;
        let http = if matches!(self.endpoint, Some(Endpoint::Url(_))) {
            Some(
                Client::builder()
                    .no_proxy()
                    .danger_accept_invalid_certs(cfg.ignore_https_errors)
                    .connect_timeout(Duration::from_secs(1))
                    .timeout(Duration::from_secs(3))
                    .build()?,
            )
        } else {
            None
        };
        if let Some(target) = &self.endpoint
            && target.ready(http.as_ref()).await
        {
            ensure!(
                cfg.reuse_existing_server,
                "webServer endpoint already in use. Set reuseExistingServer to reuse it"
            );
            return Ok(None);
        }
        // Both the command and environment can execute arbitrary host
        // code. Only a direct CLI flag grants this to a trusted project.
        ensure!(
            options.allow_web_server,
            "webServer needs --allow-web-server to run commands from a trusted configuration"
        );
        let cwd = options
            .root
            .join(cfg.cwd.as_deref().unwrap_or(Path::new(".")))
            .canonicalize()?;
        ensure!(
            cwd.is_dir() && cwd.starts_with(&options.root),
            "webServer.cwd outside configuration directory"
        );
        let mut command = service_command(&cfg.command)?;
        for (name, value) in [
            ("BROWSER", "none"),
            ("FORCE_COLOR", "1"),
            ("DEBUG_COLORS", "1"),
        ] {
            if std::env::var_os(name).is_none() {
                command.env(name, value);
            }
        }
        command
            .current_dir(cwd)
            .envs(&cfg.env)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().context("could not start webServer")?;
        let group = CommandGroup::attach(&child)?;
        let (send, mut recv) = mpsc::channel(2);
        let mut pipes = JoinSet::new();
        let watch = |name, mode, pattern| Pipe {
            label: self.label().to_owned(),
            name,
            print: matches!(mode, Output::Pipe) && !options.quiet,
            forward: if matches!(mode, Output::Pipe) {
                stream.clone()
            } else {
                None
            },
            pattern,
            ready: send.clone(),
        };
        pipes.spawn(
            watch(
                "stdout",
                cfg.stdout.unwrap_or(Output::Ignore),
                self.stdout.clone(),
            )
            .read(child.stdout.take().unwrap()),
        );
        pipes.spawn(
            watch(
                "stderr",
                cfg.stderr.unwrap_or(Output::Pipe),
                self.stderr.clone(),
            )
            .read(child.stderr.take().unwrap()),
        );
        drop(send);
        let mut server = Owned {
            group: Some(group),
            child,
            pipes,
            #[cfg(unix)]
            shutdown: cfg.graceful_shutdown,
        };
        let wait_output = self.stdout.is_some() || self.stderr.is_some();
        if !wait_output && self.endpoint.is_none() {
            return Ok(Some((server, Environment::new())));
        }
        let check = async {
            let Some(target) = &self.endpoint else {
                return std::future::pending().await;
            };
            let mut delay = 50;
            loop {
                if target.ready(http.as_ref()).await {
                    return Environment::new();
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                delay = (delay * 2).min(1000);
            }
        };
        let captures = tokio::select! {
            biased;
            status=server.child.wait()=>{
                let status=status?;
                // A reaped Unix process ID must never be signalled again.
                server.group.take().unwrap().finished();
                bail!("webServer exited before readiness ({status})")
            }
            Some(values)=recv.recv(),if wait_output=>values,
            empty=check=>empty,
        };
        Ok(Some((server, captures)))
    }
}

struct Pipe {
    label: String,
    name: &'static str,
    print: bool,
    forward: Stream,
    pattern: Option<Regex>,
    ready: mpsc::Sender<Environment>,
}

impl Pipe {
    // Drain even ignored output. Readiness text may be split across
    // writes and contain color sequences or lack a trailing newline.
    async fn read(mut self, mut reader: impl AsyncRead + Unpin) {
        let ansi = Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap();
        let mut buffer = [0; 8192];
        let mut history = String::new();
        let mut forwarded = 0usize;
        while let Ok(n) = reader.read(&mut buffer).await {
            if n == 0 {
                break;
            }
            if self.pattern.is_some() && self.ready.is_closed() {
                self.pattern = None;
                history = String::new();
            }
            if self.pattern.is_none()
                && (forwarded >= 1 << 20 || !self.print && self.forward.is_none())
            {
                continue;
            }
            let text = String::from_utf8_lossy(&buffer[..n]);
            if let Some(pattern) = &self.pattern {
                history.push_str(&text);
                if history.len() > 128 << 10 {
                    let excess = history.ceil_char_boundary(history.len() - (128 << 10));
                    history.drain(..excess);
                }
                let clean = ansi.replace_all(&history, "");
                if let Some(captures) = pattern.captures(&clean) {
                    let values = pattern
                        .capture_names()
                        .flatten()
                        .filter_map(|key| {
                            captures
                                .name(key)
                                .map(|value| (key.to_uppercase(), value.as_str().to_owned()))
                        })
                        .collect();
                    let _ = self.ready.try_send(values);
                    self.pattern = None;
                }
            }
            if forwarded < 1 << 20 {
                forwarded += n;
                if self.print {
                    reporter::print_log(&self.label, &text)
                }
                if let Some(tx) = &self.forward {
                    let _ = tx
                        .send(json!({"event":"server","stream":self.name,
                        "text":format!("[{}] {}",self.label,text)}))
                        .await;
                }
            }
        }
    }
}

// Field order matters on cancellation. End the job/group before the
// child guard can reap the leader, then release both pipe readers.
struct Owned {
    group: Option<CommandGroup>,
    child: Child,
    pipes: JoinSet<()>,
    #[cfg(unix)]
    shutdown: Option<Shutdown>,
}

impl Owned {
    async fn stop(mut self) {
        #[cfg(unix)]
        if let Some(settings) = self.shutdown
            && let Some(pid) = self.child.id()
        {
            let signal = match settings.signal {
                Signal::Interrupt => libc::SIGINT,
                Signal::Terminate => libc::SIGTERM,
            };
            // The group is private and the unreaped leader pins its ID.
            unsafe { libc::killpg(pid as libc::pid_t, signal) };
            let exited = if settings.timeout == 0 {
                self.child.wait().await.is_ok()
            } else {
                matches!(
                    tokio::time::timeout(
                        Duration::from_millis(settings.timeout.into()),
                        self.child.wait()
                    )
                    .await,
                    Ok(Ok(_))
                )
            };
            if exited {
                self.group.take().unwrap().finished()
            }
        }
        drop(self.group.take());
        let _ = self.child.wait().await;
        // Both pipes should now reach EOF. Do not let a detached process
        // with an inherited pipe keep an invocation alive indefinitely.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while self.pipes.join_next().await.is_some() {}
        })
        .await;
    }
}

#[derive(Default)]
pub(super) struct Servers(Vec<Owned>);

impl Servers {
    pub async fn start(
        &mut self,
        specs: &[Spec],
        options: &Options,
        limit: Option<Instant>,
        stream: &Stream,
    ) -> Result<()> {
        for spec in specs {
            let ms = spec.config.timeout.filter(|n| *n != 0).unwrap_or(60_000);
            let mut end = Instant::now() + Duration::from_millis(ms.into());
            if let Some(limit) = limit {
                end = end.min(limit)
            }
            ensure!(end > Instant::now(), "webServer startup timed out");
            let launched = timeout_at(end, Box::pin(spec.launch(options, stream)))
                .await
                .with_context(|| format!("{} readiness timed out", spec.label()))?
                .with_context(|| format!("starting {}", spec.label()))?;
            if let Some((server, captures)) = launched {
                self.0.push(server);
                // Never mutate the process environment. Captures belong
                // to this invocation and cannot alter a later shell.
                options.environment.borrow_mut().extend(captures);
            }
        }
        Ok(())
    }

    pub async fn stop(mut self) {
        while let Some(server) = self.0.pop() {
            server.stop().await;
        }
    }
}
