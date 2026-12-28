//! Upload only authorized bytes. Stream names are relative to the
//! supplied directory or a single basename, never a local host path.
use super::{PlaywrightBrowser, commands::fields, state::State};
use crate::browser::{actions::text, callbacks::run_id};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

// One intercepted file dialog can be answered at a time. An earlier
// ElementHandle can still be inspected, but cannot answer a new dialog.
pub(super) struct Chooser {
    pub run: Uuid,
    pending: Option<String>,
}

impl State {
    pub(super) fn file_chooser(&mut self, page: &str, p: &Value) -> Result<()> {
        let item = self.target(p, "element", "ElementHandle")?;
        let frame = self.object(&item.parent, "Frame")?;
        ensure!(
            frame.parent == page && item.owner.is_none(),
            "foreign file chooser element"
        );
        let frame_id = frame.id.clone();
        let id = item.id.clone();
        let Some(listener) = self.choosers.get_mut(page) else {
            // Unsubscription may cross a final event on the wire.
            self.effects
                .push((text(&p["element"], "guid")?.into(), "dispose", json!({})));
            return Ok(());
        };
        let run = listener.run;
        listener.pending = Some(id.clone());
        self.publish(&p["element"], run)?;
        self.journal.push(
            &self.tab(page)?,
            "filechooser",
            json!({
                "chooserId":id,"multiple":p["isMultiple"]==true,"frameId":frame_id
            }),
        );
        Ok(())
    }
    pub(super) fn expire_chooser(&mut self, page: &str, frame: Option<&str>) {
        if let Some(id) = self.choosers.get(page).and_then(|c| c.pending.as_deref())
            && frame.is_none_or(|f| {
                self.guid(id, "ElementHandle")
                    .ok()
                    .is_none_or(|g| self.objects[g].parent == f)
            })
        {
            self.choosers.get_mut(page).unwrap().pending = None;
        }
    }
    fn chooser(&self, page: &str, id: &str, run: Uuid) -> Result<String> {
        ensure!(
            self.choosers
                .get(page)
                .is_some_and(|c| c.run == run && c.pending.as_deref() == Some(id)),
            "file chooser was superseded or closed"
        );
        let guid = self.guid(id, "ElementHandle")?;
        ensure!(
            self.objects[guid].owner == Some(run),
            "foreign file chooser"
        );
        Ok(guid.into())
    }
}

fn strings(path: &Path) -> Result<&str> {
    path.to_str().context("invalid upload name")
}

struct Batch {
    paths: Vec<PathBuf>,
    params: Value,
    directory: bool,
}

impl Batch {
    // Recheck the type and size while reading. This entry point is also
    // used by Rust applications that supply their own paths directly.
    fn list(paths: Vec<PathBuf>, drop: bool, windows_webkit: bool) -> Result<Self> {
        ensure!(
            paths.iter().all(|p| p.is_absolute()),
            "provide absolute upload paths"
        );
        let root = paths.first().filter(|p| p.is_dir()).cloned();
        let mut params = json!({});
        let mut pending = paths;
        pending.reverse();
        if let Some(root) = &root {
            ensure!(
                !drop && pending.len() == 1,
                "pass one directory or individual files"
            );
            params["rootDirName"] = json!(strings(Path::new(
                root.file_name().context("expected directory name")?
            ))?);
        }
        let mut files = Vec::new();
        let mut items = Vec::new();
        let mut total = 0u64;
        let mut entries = 0;
        while let Some(path) = pending.pop() {
            let meta = fs::symlink_metadata(&path)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                ensure!(
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                    "upload reparse points are not allowed"
                );
            }
            if meta.is_dir() {
                let base = root
                    .as_ref()
                    .context("pass one directory or individual files")?;
                ensure!(
                    path.strip_prefix(base)?.components().count() < 64,
                    "upload directory too deep"
                );
                for child in fs::read_dir(&path)? {
                    entries += 1;
                    ensure!(entries <= 1024, "too many upload directory entries");
                    pending.push(child?.path());
                }
                continue;
            }
            ensure!(
                meta.is_file() && files.len() < 256,
                "expected up to 256 regular files"
            );
            total = total.checked_add(meta.len()).context("invalid file size")?;
            ensure!(total <= 512 << 20, "upload exceeds 512 MiB");
            let name = if let Some(base) = &root {
                path.strip_prefix(base)?
                    .iter()
                    .map(|s| strings(Path::new(s)))
                    .collect::<Result<Vec<_>>>()?
                    .join("/")
            } else {
                strings(Path::new(path.file_name().context("expected upload name")?))?.to_owned()
            };
            ensure!(!name.contains('\\'), "ambiguous upload name");
            let modified = meta
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            // WinCairo can round the very same whole-second FILETIME
            // differently during validation and reading. Its File API
            // reports whole seconds. Keep that value stable on the peer.
            let modified = modified + u64::from(windows_webkit && modified.is_multiple_of(1000));
            items.push(json!({"name":name,"lastModifiedMs":modified}));
            files.push(path);
        }
        params["items"] = Value::Array(items);
        Ok(Self {
            paths: files,
            params,
            directory: root.is_some(),
        })
    }
}

