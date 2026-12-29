//! Page videos outlive both the page and its context. The peer's GUID
//! only identifies an artifact on this connection. It never names a
//! local file, even when the context has a recording directory.
use super::{PlaywrightBrowser, state::State};
use crate::browser::video;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, time::Duration};

#[derive(Default)]
pub(super) struct Movies {
    directories: HashMap<String, PathBuf>,
    pages: HashMap<String, Movie>,
}

struct Movie {
    id: String,
    context: String,
    directory: Option<PathBuf>,
}

impl Movies {
    pub fn saving(&self, context: &str) -> bool {
        self.directories.contains_key(context)
    }
    pub fn has(&self, tab: &str) -> bool {
        self.pages.contains_key(tab)
    }
    pub fn owns(&self, artifact: &str) -> bool {
        self.pages.values().any(|m| m.id == artifact)
    }
    pub fn forget(&mut self, kind: &str, id: &str) {
        match kind {
            "BrowserContext" => {
                self.directories.remove(id);
            }
            "Artifact" => self.pages.retain(|_, m| m.id != id),
            _ => {}
        }
    }
}

impl State {
    pub(super) fn page_video(&mut self, page: &str, context: &str) -> Result<()> {
        let p = self.object(page, "Page")?;
        ensure!(p.parent == context, "foreign page");
        if p.init["video"].is_null() {
            return Ok(());
        }
        let artifact = self.target(&p.init, "video", "Artifact")?;
        let ctx = self.object(context, "BrowserContext")?;
        ensure!(
            artifact.parent == ctx.parent
                && (self.object(&ctx.parent, "Browser").is_ok()
                    || self.object(&ctx.parent, "AndroidDevice").is_ok()),
            "foreign video artifact"
        );
        ensure!(
            self.movies.pages.len() < 2048
                && !self.movies.pages.values().any(|m| m.id == artifact.id),
            "too many or duplicate video artifacts"
        );
        let movie = Movie {
            id: artifact.id.clone(),
            context: ctx.id.clone(),
            directory: self.movies.directories.get(&ctx.id).cloned(),
        };
        self.movies.pages.insert(p.id.clone(), movie);
        Ok(())
    }
}

impl PlaywrightBrowser {
    pub(super) async fn video_directory(&self, context: &str, dir: &Value) -> Result<()> {
        if !dir.is_null() {
            let path = PathBuf::from(dir.as_str().context("expected a video directory")?);
            tokio::fs::create_dir_all(&path).await?;
            let root = tokio::fs::canonicalize(path).await?;
            ensure!(
                tokio::fs::metadata(&root).await?.is_dir(),
                "expected a video directory"
            );
            self.rpc
                .state(|s| s.movies.directories.insert(context.to_owned(), root));
        }
        Ok(())
    }

    // A directory explicitly granted by the host also receives
    // automatic copies. An absent directory leaves bytes at the peer
    // until saveAs is requested. Publish only complete files and never
    // replace a path that already exists, even in a shared workspace.
    pub(super) async fn finish_movies(
        &self,
        context: Option<&str>,
        page: Option<&str>,
    ) -> Result<()> {
        let movies = self.rpc.state(|s| {
            s.movies
                .pages
                .iter()
                .filter(|(tab, m)| {
                    context.is_none_or(|c| c == m.context) && page.is_none_or(|p| p == *tab)
                })
                .filter_map(|(tab, m)| Some((tab.clone(), m.id.clone(), m.directory.clone()?)))
                .collect::<Vec<_>>()
        });
        for (tab, id, root) in movies {
            ensure!(
                tokio::fs::canonicalize(&root).await? == root,
                "recording directory changed"
            );
            let target = root.join(format!("{id}.webm"));
            let temporary = tempfile::NamedTempFile::new_in(&root)?;
            let mut output = tokio::fs::File::from_std(temporary.reopen()?);
            self.copy_artifact(&id, &mut output, super::DEFAULT, 512 << 20)
                .await?;
            drop(output);
            ensure!(
                tokio::fs::canonicalize(&root).await? == root,
                "recording directory changed"
            );
            temporary.persist_noclobber(target).map_err(|e| e.error)?;
            self.rpc.state(|s| {
                if let Some(m) = s.movies.pages.get_mut(&tab) {
                    m.directory = None
                }
            });
        }
        Ok(())
    }

    pub(super) async fn video_artifact(
        &self,
        tab: &str,
        action: &str,
        limit: Duration,
    ) -> Result<Value> {
        let (id, active) = self.rpc.state(|s| -> Result<_> {
            let item = s.movies.pages.get(tab).context("no video for this page")?;
            Ok((item.id.clone(), s.guid(tab, "Page").is_ok()))
        })?;
        if action == "page-video-path" {
            bail!("a remote video has no local path. Use saveAs() to save a local copy")
        }
        // A script can launch a save before it closes the page. Yield
        // the serialized host slot so that close can actually execute.
        if active {
            tokio::time::sleep(Duration::from_millis(25)).await;
            return Ok(json!({"pending":true}));
        }
        if action == "page-video-delete" {
            let guid = self
                .rpc
                .state(|s| s.guid(&id, "Artifact").map(String::from))?;
            self.rpc.call(&guid, "delete", json!({}), limit).await?;
            self.rpc.state(|s| s.movies.pages.remove(tab));
            return Ok(Value::Null);
        }
        self.movie_data(&id, "webm", limit).await
    }

    pub(super) async fn movie_data(
        &self,
        id: &str,
        format: &str,
        limit: Duration,
    ) -> Result<Value> {
        let mut bytes = vec![];
        self.copy_artifact(id, &mut bytes, limit, 64 << 20).await?;
        let webm = format == "webm";
        tokio::task::spawn_blocking(move || {
            let mut data = if webm {
                video::webm_metadata(&bytes)?
            } else {
                video::mp4_metadata(&bytes)?
            };
            data["base64"] = json!(STANDARD.encode(bytes));
            Ok(data)
        })
        .await?
    }
}
