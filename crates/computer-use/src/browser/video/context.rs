//! One recording per page attachment, including popups that never become
//! selected. The browser process only sees screencast parameters. The host
//! chooses a directory and the recorder generates a fresh file name for each
//! page, independently of the URL, the site and its suggested names.
use super::{Config, Encoded, Video};
use crate::browser::{Browser, events::Target};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

/// Dimensions of the output video, in pixels. Both axes are rounded down
/// to even numbers to allow 4:2:0 chroma subsampling.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct VideoSize {
    pub width: u32,
    pub height: u32,
}

/// Context-wide video settings. An omitted directory creates a private
/// temporary directory whose lifetime follows the recording handles.
/// An explicit directory is supplied only by the trusted host.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoOptions {
    pub dir: Option<PathBuf>,
    pub size: Option<VideoSize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    /// Optional pointer and caption settings accepted by video-show-actions.
    pub show_actions: Option<Value>,
}

struct Folder {
    root: PathBuf,
    _temporary: Option<tempfile::TempDir>,
}

impl Folder {
    fn temporary() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("cyberhand-video-")
            .tempdir()?;
        Ok(Self {
            root: dir.path().canonicalize()?,
            _temporary: Some(dir),
        })
    }
}

struct Plan {
    folder: Arc<Folder>,
    config: Config,
    actions: Option<Value>,
}

#[derive(Clone)]
enum Progress {
    Active,
    Ready { digest: [u8; 32], metadata: Value },
    Failed(String),
    Deleted,
}

/// A page video can be read or exported after its page and context close.
/// It never follows selection. Holding this handle keeps a temporary video
/// alive even after its browser disconnects.
#[derive(Clone)]
pub struct RecordedVideo {
    folder: Arc<Folder>,
    path: PathBuf,
    state: watch::Sender<Progress>,
}

// One writer owns completion, while any number of artifact cursors
// can wait on the reader. Aborting a start or stop must also wake them.
pub(super) struct Writer(pub RecordedVideo);
impl Writer {
    pub async fn private(mp4: bool) -> Result<Self> {
        let folder = tokio::task::spawn_blocking(Folder::temporary).await??;
        Ok(Self(RecordedVideo::new(Arc::new(folder), mp4)))
    }

    pub async fn finish(self, data: Encoded) -> Result<()> {
        let movie = self.0.clone();
        let ready = tokio::task::spawn_blocking(move || movie.publish(data)).await??;
        self.0.state.send_replace(ready);
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.0.state.send_if_modified(|state| {
            if !matches!(state, Progress::Active) {
                return false;
            }
            *state = Progress::Failed("video capture interrupted".into());
            true
        });
    }
}

impl RecordedVideo {
    fn new(folder: Arc<Folder>, mp4: bool) -> Self {
        let ext = if mp4 { "mp4" } else { "webm" };
        let path = folder.root.join(format!("{}.{ext}", Uuid::new_v4()));
        Self {
            folder,
            path,
            state: watch::channel(Progress::Active).0,
        }
    }

