//! Local browsers write to private per-context directories. A page's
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

// Chromium's default download policy belongs to the profile, even when
// several independent CDP clients share it. Give one controller ownership
// until its last outstanding page operation releases the directory. Named
// kernel objects go away on a crash and never create a stale lock file.
#[cfg(windows)]
type Claim = std::os::windows::io::OwnedHandle;
#[cfg(target_os = "linux")]
type Claim = std::os::unix::net::UnixDatagram;

#[cfg(windows)]
fn claim(name: &str) -> Result<Claim> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateEventW,
    };
    let name: Vec<u16> = format!("Local\\{name}\0").encode_utf16().collect();
    // SAFETY: name is a terminated UTF-16 string. Read the creation
    // status before any further Win32 call, and always close our handle,
    // including the duplicate returned when somebody owns this name.
    let (raw, status) = unsafe {
        let raw = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        (raw, GetLastError())
    };
    if raw.is_null() {
        return Err(std::io::Error::from_raw_os_error(status as i32).into());
    }
    // SAFETY: CreateEventW returned a new owned handle.
    let owner = unsafe { Claim::from_raw_handle(raw) };
    ensure!(
        status != ERROR_ALREADY_EXISTS,
        "default download policy already in use. Connect with noDefaults and use an isolated context"
    );
    Ok(owner)
}

#[cfg(target_os = "linux")]
fn claim(name: &str) -> Result<Claim> {
    use std::os::{linux::net::SocketAddrExt, unix::net::SocketAddr};
    // No files or listener task. Only the lifetime of the bound name
    // matters here, and no datagrams are ever sent or read.
    Claim::bind_addr(&SocketAddr::from_abstract_name(name)?).context(
        "default download policy already in use. Connect with noDefaults and use an isolated context"
    )
}

// Darwin does not have Linux's abstract datagram namespace. The lock
// lives on an open file description and is released on process death.
// Do not unlink a live lock file and create a second, unrelated inode.
#[cfg(target_os = "macos")]
type Claim = std::fs::File;

#[cfg(target_os = "macos")]
fn claim(name: &str) -> Result<Claim> {
    crate::session::lock(
        &std::env::temp_dir().join(name),
        "default download policy already in use. Connect with noDefaults and use an isolated context",
    )
}

pub(super) struct Directory {
    dir: tempfile::TempDir,
    _claim: Option<Claim>,
}
impl Directory {
    fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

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
            // Chrome can deliver events for the shared profile to a
            // client that manages downloads in a private context only.
            // Never journal, expose or cancel another client's download.
            if self.cdp_default.as_ref().is_some_and(|default| {
                if default == &origin.info.context {
                    !self.default_downloads
                } else {
                    // Guest contexts are created by this wire as well.
                    // The event journal filters their native context IDs
                    // against each connection's own published set.
                    (!self.local_files && !self.owned)
                        || !(self.cdp_contexts.contains(&origin.info.context)
                            || self.guest_contexts.contains(&origin.info.context))
                }
            }) {
                return vec![];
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
                // A denied WebKit transfer can have a suggested name
                // without a subsequent downloadFinished notification.
                // The policy is definitive even if a late event follows.
                state: if self.denied_downloads.contains(&origin.info.context) {
                    "canceled"
                } else {
                    "inProgress"
                }
                .into(),
                total: 0,
                received: 0,
                sequence: self.sequence,
            };
            self.journal.push(&origin.info, "download", json!(info));
            self.downloads.push(Item {
                info,
                context: origin.info.context.clone(),
            });
        } else if let Some(row) = self
            .downloads
            .iter_mut()
            .find(|d| d.info.id == id && d.info.state == "inProgress")
        {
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

    pub fn owns_downloads(&self, context: &str) -> bool {
        self.downloads.iter().any(|row| row.context == context)
    }

    pub fn forget_downloads(&mut self, context: &str) {
        self.denied_downloads.remove(context);
        self.downloads.retain(|row| row.context != context)
    }
}

