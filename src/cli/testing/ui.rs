//! One interactive session per command. The web client selects stable
//! test IDs from a host-collected plan. It cannot send code, filenames,
//! launch options or environment variables to the scheduler.
use super::super::{
    trace::Viewer,
    viewer::{Asset, HTML, Site, TEXT, Window, read_limited, regular},
};
use super::{Args, config::Options, discover::Group};
use anyhow::{Context, Result, bail, ensure};
use hyper::body::Bytes;
use serde_json::{Value, json};
use std::{
    cell::{Cell, Ref, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

#[derive(clap::Args, Default)]
pub(super) struct Flags {
    /// Select, run and watch collected tests interactively.
    #[arg(long)]
    ui: bool,
    /// Loopback host for the interactive test viewer.
    #[arg(long)]
    ui_host: Option<String>,
    /// Interactive viewer port. Zero selects a free port.
    #[arg(long)]
    ui_port: Option<u16>,
    /// Print the private viewer address without opening a window.
    #[arg(long, alias = "no-open")]
    ui_no_open: bool,
    /// Executable for the viewer, separate from test browser presets.
    #[arg(long)]
    ui_executable: Option<PathBuf>,
    /// Close the viewer after this many milliseconds.
    #[arg(long, default_value_t = 0)]
    ui_timeout: u64,
}
impl Flags {
    pub fn enabled(&self) -> bool {
        self.ui
            || self.ui_host.is_some()
            || self.ui_port.is_some()
            || self.ui_no_open
            || self.ui_executable.is_some()
            || self.ui_timeout > 0
    }
}

type Ids = BTreeSet<String>;
type Stamp = Option<(SystemTime, u64)>;
fn stamp(path: &Path) -> Stamp {
    let info = path.symlink_metadata().ok()?;
    info.is_file()
        .then_some((info.modified().ok()?, info.len()))
}
struct Entry {
    declaration: Value,
    sources: Arc<[crate::script::Source]>,
    status: String,
    duration: Option<u64>,
    last: Value,
    attempt: Value,
    files: Vec<Artifact>,
}
struct Artifact {
    id: String,
    file: PathBuf,
    name: String,
    content_type: String,
    trace: bool,
}
struct Catalog {
    root: PathBuf,
    entries: BTreeMap<String, Entry>,
    order: Vec<String>,
    files: BTreeMap<PathBuf, Stamp>,
    summary: Value,
    error: Option<String>,
}
impl Catalog {
    fn entry(&self, id: &str) -> Result<&Entry> {
        self.entries.get(id).context("unknown test selection")
    }
    fn artifact(&self, id: &str) -> Result<&Artifact> {
        self.entries
            .values()
            .flat_map(|e| &e.files)
            .find(|f| f.id == id)
            .context("unknown test artifact")
    }
}
impl Entry {
    fn clear(&mut self) {
        self.status = "queued".into();
        self.files.clear();
        self.duration = None;
        self.attempt = Value::Null;
        self.last = Value::Null;
    }
}

pub(super) struct Session {
    catalog: RefCell<Catalog>,
    revision: watch::Sender<u64>,
    busy: Cell<bool>,
    list: Cell<bool>,
    selected: RefCell<Option<Ids>>,
    watching: RefCell<Option<Ids>>,
    pending: Notify,
    cancel: Notify,
    stopped: Cell<bool>,
    archive: RefCell<Option<(String, Rc<Viewer>)>>,
}
impl Session {
    fn new() -> Self {
        Self {
            catalog: RefCell::new(Catalog {
                root: PathBuf::new(),
                entries: BTreeMap::new(),
                order: vec![],
                files: BTreeMap::new(),
                summary: Value::Null,
                error: None,
            }),
            revision: watch::channel(0).0,
            busy: Cell::new(false),
            list: Cell::new(true),
            selected: RefCell::new(None),
            watching: RefCell::new(None),
            pending: Notify::new(),
            cancel: Notify::new(),
            stopped: Cell::new(false),
            archive: RefCell::new(None),
        }
    }
    pub fn listing(&self) -> bool {
        self.list.get()
    }
    pub fn stopped(&self) -> bool {
        self.stopped.get()
    }
    pub fn selected(&self) -> Option<Ref<'_, Ids>> {
        Ref::filter_map(self.selected.borrow(), Option::as_ref).ok()
    }
    fn changed(&self) {
        self.revision.send_modify(|r| *r += 1)
    }
    fn schedule(&self, listing: bool, selected: Option<Ids>) -> Result<()> {
        ensure!(!self.busy.get(), "a test run is active");
        self.busy.set(true);
        self.list.set(listing);
        self.selected.replace(selected);
        self.stopped.set(false);
        self.catalog.borrow_mut().error = None;
        self.archive.take();
        self.pending.notify_one();
        self.changed();
        Ok(())
    }
    fn stop(&self) {
        if self.busy.get() && !self.stopped.replace(true) {
            self.cancel.notify_waiters();
            self.changed();
        }
    }
    pub fn collected(&self, options: &Options, groups: &[Group]) -> Result<()> {
        let mut state = self.catalog.borrow_mut();
        let mut old = if self.listing() {
            state.order.clear();
            state.files.clear();
            std::mem::take(&mut state.entries)
        } else {
            state.summary = Value::Null;
            BTreeMap::new()
        };
        state.root = options.root.clone();
        for group in groups {
            for source in group.code.sources.iter() {
                let path = PathBuf::from(&source.file);
                let stamp = stamp(&path);
                state.files.insert(path, stamp);
            }
            for case in &group.cases {
                let id = case.key.clone();
                let description = group.describe(case);
                let prior = old.remove(&id);
                if !state.entries.contains_key(&id) {
                    state.order.push(id.clone())
                }
                let entry = state.entries.entry(id).or_insert_with(|| {
                    prior.unwrap_or_else(|| Entry {
                        declaration: Value::Null,
                        sources: group.code.sources.clone(),
                        status: "idle".into(),
                        duration: None,
                        last: Value::Null,
                        attempt: Value::Null,
                        files: vec![],
                    })
                });
                entry.declaration = description;
                entry.sources = group.code.sources.clone();
                if !self.listing() {
                    entry.clear()
                }
            }
        }
        if self.listing()
            && let Some(mut ids) = self.watching.take()
        {
            ids.retain(|id| state.entries.contains_key(id));
            if !ids.is_empty() {
                self.watching.replace(Some(ids));
            }
        }
        self.changed();
        Ok(())
    }
    // A progress event comes from the same bounded stream as standalone
    // reporters. Retain only the current step until the final report.
    pub fn event(&self, event: &Value) {
        let Some(id) = event["id"].as_str() else {
            return;
        };
        let mut state = self.catalog.borrow_mut();
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        let row = &event["row"];
        match event["event"].as_str() {
            Some("test") => {
                entry.status = "running".into();
                entry.last = Value::Null
            }
            Some("finish") => {
                entry.status = row["status"].as_str().unwrap_or("failed").to_owned();
                entry.duration = row["duration"].as_u64();
                entry.last = Value::Null;
            }
            Some("step") => entry.last = row["title"].clone(),
            Some("stepEnd") => entry.last = Value::Null,
            Some("stdio") => {
                entry.last = json!(
                    event["text"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(300)
                        .collect::<String>()
                )
            }
            _ => return,
        }
        self.changed();
    }
    // Only files inside this worker's randomized output directory are
    // eligible. Display names and paths in a reporter result grant no
    // access to a neighboring test, the sources or the host filesystem.
    pub fn artifacts(&self, id: &str, output: &Path, row: &Value) {
        let mut state = self.catalog.borrow_mut();
        let root = state.root.join(output);
        let Some(entry) = state.entries.get_mut(id) else {
            return;
        };
        for item in row["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .take(128)
        {
            let Some(path) = item["path"].as_str().map(PathBuf::from) else {
                continue;
            };
            if !path.starts_with(&root) || path.canonicalize().ok().as_ref() != Some(&path) {
                continue;
            }
            let name = item["name"].as_str().unwrap_or("Artifact");
            entry.files.push(Artifact {
                id: Uuid::new_v4().simple().to_string(),
                file: path,
                name: name.to_owned(),
                content_type: item["contentType"].as_str().unwrap_or_default().to_owned(),
                trace: name == "trace" && item["contentType"] == "application/zip",
            });
        }
    }
    fn done(&self, result: Result<()>, mut output: Value) {
        let mut state = self.catalog.borrow_mut();
        if self.stopped() {
            state.summary = json!({"result":"interrupted"})
        } else if let Err(error) = result {
            if self.listing() {
                // A failed refresh invalidates the previous selection. It
                // must never launch tests from a stale project catalog.
                state.entries.clear();
                state.order.clear();
                state.files.clear();
                self.watching.take();
            }
            state.error = Some(format!("{error:#}"));
            state.summary = json!({"result":"failed"});
        } else if !self.listing() {
            if let Some(Value::Array(rows)) = output.as_object_mut().and_then(|r| r.remove("tests"))
            {
                for mut row in rows {
                    if row["outcome"] == "unexpected" && output.get("firstFailure").is_none() {
                        output["firstFailure"] = row["testId"].clone();
                    }
                    let Some(entry) = row["testId"]
                        .as_str()
                        .and_then(|id| state.entries.get_mut(id))
                    else {
                        continue;
                    };
                    entry.status = match row["outcome"].as_str() {
                        Some("expected") => "passed",
                        Some("unexpected") => "failed",
                        Some("flaky") => "flaky",
                        _ => "skipped",
                    }
                    .into();
                    entry.attempt = row["results"].take();
                    entry.duration = entry
                        .attempt
                        .as_array()
                        .map(|rows| rows.iter().filter_map(|r| r["duration"].as_u64()).sum());
                    entry.last = Value::Null;
                }
            }
            state.summary = output;
        }
        for entry in state.entries.values_mut() {
            if matches!(entry.status.as_str(), "running" | "queued") {
                entry.status = "interrupted".into();
                entry.last = Value::Null
            }
        }
        self.busy.set(false);
        self.changed()
    }
    fn status(&self) -> Result<Asset> {
        let state = self.catalog.borrow();
        let cases = state
            .order
            .iter()
            .map(|key| {
                let entry = &state.entries[key];
                let row = &entry.declaration;
                json!({
                    "id":key,"title":row["title"],"path":row["titlePath"],"project":row["project"],
                    "line":row["line"],"tags":row["tags"],"status":entry.status,
                    "duration":entry.duration,"step":entry.last
                })
            })
            .collect::<Vec<_>>();
        Asset::json(
            &json!({"revision":*self.revision.borrow(),"busy":self.busy.get(),"listing":self.listing(),
            "stopping":self.stopped()&&self.busy.get(),"watching":*self.watching.borrow(),
            "tests":cases,"error":state.error,"summary":state.summary}),
        )
    }
    fn ids(&self, data: &[u8]) -> Result<Ids> {
        let ids: Ids = serde_json::from_slice(data)?;
        let state = self.catalog.borrow();
        ensure!(
            ids.len() <= 10_000 && ids.iter().all(|id| state.entries.contains_key(id)),
            "unknown test selection"
        );
        Ok(ids)
    }

    fn rerun_changes(&self) -> Result<()> {
        if self.busy.get() {
            return Ok(());
        }
        let Some(ids) = self.watching.borrow().clone() else {
            return Ok(());
        };
        let selected = {
            let mut state = self.catalog.borrow_mut();
            let mut changed = BTreeSet::new();
            for (path, previous) in &mut state.files {
                let current = stamp(path);
                if *previous != current {
                    changed.insert(path.clone());
                    *previous = current;
                }
            }
            if changed.is_empty() {
                return Ok(());
            }
            ids.into_iter()
                .filter(|id| {
                    state.entries.get(id).is_some_and(|e| {
                        e.sources
                            .iter()
                            .any(|source| changed.contains(Path::new(&source.file)))
                    })
                })
                .collect::<Ids>()
        };
        if !selected.is_empty() {
            self.schedule(false, Some(selected))?
        }
        Ok(())
    }
    fn bytes(&self, id: &str, trace: bool) -> Result<Bytes> {
        let state = self.catalog.borrow();
        let asset = state.artifact(id)?;
        ensure!(!trace || asset.trace, "expected a trace");
        ensure!(
            asset.file.canonicalize()? == asset.file,
            "unexpected link in test output"
        );
        Ok(read_limited(regular(&asset.file)?, 128 << 20)?.into())
    }
    fn viewer(&self, id: &str) -> Result<Rc<Viewer>> {
        if let Some((key, viewer)) = &*self.archive.borrow()
            && key == id
        {
            return Ok(viewer.clone());
        }
        let viewer = Rc::new(Viewer::from_archive(self.bytes(id, true)?)?);
        self.archive.replace(Some((id.into(), viewer.clone())));
        Ok(viewer)
    }
}

pub(super) async fn interrupted(options: &Options) {
    if let Some(session) = &options.ui {
        if !session.stopped() {
            session.cancel.notified().await
        }
    } else if let Some(server) = &options.server {
        server.cancel.cancelled().await
    } else if let Some(server) = &options.mcp {
        server.cancel.cancelled().await
    } else {
        std::future::pending().await
    }
}
pub(super) async fn startup<T>(
    options: &Options,
    operation: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _=interrupted(options)=>bail!("test run interrupted"),
        result=operation=>result,
    }
}

struct Dashboard<'a> {
    args: &'a Args,
    home: PathBuf,
    ui: Rc<Session>,
}
fn trace(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix("trace/")?.split_once('/')
}
impl Site for Dashboard<'_> {
    fn get(&self, path: &str) -> Result<Option<Asset>> {
        let ui = &self.ui;
        if let Some((key, route)) = trace(path) {
            return ui.viewer(key)?.get(route);
        }
        let asset = match path {
            "" | "index.html" => Asset::new(HTML, include_str!("ui.html")),
            "ui.js" => Asset::new(
                "text/javascript; charset=utf-8",
                concat!(
                    include_str!("ui.js"),
                    "\n",
                    include_str!("../comparison.js")
                ),
            ),
            "comparison.css" => {
                Asset::new("text/css; charset=utf-8", include_str!("../comparison.css"))
            }
            "status" => ui.status()?,
            _ if path.starts_with("case/") => {
                let state = ui.catalog.borrow();
                let e = state.entry(&path[5..])?;
                let files = e
                    .files
                    .iter()
                    .map(|f| json!({"id":f.id,"name":f.name,"trace":f.trace,"contentType":f.content_type}))
                    .collect::<Vec<_>>();
                Asset::json(&json!({"test":e.declaration,"results":e.attempt,"files":files}))?
            }
            _ if path.starts_with("source/") => {
                let state = ui.catalog.borrow();
                let e = state.entry(&path[7..])?;
                let source = e
                    .sources
                    .iter()
                    .find(|s| e.declaration["file"] == s.file)
                    .or_else(|| e.sources.first())
                    .context("no test source")?;
                Asset::new(TEXT, source.text.clone())
            }
            _ if path.starts_with("image/") => Asset::image(ui.bytes(&path[6..], false)?)?,
            _ if path.starts_with("file/") => {
                Asset::new("application/octet-stream", ui.bytes(&path[5..], false)?)
            }
            _ => return Ok(None),
        };
        Ok(Some(asset))
    }
    fn max_body(&self, path: &str) -> usize {
        if matches!(path, "run" | "watch") {
            1 << 20
        } else {
            0
        }
    }
    async fn post(&self, path: &str, data: Bytes) -> Result<Option<Asset>> {
        let ui = &self.ui;
        if let Some((key, route)) = trace(path) {
            if route == "close" {
                return Ok(Some(Asset::json(&json!({"closed":true}))?));
            }
            if !route.starts_with("watch/") {
                return Ok(None);
            }
            return ui.viewer(key)?.post(route, data).await;
        }
        match path {
            "refresh" => ui.schedule(true, None)?,
            "run" => {
                let ids = ui.ids(&data)?;
                ensure!(!ids.is_empty(), "select at least one test");
                ui.schedule(false, Some(ids))?
            }
            "stop" => ui.stop(),
            "watch" => {
                let ids = ui.ids(&data)?;
                ui.watching.replace((!ids.is_empty()).then_some(ids));
                ui.changed()
            }
            _ if path.starts_with("updates/") => {
                let last = path[8..].parse::<u64>()?;
                let mut rx = ui.revision.subscribe();
                if *rx.borrow_and_update() == last {
                    let _ = tokio::time::timeout(Duration::from_secs(25), rx.changed()).await;
                }
                if ui.busy.get() {
                    // Coalesce bursts of step and stdout notifications.
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
                if *ui.revision.borrow() == last {
                    return Ok(Some(Asset::json(&json!({"revision":last}))?));
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(ui.status()?))
    }
    async fn background(&self) -> Result<()> {
        let ui = &self.ui;
        let mut changed = ui.revision.subscribe();
        loop {
            let watching = ui.watching.borrow().is_some();
            tokio::select! {
                _=ui.pending.notified()=>{
                    let mut out=Value::Null;
                    let result=Box::pin(self.args.invoke(self.home.clone(),&mut out,Some(ui.clone()))).await;
                    ui.done(result,out);
                }
                _=changed.changed()=>{},
                _=tokio::time::sleep(Duration::from_millis(750)),if watching=>ui.rerun_changes()?,
                _=tokio::signal::ctrl_c()=>return Ok(()),
            }
        }
    }
}

pub(super) async fn serve(args: &Args, home: PathBuf) -> Result<Value> {
    ensure!(!args.list, "choose either --list or interactive test mode");
    let ui = Rc::new(Session::new());
    ui.schedule(true, None)?;
    let flags = &args.ui;
    let window = Window {
        executable: flags.ui_executable.clone(),
        host: flags.ui_host.clone(),
        port: flags.ui_port,
        no_open: flags.ui_no_open,
        timeout: flags.ui_timeout,
        ..Default::default()
    };
    window.serve(&Dashboard { args, home, ui }).await
}
