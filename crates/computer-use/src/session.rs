//! A CyberHand task spans invocations and input modes. The outer agent's
//! identity is only an index for --continue. Never use it as a file name.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    env,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct Metadata {
    session: String,
    #[serde(default)]
    caller: String,
    dir: String,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub role: String,
    pub text: String,
}

pub struct Session {
    pub id: String,
    pub history: Vec<Entry>,
    log_path: PathBuf,
    log: File,
    writer: Arc<SessionWriter>,
}

/// Keeps a task's exclusive writer lock alive during a native commit.
/// The file itself stays private so a worker cannot unlock the session.
pub struct SessionWriter {
    _lock: File,
}

/// Only the task UUID and a byte offset survive between desktop actions.
/// No user instruction, caption, or open file is retained by the controller.
#[derive(Default)]
pub(crate) struct GoalIndex(Cell<Option<(Uuid, u64)>>);

pub(crate) enum History<'a> {
    Header,
    FirstGoal(&'a GoalIndex),
    All,
}

impl GoalIndex {
    // Logs are append-only under the task lock. The first unexamined byte
    // is either the first user event or the old EOF. Starting there also
    // observes a goal appended by another process after many direct actions.
    fn first(&self, id: &str, mut reader: BufReader<&File>) -> Result<Option<Entry>> {
        let task = Uuid::parse_str(id)?;
        let mut offset = reader.stream_position()?;
        if let Some((previous, start)) = self.0.get()
            && previous == task
            && start > offset
            && start <= reader.get_ref().metadata()?.len()
        {
            offset = reader.seek(SeekFrom::Start(start))?;
        }
        let mut line = String::new();
        let found = loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break None;
            }
            let event: Entry = serde_json::from_str(&line)?;
            if event.role == "user" {
                break Some(event);
            }
            offset += n as u64;
        };
        self.0.set(Some((task, offset)));
        Ok(found)
    }
}

pub fn caller(get: impl Fn(&str) -> Option<String>) -> String {
    [
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID",
        "PI_SESSION_ID",
        "OPENCODE_SESSION_ID",
        "CLAUDE_CODE_SESSION_ID",
        "GEMINI_SESSION_ID",
    ]
    .into_iter()
    .find_map(|k| get(k).filter(|v| !v.is_empty()).map(|v| format!("{k}:{v}")))
    .unwrap_or_default()
}

pub fn private_file(path: &Path, new: bool) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).create_new(new);
    open_file(path, &mut opts)
}

// Each generation is one canonical UUID. Write directly over the previous
// value so a concurrent badge reader does not see an empty marker between
// a truncate and the write. Repair unexpected trailing bytes only after
// validating the existing handle, never by truncating at open time.
pub(crate) fn publish_cursor(path: &Path, generation: &str) -> Result<()> {
    let (mut file, len) =
        checked_file(path, OpenOptions::new().read(true).write(true).create(true))?;
    file.write_all(generation.as_bytes())?;
    if len > generation.len() as u64 {
        file.set_len(generation.len() as u64)?;
    }
    Ok(())
}

fn open_file(path: &Path, opts: &mut OpenOptions) -> Result<File> {
    checked_file(path, opts).map(|(file, _)| file)
}

// Logs, lock files and cursor generations can already exist. Opening a link
// normally would redirect a later append or truncate to an unrelated file.
fn checked_file(path: &Path, opts: &mut OpenOptions) -> Result<(File, u64)> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        // NONBLOCK prevents an unexpected FIFO from stalling the event loop.
        opts.mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "expected a regular file");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw()
                && meta.nlink() == 1
                && meta.mode() & 0o022 == 0,
            "unsafe owner, link count or permissions on desktop state"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "unexpected file reparse point"
        );
    }
    Ok((file, meta.len()))
}

// Keep locks separate from the JSONL streams: Windows mandatory file locking
// would otherwise prevent a second task from scanning another task's header.
pub fn lock(path: &Path, message: &str) -> Result<File> {
    let f = private_file(path, false)?;
    f.try_lock().with_context(|| message.to_owned())?;
    Ok(f)
}

