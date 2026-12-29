//! Browser artifacts are created only in a directory chosen by the host.
//! A named export still goes through workspace authorization. No name,
//! extension or path supplied by a page becomes a host destination.
use super::{Controller, Gateway};
use crate::{agent::files, browser::command};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};
use uuid::Uuid;

#[derive(Clone, Copy, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Paths {
    Relative,
    Absolute,
}

#[derive(Default, clap::Args)]
pub(super) struct OutputOptions {
    /// Automatically save browser captures and downloads here. Does not grant workspace access.
    #[arg(long, requires = "browser", value_name = "DIRECTORY")]
    output_dir: Option<PathBuf>,
    /// Evict this conversation's oldest unmodified automatic files above this byte threshold.
    #[arg(long,requires="browser",value_name="BYTES",value_parser=clap::value_parser!(u64).range(1..))]
    output_max_size: Option<u64>,
    /// Display host artifact paths relative to the workspace or as absolute paths.
    #[arg(long, requires = "browser", value_enum)]
    file_paths: Option<Paths>,
    /// Record tool calls and results in a private Markdown log. It may contain sensitive page data.
    #[arg(long, requires = "browser")]
    save_session: bool,
}

impl OutputOptions {
    pub(super) fn configure(&mut self, file: &Value, base: &Path) -> Result<()> {
        use super::startup::setting;
        if self.output_dir.is_none() {
            self.output_dir = setting::<PathBuf>(file, "/outputDir")?.map(|p| base.join(p));
        }
        self.output_max_size = self.output_max_size.or(setting(file, "/outputMaxSize")?);
        ensure!(
            self.output_max_size != Some(0),
            "expected a positive output byte limit"
        );
        self.file_paths = self.file_paths.or(setting(file, "/filePaths")?);
        self.save_session |= setting::<bool>(file, "/saveSession")?.unwrap_or_default();
        Ok(())
    }
}

// Keep an independent ledger per conversation, even when several
// connections use the same host directory. Only file operations take
// this lock, on blocking workers, never while waiting on the browser.
#[derive(Default)]
struct Ledger {
    bytes: u64,
    files: VecDeque<Artifact>,
    log: Option<(PathBuf, File)>,
}
struct Artifact {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    hash: [u8; 32],
}
impl Artifact {
    fn stamp(path: &Path) -> Result<Self> {
        // The host file opener rejects hard links and reparse points.
        // Compare content as well as timestamps on coarse filesystems.
        let file = files::regular(path)?;
        let meta = file.metadata()?;
        let mut digest = Sha256::new();
        let size = io::copy(&mut file.take(meta.len().saturating_add(1)), &mut digest)?;
        ensure!(size == meta.len(), "browser artifact changed size");
        Ok(Self {
            path: path.to_owned(),
            size,
            modified: meta.modified()?,
            hash: digest.finalize().into(),
        })
    }
    fn unchanged(&self) -> bool {
        if !self.path.symlink_metadata().is_ok_and(|m| {
            m.is_file() && m.len() == self.size && m.modified().ok() == Some(self.modified)
        }) {
            return false;
        }
        Self::stamp(&self.path).is_ok_and(|now| {
            self.size == now.size && self.modified == now.modified && self.hash == now.hash
        })
    }
}

impl Ledger {
    fn retain(&mut self, path: &Path, cap: Option<u64>) -> Result<()> {
        let Some(cap) = cap else { return Ok(()) };
        let next = Artifact::stamp(path)?;
        // Publish the new file before retiring old ones. A single file
        // larger than the threshold remains available until the next
        // successful capture. Never enumerate the host directory.
        while self.bytes.saturating_add(next.size) > cap {
            let Some(previous) = self.files.front() else {
                break;
            };
            if previous
                .path
                .parent()
                .is_some_and(|dir| dir.canonicalize().is_ok_and(|live| live == dir))
                && previous.unchanged()
            {
                fs::remove_file(&previous.path)?;
            }
            self.bytes -= previous.size;
            self.files.pop_front();
        }
        if next.size != 0 {
            self.bytes += next.size;
            self.files.push_back(next);
        }
        Ok(())
    }
}

pub(super) struct Output {
    directory: Option<PathBuf>,
    relative: Option<PathBuf>,
    cap: Option<u64>,
    pub(super) save_session: bool,
    ledgers: Mutex<BTreeMap<String, Arc<Mutex<Ledger>>>>,
}