impl PlaywrightBrowser {
    pub(super) async fn listen_for_files(&self, tab: &str, run: Uuid) -> Result<()> {
        let start = self.rpc.state(|s| -> Result<_> {
            let page = s.guid(tab, "Page")?.to_owned();
            if let Some(c) = s.choosers.get(&page) {
                ensure!(c.run == run, "another script is handling file choosers");
                return Ok(None);
            }
            s.choosers
                .insert(page.clone(), Chooser { run, pending: None });
            Ok(Some(page))
        })?;
        if let Some(page) = start {
            self.rpc
                .call(
                    &page,
                    "updateSubscription",
                    json!({"event":"fileChooser","enabled":true}),
                    super::DEFAULT,
                )
                .await?;
        }
        Ok(())
    }

    pub(super) async fn choose_files(
        &self,
        page: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let run = run_id(p)?;
        let id = text(p, "chooserId")?;
        let target = || self.rpc.state(|s| s.chooser(page, id, run));
        let element = target()?;
        let mut args = json!({});
        let method = match action {
            "handle-chooser" => {
                return self.rpc.state(|s| s.publish(&json!({"guid":element}), run));
            }
            "upload" => {
                self.files(page, p, &mut args, limit).await?;
                // File transfer can take long enough for another prompt
                // to replace the original one on the same input.
                target()?;
                "setInputFiles"
            }
            _ => {
                args = json!({"type":"cancel","eventInit":{"value":{"o":[]},"handles":[]}});
                "dispatchEvent"
            }
        };
        self.call(&element, method, args, limit).await?;
        self.rpc.state(|s| {
            if let Some(c) = s.choosers.get_mut(page)
                && c.pending.as_deref() == Some(id)
            {
                c.pending = None;
            }
        });
        Ok(Value::Null)
    }

