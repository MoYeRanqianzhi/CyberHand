//! Serialize a trace's file updates in event order, away from the
//! browser reader. Never block a renderer or a script callback on disk.
//! A stop barrier reports write failures instead of claiming a complete
//! live recording when a filesystem or queue limit interrupted it.
use super::directory::{Directory, Entry, Output};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Seek, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

fn prefix(name: &str) -> Result<()> {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|tail| {
            matches!(
                tail,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    ensure!(
        !name.is_empty()
            && name.len() <= 180
            && name.trim() == name
            && !device
            && !name.ends_with('.')
            && !name
                .chars()
                .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)),
        "expected a trace name without directory or device components"
    );
    Ok(())
}

#[derive(Clone)]
pub(super) struct Recording {
    directory: Arc<Directory>,
    name: String,
    ordinal: u64,
    live: bool,
    pub writer: Writer,
}

pub(super) struct Prepared {
    recording: Recording,
    trace: Output,
    network: Option<Output>,
}

impl Prepared {
    // Claim both names before changing a running trace. A conflict in
    // either file leaves the preceding segment usable and rolls back
    // only new files created by this attempt.
    pub async fn open(
        p: &Value,
        root: Option<PathBuf>,
        previous: Option<Recording>,
    ) -> Result<Option<Self>> {
        let first = p["action"] == "tracing-start";
        if !first && (p["action"] != "tracing-start-chunk" || previous.is_none()) {
            return Ok(None);
        }
        let live = if let Some(prev) = &previous {
            prev.live
        } else {
            p.get("live")
                .map(|v| v.as_bool().context("live must be a boolean"))
                .transpose()?
                .unwrap_or(false)
        };
        if previous.is_none() && root.is_none() && !live {
            return Ok(None);
        }
        let name = match p.get("name") {
            Some(v) => v.as_str().context("expected a trace name")?.to_owned(),
            None => previous
                .as_ref()
                .map(|r| r.name.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
        };
        prefix(&name)?;
        let recording = if let Some(mut prev) = previous {
            if prev.name == name {
                prev.ordinal += 1;
            } else {
                prev.name = name;
                prev.ordinal = 0;
            }
            prev
        } else {
            let directory =
                tokio::task::spawn_blocking(move || Directory::open(root.as_deref())).await??;
            Recording {
                directory,
                name,
                ordinal: 0,
                live,
                writer: Writer::new(),
            }
        };
        let prepared = tokio::task::spawn_blocking(move || -> Result<Self> {
            let trace = recording.directory.create(&recording.trace_name())?;
            let network = if recording.ordinal == 0 {
                Some(recording.directory.create(&recording.network_name())?)
            } else {
                None
            };
            // Fail on a linked resource directory before the first
            // browser event can be published into this recording.
            recording.directory.child("resources")?;
            Ok(Self {
                recording,
                trace,
                network,
            })
        })
        .await??;
        Ok(Some(prepared))
    }

    pub fn install(self, api: bool, rows: &[Arc<[u8]>]) -> Recording {
        let Self {
            recording,
            trace,
            network,
        } = self;
        let replay = if network.is_some() && !api {
            rows.to_vec()
        } else {
            vec![]
        };
        recording.writer.post(Message::Begin {
            trace,
            network,
            live: recording.live,
            api,
            root: recording.directory.clone(),
            replay,
        });
        recording
    }
}

impl Recording {
    fn trace_name(&self) -> String {
        if self.ordinal == 0 {
            format!("{}.trace", self.name)
        } else {
            format!("{}-chunk{}.trace", self.name, self.ordinal)
        }
    }
    fn network_name(&self) -> String {
        format!("{}.network", self.name)
    }
    pub fn receipt(&self) -> Value {
        // Preserve the host's path privacy for configured workspaces.
        // A private temporary directory is useful only while live.
        let mut info = json!({"name":self.name,"trace":self.trace_name(),"network":self.network_name(),"live":self.live});
        if self.directory.temporary() {
            info["temporaryDirectory"] = json!(self.directory.path())
        }
        info
    }
}

enum Message {
    Begin {
        trace: Output,
        network: Option<Output>,
        root: Arc<Directory>,
        live: bool,
        api: bool,
        replay: Vec<Arc<[u8]>>,
    },
    Action(Arc<[u8]>),
    Network(Arc<[u8]>),
    Resource(String, Arc<[u8]>),
    End(bool),
    Sync(oneshot::Sender<Result<()>>),
}

#[derive(Clone)]
pub(super) struct Writer {
    sender: mpsc::Sender<Message>,
    overflow: Arc<AtomicBool>,
}

impl Writer {
    pub fn same(&self, other: &Self) -> bool {
        self.sender.same_channel(&other.sender)
    }