    /// The eventual output path. Wait for closure before reading the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn complete(&self) -> Result<Progress> {
        let mut rx = self.state.subscribe();
        let done = rx
            .wait_for(|s| !matches!(s, Progress::Active))
            .await?
            .clone();
        if let Progress::Failed(e) = done {
            bail!("{e}")
        }
        Ok(done)
    }

    fn publish(&self, data: Encoded) -> Result<Progress> {
        ensure!(
            self.folder.root.canonicalize()? == self.folder.root,
            "video directory changed"
        );
        let mut file = tempfile::NamedTempFile::new_in(&self.folder.root)?;
        file.write_all(&data.bytes)?;
        file.flush()?;
        file.persist_noclobber(&self.path).map_err(|e| e.error)?;
        Ok(Progress::Ready {
            digest: Sha256::digest(&data.bytes).into(),
            metadata: data.metadata,
        })
    }

    // A directory may be writable by another application. Verify the
    // generated artifact before copying or removing it. Never copy an
    // arbitrary replacement file into a script response.
    fn open(&self) -> Result<fs::File> {
        ensure!(
            self.path.symlink_metadata()?.is_file() && self.path.canonicalize()? == self.path,
            "video file was replaced"
        );
        Ok(fs::File::open(&self.path)?)
    }

    fn read(&self, digest: [u8; 32]) -> Result<Vec<u8>> {
        let mut bytes = vec![];
        self.open()?.take(96 << 20).read_to_end(&mut bytes)?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&bytes)) == digest,
            "video content changed"
        );
        Ok(bytes)
    }

    // Private channel videos live in a host-created temporary directory.
    // Validate the exact open file, then rewind that same descriptor.
    // Concurrent saveAs calls get independent cursors without retaining
    // a movie-sized copy in memory for each pending stream.
    pub(in crate::browser) async fn stream(&self) -> Result<fs::File> {
        let Progress::Ready { digest, .. } = self.complete().await? else {
            bail!("video was deleted")
        };
        let movie = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut file = movie.open()?;
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 65536];
            let mut total = 0;
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                total += count;
                ensure!(total <= 96 << 20, "video file exceeds recording limit");
                hash.update(&buffer[..count]);
            }
            ensure!(
                <[u8; 32]>::from(hash.finalize()) == digest,
                "video content changed"
            );
            file.rewind()?;
            Ok(file)
        })
        .await?
    }

    pub(in crate::browser) async fn failure(&self) -> Option<String> {
        match self.complete().await {
            Ok(Progress::Ready { .. }) => None,
            Ok(_) => Some("video was deleted".into()),
            Err(error) => Some(error.to_string()),
        }
    }

    /// Wait for the page to close, then copy its movie to a new file.
    pub async fn save_as(&self, path: impl AsRef<Path>) -> Result<()> {
        let Progress::Ready { digest, .. } = self.complete().await? else {
            bail!("video was deleted")
        };
        let source = self.clone();
        let to = std::path::absolute(path)?;
        tokio::task::spawn_blocking(move || -> Result<()> {
            let bytes = source.read(digest)?;
            let mut file = tempfile::NamedTempFile::new_in(
                to.parent().context("expected a video output directory")?,
            )?;
            file.write_all(&bytes)?;
            file.persist_noclobber(to).map_err(|e| e.error)?;
            Ok(())
        })
        .await?
    }

    /// Remove only the original page recording. Saved copies are separate.
    pub async fn delete(&self) -> Result<()> {
        if let Progress::Ready { digest, .. } = self.complete().await? {
            let source = self.clone();
            tokio::task::spawn_blocking(move || -> Result<()> {
                source.read(digest)?;
                fs::remove_file(&source.path)?;
                source.state.send_replace(Progress::Deleted);
                Ok(())
            })
            .await??;
        }
        Ok(())
    }
}

struct Entry {
    context: String,
    movie: RecordedVideo,
    active: Option<Video>,
    last_image: Option<String>,
}

#[derive(Default)]
pub(in crate::browser) struct Recordings {
    plans: HashMap<String, Plan>,
    pages: HashMap<String, Entry>,
}

impl Recordings {
    pub fn attach(&mut self, t: &mut Target) -> Result<Option<Value>> {
        let Some(plan) = self.plans.get(&t.info.context) else {
            return Ok(None);
        };
        ensure!(!t.auto_video && t.video.is_none(), "tab already recording");
        // A site can open an arbitrary number of popups. Limit simultaneous
        // encoders as well as the number of retained completion handles.
        ensure!(
            self.pages.len() < 2048
                && self
                    .pages
                    .values()
                    .filter(|p| matches!(*p.movie.state.borrow(), Progress::Active))
                    .count()
                    < 16,
            "context video capacity reached"
        );
        let config = plan.config;
        let active = Some(Video::new(config, None, &Value::Null, &Value::Null)?);
        let movie = RecordedVideo::new(plan.folder.clone(), false);
        self.pages.insert(
            t.info.id.clone(),
            Entry {
                context: t.info.context.clone(),
                movie,
                active,
                last_image: None,
            },
        );
        t.auto_video = true;
        if let Some(style) = &plan.actions {
            t.decorations.insert(None, style.clone());
        }
        Ok(Some(
            json!({"format":"jpeg","quality":88,"maxWidth":config.width,
            "maxHeight":config.height,"everyNthFrame":1}),
        ))
    }

