//! A trace viewer owns a single versioned recording. An open tab may be
//! looking at a previous recording while stdin, file selection or a live
//! writer replaces it. Never resolve old row numbers against the new one.
use super::super::viewer::{Asset, HTML, Site, TEXT, Window};
use super::{Model, PHASES, Source, content, nth, phases, request, snapshot};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::trace_source_entries;
use hyper::body::Bytes;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    io::{BufRead, Read},
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tokio::sync::{mpsc, watch};

#[derive(clap::Args)]
pub(in crate::cli) struct Show {
    /// Local ZIP, live .trace log, or HTTP(S) archive. Omit to choose a file.
    trace: Option<String>,
    /// Read one trace path or URL per line. EOF closes the viewer.
    #[arg(long)]
    stdin: bool,
    #[command(flatten)]
    window: Window,
}
const UPLOAD: usize = 128 << 20;
const SCRIPT: &str = "text/javascript; charset=utf-8";
const BINARY: &str = "application/octet-stream";

struct Recording {
    label: String,
    source: Source,
    model: Model,
    // Only the host can select a live file. A ZIP uploaded by a browser
    // has no local path, even if it contains plausible path metadata.
    live: Option<Live>,
}
struct Live {
    path: PathBuf,
    stamp: [Option<(SystemTime, u64)>; 3],
}