impl Output {
    pub(super) fn new(
        home: &Path,
        workspace: Option<&Path>,
        options: OutputOptions,
    ) -> Result<Self> {
        let root = options.output_dir.or_else(|| {
            (options.save_session || options.output_max_size.is_some())
                .then(|| home.join("browser").join("mcp-output"))
        });
        let directory = root
            .map(|dir| -> Result<_> {
                fs::create_dir_all(&dir)?;
                let path = dir.canonicalize()?;
                ensure!(
                    path.is_dir() && path.parent().is_some(),
                    "choose an output directory below the filesystem root"
                );
                Ok(path)
            })
            .transpose()?;
        let relative = if matches!(options.file_paths, Some(Paths::Relative)) {
            Some(match workspace {
                Some(root) => root.to_owned(),
                None => std::env::current_dir()?.canonicalize()?,
            })
        } else {
            None
        };
        Ok(Self {
            directory,
            relative,
            cap: options.output_max_size,
            save_session: options.save_session,
            ledgers: Default::default(),
        })
    }

    pub(super) fn peer(&self) -> Self {
        Self {
            directory: self.directory.clone(),
            relative: self.relative.clone(),
            cap: self.cap,
            save_session: self.save_session,
            ledgers: Default::default(),
        }
    }

    // Only the base for displaying relative paths comes from a client.
    // Automatic writes always use the directory selected by the host.
    pub(super) fn for_root(&self, root: &Path) -> Self {
        Self {
            relative: self.relative.as_ref().map(|_| root.to_owned()),
            ..self.peer()
        }
    }

    fn ledger(&self, owner: &Controller) -> Result<Arc<Mutex<Ledger>>> {
        let mut entries = self.ledgers.lock().unwrap();
        ensure!(
            entries.len() < 1024 || entries.contains_key(owner.storage_key()),
            "too many browser output conversations"
        );
        Ok(entries
            .entry(owner.storage_key().to_owned())
            .or_default()
            .clone())
    }
    fn display(&self, receipt: &mut Value) {
        let Some(path) = receipt["path"].as_str() else {
            return;
        };
        let path = Path::new(path);
        if let Some(base) = &self.relative
            && let Ok(short) = path.strip_prefix(base)
        {
            receipt["path"] = json!(short);
        }
    }

    pub(super) async fn artifact(
        &self,
        owner: &Controller,
        name: &str,
        mut row: Value,
    ) -> Result<Value> {
        if let Some(dir) = &self.directory
            && row["result"]["base64"].is_string()
        {
            let kind = match name {
                "take_screenshot" => Some((
                    "screenshot",
                    "page",
                    match row["result"]["mime"].as_str() {
                        Some("image/jpeg") => "jpg",
                        Some("image/webp") => "webp",
                        _ => "png",
                    },
                )),
                "pdf_save" => Some(("pdf", "page", "pdf")),
                "stop_video" => Some((
                    "video-stop",
                    "video",
                    if row["result"]["mime"] == "video/mp4" {
                        "mp4"
                    } else {
                        "webm"
                    },
                )),
                "stop_tracing" => Some(("tracing-stop", "trace", "zip")),
                "stop_tracing_chunk" => Some(("tracing-stop-chunk", "trace", "zip")),
                _ => None,
            };
            if let Some((action, prefix, extension)) = kind {
                ensure!(
                    dir.canonicalize()? == *dir,
                    "browser output directory changed"
                );
                let path = dir.join(format!(
                    "{prefix}-{}.{}",
                    Uuid::new_v4().simple(),
                    extension
                ));
                let keep_pixels = action == "screenshot";
                let cap = self.cap;
                let ledger = self.ledger(owner)?;
                row = tokio::task::spawn_blocking(move || -> Result<Value> {
                    // A screenshot can be delivered inline as well. Large
                    // binary exports only need a small path receipt.
                    command::publish(&mut row, &path, action, keep_pixels, None)?;
                    if keep_pixels {
                        let receipt = row["artifact"].take();
                        row.as_object_mut().unwrap().remove("artifact");
                        for key in ["path", "bytes"] {
                            row["result"][key] = receipt[key].clone()
                        }
                    }
                    if let Err(e) = ledger.lock().unwrap().retain(&path, cap) {
                        row["outputWarning"] = json!(e.to_string());
                    }
                    Ok(row)
                })
                .await??;
            }
        }
        // File paths are host receipts only. Never reinterpret the
        // properties of an evaluation or script result as local paths.
        if matches!(
            name,
            "take_screenshot"
                | "pdf_save"
                | "stop_video"
                | "stop_tracing"
                | "stop_tracing_chunk"
                | "stop_recording"
                | "download_save"
                | "snapshot"
                | "find"
                | "network_requests"
                | "network_request"
                | "console_messages"
                | "state_save"
                | "har_save"
                | "har_stop"
                | "annotate"
        ) {
            self.display(&mut row["result"]);
        }
        Ok(row)
    }
}