    pub fn frame(&mut self, tab: &str, p: &Value) {
        if let Some(active) = self.pages.get_mut(tab).and_then(|p| p.active.as_mut()) {
            active.frame(p)
        }
    }

    pub fn discard(&mut self, tab: &str) {
        self.pages.remove(tab);
    }

    pub fn finish(&mut self, tab: &str) {
        let Some(entry) = self.pages.get_mut(tab) else {
            return;
        };
        let Some(active) = entry.active.take() else {
            return;
        };
        let movie = entry.movie.clone();
        let last_image = entry.last_image.take();
        tokio::spawn(async move {
            let result = async {
                let data = active
                    .finish(last_image)
                    .await?
                    .context("missing context encoder")?;
                let out = movie.clone();
                tokio::task::spawn_blocking(move || out.publish(data)).await?
            }
            .await;
            movie
                .state
                .send_replace(result.unwrap_or_else(|e| Progress::Failed(format!("{e:#}"))));
        });
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if self.active.is_some() {
            self.movie
                .state
                .send_replace(Progress::Failed("video capture interrupted".into()));
        }
    }
}

impl Browser {
    /// Enable independent WebM recordings for this launched browser's default
    /// context or an explicitly created context. Call before opening pages
    /// to include their first document. Never record other attached tabs.
    pub async fn record_video(&self, context: Option<&str>, options: VideoOptions) -> Result<()> {
        ensure!(self.owned() || context.is_some(), "record an owned context");
        let key = self.setting_context(
            &self.selected,
            &json!({"context":context.unwrap_or_default()}),
        )?;
        let mut params = serde_json::to_value(&options)?;
        params["format"] = json!("webm");
        let viewport = self.wire.state(|s| {
            s.targets
                .iter()
                .find(|t| t.info.context == key)
                .map(|t| t.settings.viewport.clone())
                .unwrap_or_default()
        });
        let config = Config::parse(
            &params,
            &json!({"clientWidth":viewport["width"].as_u64().unwrap_or(800),
            "clientHeight":viewport["height"].as_u64().unwrap_or(450)}),
            false,
        )?;
        if let Some(actions) = &options.show_actions {
            ensure!(
                actions.is_object() && actions.to_string().len() <= 8192,
                "invalid video action settings"
            );
        }
        // Only a local caller or the trusted stdio driver can select a
        // directory. Network channels remove the field at admission and
        // must never inherit the hosting application's output folder.
        let directory = options
            .dir
            .or_else(|| (!self.guest).then(|| self.artifacts.root.clone()).flatten());
        let folder = tokio::task::spawn_blocking(move || -> Result<Folder> {
            if let Some(dir) = directory {
                fs::create_dir_all(&dir)?;
                ensure!(dir.is_dir(), "expected a video directory");
                Ok(Folder {
                    root: dir.canonicalize()?,
                    _temporary: None,
                })
            } else {
                Folder::temporary()
            }
        })
        .await??;
        let calls =
            self.wire.state(|s| -> Result<_> {
                ensure!(
                    !s.recordings.plans.contains_key(&key),
                    "context is already recording"
                );
                s.recordings.plans.insert(
                    key.clone(),
                    Plan {
                        folder: Arc::new(folder),
                        config,
                        actions: options.show_actions,
                    },
                );
                let mut calls = Vec::new();
                for t in s.targets.iter_mut().filter(|t| {
                    t.info.context == key && t.info.kind == "page" && !t.storage_document
                }) {
                    if let Some(params) = s.recordings.attach(t)? {
                        calls.push((t.session.clone(), params))
                    }
                }
                Ok(calls)
            })?;
        for (session, params) in calls {
            self.wire
                .call(&session, "Page.startScreencast", params)
                .await?;
        }
        Ok(())
    }

    /// Find a video by its stable tab ID, even after the tab was closed.
    pub fn recorded_video(&self, tab: &str) -> Option<RecordedVideo> {
        self.wire
            .state(|s| s.recordings.pages.get(tab).map(|p| p.movie.clone()))
    }