    fn new() -> Self {
        let (sender, mut receiver) = mpsc::channel(4096);
        tokio::spawn(async move {
            let mut worker = Worker::default();
            let mut batch = Vec::with_capacity(64);
            while receiver.recv_many(&mut batch, 64).await != 0 {
                let Ok(result) = tokio::task::spawn_blocking(move || {
                    for operation in batch.drain(..) {
                        worker.apply(operation)
                    }
                    (worker, batch)
                })
                .await
                else {
                    return;
                };
                (worker, batch) = result;
            }
            // Closing the channel also handles a run that was stopped
            // without awaiting stop(). Clean up unpublished segments.
            tokio::task::spawn_blocking(move || drop(worker));
        });
        Self {
            sender,
            overflow: Default::default(),
        }
    }
    fn post(&self, message: Message) {
        if !self.overflow.load(Ordering::Relaxed) && self.sender.try_send(message).is_err() {
            self.overflow.store(true, Ordering::Relaxed);
        }
    }
    pub fn action(&self, line: Arc<[u8]>) {
        self.post(Message::Action(line))
    }
    pub fn network(&self, line: Arc<[u8]>) {
        self.post(Message::Network(line))
    }
    pub fn resource(&self, name: &str, data: Arc<[u8]>) {
        self.post(Message::Resource(name.into(), data))
    }
    pub fn end(&self, keep: bool) {
        self.post(Message::End(keep))
    }
    pub async fn sync(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.sender
            .send(Message::Sync(tx))
            .await
            .map_err(|_| anyhow::anyhow!("trace writer closed"))?;
        rx.await.context("trace writer stopped")??;
        ensure!(
            !self.overflow.load(Ordering::Relaxed),
            "trace writer queue full"
        );
        Ok(())
    }
}

#[derive(Default)]
struct Worker {
    trace: Option<Output>,
    network: Option<Output>,
    images: Vec<Entry>,
    folders: BTreeMap<String, Arc<Directory>>,
    root: Option<Arc<Directory>>,
    error: Option<String>,
}

impl Worker {
    fn apply(&mut self, op: Message) {
        if let Message::Sync(reply) = op {
            let _ = reply.send(match &self.error {
                Some(error) => Err(anyhow::anyhow!("{error}")),
                None => Ok(()),
            });
        } else if self.error.is_none()
            && let Err(e) = self.write(op)
        {
            self.error = Some(format!("trace write failed: {e:#}"));
            self.finish(false);
        }
    }

    fn finish(&mut self, keep: bool) {
        if let Some(mut trace) = self.trace.take() {
            trace.entry.keep |= keep;
            for image in &mut self.images {
                image.keep = trace.entry.keep
            }
            self.images.clear();
        }
    }

    fn write(&mut self, op: Message) -> Result<()> {
        match op {
            Message::Begin {
                mut trace,
                network,
                live,
                api,
                root,
                replay,
            } => {
                self.finish(false);
                self.root = Some(root);
                trace.entry.keep = live;
                self.trace = Some(trace);
                if let Some(mut output) = network {
                    for line in replay {
                        output.file.write_all(&line)?
                    }
                    output.entry.keep = true;
                    self.network = Some(output)
                } else if api {
                    let file = &mut self.network.as_mut().unwrap().file;
                    file.set_len(0)?;
                    file.rewind()?;
                }
            }
            Message::Action(data) => self
                .trace
                .as_mut()
                .context("closed trace chunk")?
                .file
                .write_all(&data)?,
            Message::Network(data) => self
                .network
                .as_mut()
                .context("closed network trace")?
                .file
                .write_all(&data)?,
            Message::Resource(name, data) => {
                let (dir, leaf) = name.split_once('/').context("invalid resource name")?;
                if !self.folders.contains_key(dir) {
                    let folder = self.root.as_ref().unwrap().child(dir)?;
                    self.folders.insert(dir.into(), folder);
                }
                let shared = matches!(dir, "resources" | "src");
                if let Some(mut entry) = self.folders[dir].resource(leaf, &data, shared)? {
                    if self
                        .trace
                        .as_ref()
                        .context("closed trace chunk")?
                        .entry
                        .keep
                    {
                        entry.keep = true
                    } else {
                        self.images.push(entry)
                    }
                }
            }
            Message::End(keep) => self.finish(keep),
            Message::Sync(_) => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::ApiTracing;
    use std::fs;

    #[tokio::test]
    async fn failed_resource_write_releases_the_api_context() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("nested/trace");
        let mut tracing = ApiTracing::with_directory(&root);
        tracing
            .command(
                &json!({"action":"tracing-start","name":"first","sources":true,"_source":"one"}),
            )
            .await?;
        tracing
            .command(&json!({"action":"tracing-stop","discard":true}))
            .await?;
        let origin = fs::read_dir(root.join("src"))?.next().unwrap()?.path();
        // An ambient file with the same source name must never be
        // overwritten, even when the recording requests a different ZIP.
        assert!(tracing.command(&json!({"action":"tracing-start","name":"second","sources":true,"_source":"two"})).await.is_err());
        assert!(!tracing.is_active());
        assert_eq!(fs::read(origin)?, b"one");
        tracing
            .command(&json!({"action":"tracing-start","name":"third","live":true}))
            .await?;
        tracing
            .command(&json!({"action":"tracing-stop","discard":true}))
            .await?;
        assert!(root.join("third.trace").exists());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linked_folders_and_replaced_action_logs_are_never_followed() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let alias = temp.path().join("link");
        symlink(outside.path(), &alias)?;
        assert!(Directory::open(Some(&alias.join("no-create"))).is_err());
        assert!(!outside.path().join("no-create").exists());
        symlink(outside.path(), temp.path().join("resources"))?;
        let mut bad = ApiTracing::with_directory(temp.path());
        assert!(
            bad.command(&json!({"action":"tracing-start","name":"test"}))
                .await
                .is_err()
        );
        assert!(!temp.path().join("test.trace").exists());
        let good = temp.path().join("good");
        let mut tracing = ApiTracing::with_directory(&good);
        tracing
            .command(&json!({"action":"tracing-start","name":"test"}))
            .await?;
        let path = good.join("test.trace");
        fs::rename(&path, good.join("moved"))?;
        fs::write(&path, b"replacement")?;
        tracing
            .command(&json!({"action":"tracing-stop","discard":true}))
            .await?;
        assert_eq!(fs::read(path)?, b"replacement");
        Ok(())
    }
}