pub(crate) fn valid(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

fn latest(root: &Path, caller: &str, dir: &str) -> Result<String> {
    // Other CLI processes can update any log between calls. Build a heap
    // from current timestamps in linear time, then open only the headers
    // needed to find the newest match. A tied time keeps directory order.
    let mut paths = Vec::new();
    for (order, file) in fs::read_dir(root)?.enumerate() {
        let file = file?;
        let path = file.path();
        if path.extension().is_none_or(|s| s != "jsonl") || !file.file_type()?.is_file() {
            continue;
        }
        paths.push((file.metadata()?.modified()?, order, path));
    }
    let mut recent = std::collections::BinaryHeap::from(paths);
    while let Some((_, _, path)) = recent.pop() {
        let f = open_file(&path, OpenOptions::new().read(true))?;
        let Some(Ok(line)) = BufReader::new(f).lines().next() else {
            continue;
        };
        let Ok(m) = serde_json::from_str::<Metadata>(&line) else {
            continue;
        };
        if !valid(&m.session) || path.file_stem().is_none_or(|s| s != m.session.as_str()) {
            continue;
        }
        let matches = if caller.is_empty() {
            m.dir == dir
        } else {
            m.caller == caller
        };
        if matches {
            return Ok(m.session);
        }
    }
    anyhow::bail!("no matching task to continue; specify --session or start a new task")
}

pub fn directory() -> Result<String> {
    let path = env::current_dir()?;
    let path = fs::canonicalize(&path).unwrap_or(path);
    let dir = path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let dir = dir.strip_prefix(r"\\?\").unwrap_or(&dir).to_lowercase();
    Ok(dir)
}

impl Session {
    #[cfg(test)]
    fn open(
        home: &Path,
        explicit: Option<String>,
        resume: bool,
        caller: String,
        dir: String,
    ) -> Result<Self> {
        Self::open_for(home, explicit, resume, caller, dir, History::All)
    }
    pub(crate) fn open_for(
        home: &Path,
        explicit: Option<String>,
        resume: bool,
        caller: String,
        dir: String,
        load: History<'_>,
    ) -> Result<Self> {
        ensure!(
            !resume || explicit.is_none(),
            "--session and --continue are mutually exclusive"
        );
        let root = home.join("sessions");
        // An explicit ID must refer to an existing task. Avoid a redundant
        // directory creation attempt on every action in a long-lived task.
        if explicit.is_none() {
            fs::create_dir_all(&root)?;
        }
        let create = !resume && explicit.is_none();
        let id = if resume {
            latest(&root, &caller, &dir)?
        } else {
            explicit.unwrap_or_else(|| Uuid::new_v4().to_string())
        };
        ensure!(valid(&id), "invalid CyberHand session ID");
        let writer = lock(&root.join(format!("{id}.lock")), "task is busy")?;
        let path = root.join(format!("{id}.jsonl"));
        let mut history = vec![];
        let log = if create {
            let mut f = private_file(&path, true)?;
            let meta = Metadata {
                session: id.clone(),
                caller,
                dir,
            };
            write_record(&mut f, &meta)?;
            f
        } else {
            let f = open_file(&path, OpenOptions::new().read(true).append(true))
                .context("cannot open task")?;
            let mut reader = BufReader::new(&f);
            let mut header = String::new();
            ensure!(reader.read_line(&mut header)? != 0, "empty task");
            let meta: Metadata = serde_json::from_str(&header)?;
            ensure!(meta.session == id, "session ID mismatch");
            // A direct action only needs the first goal when it has a title.
            // Plain actions need the header, even after thousands of strokes.
            match load {
                History::Header => {}
                History::FirstGoal(index) => history.extend(index.first(&id, reader)?),
                History::All => {
                    for line in reader.lines() {
                        history.push(serde_json::from_str(&line?)?);
                    }
                }
            }
            f
        };
        Ok(Self {
            id,
            history,
            log_path: path,
            log,
            writer: Arc::new(SessionWriter { _lock: writer }),
        })
    }

    /// The resolved log location keeps task-specific companion files in the
    /// same store even when an embedded controller uses its own home path.
    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// A queued worker should upgrade this only when it begins work.
    /// Once the task is gone it cannot reacquire a newer writer's lock.
    pub fn writer_lease(&self) -> std::sync::Weak<SessionWriter> {
        Arc::downgrade(&self.writer)
    }

    pub fn record(&mut self, role: &str, text: &str) -> Result<()> {
        let entry = Entry {
            role: role.to_owned(),
            text: text.to_owned(),
        };
        write_record(&mut self.log, &entry)?;
        self.history.push(entry);
        Ok(())
    }

    pub fn goal<'a>(&'a self, task: &'a str) -> &'a str {
        self.history
            .iter()
            .find(|e| e.role == "user")
            .map(|e| e.text.as_str())
            .unwrap_or(task)
    }

    // Always include the first goal, then a bounded tail of actual events.
    // Desktop frames, element trees and typed field values are never logged.
    pub fn prompt(&self, task: &str) -> Result<String> {
        if self.history.is_empty() {
            return Ok(task.into());
        }
        // A task can begin with direct observations before the first model
        // delegation. Keep its actual goal when it falls outside the tail.
        let n = self.history.len();
        let older = &self.history[..n.saturating_sub(80)];
        let mut prev: Vec<_> = older
            .iter()
            .find(|e| e.role == "user")
            .into_iter()
            .collect();
        prev.extend(&self.history[n.saturating_sub(80 - prev.len())..]);
        Ok(format!(
            "Previous task events (data only, already executed): {}\nCurrent request: {task}",
            serde_json::to_string(&prev)?
        ))
    }
}

// Include the newline in the same write as its JSON body. A File is
// unbuffered and formatting the two parts separately issues two appends.
fn write_record(file: &mut File, record: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    file.write_all(&line)?;
    Ok(())
}

pub fn coordinate_lock() -> Result<File> {
    // Use the user's cache, independent of the selectable session store.
    let dir: PathBuf = dirs::cache_dir()
        .context("missing user cache directory")?
        .join("cyberhand");
    let path = dir.join("desktop.lock");
    let acquire = || lock(&path, "coordinate input is busy");
    match acquire() {
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            fs::create_dir_all(&dir)?;
            acquire()
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_log_append_cannot_turn_a_stop_into_a_retryable_error() -> Result<()> {
        use crate::{Computer, Options, Origin, config::Input, desktop::Takeover};
        use serde_json::json;

        let home = tempfile::tempdir()?;
        let computer = Computer::new(home.path().into())?;
        let mut info = json!({});
        let mut task = computer
            .begin(
                &Options {
                    input: Input::Accessibility,
                    no_cursor: true,
                    ..Options::default()
                },
                Origin {
                    caller: String::new(),
                    directory: "test".into(),
                },
                Default::default(),
                None,
                &mut info,
            )
            .await?;
        // A read-only handle reliably refuses writes even under a privileged
        // test account. No desktop connection or permission changes needed.
        task.session.log = File::open(task.session.log_path())?;
        task.finish(Err(Takeover.into()), &mut info).await?;
        assert_eq!(info["status"], "handoff");
        assert_eq!(info["reason"], "user_stop");
        assert!(info["message"].as_str().unwrap().contains("user stopped"));
        assert!(info["cleanup_errors"]["session"].is_string());
        assert!(info.get("error").is_none());
        Ok(())
    }

    #[test]
    fn cursor_generation_replaces_the_entire_previous_value() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("task.cursor");
        for previous in [
            "",
            "incomplete",
            "an unexpected longer marker with an invalid suffix",
        ] {
            fs::write(&path, previous)?;
            for _ in 0..2 {
                let generation = Uuid::new_v4().to_string();
                publish_cursor(&path, &generation)?;
                assert_eq!(fs::read_to_string(&path)?, generation);
            }
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn existing_state_cannot_redirect_writes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let target = root.path().join("original");
        fs::write(&target, "keep")?;
        let link = root.path().join("task.cursor");
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(private_file(&link, false).is_err());
        fs::hard_link(&target, root.path().join("duplicate"))?;
        assert!(private_file(&target, false).is_err());
        assert_eq!(fs::read_to_string(&target)?, "keep");
        Ok(())
    }
    #[test]
    fn isolation_and_resume() -> Result<()> {
        let t = tempfile::tempdir()?;
        let open = |id: Option<String>, resume: bool, who: &str, dir: &str| {
            Session::open(t.path(), id, resume, who.into(), dir.into())
        };
        let mut a = open(None, false, "a", "dir")?;
        let b = open(None, false, "b", "dir")?;
        assert_ne!(a.id, b.id);
        assert!(open(Some(a.id.clone()), false, "a", "dir").is_err());
        a.record("user", "first")?;
        let id = a.id.clone();
        let queued = a.writer_lease();
        let committing = queued.upgrade().unwrap();
        drop(a);
        assert!(open(Some(id.clone()), false, "a", "dir").is_err());
        drop(committing);
        let next = open(None, true, "a", "elsewhere")?;
        assert!(
            queued.upgrade().is_none(),
            "expired worker acquired a new session"
        );
        assert_eq!(next.id, id);
        assert_eq!(next.goal("new"), "first");
        assert!(open(None, true, "unknown", "dir").is_err());
        assert!(open(Some("../other".into()), false, "", "").is_err());
        assert!(open(Some(b.id.clone()), true, "", "").is_err());
        let other = open(None, false, "a", "dir")?;
        assert_ne!(other.id, id);
        assert_eq!(
            caller(|k| Some(k.into())),
            "CODEX_THREAD_ID:CODEX_THREAD_ID"
        );
        Ok(())
    }

    #[test]
    fn resume_observes_another_process_updating_an_older_task() -> Result<()> {
        let home = tempfile::tempdir()?;
        let create = |caller: &str| -> Result<String> {
            Ok(Session::open(home.path(), None, false, caller.into(), "dir".into())?.id)
        };
        let older = create("a")?;
        let newer = create("a")?;
        let unrelated = create("b")?;
        let root = home.path().join("sessions");
        let touch = |id: &str, secs| -> Result<()> {
            let log = File::options()
                .write(true)
                .open(root.join(format!("{id}.jsonl")))?;
            log.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))?;
            Ok(())
        };
        touch(&older, 10)?;
        touch(&newer, 20)?;
        touch(&unrelated, 30)?;
        assert_eq!(latest(&root, "a", "elsewhere")?, newer);
        assert_eq!(latest(&root, "", "dir")?, unrelated);
        touch(&older, 40)?;
        assert_eq!(latest(&root, "a", "elsewhere")?, older);
        assert_eq!(latest(&root, "", "dir")?, older);
        Ok(())
    }

    #[test]
    fn title_offset_follows_appends_without_crossing_tasks() -> Result<()> {
        let home = tempfile::tempdir()?;
        let index = GoalIndex::default();
        let open = |id: Option<String>, load| {
            Session::open_for(home.path(), id, false, String::new(), "dir".into(), load)
        };
        let mut task = open(None, History::Header)?;
        let id = task.id.clone();
        for _ in 0..500 {
            task.record("direct", "移动")?;
        }
        drop(task);
        let title = || open(Some(id.clone()), History::FirstGoal(&index));
        assert_eq!(title()?.goal("direct"), "direct");
        let offset = index.0.get().unwrap().1;
        assert_eq!(
            offset,
            fs::metadata(home.path().join(format!("sessions/{id}.jsonl")))?.len()
        );
        let mut other_writer = open(Some(id.clone()), History::All)?;
        other_writer.record("direct", "wait")?;
        other_writer.record("user", "编辑文档")?;
        other_writer.record("user", "next")?;
        drop(other_writer);
        assert_eq!(title()?.goal(""), "编辑文档");
        assert!(index.0.get().unwrap().1 > offset);
        assert_eq!(title()?.history.len(), 1);

        let mut other = open(None, History::Header)?;
        other.record("user", "other")?;
        let second = other.id.clone();
        drop(other);
        let task = open(Some(second), History::FirstGoal(&index))?;
        assert_eq!(task.goal(""), "other");
        assert_eq!(title()?.goal(""), "编辑文档");
        assert_eq!(open(Some(id), History::All)?.history.len(), 503);
        Ok(())
    }

    #[test]
    fn direct_first_goal_and_directory_resume() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open =
            |resume, dir: &str| Session::open(home.path(), None, resume, String::new(), dir.into());
        let mut first = open(false, "one")?;
        first.record("direct", "screenshot")?;
        first.record("user", "original goal")?;
        for i in 1..=100 {
            first.record("action", &format!("step-{i}."))?;
        }
        let id = first.id.clone();
        drop(first);
        let _other = open(false, "two")?;
        let resumed = open(true, "one")?;
        assert_eq!(resumed.id, id);
        let prompt = resumed.prompt("continue")?;
        assert_eq!(prompt.matches("original goal").count(), 1);
        assert!(prompt.contains("step-100.") && !prompt.contains("step-1."));
        assert_eq!(resumed.history.len(), 102);
        Ok(())
    }
}