    // Capture the current pixels before an explicit close. The target
    // may have been painted just after CDP sent its last periodic frame.
    pub(in crate::browser) async fn video_before_close(
        &self,
        context: Option<&str>,
        tab: Option<&str>,
    ) {
        let ids = self.wire.state(|s| {
            s.targets
                .iter()
                .filter(|t| {
                    t.auto_video
                        && t.dialog.is_none()
                        && context.is_none_or(|c| t.info.context == c)
                        && tab.is_none_or(|id| id == t.info.id)
                })
                .map(|t| {
                    // A new compositor may not deliver its first paint
                    // before a short page closes. In that case the
                    // snapshot is the only source of pixels, not just
                    // an optional final update to an existing movie.
                    let first = s
                        .recordings
                        .pages
                        .get(&t.info.id)
                        .and_then(|entry| entry.active.as_ref())
                        .is_some_and(|video| video.last.is_none());
                    (
                        t.info.id.clone(),
                        Duration::from_secs(if first { 8 } else { 1 }),
                    )
                })
                .collect::<Vec<_>>()
        });
        futures_util::future::join_all(ids.into_iter().map(|(id, limit)| async move {
            if let Ok(page) = self.page(Some(&id))
                && let Ok(Ok(frame)) = tokio::time::timeout(
                    limit,
                    page.call(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","quality":88}),
                    ),
                )
                .await
            {
                self.wire.state(|s| {
                    if let Some(page) = s
                        .recordings
                        .pages
                        .get_mut(&id)
                        .filter(|p| p.active.is_some())
                    {
                        page.last_image = frame["data"]
                            .as_str()
                            .filter(|s| s.len() <= 12 << 20)
                            .map(str::to_owned);
                    }
                })
            }
        }))
        .await;
    }

    // Detach events can precede or follow the close reply. Taking the
    // encoder exactly once keeps either order safe, including native
    // window.close() and popups never seen by a script.
    pub(in crate::browser) async fn video_after_close(
        &self,
        context: Option<&str>,
        tab: Option<&str>,
    ) -> Result<()> {
        let movies = self.wire.state(|s| {
            let all = &mut s.recordings;
            if tab.is_none() {
                all.plans.retain(|key, _| context.is_some_and(|c| c != key));
            }
            let list = all
                .pages
                .iter()
                .filter(|(id, p)| {
                    context.is_none_or(|c| p.context == c) && tab.is_none_or(|t| t == *id)
                })
                .map(|(id, p)| (id.clone(), p.movie.clone()))
                .collect::<Vec<_>>();
            for (id, _) in &list {
                all.finish(id)
            }
            if self.guest && tab.is_none() {
                // The originating connection already holds the published
                // handles. The owner must not accumulate guest recordings.
                for (id, _) in &list {
                    all.pages.remove(id);
                }
            }
            list
        });
        let mut error = None;
        for (_, movie) in movies {
            if let Err(e) = movie.complete().await {
                error = Some(e)
            }
        }
        error.map_or(Ok(()), Err)
    }

    pub(in crate::browser) async fn video_artifact(
        &self,
        tab: &str,
        action: &str,
    ) -> Result<Value> {
        let movie = self.recorded_video(tab).context("no video for this page")?;
        if action == "page-video-path" {
            return Ok(json!(movie.path()));
        }
        // Pending saves yield the script's command slot. Its next action
        // may be the very close needed to complete this recording.
        if matches!(*movie.state.borrow(), Progress::Active) {
            tokio::time::sleep(Duration::from_millis(25)).await;
            return Ok(json!({"pending":true}));
        }
        if action == "page-video-delete" {
            movie.delete().await?;
            return Ok(Value::Null);
        }
        let Progress::Ready {
            digest,
            mut metadata,
        } = movie.complete().await?
        else {
            bail!("video was deleted")
        };
        let bytes = tokio::task::spawn_blocking(move || movie.read(digest)).await??;
        metadata["base64"] = json!(STANDARD.encode(bytes));
        Ok(metadata)
    }
}