fn stamp(path: &std::path::Path) -> [Option<(SystemTime, u64)>; 3] {
    ["trace", "network", "stacks"].map(|suffix| {
        let info = path.with_extension(suffix).symlink_metadata().ok()?;
        Some((info.modified().ok()?, info.len()))
    })
}
impl Recording {
    fn open(label: String, mut source: Source, live: Option<Live>) -> Result<Self> {
        let model = Model::load(&mut source)?;
        Ok(Self {
            label,
            source,
            model,
            live,
        })
    }
    fn local(path: PathBuf) -> Result<Self> {
        let label = path
            .file_name()
            .context("missing trace filename")?
            .to_string_lossy()
            .into_owned();
        let source = Source::local(&path)?;
        let live = matches!(source, Source::Live { .. }).then(|| Live {
            stamp: stamp(&path),
            path,
        });
        Self::open(label, source, live)
    }
    async fn load(input: &str) -> Result<Self> {
        if !input.starts_with("https://") && !input.starts_with("http://") {
            return Self::local(std::path::absolute(input)?);
        }
        // URL fetching is confined to the command line and stdin. Neither
        // trace contents nor the web UI can request a host-side fetch.
        let url = reqwest::Url::parse(input)?;
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "unexpected trace URL credentials"
        );
        let label = url
            .path_segments()
            .and_then(|mut p| p.next_back())
            .filter(|s| !s.is_empty())
            .unwrap_or("trace.zip")
            .to_owned();
        let mut response = reqwest::Client::builder()
            .timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()?
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?
            .error_for_status()
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.content_length().is_none_or(|n| n <= UPLOAD as u64),
            "remote trace exceeds 128 MiB"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            ensure!(
                bytes.len() + chunk.len() <= UPLOAD,
                "remote trace exceeds 128 MiB"
            );
            bytes.extend_from_slice(&chunk)
        }
        Self::open(label, Source::bytes(bytes.into())?, None)
    }

    fn overview(&self, version: u64) -> Result<Asset> {
        let m = &self.model;
        Asset::json(
            &json!({"label":self.label,"version":version,"live":self.live.is_some(),"summary":m.summary(),
            "actions":m.actions.iter().map(|a|m.brief(a)).collect::<Vec<_>>(),
            "contexts":m.contexts.iter().map(|c|json!({"scope":c["scope"],"title":c["title"],"browser":c["browserName"],"origin":c["origin"],"viewport":c["options"]["viewport"]})).collect::<Vec<_>>(),
            "coverage":m.coverage}),
        )
    }

    fn asset(&mut self, path: &str) -> Result<Option<Asset>> {
        let model = &self.model;
        let source = &mut self.source;
        let parts = path.split('/').collect::<Vec<_>>();
        let response = match parts.as_slice() {
            ["console"] => Asset::json(&json!(model.console))?,
            ["errors"] => Asset::json(&json!(model.errors))?,
            ["requests"] => Asset::json(&Value::Array(model.network().collect()))?,
            ["attachments"] => Asset::json(&Value::Array(model.attachments()))?,
            ["request", id] => Asset::json(&request(source, nth(&model.requests, id.parse()?)?))?,
            ["attachment", id] => Asset::new(
                BINARY,
                content(source, nth(&model.attachments, id.parse()?)?)?,
            ),
            ["body", id, kind @ ("request" | "response")] => {
                let row = nth(&model.requests, id.parse()?)?;
                let data = if *kind == "response" {
                    &row["response"]["content"]
                } else {
                    &row["request"]["postData"]
                };
                Asset::new(BINARY, content(source, data)?)
            }
            ["source", id, frame] => {
                let action = model.action(id)?;
                let stack = action["stack"].as_array().context("no stack")?;
                let file = nth(stack, frame.parse()?)?["file"]
                    .as_str()
                    .context("no source path")?;
                let bytes = trace_source_entries(file)
                    .find_map(|key| source.resource_limited(&key, 8 << 20).ok())
                    .context("source was not included in this trace")?;
                Asset::new(TEXT, bytes)
            }
            ["action", id] => {
                let row = model.action(id)?;
                let mut data = model.detail(row);
                let frames = phases(&model.frames, row, None);
                let first = frames.first().copied().unwrap_or(&Value::Null);
                data["viewport"] = first["viewport"].clone();
                data["frameUrl"] = first["frameUrl"].clone();
                data["ariaPhases"] = json!(
                    phases(&model.aria, row, None)
                        .iter()
                        .map(|v| &v["phase"])
                        .collect::<Vec<_>>()
                );
                data["screenPhases"] = json!(
                    phases(&model.images, row, None)
                        .iter()
                        .map(|v| &v["phase"])
                        .collect::<Vec<_>>()
                );
                Asset::json(&data)?
            }
            [mode, id, phase] if PHASES.contains(phase) => {
                let row = model.action(id)?;
                match *mode {
                    "dom" => {
                        let frame = phases(&model.frames, row, Some(phase))
                            .first()
                            .copied()
                            .context("no DOM in this phase")?;
                        // Use text/plain even for reconstructed markup. The
                        // viewer renders it only in a scriptless sandbox.
                        Asset::new(TEXT, snapshot::render(model, source, frame)?)
                    }
                    "aria" => Asset::json(
                        &snapshot::recorded(source, model, row, Some(phase))?
                            .context("no accessibility snapshot in this phase")?,
                    )?,
                    "image" => {
                        let file = model.image(row, Some(phase))?;
                        let bytes = content(source, file)?;
                        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                            "image/png"
                        } else {
                            ensure!(
                                bytes.starts_with(b"\xff\xd8\xff"),
                                "invalid trace screenshot"
                            );
                            "image/jpeg"
                        };
                        Asset::new(mime, bytes)
                    }
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(response))
    }
}

