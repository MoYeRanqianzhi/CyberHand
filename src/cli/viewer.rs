//! A loopback listener for one disposable viewer. A random path scopes
//! assets to this instance. State changes additionally require a matching
//! origin. Browser, listener and pending requests end together.
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{Browser, Engine, Launch};
use futures_util::{StreamExt, stream::FuturesUnordered};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    convert::Infallible,
    fs::{self, File},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

pub(super) fn regular(path: &Path) -> Result<File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular file"
    );
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a regular file");
    Ok(file)
}

pub(super) fn read_limited(mut input: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "resource exceeds size limit");
    Ok(bytes)
}

// Selected files stay private to a controller and working directory.
pub(super) struct Selection(PathBuf, &'static str);
impl Selection {
    pub fn new(
        home: &Path,
        owner: &crate::browser::Controller,
        kind: &'static str,
    ) -> Result<Self> {
        let root = std::env::current_dir()?.canonicalize()?;
        let key = Sha256::digest(
            [
                owner.storage_key().as_bytes(),
                root.as_os_str().as_encoded_bytes(),
            ]
            .concat(),
        );
        Ok(Self(home.join(kind).join(format!("{key:x}.json")), kind))
    }
    pub fn read(&self) -> Result<Option<PathBuf>> {
        if !self.0.try_exists()? {
            return Ok(None);
        }
        let data: Value = serde_json::from_slice(&read_limited(regular(&self.0)?, 128 << 10)?)?;
        ensure!(data["type"] == self.1, "unrecognized viewer selection");
        match &data["file"] {
            Value::Null => Ok(None),
            Value::String(path) => Ok(Some(PathBuf::from(path))),
            _ => bail!("invalid viewer selection"),
        }
    }
    pub fn save(&self, path: Option<&Path>) -> Result<()> {
        let dir = self.0.parent().unwrap();
        if self.read()?.is_none() && path.is_none() {
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "unexpected viewer selection directory"
        );
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        let data = json!({"type":self.1,"file":path});
        staged.write_all(&serde_json::to_vec(&data)?)?;
        staged.persist(&self.0)?;
        Ok(())
    }
}

fn engine(name: &str) -> std::result::Result<Engine, String> {
    match name {
        "chromium" | "cr" => Ok(Engine::Chromium),
        "firefox" | "ff" => Ok(Engine::Firefox),
        "webkit" | "wk" => Ok(Engine::WebKit),
        _ => Err("expected chromium, firefox or webkit".into()),
    }
}

#[derive(clap::Args, Default, Clone)]
pub(super) struct Window {
    /// Browser engine for the isolated window. Accepts cr, ff and wk.
    #[arg(short='b',long,default_value="chromium",value_parser=engine)]
    pub browser: Engine,
    /// Explicit target browser executable, independent of project settings.
    #[arg(long)]
    pub executable: Option<PathBuf>,
    /// Serve on a loopback address only.
    #[arg(long)]
    pub host: Option<String>,
    /// Bind this port or choose a free port with 0.
    #[arg(short = 'p', long)]
    pub port: Option<u16>,
    /// Print the private viewer URL without opening a window.
    #[arg(long)]
    pub no_open: bool,
    /// Automatically close the viewer after this many milliseconds.
    #[arg(long, default_value_t = 0)]
    pub timeout: u64,
}

impl Window {
    pub fn launch(&self, headed: bool) -> Result<Launch> {
        Ok(Launch {
            browser: self.browser,
            executable: self
                .executable
                .as_deref()
                .map(std::path::absolute)
                .transpose()?,
            headed,
            ..Default::default()
        })
    }

    pub async fn serve(self, site: &impl Site) -> Result<Value> {
        let ip = match self.host.as_deref() {
            None | Some("localhost") => IpAddr::V4(Ipv4Addr::LOCALHOST),
            Some(host) => host
                .parse()
                .context("expected a loopback IP or localhost")?,
        };
        ensure!(ip.is_loopback(), "the viewer only listens on loopback");
        let listener = TcpListener::bind((ip, self.port.unwrap_or(0))).await?;
        let host = listener.local_addr()?.to_string();
        let prefix = format!("/{}/", Uuid::new_v4().simple());
        let url = format!("http://{host}{prefix}");
        let server = Server { site, host, prefix };
        let window = if self.no_open {
            None
        } else {
            Some(
                Box::pin(Browser::launch(self.launch(true)?))
                    .await
                    .context("opening viewer, use --no-open to print a private URL")?,
            )
        };
        // Print a single machine-readable receipt for programmatic clients.
        // The bearer URL never appears in a test report or a project file.
        if window.is_none() {
            let mut output = std::io::stdout().lock();
            writeln!(output, "{}", json!({"url":url}))?;
            output.flush()?;
        }
        let result = {
            let viewing = async {
                if let Some(browser) = &window {
                    let page = browser.page(None)?;
                    timeout(Duration::from_secs(30), page.goto(&url)).await??;
                    page.wait_closed().await;
                } else {
                    std::future::pending::<()>().await;
                }
                Ok::<_, anyhow::Error>(())
            };
            tokio::select! {
                result=Box::pin(viewing)=>result,
                result=Box::pin(server.run(listener))=>result,
                result=Box::pin(site.background())=>result,
                _=tokio::time::sleep(Duration::from_millis(self.timeout)),if self.timeout>0=>Ok(()),
            }
        };
        if let Some(browser) = window {
            let _ = Box::pin(browser.close()).await;
        }
        result?;
        Ok(if self.no_open {
            Value::Null
        } else {
            json!({"closed":true})
        })
    }
}

pub(super) const HTML: &str = "text/html; charset=utf-8";
pub(super) const TEXT: &str = "text/plain; charset=utf-8";
pub(super) struct Asset {
    pub mime: &'static str,
    pub bytes: Bytes,
}
impl Asset {
    pub fn new(mime: &'static str, body: impl Into<Bytes>) -> Self {
        Self {
            mime,
            bytes: body.into(),
        }
    }
    /// Never accept an attachment's claimed type as the response type.
    /// Standalone documents and vector markup stay download-only.
    pub fn image(body: impl Into<Bytes>) -> Result<Self> {
        let bytes = body.into();
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            bail!("invalid preview image")
        };
        Ok(Self::new(mime, bytes))
    }
    pub fn json(value: &Value) -> Result<Self> {
        Ok(Self::new("application/json", serde_json::to_vec(value)?))
    }
}