// A log uses an open, create-new file instead of reopening a filename
// on every write. A renamed directory or replacement link cannot
// redirect the next conversation entry. A failed writer is retired.
impl Ledger {
    fn append(&mut self, dir: &Path, record: &str) -> Result<()> {
        if self.log.as_ref().is_some_and(|(path, _)| !path.is_file()) {
            self.log = None;
        }
        if self.log.is_none() {
            ensure!(
                dir.canonicalize()? == dir,
                "browser output directory changed"
            );
            let folder = tempfile::Builder::new()
                .prefix("session-")
                .tempdir_in(dir)?;
            let path = folder.path().join("session.md");
            let mut options = File::options();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&path)?;
            let folder = folder.keep();
            eprintln!("Session: {}", folder.display());
            self.log = Some((path, file));
        }
        let (_, file) = self.log.as_mut().unwrap();
        if let Err(error) = file.write_all(record.as_bytes()).and_then(|_| file.flush()) {
            self.log = None;
            return Err(error.into());
        }
        Ok(())
    }
}

impl Output {
    pub(super) async fn record(
        &self,
        owner: &Controller,
        name: &str,
        args: Value,
        reply: &Value,
    ) -> Result<()> {
        let Some(dir) = self.directory.clone() else {
            return Ok(());
        };
        let ledger = self.ledger(owner)?;
        let name = if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            name.to_owned()
        } else {
            "unknown".to_owned()
        };
        // Never copy an image or a full video into the text log. Keep
        // the file receipt instead, or the outcome of an image-only call.
        let result = reply["content"]
            .as_array()
            .and_then(|items| items.iter().find_map(|v| v["text"].as_str()))
            .map(|s| serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!(s)))
            .unwrap_or_else(|| json!({"image":true}));
        tokio::task::spawn_blocking(move || {
            let mut result = result;
            let mut args = args;
            if matches!(
                name.as_str(),
                "type"
                    | "fill_form"
                    | "verify_value"
                    | "run"
                    | "run_code_unsafe"
                    | "evaluate"
                    | "credentials"
                    | "set_http_credentials"
            ) {
                args = json!("<redacted>");
            }
            // Generated code can repeat form values or page JavaScript.
            // It is only for the immediate recipient of the response.
            if let Some(row) = result.as_object_mut() {
                row.remove("code");
                row.remove("codeLanguage");
            }
            scrub(&mut args);
            scrub(&mut result);
            let record = format!(
                "### browser_{}\n\nArguments\n\n```json\n{}\n```\n\n{}\n\n```json\n{}\n```\n\n",
                name,
                serde_json::to_string_pretty(&args)?,
                if result.is_string() {
                    "Error"
                } else {
                    "Result"
                },
                serde_json::to_string_pretty(&result)?
            );
            ledger.lock().unwrap().append(&dir, &record)
        })
        .await?
    }
}

// Keep ordinary diagnostics, but exclude known sensitive structures
// and binary payloads even when the user explicitly enabled logging.
fn scrub(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            for (key, value) in obj {
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "base64"
                        | "privatekey"
                        | "password"
                        | "authorization"
                        | "proxy-authorization"
                        | "httpcredentials"
                        | "cookies"
                        | "cookie"
                        | "set-cookie"
                        | "storagestate"
                        | "headers"
                        | "requestheaders"
                        | "responseheaders"
                        | "endpoint"
                        | "wsendpoint"
                        | "postdata"
                ) {
                    *value = json!("<redacted>");
                } else {
                    scrub(value)
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        _ => {}
    }
}

