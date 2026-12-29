//! Artifacts for the trusted local SDK. Remote browser clients never
//! obtain this capability. ZIP entry names remain metadata: only numbered
//! files under a driver-owned temporary directory are materialized.
use super::super::recording;
use crate::browser::{ApiTracing, HarArchive, actions::text, archive, har::read_har, route};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::RwLock;
use uuid::Uuid;

const LIMIT: usize = 64 << 20;

// The encoder stores a canonical directory and can announce the output
// before the file exists. SDK path comparisons expect the drive syntax
// supplied by the user. Verify the parent before using that spelling.
pub(in crate::browser::server) fn video_path(path: &Path) -> &Path {
    #[cfg(windows)]
    if let Some(plain) = path
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(Path::new)
        && plain.is_absolute()
        && let Some(dir) = plain.parent()
        && dir.canonicalize().ok().as_deref() == path.parent()
    {
        return plain;
    }
    path
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit as u64,
        "expected a bounded regular file"
    );
    let mut data = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= limit, "file exceeds the archive budget");
    Ok(data)
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    copy(path, data)
}

// Keep a partially written download out of the destination directory's
// public name. The SDK supplies a path, never the page's suggested name.
fn copy(path: &Path, mut source: impl Read) -> Result<()> {
    let path = std::path::absolute(path)?;
    let dir = path.parent().context("missing artifact directory")?;
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::copy(&mut source, &mut temp)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

struct Batch {
    _directory: tempfile::TempDir,
    bytes: usize,
}

/// Temporary paths remain valid until the SDK sends its matching zip
/// command. Several chunks can be exporting on different channels.
#[derive(Default, Clone)]
pub(in crate::browser::server) struct Files(Arc<Mutex<HashMap<PathBuf, Batch>>>);

impl Files {
    pub async fn save(&self, path: PathBuf, source: impl Read + Send + 'static) -> Result<()> {
        tokio::task::spawn_blocking(move || copy(&path, source)).await?
    }

    pub async fn entries(&self, bytes: Vec<u8>) -> Result<Value> {
        let files = self.clone();
        tokio::task::spawn_blocking(move || files.stage(archive::members(&bytes)?)).await?
    }

    fn stage(&self, members: BTreeMap<String, Vec<u8>>) -> Result<Value> {
        let bytes = members.values().map(Vec::len).sum::<usize>();
        let dir = tempfile::Builder::new().prefix("ch-sdk-").tempdir()?;
        let mut entries = Vec::new();
        for (index, (name, data)) in members.into_iter().enumerate() {
            let file = dir.path().join(index.to_string());
            std::fs::write(&file, data)?;
            entries.push(json!({"name":name,"value":file}));
        }
        if !entries.is_empty() {
            let mut batches = self.0.lock().unwrap();
            ensure!(
                batches.len() < 32
                    && bytes + batches.values().map(|b| b.bytes).sum::<usize>() <= 2 * LIMIT,
                "finish pending SDK exports before starting another"
            );
            batches.insert(
                dir.path().to_owned(),
                Batch {
                    _directory: dir,
                    bytes,
                },
            );
        }
        Ok(json!({"entries":entries}))
    }

    pub async fn har(&self, archive: HarArchive, target: Value) -> Result<Value> {
        let files = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(path) = target["harPath"].as_str() {
                save_har(
                    Path::new(path),
                    target["resourcesDir"].as_str().map(Path::new),
                    archive,
                )?;
                Ok(json!({"entries":[]}))
            } else {
                let mut entries = archive.resources;
                entries.insert("har.har".into(), serde_json::to_vec(&archive.manifest)?);
                files.stage(entries)
            }
        })
        .await?
    }
}

