//! Never open paths returned by a channel. A download event grants a
//! remote artifact, and local readers get a private copy made from its
//! byte stream. The local UUID is independent of both the wire GUID and
//! any suggested filename.
use super::{DEFAULT, PlaywrightBrowser, PlaywrightPage, state::State};
use crate::browser::{Download, actions::text, download};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt, sync::OnceCell};

const CHUNK: usize = 256 << 10;

pub(super) struct Item {
    info: Download,
    // Cancellation drops the partial file and permits a later retry.
    // Concurrent readers wait for the very same complete private copy.
    ready: OnceCell<Finished>,
}
struct Finished {
    state: String,
    size: u64,
    directory: Option<tempfile::TempDir>,
}
impl Item {
    fn info(&self) -> Download {
        let mut info = self.info.clone();
        if let Some(result) = self.ready.get() {
            info.state.clone_from(&result.state);
            info.received = result.size;
            info.total = result.size;
        }
        info
    }
    fn path(&self) -> Result<PathBuf> {
        let ready = self.ready.get().context("download still in progress")?;
        let dir = ready
            .directory
            .as_ref()
            .with_context(|| format!("download {}", ready.state))?;
        let path = dir.path().join(&self.info.id);
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file() && meta.len() == ready.size,
            "download was replaced"
        );
        Ok(path)
    }
}

impl State {
    pub(super) fn download_event(&mut self, page: &str, p: &Value) -> Result<()> {
        let tab = self.tab(page)?;
        let artifact = self.target(p, "artifact", "Artifact")?;
        ensure!(
            artifact.parent == self.objects[page].parent,
            "foreign download artifact"
        );
        let id = artifact.id.clone();
        ensure!(
            self.downloads.len() < 256 && !self.downloads.contains_key(&id),
            "too many or duplicate downloads"
        );
        let url = text(p, "url")?;
        let name = text(p, "suggestedFilename")?;
        ensure!(
            url.len() <= 128 << 10 && name.len() <= 8192,
            "download metadata too large"
        );
        let info = Download {
            id: id.clone(),
            tab: tab.id.clone(),
            url: url.into(),
            suggested_filename: name.into(),
            state: "inProgress".into(),
            total: 0,
            received: 0,
            sequence: artifact.order,
        };
        self.journal.push(&tab, "download", json!(info));
        self.downloads.insert(
            id,
            Arc::new(Item {
                info,
                ready: OnceCell::new(),
            }),
        );
        Ok(())
    }
    fn downloads_for(&self, tab: &str) -> Vec<Download> {
        let mut rows = self
            .downloads
            .values()
            .filter(|v| v.info.tab == tab)
            .map(|v| v.info())
            .collect::<Vec<_>>();
        rows.sort_by_key(|item| item.sequence);
        rows
    }
}

impl PlaywrightBrowser {
    // The close permit is acquired before creating the stream. It is
    // also used on timeout, decode error and cancellation during a write.
    pub(super) async fn copy_artifact(
        &self,
        id: &str,
        destination: &mut (impl tokio::io::AsyncWrite + Unpin),
        limit: Duration,
        max_bytes: u64,
    ) -> Result<u64> {
        let mut release = self.rpc.reserve_release().await?;
        let guid = self
            .rpc
            .state(|s| s.guid(id, "Artifact").map(String::from))?;
        // A save holds the remote artifact until the whole stream is
        // consumed. A plain stream can lose its backing file as soon
        // as the browser context closes. Never send a local path.
        let response = self
            .rpc
            .call(&guid, "saveAsStream", json!({}), limit)
            .await?;
        let stream = self.rpc.state(|s| -> Result<_> {
            let item = s.target(&response, "stream", "Stream")?;
            ensure!(
                item.parent == s.guid(id, "Artifact")?,
                "foreign artifact stream"
            );
            Ok(item.id.clone())
        })?;
        release.arm(stream.clone(), "Stream", "close", json!({}));
        let mut written = 0u64;
        loop {
            let source = self
                .rpc
                .state(|s| s.guid(&stream, "Stream").map(String::from))?;
            let part = self
                .rpc
                .call(&source, "read", json!({"size":CHUNK}), limit)
                .await?;
            let encoded = text(&part, "binary")?;
            if encoded.is_empty() {
                break;
            }
            ensure!(
                encoded.len() <= CHUNK.div_ceil(3) * 4,
                "artifact chunk too large"
            );
            let bytes = STANDARD.decode(encoded)?;
            written += bytes.len() as u64;
            ensure!(
                bytes.len() <= CHUNK && written <= max_bytes,
                "artifact exceeds {} MiB",
                max_bytes >> 20
            );
            destination.write_all(&bytes).await?;
        }
        destination.flush().await?;
        Ok(written)
    }

