//! Observe the workspace only while subscribed. The native change signal
//! wakes a snapshot comparison, so temporary files from atomic saves and
//! unrelated artifacts do not become spurious test events.
use super::{Options, discover};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

type Stamp = Option<(SystemTime, u64)>;
type Files = BTreeSet<PathBuf>;

#[derive(Default)]
pub(super) struct Watch {
    options: Option<Options>,
    directories: bool,
    selected: Files,
    sources: BTreeMap<PathBuf, Files>,
    stamps: BTreeMap<PathBuf, Stamp>,
    signal: Option<native::Signal>,
    dirty: bool,
}

// Match an editor's normal drive path against Rust's canonical root
// lexically. Never probe arbitrary client paths or network shares.
pub(super) fn display(file: &Path) -> &Path {
    #[cfg(windows)]
    if let Some(plain) = file.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && Path::new(plain).is_absolute()
    {
        return Path::new(plain);
    }
    file
}
fn input(root: &Path, file: &Path) -> Option<PathBuf> {
    let relative = if file.is_absolute() {
        display(file).strip_prefix(display(root)).ok()?
    } else {
        file
    };
    super::super::config::relative(relative).ok()?;
    Some(root.join(relative))
}

fn stamp(path: &Path) -> Stamp {
    let info = path.symlink_metadata().ok()?;
    info.is_file()
        .then_some((info.modified().ok()?, info.len()))
}

fn tests(options: &Options) -> Result<Files> {
    let mut files = Files::new();
    for project in &options.projects {
        files.extend(discover::project_files(options, project)?);
    }
    Ok(files)
}

impl Watch {
    pub fn clear(&mut self) -> Result<()> {
        self.sources.clear();
        self.reset()
    }
    pub fn record(&mut self, options: &Options, groups: &[discover::Group]) {
        for group in groups {
            let path = options.projects[group.project]
                .directory
                .join(&group.relative);
            self.sources.insert(
                path,
                group
                    .code
                    .sources
                    .iter()
                    .map(|s| PathBuf::from(&s.file))
                    .collect(),
            );
        }
    }

    pub fn configure(&mut self, mut options: Options) -> Result<()> {
        options.server = None;
        self.options = Some(options);
        self.reset()
    }

    pub fn directories(&mut self, enabled: bool) -> Result<()> {
        self.directories = enabled;
        self.reset()
    }

    pub fn source(&self, file: &Path) -> Result<PathBuf> {
        let options = self.options.as_ref().context("list test files first")?;
        let file = input(&options.root, file).context("expected a project source")?;
        ensure!(
            file.starts_with(&options.root)
                && file.is_file()
                && (self.sources.values().any(|files| files.contains(&file))
                    || tests(options)?.contains(&file)),
            "expected a discovered project source"
        );
        ensure!(file.canonicalize()? == file, "source location changed");
        Ok(display(&file).to_owned())
    }

    pub fn select(&mut self, files: Vec<PathBuf>) -> Result<()> {
        let options = self.options.as_ref().unwrap();
        self.selected = files
            .into_iter()
            .filter_map(|path| input(&options.root, &path))
            .collect();
        self.reset()
    }

    pub fn related(&mut self, files: Vec<PathBuf>) -> Result<Value> {
        let options = self.options.as_ref().unwrap();
        let changed = files
            .into_iter()
            .filter_map(|path| input(&options.root, &path))
            .collect::<Files>();
        let mut matched = Files::new();
        let mut errors = vec![];
        for path in tests(options)? {
            match options.module(&path) {
                Ok(program) => {
                    if program.affected(&changed) {
                        matched.insert(display(&path).to_owned());
                    }
                    self.sources.insert(
                        path,
                        program
                            .sources
                            .iter()
                            .map(|s| PathBuf::from(&s.file))
                            .collect(),
                    );
                }
                Err(error) => errors.push(json!({"message":format!("{error:#}")})),
            }
        }
        Ok(json!({"testFiles":matched,"errors":errors}))
    }

    fn snapshot(&mut self) -> Result<BTreeMap<PathBuf, Stamp>> {
        let options = self.options.as_ref().unwrap();
        let mut next = BTreeMap::new();
        for path in tests(options)? {
            if !self.directories && !self.selected.contains(&path) {
                continue;
            }
            next.insert(path.clone(), stamp(&path));
            if !self.sources.contains_key(&path)
                && let Ok(code) = options.module(&path)
            {
                self.sources.insert(
                    path.clone(),
                    code.sources
                        .iter()
                        .map(|s| PathBuf::from(&s.file))
                        .collect(),
                );
            }
            if let Some(sources) = self.sources.get(&path) {
                for source in sources {
                    next.insert(source.clone(), stamp(source));
                }
            }
        }
        Ok(next)
    }

    fn reset(&mut self) -> Result<()> {
        self.signal = None;
        self.stamps.clear();
        if let Some(options) = &self.options
            && (self.directories || !self.selected.is_empty())
        {
            self.signal = Some(native::Signal::new(&options.root)?);
            self.stamps = self.snapshot()?;
        }
        Ok(())
    }