    pub(super) async fn files(
        &self,
        page: &str,
        p: &Value,
        out: &mut Value,
        limit: Duration,
    ) -> Result<()> {
        let paths = p
            .get("files")
            .map(|v| v.as_array().context("expected upload paths"))
            .transpose()?;
        let payloads = p
            .get("payloads")
            .map(|v| v.as_array().context("expected upload contents"))
            .transpose()?;
        let drop = p["action"] == "drop";
        if drop && let Some(values) = p.get("data") {
            let pairs = values.as_object().context("expected drop data")?;
            ensure!(
                pairs.values().all(Value::is_string),
                "expected string drop values"
            );
            out["data"] = Value::Array(
                pairs
                    .iter()
                    .map(|(mime, v)| json!({"mimeType":mime,"value":v}))
                    .collect(),
            );
        }
        let Some(paths) = paths.filter(|v| !v.is_empty()) else {
            let mut items = vec![];
            let mut remaining = 50usize << 20;
            for item in payloads.into_iter().flatten() {
                let bytes = text(item, "base64")?;
                remaining = remaining
                    .checked_sub(STANDARD.decode(bytes)?.len())
                    .context("file payload too large")?;
                let name = text(item, "name")?;
                ensure!(
                    !name.is_empty() && !name.contains(['/', '\\', '\0']) && items.len() < 256,
                    "invalid file payload"
                );
                let mut file = fields(item, "lastModified");
                file["name"] = json!(name);
                file["mimeType"] = json!(
                    item["mimeType"]
                        .as_str()
                        .unwrap_or("application/octet-stream")
                );
                file["buffer"] = json!(bytes);
                items.push(file);
            }
            ensure!(
                !drop || !items.is_empty() || out["data"].as_array().is_some_and(|v| !v.is_empty()),
                "drop needs files or data"
            );
            out["payloads"] = Value::Array(items);
            return Ok(());
        };
        ensure!(
            paths.len() <= 256 && payloads.is_none_or(|v| v.is_empty()),
            "pass up to 256 paths without payloads"
        );
        let paths = paths
            .iter()
            .map(|v| v.as_str().map(PathBuf::from).context("invalid upload path"))
            .collect::<Result<Vec<_>>>()?;
        // The official WebKit server advertises a Safari/macOS UA on
        // every platform. Its BrowserType is the source of the peer's
        // path convention. A CyberHand peer with no advertised path
        // applies its own native time adjustment at the receiver.
        let windows_webkit = self.engine == crate::browser::Engine::WebKit
            && self.rpc.state(|s| {
                s.object(&self.root, "Browser")
                    .and_then(|o| s.object(&o.parent, "BrowserType"))
                    .ok()
                    .and_then(|o| o.init["executablePath"].as_str())
                    .is_some_and(|path| path.contains('\\'))
            });
        let batch =
            tokio::task::spawn_blocking(move || Batch::list(paths, drop, windows_webkit)).await??;
        let context = self
            .rpc
            .state(|s| s.object(page, "Page").map(|o| o.parent.clone()))?;
        let mut cleanup = self.rpc.reserve_release().await?;
        let response = self
            .rpc
            .call(&context, "createTempFiles", batch.params, limit)
            .await?;
        let items = response["writableStreams"]
            .as_array()
            .context("missing upload streams")?;
        ensure!(
            items.len() == batch.paths.len(),
            "incorrect number of upload streams"
        );
        let streams = self.rpc.state(|s| -> Result<Vec<String>> {
            let mut seen = HashSet::new();
            let mut ids = vec![];
            for item in items.iter().chain(response.get("rootDir")) {
                let guid = text(item, "guid")?;
                let stream = s.object(guid, "WritableStream")?;
                ensure!(
                    stream.parent == context && seen.insert(guid),
                    "duplicate or foreign upload stream"
                );
                ids.push(stream.id.clone());
            }
            ensure!(
                response.get("rootDir").is_some() == batch.directory,
                "upload root mismatch"
            );
            Ok(ids)
        })?;
        // One queue permit is sufficient even if hundreds of writable
        // streams still need closing when the caller cancels.
        cleanup.writers(streams[..items.len()].to_vec());
        let mut buffer = vec![0u8; 384 << 10];
        let mut remaining = 512u64 << 20;
        for (path, id) in batch.paths.iter().zip(&streams) {
            let mut file = tokio::fs::File::open(path).await?;
            let meta = file.metadata().await?;
            ensure!(
                meta.is_file() && meta.len() <= remaining,
                "invalid or oversized upload"
            );
            loop {
                let count = file.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(count as u64)
                    .context("upload exceeds 512 MiB")?;
                let guid = self
                    .rpc
                    .state(|s| s.guid(id, "WritableStream").map(String::from))?;
                self.rpc
                    .call(
                        &guid,
                        "write",
                        json!({"binary":STANDARD.encode(&buffer[..count])}),
                        limit,
                    )
                    .await?;
            }
            let guid = self
                .rpc
                .state(|s| s.guid(id, "WritableStream").map(String::from))?;
            self.rpc.call(&guid, "close", json!({}), limit).await?;
            cleanup.writer_closed();
        }
        cleanup.disarm();
        self.rpc.state(|s| -> Result<()> {
            for id in &streams {
                s.guid(id, "WritableStream")?;
            }
            Ok(())
        })?;
        if batch.directory {
            out["directoryStream"] = response["rootDir"].clone();
        } else {
            out["streams"] = response["writableStreams"].clone();
        }
        Ok(())
    }
}