    async fn fetch_download(&self, id: &str, limit: Duration) -> Result<Finished> {
        let guid = self
            .rpc
            .state(|s| s.guid(id, "Artifact").map(String::from))?;
        let status = self.rpc.call(&guid, "failure", json!({}), limit).await?;
        if let Some(error) = status["error"].as_str().filter(|e| !e.is_empty()) {
            ensure!(error.len() <= 8192, "download error too large");
            return Ok(Finished {
                state: error.into(),
                size: 0,
                directory: None,
            });
        }
        let directory = tempfile::Builder::new()
            .prefix("cyberhand-download-")
            .tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
        }
        let mut output = tokio::fs::File::create_new(directory.path().join(id)).await?;
        let size = self
            .copy_artifact(id, &mut output, limit, 512 << 20)
            .await?;
        Ok(Finished {
            state: "completed".into(),
            size,
            directory: Some(directory),
        })
    }

    async fn download_item(
        &self,
        tab: &str,
        id: &str,
        wait: bool,
        limit: Duration,
    ) -> Result<Arc<Item>> {
        let lookup = |s: &mut State| {
            s.downloads
                .get(id)
                .filter(|v| v.info.tab == tab)
                .cloned()
                .context("unknown download for this tab")
        };
        let item = self.rpc.state(lookup)?;
        if wait {
            item.ready
                .get_or_try_init(|| self.fetch_download(id, limit))
                .await?;
            // Disposal can race the final disk write.
            self.rpc.state(lookup)?;
        }
        Ok(item)
    }

    pub(super) async fn download(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        if action == "downloads" {
            return Ok(json!(self.page(Some(tab))?.downloads()));
        }
        let id = text(p, "id")?;
        let wait = match action {
            "download-cancel" | "download-delete" => false,
            "download" => p["wait"] != false,
            _ => true,
        };
        let item = self.download_item(tab, id, wait, limit).await?;
        match action {
            "download-path" => Ok(json!(item.path()?)),
            "download-save" => download::save(fs::File::open(item.path()?)?).await,
            "download-read" => download::read(fs::File::open(item.path()?)?, p).await,
            "download-cancel" | "download-delete" => {
                let guid = self
                    .rpc
                    .state(|s| s.guid(id, "Artifact").map(String::from))?;
                let delete = action == "download-delete";
                self.rpc
                    .call(
                        &guid,
                        if delete { "delete" } else { "cancel" },
                        json!({}),
                        limit,
                    )
                    .await?;
                if delete {
                    self.rpc.state(|s| s.downloads.remove(id));
                }
                Ok(Value::Null)
            }
            _ => Ok(json!(item.info())),
        }
    }
}

impl PlaywrightPage<'_> {
    /// Metadata in event order. A remote peer reports completion on
    /// demand, without exposing its local filesystem or progress state.
    pub fn downloads(&self) -> Vec<Download> {
        self.browser.rpc.state(|s| s.downloads_for(&self.id))
    }
    /// Fetch a private local copy. It expires on deletion or disconnect
    /// and when the originating context is closed.
    pub async fn download_path(&self, id: &str) -> Result<PathBuf> {
        self.browser
            .download_item(&self.id, id, true, DEFAULT)
            .await?
            .path()
    }
    /// A fresh independent cursor on the downloaded bytes.
    pub async fn download_file(&self, id: &str) -> Result<fs::File> {
        Ok(fs::File::open(self.download_path(id).await?)?)
    }
    /// Cancel only a transfer announced for this page.
    pub async fn cancel_download(&self, id: &str) -> Result<()> {
        self.browser
            .download(&self.id, "download-cancel", &json!({"id":id}), DEFAULT)
            .await?;
        Ok(())
    }
}