impl Gateway {
    // Only inspect the tab pinned by the completed command. Never fall
    // back to a newly selected page, and never sweep an attached profile.
    // A slow transfer is picked up by a subsequent call, including an
    // explicit browser_download that waits for its completion.
    async fn collect_downloads(&self, owner: &Controller, row: &mut Value) -> Result<()> {
        let Some(dir) = self.output.directory.as_ref() else {
            return Ok(());
        };
        let (Some(session), Some(id), Some(tab)) = (
            row["session"].as_str(),
            row["browserId"].as_str(),
            row["tab"].as_str(),
        ) else {
            return Ok(());
        };
        if tab.is_empty() || !row["dialog"].is_null() {
            return Ok(());
        }
        let Some(slot) = self
            .pool
            .0
            .borrow()
            .get(&(owner.key.clone(), session.to_owned()))
            .cloned()
        else {
            return Ok(());
        };
        let Ok(mut guard) = slot.state.try_lock() else {
            return Ok(());
        };
        let Some(entry) = guard.as_mut().filter(|entry| entry.browser.id() == id) else {
            return Ok(());
        };
        if entry.human_control() || entry.attached && entry.browser.native().is_ok() {
            return Ok(());
        }
        let items = match &entry.browser {
            super::super::Session::Native(b) => b.page(Some(tab)).map(|p| p.downloads()),
            super::super::Session::Playwright(b) => b.page(Some(tab)).map(|p| p.downloads()),
        };
        let Ok(items) = items else { return Ok(()) };
        if items.is_empty() {
            return Ok(());
        }
        let until = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut ready = Vec::new();
        let exported = entry.exported.get_or_insert_with(Default::default).clone();
        for item in items {
            if exported.lock().unwrap().contains(&item.id)
                || !matches!(item.state.as_str(), "completed" | "inProgress")
            {
                continue;
            }
            let file = tokio::time::timeout_at(until, async {
                match &entry.browser {
                    super::super::Session::Native(b) => {
                        Box::pin(b.page(Some(tab))?.download_file(&item.id)).await
                    }
                    super::super::Session::Playwright(b) => {
                        Box::pin(b.page(Some(tab))?.download_file(&item.id)).await
                    }
                }
            })
            .await;
            if let Ok(Ok(file)) = file {
                ready.push((item.id, file));
            }
            if ready.len() == 8 || tokio::time::Instant::now() >= until {
                break;
            }
        }
        drop(guard);
        if ready.is_empty() {
            return Ok(());
        }
        let ledger = self.output.ledger(owner)?;
        let cap = self.output.cap;
        let dir = dir.clone();
        let mut saved = tokio::task::spawn_blocking(move || -> Result<Vec<Value>> {
            ensure!(
                dir.canonicalize()? == dir,
                "browser output directory changed"
            );
            let mut saved = Vec::new();
            for (id, mut file) in ready {
                let mut dest = tempfile::Builder::new()
                    .prefix("download-")
                    .suffix(".bin")
                    .tempfile_in(&dir)?;
                let bytes = io::copy(&mut file, &mut dest)?;
                dest.flush()?;
                // A cancelled tool may return while this blocking copy
                // finishes. Commit the ID at publication, not before the
                // copy, so retries neither duplicate nor lose a download.
                if !exported.lock().unwrap().insert(id.clone()) {
                    continue;
                }
                let (_, path) = dest.keep().inspect_err(|_| {
                    exported.lock().unwrap().remove(&id);
                })?;
                let mut receipt = json!({"id":id,"bytes":bytes,"path":path});
                if let Err(e) = ledger.lock().unwrap().retain(&path, cap) {
                    receipt["outputWarning"] = json!(e.to_string());
                }
                saved.push(receipt);
            }
            Ok(saved)
        })
        .await??;
        for receipt in &mut saved {
            self.output.display(receipt)
        }
        if !saved.is_empty() {
            row["savedDownloads"] = Value::Array(saved);
        }
        Ok(())
    }

    pub(super) async fn observed(
        &self,
        owner: &Controller,
        name: &str,
        p: Value,
    ) -> Result<(Value, Option<super::codegen::Snippet>)> {
        let mut p = super::parse(name, p)?;
        if p.get("session").is_none()
            && let Some(session) = &self.session
        {
            p["session"] = json!(session);
        }
        // A verification can discover an element that was not present
        // when the tool was called, possibly inside another frame.
        let verified = if name.starts_with("verify_") {
            Some(Box::pin(self.verify(owner, name, &mut p)).await?)
        } else {
            None
        };
        let snippet = Box::pin(self.generate(owner, name, &p)).await;
        // Render code from aliases. Only the final form action is
        // allowed to see their expanded values, never script arguments.
        self.settings.inputs.resolve(name, &mut p)?;
        let part = (name == "network_request").then(|| p["action"].as_str().unwrap().to_owned());
        let mut row = match verified {
            Some(row) => row,
            None => self.execute(owner, name, p).await?,
        };
        if let Some(part) = part {
            self.settings.filter_headers(&part, &mut row["result"]);
        }
        if !matches!(
            name,
            "sessions"
                | "debug_status"
                | "resume"
                | "close"
                | "detach"
                | "download_delete"
                | "download_cancel"
                | "download_save"
        ) && let Err(error) = Box::pin(self.collect_downloads(owner, &mut row)).await
        {
            // A failed secondary export must not invite a second click.
            row["downloadWarning"] = json!(error.to_string());
        }
        let row = self.output.artifact(owner, name, row).await?;
        Ok((row, snippet))
    }
}
