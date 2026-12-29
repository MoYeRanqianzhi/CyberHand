//! Artifact channels only grant access to files created by this browser.
//! A network peer can request bytes. Only the trusted local SDK can
//! request a host path or choose an export destination.
use super::channel::{Channel, Command, Object, Outcome, Scope, reference};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt},
    sync::Mutex,
};

type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub(super) type Streams = HashMap<String, Arc<Mutex<Reader>>>;
pub(super) struct Archive {
    bytes: Arc<[u8]>,
    // Only materialize a ZIP for a local path request. All readers of
    // the same handle see one file, removed with the archive capability.
    file: tokio::sync::OnceCell<tempfile::NamedTempFile>,
}
pub(super) type Archives = HashMap<String, Arc<Archive>>;

impl Channel {
    pub(super) fn publish_download(
        &mut self,
        page: &str,
        context: &str,
        scope: &Scope,
        data: &Value,
    ) -> Result<()> {
        // The page may close before a consumer starts reading. The
        // context retains the native directory and owns the artifact.
        let id = text(data, "id")?;
        let artifact = self.create(
            context,
            "Artifact",
            scope,
            json!({"absolutePath":""}),
            json!({"download":id}),
        );
        self.emit(page,"download",json!({"url":data["url"],"suggestedFilename":data["suggestedFilename"],"artifact":reference(&artifact)}));
        Ok(())
    }

    // Trace and HAR archives are already encoded. Share immutable
    // bytes across independent stream cursors, with an aggregate limit
    // even when a peer never releases any of its completed artifacts.
    pub(super) fn publish_archive(
        &mut self,
        parent: &str,
        scope: &Scope,
        bytes: Vec<u8>,
    ) -> Result<Value> {
        ensure!(
            self.archives.len() < 32
                && self
                    .archives
                    .values()
                    .map(|data| data.bytes.len())
                    .sum::<usize>()
                    + bytes.len()
                    <= 192 << 20,
            "release prior recording artifacts before exporting another archive"
        );
        let key = self.create(
            parent,
            "Artifact",
            scope,
            json!({"absolutePath":""}),
            Value::Null,
        );
        self.archives.insert(
            key.clone(),
            Arc::new(Archive {
                bytes: bytes.into(),
                file: Default::default(),
            }),
        );
        Ok(json!({"artifact":reference(&key)}))
    }