    pub async fn changed(&mut self) -> Result<Files> {
        let Some(signal) = &mut self.signal else {
            return std::future::pending().await;
        };
        if !self.dirty {
            signal.wait().await?;
            self.dirty = true;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
        self.dirty = false;
        let next = self.snapshot()?;
        let changed = next
            .keys()
            .chain(self.stamps.keys())
            .filter(|p| next.get(*p) != self.stamps.get(*p))
            .cloned()
            .collect::<Files>();
        let mut affected = Files::new();
        self.sources.retain(|path, sources| {
            let hit = changed.contains(path) || !sources.is_disjoint(&changed);
            if hit && (self.directories || self.selected.contains(path)) {
                affected.insert(path.clone());
            }
            !hit
        });
        // Include a new test even if the editor is midway through writing
        // its imports and the module does not yet parse.
        let options = self.options.as_ref().unwrap();
        let paths = tests(options)?;
        affected.extend(
            changed
                .into_iter()
                .filter(|p| paths.contains(p) && (self.directories || self.selected.contains(p))),
        );
        self.stamps = if affected.is_empty() {
            next
        } else {
            self.snapshot()?
        };
        Ok(affected.iter().map(|f| display(f).to_owned()).collect())
    }
}

#[cfg(windows)]
mod native {
    use anyhow::Result;
    use std::{
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::Path,
        ptr::null,
    };
    use tokio::sync::mpsc;
    use windows_sys::Win32::{
        Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    };

    pub struct Signal {
        stop: OwnedHandle,
        changes: mpsc::Receiver<()>,
    }

    impl Signal {
        pub fn new(root: &Path) -> Result<Self> {
            let path = root
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>();
            // The reader holds its own stop handle. It can safely wake
            // after the owner drops its copy during a resubscription.
            let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
            if raw.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let stop = unsafe { OwnedHandle::from_raw_handle(raw) };
            let close = stop.try_clone()?;
            let (tx, changes) = mpsc::channel(1);
            let (ready, started) = std::sync::mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("test-watch".into())
                .spawn(move || {
                    let flags = FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SIZE;
                    let watch = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 1, flags) };
                    if watch == INVALID_HANDLE_VALUE {
                        let _ = ready.send(Err(io::Error::last_os_error()));
                        return;
                    }
                    let _ = ready.send(Ok(()));
                    let handles = [close.as_raw_handle(), watch];
                    while unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) }
                        == WAIT_OBJECT_0 + 1
                    {
                        if unsafe { FindNextChangeNotification(watch) } == 0 {
                            break;
                        }
                        let _ = tx.try_send(());
                    }
                    unsafe { FindCloseChangeNotification(watch) };
                })?;
            started.recv()??;
            Ok(Self { stop, changes })
        }
        pub async fn wait(&mut self) -> Result<()> {
            self.changes
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("test file watcher stopped"))
        }
    }
    impl Drop for Signal {
        fn drop(&mut self) {
            unsafe { SetEvent(self.stop.as_raw_handle()) };
        }
    }
}

#[cfg(target_os = "macos")]
#[path = "watch_macos.rs"]
mod native;

#[cfg(target_os = "linux")]
mod native {
    use anyhow::Result;
    use std::{
        ffi::CString,
        fs::File,
        io::{self, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
        path::{Path, PathBuf},
    };
    use tokio::io::{Interest, unix::AsyncFd};

    pub struct Signal {
        fd: AsyncFd<File>,
        root: PathBuf,
    }
    impl Signal {
        pub fn new(root: &Path) -> Result<Self> {
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error().into());
            }
            // SAFETY: inotify_init1 returned a new nonblocking descriptor.
            // Its sole owner is moved into the registration and never
            // replaced. Directory updates only require read readiness.
            let fd = unsafe {
                AsyncFd::register_with_interest(File::from_raw_fd(fd), Interest::READABLE)
            }
            .map_err(io::Error::from)?;
            let this = Self {
                fd,
                root: root.to_owned(),
            };
            this.subscribe()?;
            Ok(this)
        }
        // inotify watches individual directories. Subscribe to new
        // subtrees after creation or rename without following symlinks.
        fn subscribe(&self) -> Result<()> {
            let mut pending = vec![self.root.clone()];
            while let Some(dir) = pending.pop() {
                let path = CString::new(dir.as_os_str().as_bytes())?;
                let flags = libc::IN_CREATE
                    | libc::IN_DELETE
                    | libc::IN_CLOSE_WRITE
                    | libc::IN_MOVED_FROM
                    | libc::IN_MOVED_TO
                    | libc::IN_DONT_FOLLOW
                    | libc::IN_ONLYDIR;
                if unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), path.as_ptr(), flags) } < 0
                {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::NotFound {
                        continue;
                    }
                    return Err(error.into());
                }
                for entry in std::fs::read_dir(dir)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir()
                        && !matches!(
                            entry.file_name().to_str(),
                            Some(".git" | ".worktrees" | "node_modules" | "target")
                        )
                    {
                        pending.push(entry.path());
                    }
                }
            }
            Ok(())
        }
        pub async fn wait(&mut self) -> Result<()> {
            let mut bytes = vec![0; 65536];
            loop {
                let mut ready = self.fd.readable().await?;
                if let Ok(result) = ready.try_io(|fd| fd.get_ref().read(&mut bytes)) {
                    let n = result?;
                    let mut pos = 0;
                    while pos + std::mem::size_of::<libc::inotify_event>() <= n {
                        let event = unsafe {
                            bytes
                                .as_ptr()
                                .add(pos)
                                .cast::<libc::inotify_event>()
                                .read_unaligned()
                        };
                        if event.mask & libc::IN_ISDIR != 0 || event.mask & libc::IN_Q_OVERFLOW != 0
                        {
                            self.subscribe()?;
                            break;
                        }
                        pos += std::mem::size_of::<libc::inotify_event>() + event.len as usize;
                    }
                    return Ok(());
                }
            }
        }
    }
}