pub(super) trait Site {
    fn get(&self, path: &str) -> Result<Option<Asset>>;
    async fn post(&self, _path: &str, _data: Bytes) -> Result<Option<Asset>> {
        Ok(None)
    }
    // A viewer may also receive host input (e.g. a trace stream). Keep
    // that work in the lifetime of its listener and isolated browser.
    async fn background(&self) -> Result<()> {
        std::future::pending().await
    }
    fn max_body(&self, _path: &str) -> usize {
        64 << 10
    }
    fn policy(&self) -> &'static str {
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-src 'self' blob:; font-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    }
}

struct Server<'a, S> {
    site: &'a S,
    host: String,
    prefix: String,
}
type Reply = Response<Full<Bytes>>;
impl<S: Site> Server<'_, S> {
    async fn run(&self, listener: TcpListener) -> Result<()> {
        let mut clients = FuturesUnordered::new();
        loop {
            tokio::select! {
                socket=listener.accept(),if clients.len()<16=>{
                    let (socket,_)=socket?;
                    clients.push(Box::pin(self.connection(socket)));
                }
                Some(finished)=clients.next(),if !clients.is_empty()=>{
                    if finished{return Ok(())}
                }
            }
        }
    }
    async fn connection(&self, socket: TcpStream) -> bool {
        let finished = Cell::new(false);
        let service = service_fn(|request| async {
            let response = match self.request(request, &finished).await {
                Ok(reply) => reply,
                Err(error) => {
                    self.response(StatusCode::BAD_REQUEST, Asset::new(TEXT, error.to_string()))
                }
            };
            Ok::<_, Infallible>(response)
        });
        let _ = timeout(
            Duration::from_secs(40),
            http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(16384)
                .serve_connection(TokioIo::new(socket), service),
        )
        .await;
        finished.get()
    }
    fn response(&self, code: StatusCode, asset: Asset) -> Reply {
        let mut builder = Response::builder()
            .status(code)
            .header(header::CONTENT_TYPE, asset.mime)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::REFERRER_POLICY, "no-referrer")
            .header(header::X_FRAME_OPTIONS, "DENY")
            .header(header::CONTENT_SECURITY_POLICY, self.site.policy())
            .header("cross-origin-resource-policy", "same-origin")
            .header("cross-origin-opener-policy", "same-origin");
        if asset.mime == "application/octet-stream" {
            builder = builder.header(header::CONTENT_DISPOSITION, "attachment")
        }
        builder.body(Full::new(asset.bytes)).unwrap()
    }
    async fn request(&self, request: Request<Incoming>, finished: &Cell<bool>) -> Result<Reply> {
        let forbidden = || self.response(StatusCode::FORBIDDEN, Asset::new(TEXT, "Forbidden"));
        let Some(path) = request.uri().path().strip_prefix(&self.prefix) else {
            return Ok(forbidden());
        };
        if request.uri().authority().is_some()
            || request
                .headers()
                .get(header::HOST)
                .is_none_or(|v| v != self.host.as_str())
            || path.starts_with('/')
            || path.contains(['\\', ':', '%'])
            || path.split('/').any(|p| p == "." || p == "..")
        {
            return Ok(forbidden());
        }
        let asset = match *request.method() {
            Method::GET => self.site.get(path)?,
            Method::POST => {
                if request
                    .headers()
                    .get(header::ORIGIN)
                    .is_none_or(|v| v != format!("http://{}", self.host).as_str())
                {
                    return Ok(forbidden());
                }
                let path = path.to_owned();
                let limit = self.site.max_body(&path);
                let Ok(data) = Limited::new(request.into_body(), limit).collect().await else {
                    return Ok(self.response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        Asset::new(TEXT, "Request too large"),
                    ));
                };
                if path == "close" {
                    finished.set(true);
                    Some(Asset::json(&json!({"closed":true}))?)
                } else {
                    self.site.post(&path, data.to_bytes()).await?
                }
            }
            _ => return Ok(forbidden()),
        };
        Ok(if let Some(asset) = asset {
            self.response(StatusCode::OK, asset)
        } else {
            self.response(StatusCode::NOT_FOUND, Asset::new(TEXT, "Not found"))
        })
    }
}