impl Browser {
    pub(super) async fn init_downloads(&mut self, context: &str) -> Result<()> {
        if !self.is_local() || self.extension.is_some() {
            return Ok(());
        }
        let owner = if context.is_empty() {
            use sha2::{Digest, Sha256};
            self.wire
                .state(|s| s.cdp_default.clone())
                .map(|id| {
                    claim(&format!(
                        "CyberHand.Download.{:x}",
                        Sha256::digest(id.as_bytes())
                    ))
                })
                .transpose()?
        } else {
            None
        };
        let mut builder = tempfile::Builder::new();
        builder.prefix("cyberhand-download-");
        let dir = if let Some(parent) = self
            .artifacts
            .downloads
            .as_ref()
            .or(self.artifacts.root.as_ref())
        {
            fs::create_dir_all(parent)?;
            let parent = parent.canonicalize()?;
            // Chrome accepts a verbatim drive path in setDownloadBehavior
            // but subsequently cancels the transfer. Use ordinary drive
            // syntax only if both spellings still resolve to the same folder.
            #[cfg(windows)]
            let parent = if let Some(plain) = parent.to_str().and_then(|s| s.strip_prefix(r"\\?\"))
                && std::path::Path::new(plain).is_absolute()
                && std::path::Path::new(plain).canonicalize()? == parent
            {
                PathBuf::from(plain)
            } else {
                parent
            };
            builder.tempdir_in(parent)?
        } else {
            builder.tempdir()?
        };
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
        if context.is_empty() {
            self.wire.state(|s| s.default_downloads = true);
        }
        self.download_dirs
            .insert(context.to_owned(), Directory { dir, _claim: owner }.into());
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

    /// Set acceptance for this context without redirecting a user's
    /// existing browser or an unrelated signed-in profile.
    pub async fn accept_downloads(&self, accept: bool) -> Result<()> {
        self.browser
            .download_policy(&self.context_id()?, accept)
            .await
    }

    fn transfers(&self) -> Result<Transfers<'_>> {
        self.browser.transfers(&self.id, &self.context_id()?)
    }

    /// The private copy lasts until deletion or context shutdown. The
    /// browser's suggested filename never participates in its path.
    pub async fn download_path(&self, id: &str) -> Result<PathBuf> {
        self.transfers()?.path(id).await
    }

    /// Wait for completion and return an open handle. Embedders can
    /// stream large downloads without copying them into JSON.
    pub async fn download_file(&self, id: &str) -> Result<fs::File> {
        self.transfers()?.file(id).await
    }

    pub async fn cancel_download(&self, id: &str) -> Result<()> {
        self.transfers()?.cancel(id).await
    }
}

impl Browser {
    // A page may close between downloadWillBegin and the first read.
    // Retain the original tab identity, and recheck the current view's
    // right to its recorded context even when no live page remains.
    pub(super) async fn download(&self, tab: &str, action: &str, p: &Value) -> Result<Value> {
        let id = text(p, "id")?;
        let context = self
            .wire
            .state(|s| {
                s.downloads
                    .iter()
                    .find(|d| {
                        d.info.tab == tab && d.info.id == id && self.visible_context(s, &d.context)
                    })
                    .map(|d| d.context.clone())
            })
            .context("unknown download for this tab")?;
        let owner = self.transfers(tab, &context)?;
        match action {
            "download-path" => return Ok(json!(owner.path(id).await?)),
            "download-read" => return read(owner.file(id).await?, p).await,
            "download-cancel" => owner.cancel(id).await?,
            "download-delete" => owner.delete(id).await?,
            "download-save" => return save(owner.file(id).await?).await,
            _ => return Ok(json!(owner.transfer(id, p["wait"] != false).await?)),
        }
        Ok(Value::Null)
    }
}

// An artifact is owned by its context and can outlive the initiating
// tab. Only host-recorded tab and directory IDs may construct this view.
pub(super) struct Transfers<'a> {
    browser: &'a Browser,
    tab: &'a str,
    key: &'a str,
}

impl Browser {
    fn download_key(&self, context: &str) -> Result<&str> {
        // Published default contexts have a native ID too. Their private
        // download directory is registered under the empty key.
        let key = if self
            .contexts
            .iter()
            .any(|(name, id)| !name.is_empty() && id == context)
        {
            context
        } else {
            ""
        };
        let (key, _) = self.download_dirs.get_key_value(key)
            .context("download capture requires a managed local context. For local CDP, use isLocal and create an isolated context")?;
        Ok(key)
    }
    pub(super) fn transfers<'a>(&'a self, tab: &'a str, context: &str) -> Result<Transfers<'a>> {
        Ok(Transfers {
            browser: self,
            tab,
            key: self.download_key(context)?,
        })
    }
    // Browser policy is scoped by native context ID. Configure it before
    // the first document can start a download, even with no selected page.
    pub(super) async fn download_policy(&self, context: &str, accept: bool) -> Result<()> {
        let key = self.download_key(context)?;
        let mut p = json!({"behavior":if accept{"allowAndName"}else{"deny"},"eventsEnabled":true});
        if accept {
            p["downloadPath"] = json!(self.download_dirs[key].path())
        }
        if !key.is_empty() {
            p["browserContextId"] = json!(key)
        }
        self.wire.call("", "Browser.setDownloadBehavior", p).await?;
        self.wire.state(|s| {
            if accept {
                s.denied_downloads.remove(context);
            } else {
                s.denied_downloads.insert(context.to_owned());
            }
        });
        Ok(())
    }
}

impl Transfers<'_> {
    pub(super) async fn transfer(&self, id: &str, wait: bool) -> Result<Download> {
        self.browser
            .wire
            .wait(|s| {
                let Some(row) = s
                    .downloads
                    .iter()
                    .find(|d| d.info.tab == self.tab && d.info.id == id)
                else {
                    return Some(Err(anyhow::anyhow!("unknown download for this tab")));
                };
                (!wait || row.info.state != "inProgress").then(|| Ok(row.info.clone()))
            })
            .await?
    }

