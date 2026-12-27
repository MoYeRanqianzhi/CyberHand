//! Launched browsers write to private per-context directories. A page's
//! suggested filename and the remote debugger's filePath are metadata only.
//! Neither can select a local file to read, replace or delete.
use super::{
    Browser, Page,
    actions::text,
    events::{Effect, State},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};
use uuid::Uuid;

/// A handle belongs to the originating page and expires with its context.
/// A transfer in progress may have an unknown total size.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: String,
    pub tab: String,
    pub url: String,
    pub suggested_filename: String,
    pub state: String,
    pub total: u64,
    pub received: u64,
    pub sequence: u64,
}

pub(super) struct Item {
    pub info: Download,
    context: String,
}

impl State {
    pub fn download_event(&mut self, method: &str, p: &Value) -> Vec<Effect> {
        let Some(id) = p["guid"].as_str() else {
            return vec![];
        };
        // Check the spelling as well as the parsed ID. Native GUIDs are
        // single path components, not arbitrary remote filesystem names.
        if !Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
            return vec![];
        }
        if method == "Browser.downloadWillBegin" {
            let Some(frame) = p["frameId"].as_str() else {
                return vec![];
            };
            let Some(mut origin) = self
                .targets
                .iter()
                .find(|t| t.native == frame || t.worlds.contains_key(frame))
            else {
                return vec![];
            };
            while origin.info.kind != "page" {
                let Some(parent) = self.targets.iter().find(|t| t.session == origin.parent) else {
                    return vec![];
                };
                origin = parent;
            }
            if self.downloads.len() >= 256 || p["url"].as_str().is_some_and(|v| v.len() > 128 << 10)
            {
                return vec![(
                    String::new(),
                    "Browser.cancelDownload",
                    json!({"guid":id,"browserContextId":origin.info.context}),
                )];
            }
            let info = Download {
                id: id.into(),
                tab: origin.info.id.clone(),
                url: p["url"].as_str().unwrap_or("").into(),
                suggested_filename: p["suggestedFilename"].as_str().unwrap_or("").into(),
                state: "inProgress".into(),
                total: 0,
                received: 0,
                sequence: self.sequence,
            };
            self.journal.push(&origin.info, "download", json!(info));
            self.downloads.push(Item {
                info,
                context: origin.info.context.clone(),
            });
        } else if let Some(row) = self.downloads.iter_mut().find(|d| d.info.id == id) {
            row.info.state = p["state"].as_str().unwrap_or("canceled").into();
            row.info.received = p["receivedBytes"].as_f64().unwrap_or_default() as u64;
            row.info.total = p["totalBytes"].as_f64().unwrap_or_default() as u64;
            if row.info.state == "inProgress" && row.info.received.max(row.info.total) > 512 << 20 {
                return vec![(
                    String::new(),
                    "Browser.cancelDownload",
                    json!({"guid":id,"browserContextId":row.context}),
                )];
            }
        }
        vec![]
    }

    pub fn forget_downloads(&mut self, context: &str) {
        self.downloads.retain(|row| row.context != context)
    }
}

impl Browser {
    pub(super) async fn init_downloads(&mut self, context: &str) -> Result<()> {
        if self.process.is_none() {
            return Ok(());
        }
        let dir = tempfile::Builder::new()
            .prefix("cyberhand-download-")
            .tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
        }
        let mut p =
            json!({"behavior":"allowAndName","downloadPath":dir.path(),"eventsEnabled":true});
        if !context.is_empty() {
            p["browserContextId"] = json!(context)
        }
        self.wire.call("", "Browser.setDownloadBehavior", p).await?;
        self.download_dirs.insert(context.to_owned(), dir.into());
        Ok(())
    }
}