    pub(super) fn artifact_command(
        &mut self,
        guid: &str,
        object: &Object,
        method: &str,
        params: &Value,
    ) -> Result<Command> {
        let local = if matches!(method, "saveAs" | "pathAfterFinished") {
            let files = self
                .recordings
                .files
                .clone()
                .context("remote artifacts require a stream")?;
            let path = (method == "saveAs")
                .then(|| text(params, "path").map(std::path::PathBuf::from))
                .transpose()?;
            Some((files, path))
        } else {
            None
        };
        if let Some(archive) = self.archives.get(guid).cloned() {
            let bytes = archive.bytes.clone();
            if let Some((files, path)) = local {
                return Ok(Command::operation(Box::pin(async move {
                    if let Some(path) = path {
                        files.save(path, std::io::Cursor::new(bytes)).await?;
                        return Ok(Value::Null);
                    }
                    let file = archive
                        .file
                        .get_or_try_init(|| async move {
                            tokio::task::spawn_blocking(move || -> Result<_> {
                                use std::io::Write;
                                let mut file =
                                    tempfile::Builder::new().suffix(".zip").tempfile()?;
                                file.write_all(&bytes)?;
                                Ok(file)
                            })
                            .await?
                        })
                        .await?;
                    Ok(json!({"value":file.path()}))
                })));
            }
            return Ok(Command::Reply(match method {
                "stream" | "saveAsStream" => {
                    self.publish_reader(guid, &object.scope, Box::new(std::io::Cursor::new(bytes)))?
                }
                "delete" => {
                    self.dispose(guid);
                    Value::Null
                }
                "failure" => json!({}),
                "cancel" => Value::Null,
                _ => bail!("remote artifacts require a stream"),
            }));
        }
        if let Some(movie) = self.movies.get(guid).cloned() {
            // Waiting for the encoder cannot occupy the channel loop.
            // The client can ask for a stream before sending Page.close.
            let action = method.to_owned();
            return Ok(Command::Work(Box::pin(async move {
                if let Some((files, path)) = local {
                    if let Some(path) = path {
                        files.save(path, movie.stream().await?).await?;
                        return Ok(Outcome::Value(Value::Null));
                    }
                    if let Some(error) = movie.failure().await {
                        bail!("{error}")
                    }
                    return Ok(Outcome::Value(
                        json!({"value":super::driver::files::video_path(movie.path())}),
                    ));
                }
                match action.as_str() {
                    "stream" | "saveAsStream" => return Ok(Outcome::Stream(movie.stream().await?)),
                    "failure" => {
                        if let Some(error) = movie.failure().await {
                            return Ok(Outcome::Value(json!({"error":error})));
                        }
                    }
                    "delete" => movie.delete().await?,
                    "cancel" => {}
                    _ => bail!("remote videos require a stream"),
                }
                Ok(Outcome::Value(if action == "failure" {
                    json!({})
                } else {
                    Value::Null
                }))
            })));
        }
        let browser = self.browser.view();
        let scope = object.scope.clone();
        let id = text(&object.data, "download")?.to_owned();
        let action = method.to_owned();
        Ok(Command::Work(Box::pin(async move {
            let context = browser
                .contexts
                .get(&scope.context)
                .context("download context closed")?;
            let downloads = browser.transfers(&scope.tab, context)?;
            if let Some((files, path)) = local {
                if let Some(path) = path {
                    files.save(path, downloads.file(&id).await?).await?;
                    return Ok(Outcome::Value(Value::Null));
                }
                return Ok(Outcome::Value(json!({"value":downloads.path(&id).await?})));
            }
            match action.as_str() {
                "stream" | "saveAsStream" => {
                    return Ok(Outcome::Stream(downloads.file(&id).await?));
                }
                "failure" => {
                    let item = downloads.transfer(&id, true).await?;
                    if item.state != "completed" {
                        return Ok(Outcome::Value(json!({"error":item.state})));
                    }
                }
                "delete" => downloads.delete(&id).await?,
                "cancel" => downloads.cancel(&id).await?,
                _ => bail!("unsupported artifact operation"),
            }
            Ok(Outcome::Value(if action == "failure" {
                json!({})
            } else {
                Value::Null
            }))
        })))
    }

    pub(super) fn publish_stream(
        &mut self,
        parent: &str,
        scope: &Scope,
        file: std::fs::File,
    ) -> Result<Value> {
        self.publish_reader(parent, scope, Box::new(File::from_std(file)))
    }

    fn publish_reader(&mut self, parent: &str, scope: &Scope, reader: Reader) -> Result<Value> {
        ensure!(self.streams.len() < 128, "too many open artifact streams");
        let key = self.create(parent, "Stream", scope, json!({}), Value::Null);
        self.streams
            .insert(key.clone(), Arc::new(Mutex::new(reader)));
        Ok(json!({"stream":reference(&key)}))
    }

    pub(super) fn stream_command(
        &mut self,
        guid: &str,
        method: &str,
        p: &Value,
    ) -> Result<Command> {
        if method == "close" {
            let completed = self
                .objects
                .get(guid)
                .filter(|o| o.data["complete"] == true)
                .map(|o| o.parent.clone());
            self.dispose(guid);
            if let Some(parent) = completed
                && !self.objects.values().any(|o| o.parent == parent)
            {
                self.dispose(&parent);
            }
            return Ok(Command::Reply(Value::Null));
        }
        ensure!(method == "read", "unsupported stream operation");
        let source = self.streams.get(guid).context("stream closed")?.clone();
        let size = p
            .get("size")
            .map(|s| s.as_u64().context("expected a byte count"))
            .transpose()?
            .unwrap_or(256 << 10)
            .min(256 << 10);
        ensure!(size > 0, "expected a positive byte count");
        // Serialize reads of a single cursor. A slow reader never holds
        // the channel loop or an unrelated independent cursor.
        Ok(Command::operation(Box::pin(async move {
            let mut file = source.lock().await;
            let mut bytes = vec![0; size as usize];
            let count = file.read(&mut bytes).await?;
            Ok(json!({"binary":STANDARD.encode(&bytes[..count])}))
        })))
    }
}