// Only generated, content-addressed resources can be published beside
// the HAR. Preserve an existing resource only if its bytes are identical.
fn save_har(path: &Path, folder: Option<&Path>, mut archive: HarArchive) -> Result<()> {
    let absolute = std::path::absolute(path)?;
    let base = absolute.parent().context("no HAR parent folder")?;
    let root = folder.unwrap_or(base);
    if !archive.resources.is_empty() {
        let prefix = root
            .strip_prefix(base)
            .context("HAR resources must be stored under its directory")?;
        ensure!(
            prefix
                .components()
                .all(|v| matches!(v, std::path::Component::Normal(_))),
            "invalid resource folder"
        );
        std::fs::create_dir_all(root)?;
        for (name, bytes) in &archive.resources {
            ensure!(
                !name.contains(['/', '\\', ':'])
                    && name
                        .split_once('.')
                        .is_some_and(|(hash, _)| hash == format!("{:x}", Sha1::digest(bytes))),
                "invalid HAR resource"
            );
            let file = root.join(name);
            if file.try_exists()? {
                ensure!(read(&file, LIMIT)? == *bytes, "HAR resource collision");
            } else {
                write(&file, bytes)?;
            }
        }
        if !prefix.as_os_str().is_empty() {
            for entry in archive.manifest["log"]["entries"]
                .as_array_mut()
                .context("missing HAR entries")?
            {
                for key in ["/request/postData/_file", "/response/content/_file"] {
                    if let Some(value) = entry.pointer_mut(key)
                        && let Some(name) = value.as_str()
                    {
                        *value = json!(prefix.join(name).to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }
    write(&absolute, &serde_json::to_vec(&archive.manifest)?)
}

#[derive(Default)]
struct Stacks {
    files: Vec<String>,
    indices: HashMap<String, usize>,
    calls: Vec<Value>,
    bytes: usize,
}
impl Stacks {
    fn add(&mut self, call: &Value) -> Result<()> {
        let Some(stack) = call["stack"].as_array().filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        self.bytes += call.to_string().len();
        ensure!(self.bytes <= 8 << 20, "trace metadata exceeds 8 MiB");
        let mut frames = Vec::new();
        for frame in stack {
            let file = text(frame, "file")?;
            let index = self.indices.entry(file.into()).or_insert_with(|| {
                self.files.push(file.into());
                self.files.len() - 1
            });
            frames.push(json!([
                *index,
                frame["line"].as_u64().unwrap_or_default(),
                frame["column"].as_u64().unwrap_or_default(),
                frame["function"].as_str().unwrap_or_default()
            ]));
        }
        self.calls.push(json!([call["id"], frames]));
        Ok(())
    }
}

fn zip(files: Files, p: Value, stack: Option<Stacks>) -> Result<Value> {
    let path = Path::new(text(&p, "zipFile")?);
    let mut data = match text(&p, "mode")? {
        "append" => archive::members(&read(path, LIMIT)?)?,
        "write" => BTreeMap::new(),
        _ => bail!("invalid ZIP mode"),
    };
    let mut budget = LIMIT
        .checked_sub(data.values().map(Vec::len).sum())
        .context("ZIP too large")?;
    let mut consumed = Vec::new();
    for entry in p["entries"].as_array().context("invalid ZIP entries")? {
        let source = Path::new(text(entry, "value")?);
        let bytes = read(source, budget)?;
        budget -= bytes.len();
        if let Some(dir) = source.parent() {
            consumed.push(dir.to_owned());
        }
        data.insert(text(entry, "name")?.to_owned(), bytes);
    }
    if let Some(stack) = stack.filter(|s| !s.calls.is_empty()) {
        data.insert(
            "trace.stacks".into(),
            serde_json::to_vec(&json!({"files":stack.files,"stacks":stack.calls}))?,
        );
    }
    // Stack filenames describe execution. Only paths explicitly supplied
    // for source inclusion authorize reading local files.
    if p["includeSources"] == true {
        for source in p["additionalSources"].as_array().into_iter().flatten() {
            let name = source.as_str().context("invalid source filename")?;
            let path = Path::new(name);
            let bytes = read(path, budget)?;
            budget -= bytes.len();
            let ext = path
                .extension()
                .and_then(|v| v.to_str())
                .map(|s| format!(".{s}"))
                .unwrap_or_default();
            data.insert(
                format!("src/{:x}{ext}", Sha1::digest(name.as_bytes())),
                bytes,
            );
        }
    }
    let mut zip = archive::Archive::default();
    for (name, bytes) in data {
        zip.add(&name, &bytes)?
    }
    write(path, &zip.finish())?;
    for dir in consumed {
        let batch = files.0.lock().unwrap().remove(&dir);
        drop(batch);
    }
    Ok(Value::Null)
}

fn open_har(path: &Path) -> Result<route::Archive> {
    let source = path.canonicalize()?;
    let base = source.parent().context("no HAR directory")?;
    let doc = read_har(&read(&source, LIMIT)?, |name, limit| {
        let path = base.join(name).canonicalize()?;
        ensure!(path.starts_with(base), "HAR resource outside its directory");
        read(&path, limit)
    })?;
    route::Archive::parse(&doc, false)
}

#[derive(Default)]
pub(super) struct Local {
    pub files: Files,
    stacks: HashMap<String, Stacks>,
    replay: HashMap<String, route::Archive>,
    pub traces: HashMap<String, String>,
    pub api: HashMap<String, Arc<RwLock<Journal>>>,
}

#[derive(Default)]
pub(super) struct Journal {
    pub capture: ApiTracing,
    targets: HashMap<Uuid, Value>,
}

impl Local {
    pub fn forget(&mut self, id: &str) {
        self.traces.retain(|_, owner| owner != id);
        self.api.remove(id);
    }

    pub async fn command(&mut self, method: &str, p: &Value) -> Result<Value> {
        match method {
            "tracingStarted" => {
                ensure!(self.stacks.len() < 32, "too many pending trace chunks");
                let id = Uuid::new_v4().to_string();
                self.stacks.insert(id.clone(), Stacks::default());
                Ok(json!({"stacksId":id}))
            }
            "traceDiscarded" => {
                self.stacks.remove(text(p, "stacksId")?);
                Ok(Value::Null)
            }
            "addStackToTracingNoReply" => {
                for s in self.stacks.values_mut() {
                    s.add(&p["callData"])?;
                }
                Ok(Value::Null)
            }
            "zip" => {
                let stacks = p["stacksId"].as_str().and_then(|id| self.stacks.remove(id));
                let files = self.files.clone();
                let args = p.clone();
                tokio::task::spawn_blocking(move || zip(files, args, stacks)).await?
            }
            "harOpen" => {
                ensure!(self.replay.len() < 16, "too many open HAR files");
                let path = PathBuf::from(text(p, "file")?);
                let result = tokio::task::spawn_blocking(move || open_har(&path)).await?;
                match result {
                    Ok(archive) => {
                        let id = Uuid::new_v4().to_string();
                        self.replay.insert(id.clone(), archive);
                        Ok(json!({"harId":id}))
                    }
                    Err(error) => Ok(json!({"error":format!("{error:#}")})),
                }
            }
            "harClose" => {
                self.replay.remove(text(p, "harId")?);
                Ok(Value::Null)
            }
            "harLookup" => self
                .replay
                .get(text(p, "harId")?)
                .context("unknown HAR archive")?
                .lookup(p),
            "harUnzip" => {
                // Rebuild a standalone manifest. The untrusted archive
                // cannot select a host path for any of its ZIP members.
                let source = PathBuf::from(text(p, "zipFile")?);
                let output = PathBuf::from(text(p, "harFile")?);
                tokio::task::spawn_blocking(move || {
                    let doc =
                        read_har(&read(&source, LIMIT)?, |_, _| bail!("missing HAR resource"))?;
                    write(&output, &serde_json::to_vec(&doc)?)?;
                    Ok(Value::Null)
                })
                .await?
            }
            _ => super::utilities(method, p),
        }
    }
}

impl Local {
    // A request context has no page channel. Its trace and HAR writers
    // share the same journal as fetch, but only while a capture is active.
    pub fn record(&mut self, trace: &str, method: &str, p: &Value) -> Result<super::Task> {
        let owner = self.traces.get(trace).context("unknown API trace owner")?;
        let journal = self.api.entry(owner.clone()).or_default().clone();
        let files = self.files.clone();
        let method = method.to_owned();
        let p = p.clone();
        // Fetch futures are driven by the same event loop. Waiting for
        // the write lock inside dispatch would prevent its existing
        // readers from ever finishing their HTTP requests.
        Ok(Box::pin(async move {
            let mut state = journal.write().await;
            let result = match method.as_str() {
                "harStart" => {
                    let id = state
                        .capture
                        .start_har(recording::options(&p["options"])?)?;
                    state.targets.insert(id, p["options"].clone());
                    json!({"harId":id.to_string()})
                }
                "harExport" => {
                    ensure!(p["mode"] == "entries", "local HAR requires entries");
                    let id = Uuid::parse_str(text(&p, "harId")?)?;
                    let archive = state.capture.stop_har(id)?;
                    let target = state
                        .targets
                        .remove(&id)
                        .context("unknown API HAR record")?;
                    drop(state);
                    files.har(archive, target).await?
                }
                _ => {
                    let args = recording::trace_command(&method, &p, true)?;
                    let result = Box::pin(state.capture.command(&args)).await?;
                    drop(state);
                    if method == "tracingStartChunk" {
                        json!({"traceName":Uuid::new_v4().simple().to_string()})
                    } else if let Some(raw) = result["base64"].as_str() {
                        files.entries(STANDARD.decode(raw)?).await?
                    } else {
                        json!({})
                    }
                }
            };
            Ok(super::ResultObject::Value(result))
        }))
    }
}