    pub(super) async fn path(&self, id: &str) -> Result<PathBuf> {
        let info = self.transfer(id, true).await?;
        ensure!(info.state == "completed", "download {}", info.state);
        let path = self.browser.download_dirs[self.key].path().join(info.id);
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_file(), "expected a downloaded file");
        Ok(path)
    }

    pub(super) async fn file(&self, id: &str) -> Result<fs::File> {
        let file = fs::File::open(self.path(id).await?)?;
        ensure!(file.metadata()?.is_file(), "expected a downloaded file");
        Ok(file)
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<()> {
        let key = self.key;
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

    pub(super) async fn delete(&self, id: &str) -> Result<()> {
        let info = self.transfer(id, true).await?;
        if info.state == "completed" {
            fs::remove_file(self.browser.download_dirs[self.key].path().join(info.id))?;
        }
        self.browser
            .wire
            .state(|s| s.downloads.retain(|x| x.info.id != id));

        Ok(())
    }
}

pub(super) async fn read(mut file: fs::File, p: &Value) -> Result<Value> {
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

    tokio::task::spawn_blocking(move || {
        let total = file.metadata()?.len();
        ensure!(offset <= total, "download offset past end");
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::with_capacity(length as usize);
        file.take(length).read_to_end(&mut bytes)?;
        ensure!(!bytes.is_empty() || offset == total, "incomplete download");
        let end = offset + bytes.len() as u64 >= total;
        Ok(json!({"base64":STANDARD.encode(&bytes),"end":end}))
    })
    .await?
}

pub(super) async fn save(file: fs::File) -> Result<Value> {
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
    Ok(json!({"mime":"application/octet-stream","base64":encoded}))
}
