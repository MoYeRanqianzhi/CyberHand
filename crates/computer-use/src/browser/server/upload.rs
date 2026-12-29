//! A remote peer may send file contents and names, but it has no
//! authority to read, overwrite or create arbitrary server paths. Every
//! batch lives in a private directory until its context is disposed.
use super::channel::{Channel, Command, Object, Scope, reference};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

struct Sink {
    file: Option<fs::File>,
    modified: Option<SystemTime>,
    complete: bool,
}

pub(super) struct Upload {
    path: PathBuf,
    sink: Option<Arc<Mutex<Sink>>>,
    bytes: usize,
    // Fields drop in declaration order. Close file handles before the
    // last reference to the containing directory is released on Windows.
    folder: Arc<tempfile::TempDir>,
}

// Validate both separators regardless of which OS sent the paths. In
// particular reject device names, NTFS streams and ambiguous Windows
// spellings even when a Unix machine happens to receive the request.
fn relative(name: &str, nested: bool) -> Result<PathBuf> {
    ensure!(name.len() <= 4096, "upload name too long");
    let mut path = PathBuf::new();
    for (i, part) in name.split(['/', '\\']).enumerate() {
        let base = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            base.as_str(),
            "NUL" | "PRN" | "CON" | "AUX" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        ensure!(
            (i == 0 || nested)
                && i < 64
                && !part.is_empty()
                && !device
                && !part.ends_with(['.', ' '])
                && !part.contains([':', '*', '?', '"', '<', '>', '|'])
                && !part.chars().any(char::is_control),
            "invalid relative upload name"
        );
        path.push(part);
    }
    Ok(path)
}

fn prepare(parent: &Path, item: &Value, nested: bool) -> Result<(PathBuf, Sink)> {
    let path = parent.join(relative(text(item, "name")?, nested)?);
    let modified = item
        .get("lastModifiedMs")
        .map(|v| -> Result<_> {
            let value = v.as_f64().context("invalid file modification time")?;
            let age = Duration::try_from_secs_f64(value.abs() / 1000.)?;
            if value < 0. {
                UNIX_EPOCH.checked_sub(age)
            } else {
                UNIX_EPOCH.checked_add(age)
            }
            .context("file time out of range")
        })
        .transpose()?;
    fs::create_dir_all(path.parent().unwrap())?;
    let file = fs::File::create_new(&path).context("cannot create a unique uploaded file")?;
    Ok((
        path,
        Sink {
            file: Some(file),
            modified,
            complete: false,
        },
    ))
}

impl Channel {
    // A chooser is tied to a real element in the document that opened
    // it. The element can be inspected independently of the next dialog,
    // and a subframe's handle must keep its execution world.
    pub(super) async fn file_chooser(
        &mut self,
        page: &str,
        mut scope: Scope,
        data: &Value,
    ) -> Result<()> {
        let view = self.browser.page(Some(&scope.tab))?;
        let mut request = json!({"action":"handle-chooser","tab":scope.tab,
            "_script":self.run.to_string(),"chooserId":data["chooserId"]});
        if let Some(native) = data["frameId"].as_str() {
            let frames = view.frames();
            let source = frames
                .iter()
                .find(|f| f.id == native)
                .context("chooser frame detached")?;
            if source.parent_id.is_some() {
                self.publish_frame(
                    page,
                    &scope,
                    native,
                    source.parent_id.as_deref(),
                    &source.url,
                    &source.name,
                )?;
                request["frameId"] = json!(native);
                scope.frame = Some(native.to_owned());
            }
        }
        let row = Box::pin(self.browser.view().execute(request)).await?;
        ensure!(row["result"]["element"] == true, "chooser has no element");
        let element = self.handle(&scope, &row["result"])?;
        self.emit(
            page,
            "fileChooser",
            json!({"element":element,"isMultiple":data["multiple"]}),
        );
        Ok(())
    }