pub(in crate::cli) struct Viewer {
    current: RefCell<Option<Recording>>,
    version: watch::Sender<u64>,
    error: RefCell<Option<String>>,
    stdin: bool,
}
impl Viewer {
    pub(in crate::cli) fn from_archive(bytes: Bytes) -> Result<Self> {
        let recording = Recording::open("Test trace".into(), Source::bytes(bytes)?, None)?;
        Ok(Self {
            current: RefCell::new(Some(recording)),
            version: watch::channel(1).0,
            error: RefCell::new(None),
            stdin: false,
        })
    }
    fn replace(&self, result: Result<Recording>) {
        match result {
            Ok(data) => {
                self.current.replace(Some(data));
                self.error.take();
            }
            Err(error) => {
                self.error.replace(Some(error.to_string()));
            }
        }
        self.version.send_modify(|value| *value += 1);
    }
    fn status(&self) -> Result<Asset> {
        Asset::json(
            &json!({"version":*self.version.borrow(),"error":*self.error.borrow(),"loaded":self.current.borrow().is_some()}),
        )
    }
    fn refresh(&self) {
        let file = {
            let state = self.current.borrow();
            let Some(live) = state.as_ref().and_then(|r| r.live.as_ref()) else {
                return;
            };
            (stamp(&live.path) != live.stamp).then(|| live.path.clone())
        };
        // A file may be between a rename and the next complete event.
        // Preserve the last readable revision until the next observation.
        if let Some(file) = file
            && let Ok(data) = Recording::local(file)
        {
            self.replace(Ok(data))
        }
    }
}
impl Site for Viewer {
    fn get(&self, path: &str) -> Result<Option<Asset>> {
        let response = match path {
            "" | "index.html" => Asset::new(HTML, include_str!("show.html")),
            "viewer.js" => Asset::new(SCRIPT, include_str!("show.js")),
            "status" => self.status()?,
            _ => {
                let Some((version, route)) = path.split_once('/') else {
                    return Ok(None);
                };
                if version.parse::<u64>().ok() != Some(*self.version.borrow()) {
                    return Ok(None);
                }
                let mut state = self.current.borrow_mut();
                let Some(data) = state.as_mut() else {
                    return Ok(None);
                };
                if route == "overview" {
                    data.overview(*self.version.borrow())?
                } else {
                    return data.asset(route);
                }
            }
        };
        Ok(Some(response))
    }
    fn max_body(&self, path: &str) -> usize {
        if path == "open" { UPLOAD } else { 0 }
    }
    async fn post(&self, path: &str, data: Bytes) -> Result<Option<Asset>> {
        if path == "open" {
            let recording = Recording::open("Local archive".into(), Source::bytes(data)?, None)?;
            self.replace(Ok(recording))
        } else if let Some(last) = path.strip_prefix("watch/") {
            // Keep an idle viewer event-driven. A short poll interval is
            // only needed while a live writer is actually being followed.
            let mut subscriber = self.version.subscribe();
            if last.parse::<u64>()? == *subscriber.borrow_and_update() {
                let live = self
                    .current
                    .borrow()
                    .as_ref()
                    .is_some_and(|r| r.live.is_some());
                let delay = if live {
                    Duration::from_millis(850)
                } else {
                    Duration::from_secs(25)
                };
                if tokio::time::timeout(delay, subscriber.changed())
                    .await
                    .is_err()
                    && live
                {
                    self.refresh()
                }
            }
        } else {
            return Ok(None);
        }
        Ok(Some(self.status()?))
    }
    async fn background(&self) -> Result<()> {
        if !self.stdin {
            return std::future::pending().await;
        }
        // Avoid tying shutdown to a blocking read on Tokio's worker pool.
        // The input thread owns no browser state and only accepts lines
        // from the process that explicitly requested this interface.
        let (tx, mut rx) = mpsc::channel(4);
        std::thread::Builder::new()
            .name("trace-input".into())
            .spawn(move || {
                let mut input = std::io::stdin().lock();
                loop {
                    let mut line = String::new();
                    match input.by_ref().take(65537).read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(n) if n > 65536 => break,
                        Ok(_) => {
                            if tx.blocking_send(line).is_err() {
                                break;
                            }
                        }
                    }
                }
            })?;
        while let Some(line) = rx.recv().await {
            if !line.trim().is_empty() {
                self.replace(Recording::load(line.trim()).await)
            }
        }
        Ok(())
    }
}
impl Show {
    pub(in crate::cli) async fn execute(self) -> Result<Value> {
        let recording = match self.trace {
            Some(value) => Some(Recording::load(&value).await?),
            None => None,
        };
        let viewer = Viewer {
            current: RefCell::new(recording),
            stdin: self.stdin,
            version: watch::channel(1).0,
            error: RefCell::new(None),
        };
        self.window.serve(&viewer).await
    }
}