impl Page<'_> {
    /// Transfers started in this tab, including those still in flight.
    pub fn downloads(&self) -> Vec<Download> {
        self.browser.wire.state(|s| {
            s.downloads
                .iter()
                .filter(|d| d.info.tab == self.id)
                .map(|d| d.info.clone())
                .collect()
        })
    }

    fn download_key(&self) -> Result<String> {
        let id = self.context_id()?;
        let key = if self.browser.contexts.values().any(|k| k == &id) {
            id
        } else {
            String::new()
        };
        ensure!(
            self.browser.download_dirs.contains_key(&key),
            "download capture requires a browser launched by CyberHand"
        );
        Ok(key)
    }

    /// Set acceptance for this context without redirecting a user's
    /// existing browser or an unrelated signed-in profile.
    pub async fn accept_downloads(&self, accept: bool) -> Result<()> {
        let key = self.download_key()?;
        let mut p = json!({"behavior":if accept{"allowAndName"}else{"deny"},"eventsEnabled":true});
        if accept {
            p["downloadPath"] = json!(self.browser.download_dirs[&key].path())
        }
        if !key.is_empty() {
            p["browserContextId"] = json!(key)
        }
        self.browser
            .wire
            .call("", "Browser.setDownloadBehavior", p)
            .await?;
        Ok(())
    }

    async fn transfer(&self, id: &str, wait: bool) -> Result<Download> {
        self.browser
            .wire
            .wait(|s| {
                let Some(row) = s
                    .downloads
                    .iter()
                    .find(|d| d.info.tab == self.id && d.info.id == id)
                else {
                    return Some(Err(anyhow::anyhow!("unknown download for this tab")));
                };
                (!wait || row.info.state != "inProgress").then(|| Ok(row.info.clone()))
            })
            .await?
    }

    /// The private copy lasts until deletion or context shutdown. The
    /// browser's suggested filename never participates in its path.
    pub async fn download_path(&self, id: &str) -> Result<PathBuf> {
        let key = self.download_key()?;
        let info = self.transfer(id, true).await?;
        ensure!(info.state == "completed", "download {}", info.state);
        let path = self.browser.download_dirs[&key].path().join(info.id);
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_file(), "expected a downloaded file");
        Ok(path)
    }

    /// Wait for completion and return an open handle. Embedders can
    /// stream large downloads without copying them into JSON.
    pub async fn download_file(&self, id: &str) -> Result<fs::File> {
        let path = self.download_path(id).await?;
        let file = fs::File::open(path)?;
        ensure!(file.metadata()?.is_file(), "expected a downloaded file");
        Ok(file)
    }

    pub async fn cancel_download(&self, id: &str) -> Result<()> {
        let key = self.download_key()?;
        let info = self.transfer(id, false).await?;
        if info.state == "inProgress" {
            let mut params = json!({"guid":info.id});
            if !key.is_empty() {
                params["browserContextId"] = json!(key)
            }
            self.browser
                .wire
                .call("", "Browser.cancelDownload", params)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn download(&self, action: &str, p: &Value) -> Result<Value> {
        let key = self.download_key()?;
        if action == "downloads" {
            return Ok(json!(self.downloads()));
        }
        let id = text(p, "id")?;
        match action {
            "download-path" => return Ok(json!(self.download_path(id).await?)),
            "download-read" => {
                // Each pull checks the owning tab and current lifetime.
                // There is no open file or background producer to retire
                // when a consumer breaks out of a loop or is cancelled.
                let offset = p["offset"].as_u64().context("expected a byte offset")?;
                let length = p
                    .get("length")
                    .map(|n| n.as_u64().context("expected a byte count"))
                    .transpose()?
                    .unwrap_or(128 << 10);
                ensure!(
                    (1..=256 << 10).contains(&length),
                    "read between 1 and 262144 bytes"
                );
                let mut file = self.download_file(id).await?;
                return tokio::task::spawn_blocking(move || {
                    let total = file.metadata()?.len();
                    ensure!(offset <= total, "download offset past end");
                    file.seek(SeekFrom::Start(offset))?;
                    let mut bytes = Vec::with_capacity(length as usize);
                    file.take(length).read_to_end(&mut bytes)?;
                    ensure!(!bytes.is_empty() || offset == total, "incomplete download");
                    let end = offset + bytes.len() as u64 >= total;
                    Ok(json!({"base64":STANDARD.encode(&bytes),"end":end}))
                })
                .await?;
            }
            "download-cancel" => self.cancel_download(id).await?,
            "download-delete" => {
                let info = self.transfer(id, true).await?;
                if info.state == "completed" {
                    fs::remove_file(self.browser.download_dirs[&key].path().join(info.id))?;
                }
                self.browser
                    .wire
                    .state(|s| s.downloads.retain(|x| x.info.id != id));
            }
            "download-save" => {
                let file = self.download_file(id).await?;
                let encoded = tokio::task::spawn_blocking(move || -> Result<_> {
                    let mut bytes = Vec::new();
                    file.take((64 << 20) + 1).read_to_end(&mut bytes)?;
                    ensure!(
                        bytes.len() <= 64 << 20,
                        "use download_file to stream a download over 64 MiB"
                    );
                    Ok(STANDARD.encode(bytes))
                })
                .await??;
                return Ok(json!({"mime":"application/octet-stream","base64":encoded}));
            }
            _ => return Ok(json!(self.transfer(id, p["wait"] != false).await?)),
        }
        Ok(Value::Null)
    }
}