    pub(super) fn temp_files(&mut self, context: &str, scope: &Scope, p: &Value) -> Result<Value> {
        let items = p["items"].as_array().context("missing upload list")?;
        ensure!(
            items.len() <= 256 && self.uploads.len() + items.len() < 1024,
            "too many uploaded files"
        );
        let folder = Arc::new(
            tempfile::Builder::new()
                .prefix("cyberhand-upload-")
                .tempdir()?,
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o700))?;
        }
        let root = p
            .get("rootDirName")
            .map(|name| -> Result<_> {
                let root = folder.path().join(relative(
                    name.as_str().context("expected directory name")?,
                    false,
                )?);
                fs::create_dir(&root)?;
                Ok(root)
            })
            .transpose()?;
        let mut files = Vec::new();
        for (index, item) in items.iter().enumerate() {
            // Individual paths may have identical basenames. A directory
            // instead preserves its hierarchy, including duplicate leaves.
            let parent = root
                .clone()
                .unwrap_or_else(|| folder.path().join(index.to_string()));
            files.push(prepare(&parent, item, root.is_some())?);
        }
        // Publish no partial set if a later filename was rejected.
        let mut streams = vec![];
        for (path, mut sink) in files {
            if cfg!(windows)
                && self.browser.engine() == crate::browser::Engine::WebKit
                && let Some(time) = sink.modified
                && time
                    .duration_since(UNIX_EPOCH)
                    .is_ok_and(|t| t.subsec_nanos() == 0)
            {
                // Keep WinCairo's modification check on the same side
                // of the second boundary on every Blob slice read.
                sink.modified = time.checked_add(Duration::from_millis(1));
            }
            let guid = self.create(context, "WritableStream", scope, json!({}), Value::Null);
            streams.push(reference(&guid));
            self.uploads.insert(
                guid,
                Upload {
                    path,
                    sink: Some(Arc::new(Mutex::new(sink))),
                    folder: folder.clone(),
                    bytes: 0,
                },
            );
        }
        let mut result = json!({"writableStreams":streams});
        if let Some(path) = root {
            let guid = self.create(context, "WritableStream", scope, json!({}), Value::Null);
            result["rootDir"] = reference(&guid);
            self.uploads.insert(
                guid,
                Upload {
                    path,
                    sink: None,
                    folder,
                    bytes: 0,
                },
            );
        }
        Ok(result)
    }

    pub(super) fn writable(&mut self, guid: &str, method: &str, p: &Value) -> Result<Command> {
        let used: usize = self.uploads.values().map(|entry| entry.bytes).sum();
        let item = self.uploads.get_mut(guid).context("upload expired")?;
        let mut sink = item
            .sink
            .as_ref()
            .context("cannot write a directory")?
            .clone()
            .try_lock_owned()
            .context("previous write is still in progress")?;
        ensure!(sink.file.is_some(), "upload closed");
        let bytes = match method {
            "write" => {
                let encoded = text(p, "binary")?;
                ensure!(encoded.len() <= 2 << 20, "upload chunk too large");
                let bytes = STANDARD.decode(encoded)?;
                ensure!(
                    used + bytes.len() <= 512 << 20,
                    "uploaded files exceed the connection limit"
                );
                item.bytes += bytes.len();
                Some(bytes)
            }
            "close" => None,
            _ => bail!("unknown writable stream operation"),
        };
        let folder = item.folder.clone();
        Ok(Command::operation(Box::pin(async move {
            // A cancelled caller can leave at most this one bounded
            // write. A failed write never exposes a partially saved file.
            tokio::task::spawn_blocking(move || -> Result<Value> {
                let _folder = folder;
                let mut file = sink.file.take().context("stream closed")?;
                if let Some(bytes) = bytes {
                    file.write_all(&bytes)?;
                    sink.file = Some(file);
                } else {
                    file.flush()?;
                    if let Some(time) = sink.modified {
                        file.set_modified(time)?;
                    }
                    sink.complete = true;
                }
                Ok(json!({}))
            })
            .await?
        })))
    }

    fn upload_path(&self, ctx: &str, item: &Value, directory: bool) -> Result<&Path> {
        let guid = text(item, "guid")?;
        let object = self.objects.get(guid).context("unknown upload")?;
        ensure!(
            object.kind == "WritableStream" && object.scope.context == ctx,
            "upload belongs to another context"
        );
        let upload = self.uploads.get(guid).context("upload expired")?;
        ensure!(directory == upload.sink.is_none(), "upload kind mismatch");
        for candidate in self.uploads.values().filter(|entry| {
            if directory {
                Arc::ptr_eq(&entry.folder, &upload.folder)
            } else {
                std::ptr::eq(*entry, upload)
            }
        }) {
            if let Some(sink) = &candidate.sink {
                ensure!(
                    sink.try_lock().is_ok_and(|v| v.complete),
                    "upload has not finished"
                );
            }
        }
        Ok(&upload.path)
    }

    pub(super) fn upload_args(
        &self,
        object: &Object,
        method: &str,
        p: &Value,
        out: &mut Value,
    ) -> Result<()> {
        ensure!(
            self.recordings.files.is_some()
                || (p.get("localPaths").is_none() && p.get("localDirectory").is_none()),
            "a remote upload requires file payloads or streams"
        );
        ensure!(
            [
                "streams",
                "directoryStream",
                "payloads",
                "localPaths",
                "localDirectory"
            ]
            .iter()
            .filter(|k| p.get(**k).is_some())
            .count()
                <= 1,
            "mixed upload kinds"
        );
        let context = &object.scope.context;
        // Local SDK paths are already absolute. The input layer checks
        // their types and applies the same file and directory limits as
        // native Rust calls. Network sessions never reach these branches.
        if let Some(paths) = p.get("localPaths") {
            out["files"] = paths.clone();
        } else if let Some(root) = p.get("localDirectory") {
            ensure!(method == "setInputFiles", "cannot drop a directory");
            out["files"] = json!([root]);
        } else if let Some(root) = p.get("directoryStream") {
            ensure!(method == "setInputFiles", "cannot drop a directory");
            out["files"] = json!([self.upload_path(context, root, true)?]);
        } else if let Some(items) = p.get("streams") {
            let streams = items.as_array().context("expected file streams")?;
            ensure!(streams.len() <= 256, "too many upload streams");
            let paths = streams
                .iter()
                .map(|s| self.upload_path(context, s, false))
                .collect::<Result<Vec<_>>>()?;
            out["files"] = json!(paths);
        } else {
            let mut files = vec![];
            for file in p["payloads"].as_array().into_iter().flatten() {
                let mut item = json!({"name":text(file,"name")?,"mimeType":file["mimeType"].as_str().unwrap_or("application/octet-stream"),"base64":text(file,"buffer")?});
                if let Some(time) = file.get("lastModified") {
                    item["lastModified"] = time.clone();
                }
                files.push(item);
            }
            out["payloads"] = json!(files);
        }
        if method == "drop"
            && let Some(data) = p.get("data")
        {
            let mut values = json!({});
            for entry in data.as_array().context("expected drop data")? {
                values[text(entry, "mimeType")?] = json!(text(entry, "value")?);
            }
            out["data"] = values;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upload_names_are_relative_on_both_platforms() {
        for value in [
            "",
            "..",
            "../x",
            r"a\..\outside",
            "/root",
            "C:/users",
            "COM1.txt",
            "dir/Nul",
            "a:b",
            "test.",
            "a//b",
            "x\0y",
        ] {
            assert!(relative(value, true).is_err(), "{value:?}");
        }
        assert!(relative("item/child", false).is_err());
        assert_eq!(
            relative(r"folder\sub/测试.bin", true).unwrap(),
            Path::new("folder/sub/测试.bin")
        );
    }
}
