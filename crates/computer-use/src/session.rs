//! A CyberHand task spans invocations and input modes. The outer agent's
//! identity is only an index for --continue. Never use it as a file name.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    cell::Cell,
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use uuid::Uuid;

mod payload;
pub mod title;
pub use payload::{Payload, read_metadata};

const LOG_VERSION: u32 = 2;

/// A session picker can offer a different conversation when a journal
/// cannot be interpreted, without exposing the raw header to the user.
#[derive(Debug)]
pub enum HeaderError {
    Invalid,
    UnsupportedVersion(u32),
}

impl std::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid => f.write_str("invalid task header"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported task log version {version}")
            }
        }
    }
}

impl std::error::Error for HeaderError {}

#[derive(Serialize, Deserialize)]
struct Metadata {
    version: u32,
    timestamp_ms: u64,
    session: String,
    caller: String,
    dir: String,
}

impl Metadata {
    /// Only select journals that can be opened in this format. Validate
    /// the header before considering any write, including tail recovery.
    fn parse(line: &str) -> Result<Self> {
        let header: Self = serde_json::from_str(line).context(HeaderError::Invalid)?;
        ensure!(
            header.version == LOG_VERSION,
            HeaderError::UnsupportedVersion(header.version)
        );
        Ok(header)
    }

    // A caller can own many sessions. Check both fields on the handle
    // being used, before either exposing events or repairing a torn tail.
    // A directory entry or an ID copied into a summary is not proof of
    // the relationship recorded when this journal was created.
    fn check(&self, id: &str, caller: Option<&str>) -> Result<()> {
        ensure!(self.session == id, "session ID mismatch");
        if let Some(caller) = caller {
            ensure!(
                self.caller == caller,
                "session belongs to a different caller"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    /// The byte position in this task's append-only stream is also its
    /// stable ID. A direct operation needs no sequence file or history scan.
    pub id: u64,
    pub timestamp_ms: u64,
    pub role: String,
    pub text: String,
    /// Optional receipt data belongs to the producer. Never put raw
    /// desktop observations, note bodies or key material in this field.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

pub struct Session {
    pub id: String,
    /// Visible records after projecting the most recent checkpoint.
    pub history: Vec<Entry>,
    pub compaction: Option<Entry>,
    first_goal: Option<String>,
    end: u64,
    failed_write: bool,
    log_path: PathBuf,
    log: File,
    writer: Arc<SessionWriter>,
}

fn timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Entry {
    fn parse(line: &[u8], offset: u64) -> Result<Self> {
        let entry: Self = serde_json::from_slice(line)
            .with_context(|| format!("invalid task record at byte {offset}"))?;
        Self::validate_position(entry.id, offset)?;
        Ok(entry)
    }

    fn validate_position(id: u64, offset: u64) -> Result<()> {
        // Checkpoint boundaries and audio reads both address the physical
        // start of an event, even after the event leaves the active history.
        ensure!(
            id == offset,
            "invalid task record position at byte {offset}"
        );
        Ok(())
    }

    fn cut<T>(&self, history: &[T], id: impl Fn(&T) -> u64) -> Result<usize> {
        let first = self.details["first_kept_id"]
            .as_u64()
            .context("missing compaction boundary")?;
        ensure!(!self.text.trim().is_empty(), "empty task summary");
        if first == self.id {
            return Ok(history.len());
        }
        history
            .binary_search_by_key(&first, id)
            .map_err(|_| anyhow::anyhow!("invalid compaction boundary"))
    }
}

/// A long journal can have many more archived operations than live ones.
/// Validate every line, but borrow strings from the current read buffer and
/// drop old receipts immediately. Only the first goal, the newest summary
/// and the byte offsets still eligible for retention survive the scan.
#[derive(Deserialize)]
struct IndexedEntry<'a> {
    id: u64,
    timestamp_ms: u64,
    #[serde(borrow)]
    role: Cow<'a, str>,
    #[serde(borrow)]
    text: Cow<'a, str>,
    // Ignoring this field would skip UTF-8 validation of strings in the
    // archive. Decode it under the same rules as an active receipt.
    #[serde(default)]
    details: Value,
}

#[derive(Default)]
struct Projection {
    history: Vec<Entry>,
    compaction: Option<Entry>,
    first_goal: Option<String>,
}

impl Projection {
    /// Small logs fit comfortably in one pass. For long ones, find the
    /// surviving range first so a checkpoint at EOF never requires keeping
    /// every preceding action in memory. The task lock covers both reads.
    fn read(file: &mut File, start: u64, end: u64) -> Result<Self> {
        const BLOCK: usize = 64 << 10;
        let mut result = Self::default();
        file.seek(SeekFrom::Start(start))?;
        let mut reader = BufReader::with_capacity(BLOCK, file);
        let mut offset = start;
        let mut line = Vec::new();
        if end - start > BLOCK as u64 {
            let mut positions = Vec::<u64>::new();
            let mut goal = None;
            while offset < end {
                line.clear();
                let n = payload::read_line(&mut reader, &mut line)?;
                let event: IndexedEntry<'_> = serde_json::from_slice(&line)
                    .with_context(|| format!("invalid task record at byte {offset}"))?;
                Entry::validate_position(event.id, offset)?;
                if event.role == "compaction" {
                    let checkpoint = Entry {
                        id: event.id,
                        timestamp_ms: event.timestamp_ms,
                        role: event.role.into_owned(),
                        text: event.text.into_owned(),
                        details: event.details,
                    };
                    let count = checkpoint.cut(&positions, |id| *id)?;
                    positions.drain(..count);
                    result.compaction = Some(checkpoint);
                } else {
                    if goal.is_none() && event.role == "user" {
                        goal = Some((offset, event.text.into_owned()));
                    }
                    positions.push(offset);
                }
                offset += n as u64;
            }
            offset = positions.first().copied().unwrap_or(end);
            if let Some((id, text)) = goal
                && id < offset
            {
                result.first_goal = Some(text);
            }
            result.history.reserve_exact(positions.len());
            reader.seek(SeekFrom::Start(offset))?;
        }
        // A retained range can span older checkpoints. The index has
        // already applied all of them, including those before this range.
        let indexed = result.compaction.is_some();
        while offset < end {
            line.clear();
            let n = payload::read_line(&mut reader, &mut line)?;
            let event = Entry::parse(&line, offset)?;
            offset += n as u64;
            if event.role != "compaction" {
                result.history.push(event);
            } else if !indexed {
                let count = event.cut(&result.history, |e| e.id)?;
                save_goal(&mut result.first_goal, &result.history[..count]);
                result.history.drain(..count);
                result.compaction = Some(event);
            }
        }
        Ok(result)
    }
}

/// Keeps a task's exclusive writer lock alive during a native commit.
/// The file itself stays private so a worker cannot unlock the session.
pub struct SessionWriter {
    lock: File,
}

#[cfg(unix)]
impl Drop for SessionWriter {
    fn drop(&mut self) {
        // flock belongs to the open file description. A concurrent fork
        // can keep a duplicate alive until exec even with CLOEXEC set.
        // Release it when the last real writer finishes so an immediate
        // reopen does not depend on the unrelated child's scheduling.
        let _ = self.lock.unlock();
    }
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
    fn first(
        &self,
        session: &str,
        reader: &mut BufReader<File>,
        start: u64,
        end: u64,
        buffered: bool,
    ) -> Result<Option<Entry>> {
        let task = Uuid::parse_str(session)?;
        let mut offset = match self.0.get() {
            Some((previous, at)) if previous == task && (start..=end).contains(&at) => at,
            _ => start,
        };
        // The header read can cover a short journal through EOF. Consuming
        // its prefix leaves the underlying file ready to append. Otherwise
        // seek straight to the first unchecked event after any tail repair.
        if buffered {
            reader.consume((offset - start) as usize);
        } else if offset < end {
            reader.seek(SeekFrom::Start(offset))?;
        }
        let mut line = Vec::new();
        let mut found = None;
        while offset < end {
            line.clear();
            let n = payload::read_line(reader, &mut line)?;
            let event = Entry::parse(&line, offset)?;
            if event.role == "user" {
                found = Some(event);
                break;
            }
            offset += n as u64;
        }
        if !buffered && found.is_some() {
            reader.seek(SeekFrom::Start(end))?;
        }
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
        "DSH_SESSION_ID",
    ]
    .into_iter()
    .find_map(|k| {
        get(k)
            .filter(|v| !v.trim().is_empty())
            .map(|v| format!("{k}:{v}"))
    })
    .unwrap_or_default()
}

pub fn private_file(path: &Path, new: bool) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).create_new(new);
    open_file(path, &mut opts)
}

/// Read an existing private file with the same link and ownership checks
/// as a writer. A concurrent clear must never recreate an empty file.
pub fn read_private_file(path: &Path) -> Result<File> {
    open_file(path, OpenOptions::new().read(true))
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
    #[cfg(unix)]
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
    #[cfg(unix)]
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

/// Only a canonical UUID can name a journal. Reject path fragments and aliases
/// before constructing file names, including for read-only conversation lists.
pub fn valid(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

// The rank breaks ties in directory order. Compare native timestamps
// directly, retaining their full resolution on each filesystem.
#[cfg(windows)]
type LogTime = u64;
#[cfg(unix)]
type LogTime = (i64, u32);
type LogFile = (LogTime, usize, OsString);
const LOG_SUFFIX: &[u8; 6] = b".jsonl";

fn listed_logs(root: &Path) -> Result<Vec<LogFile>> {
    // Most entries can be locks or cursor markers. Check the ASCII
    // suffix on the bare name, excluding ".jsonl" like Path::extension.
    // Build full paths only for the logs whose headers we actually read.
    let mut logs = Vec::new();
    for file in fs::read_dir(root)? {
        let file = file?;
        let name = file.file_name();
        let bytes = name.as_encoded_bytes();
        if bytes.len() <= LOG_SUFFIX.len()
            || !bytes.ends_with(LOG_SUFFIX)
            || !file.file_type()?.is_file()
        {
            continue;
        }
        #[cfg(windows)]
        let modified = std::os::windows::fs::MetadataExt::last_write_time(&file.metadata()?);
        #[cfg(unix)]
        let modified = {
            use std::os::unix::fs::MetadataExt;
            let status = file.metadata()?;
            (status.mtime(), status.mtime_nsec() as u32)
        };
        logs.push((modified, logs.len(), name));
    }
    Ok(logs)
}

// Read the names and timestamps in batches. Reject unrelated UTF-16
// names in the directory buffer before allocating an OsString for them.
// Keep the ordinary directory iterator for providers without this info
// class and for reparse points, whose type depends on the reparse tag.
#[cfg(windows)]
fn paged_logs(root: &Path) -> Result<Option<Vec<LogFile>>> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER,
            ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FULL_DIR_INFO, FILE_LIST_DIRECTORY, FileFullDirectoryInfo,
            GetFileInformationByHandleEx,
        },
    };

    // Each result starts on an eight-byte boundary. Place the buffer
    // outside the host's stack and release it before reading any headers.
    const WORDS: usize = 8192;
    #[repr(C, align(8))]
    struct Page([u16; WORDS]);
    let mut page = Box::new(Page([0; WORDS]));
    let dir = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)?;
    let suffix = LOG_SUFFIX.map(u16::from);
    let mut logs = Vec::new();
    loop {
        // SAFETY: the open directory owns the enumeration position. The
        // output is aligned and writable for the entire synchronous call.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                FileFullDirectoryInfo,
                page.0.as_mut_ptr().cast(),
                size_of::<Page>() as u32,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return match err.raw_os_error().map(|code| code as u32) {
                Some(ERROR_NO_MORE_FILES) => Ok(Some(logs)),
                Some(
                    ERROR_INVALID_FUNCTION
                    | ERROR_INVALID_LEVEL
                    | ERROR_INVALID_PARAMETER
                    | ERROR_NOT_SUPPORTED,
                ) => Ok(None),
                _ => Err(err.into()),
            };
        }

        let mut entries = &page.0[..];
        loop {
            // SAFETY: the page and each checked stride are aligned. The
            // fixed header contains only integers. Its final WCHAR is the
            // start of a length-delimited name, with no required NUL.
            ensure!(
                size_of_val(entries) >= size_of::<FILE_FULL_DIR_INFO>(),
                "short directory entry"
            );
            let row = unsafe { &*entries.as_ptr().cast::<FILE_FULL_DIR_INFO>() };
            let next = row.NextEntryOffset as usize;
            let length = row.FileNameLength as usize;
            const NAME: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName) / 2;
            let end = NAME + length / 2;
            ensure!(
                next.is_multiple_of(8)
                    && next <= size_of_val(entries)
                    && length.is_multiple_of(2)
                    && end <= entries.len()
                    && (next == 0 || end <= next / 2),
                "invalid directory entry"
            );
            let name = &entries[NAME..end];
            if row.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
                && name.len() > suffix.len()
                && name.ends_with(&suffix)
            {
                if row.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Ok(None);
                }
                logs.push((
                    row.LastWriteTime as u64,
                    logs.len(),
                    OsString::from_wide(name),
                ));
            }
            if next == 0 {
                break;
            }
            entries = &entries[next / 2..];
        }
    }
}

// Darwin has no Linux getdents ABI. std::fs::read_dir already uses
// Darwin's buffered readdir. Return the owned list once so resume uses
// the same path and timestamp rules even on a directory with time ties.
#[cfg(target_os = "macos")]
fn paged_logs(root: &Path) -> Result<Option<Vec<LogFile>>> {
    listed_logs(root).map(Some)
}

// Directory entries borrow this page until the next read. Skip locks
// and cursor markers before copying names or fetching timestamps. Ask
// for metadata relative to the same directory, without following links.
#[cfg(target_os = "linux")]
fn paged_logs(root: &Path) -> Result<Option<Vec<LogFile>>> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, open, statat};
    use std::os::unix::ffi::OsStrExt;

    let dir = open(
        root,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let mut page = Box::<[u8]>::new_uninit_slice(16 * 1024);
    let mut entries = RawDir::new(&dir, &mut page);
    let mut logs = Vec::new();
    while let Some(entry) = entries.next() {
        // A filesystem can return a name too long for a fixed buffer.
        // Restart with the standard iterator instead of using a prefix.
        let entry = match entry {
            Err(rustix::io::Errno::INVAL) => return Ok(None),
            other => other?,
        };
        let name = entry.file_name();
        let bytes = name.to_bytes();
        if bytes.len() <= LOG_SUFFIX.len()
            || !bytes.ends_with(LOG_SUFFIX)
            || !matches!(entry.file_type(), FileType::RegularFile | FileType::Unknown)
        {
            continue;
        }
        // Not every filesystem reports a type during enumeration. Also
        // reject an entry replaced by a non-file before the metadata read.
        let status = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(status.st_mode) == FileType::RegularFile {
            let modified = (status.st_mtime, status.st_mtime_nsec as u32);
            logs.push((
                modified,
                logs.len(),
                std::ffi::OsStr::from_bytes(bytes).to_owned(),
            ));
        }
    }
    Ok(Some(logs))
}

fn latest(root: &Path, caller: &str, dir: &str) -> Result<String> {
    let logs = match paged_logs(root)? {
        Some(logs) => logs,
        None => listed_logs(root)?,
    };
    // Other CLI processes can update any log between calls. Build a heap
    // from current timestamps in linear time, then open only the headers
    // needed to find the newest match. A tied time keeps directory order.
    let mut recent = std::collections::BinaryHeap::from(logs);
    let mut line = String::new();
    while let Some((_, _, name)) = recent.pop() {
        let path = root.join(name);
        let f = read_private_file(&path)?;
        // Only the header and one byte of work are needed. A small read
        // covers ordinary headers and read_line still spans longer ones.
        let mut reader = BufReader::with_capacity(512, f);
        line.clear();
        if reader.read_line(&mut line).is_err() || reader.fill_buf()?.is_empty() {
            // A task that never opened its desktop has no resumable work.
            continue;
        }
        let Ok(m) = Metadata::parse(&line) else {
            continue;
        };
        let matches = if caller.is_empty() {
            m.dir == dir
        } else {
            m.caller == caller
        };
        if matches && valid(&m.session) && path.file_stem().is_some_and(|s| s == m.session.as_str())
        {
            return Ok(m.session);
        }
    }
    anyhow::bail!("no matching task to continue; specify --session or start a new task")
}

/// Expand only the sealed macOS aliases used by the system temporary
/// directory. SQLite NOFOLLOW and trace directory ownership checks must
/// still see and reject links *inside* a caller's path. Canonicalizing
/// the entire input here would turn such links into trusted filenames.
#[cfg(target_os = "macos")]
pub fn macos_system_path(path: &Path) -> Result<Cow<'_, Path>> {
    for (alias, physical) in [("/var", "/private/var"), ("/tmp", "/private/tmp")] {
        if let Ok(rest) = path.strip_prefix(alias) {
            let real = fs::canonicalize(alias)?;
            ensure!(
                real == Path::new(physical),
                "unexpected macOS system directory"
            );
            return Ok(Cow::Owned(real.join(rest)));
        }
    }
    Ok(Cow::Borrowed(path))
}

pub fn directory() -> Result<String> {
    let path = env::current_dir()?;
    let path = fs::canonicalize(&path).unwrap_or(path);
    let dir = path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let dir = dir.strip_prefix(r"\\?\").unwrap_or(&dir).to_lowercase();
    Ok(dir)
}

/// Lightweight information for a session picker. Reading this does not
/// acquire the writer lock, repair a tail or materialize the history.
pub struct Summary {
    pub id: String,
    /// A large or private first entry can have no usable preview. The
    /// picker must still distinguish that journal from a fresh /new.
    pub has_records: bool,
    pub first_request: Option<String>,
    /// A saved name or the first request's short local subject.
    pub title: Option<String>,
}

impl Session {
    /// Verify the identity of an already opened journal without taking
    /// its writer lock. A reader can inspect a running task and seek on
    /// the same file even if the directory entry changes afterwards.
    pub fn verify_caller(file: &mut File, id: &str, caller: &str) -> Result<()> {
        file.rewind()?;
        let mut header = String::new();
        BufReader::new(file.take(64 << 10)).read_line(&mut header)?;
        Metadata::parse(&header)?.check(id, Some(caller))?;
        file.rewind()?;
        Ok(())
    }

    /// Resolve a stable byte ID without acquiring the writer lock. Validate
    /// the header on the same handle used for the seek. A binary record is
    /// committed only once Payload::decode verifies its final delimiter.
    pub fn record_at(home: &Path, id: &str, offset: u64) -> Result<(Entry, Option<Payload>)> {
        ensure!(valid(id), "invalid CyberHand session ID");
        let path = home.join("sessions").join(format!("{id}.jsonl"));
        let (file, size) = checked_file(&path, OpenOptions::new().read(true))?;
        ensure!(offset < size, "invalid session offset");
        let mut reader = BufReader::new(file);
        let mut header = String::new();
        reader.read_line(&mut header)?;
        ensure!(
            Metadata::parse(&header)?.session == id,
            "session ID mismatch"
        );
        Payload::record(reader.into_inner(), offset)
    }

    /// Visit committed event metadata in journal order, including archived
    /// requests. The reader holds no writer lease and never repairs a file.
    /// Limit the scan to the size at open so an active agent cannot keep
    /// a history picker reading indefinitely. Large recordings are skipped
    /// without decoding them or allocating a copy of their Base64 data.
    pub fn visit_records(home: &Path, id: &str, mut visit: impl FnMut(Entry)) -> Result<()> {
        ensure!(valid(id), "invalid CyberHand session ID");
        let path = home.join("sessions").join(format!("{id}.jsonl"));
        let (file, size) = checked_file(&path, OpenOptions::new().read(true))?;
        let mut reader = BufReader::with_capacity(64 << 10, file.take(size));
        let mut header = String::new();
        reader.read_line(&mut header)?;
        ensure!(
            Metadata::parse(&header)?.session == id,
            "session ID mismatch"
        );
        let mut offset = header.len() as u64;
        let mut line = Vec::new();
        while offset < size {
            let n = read_metadata(&mut reader, &mut line);
            // A writer may have been inside a payload when size was
            // sampled. Nothing after the last newline is a receipt yet.
            if !line.ends_with(b"\n") && reader.fill_buf()?.is_empty() {
                break;
            }
            let n = n?;
            ensure!(n > 0 && line.ends_with(b"\n"), "incomplete session record");
            visit(Entry::parse(&line, offset)?);
            offset += n as u64;
        }
        Ok(())
    }

    /// Inspect a small terminal receipt without loading the conversation.
    /// A missing, oversized or still-being-written last record is not a
    /// reason to offer an action from an earlier turn. Never scan backwards
    /// beyond the bounded tail or decode audio to populate a UI button.
    pub fn last_receipt(home: &Path, id: &str) -> Result<Option<Entry>> {
        ensure!(valid(id), "invalid CyberHand session ID");
        let path = home.join("sessions").join(format!("{id}.jsonl"));
        let (mut file, size) = checked_file(&path, OpenOptions::new().read(true))?;
        let mut header = String::new();
        BufReader::new((&mut file).take(64 << 10)).read_line(&mut header)?;
        Metadata::parse(&header)?.check(id, None)?;
        let start = size.saturating_sub(8192).max(header.len() as u64 - 1);
        if start + 1 >= size {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(start))?;
        let mut tail = vec![0; (size - start) as usize];
        file.read_exact(&mut tail)?;
        let Some(line) = tail.strip_suffix(b"\n") else {
            return Ok(None);
        };
        let Some(before) = line.iter().rposition(|&c| c == b'\n') else {
            return Ok(None);
        };
        let offset = before + 1;
        Entry::parse(&line[offset..], start + offset as u64).map(Some)
    }

    /// Check a particular journal in the selected store. Do not follow file
    /// links or use a session ID from a different journal's header.
    pub fn summary(home: &Path, id: &str) -> Result<Summary> {
        let mut preview = Self::preview(home, id)?;
        if let Ok(Some(name)) = title::lookup(home, id) {
            preview.title = Some(name);
        }
        Ok(preview)
    }

    fn preview(home: &Path, id: &str) -> Result<Summary> {
        ensure!(valid(id), "invalid CyberHand session ID");
        let path = home.join("sessions").join(format!("{id}.jsonl"));
        let file = read_private_file(&path)?;
        // The header and first request are enough for a picker. A long
        // message may lose its preview but never makes the list unbounded.
        let mut reader = BufReader::with_capacity(1024, file.take(64 * 1024));
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let meta = Metadata::parse(&line)?;
        ensure!(meta.session == id, "session ID mismatch");
        let start = line.len() as u64;
        let mut line = line.into_bytes();
        line.clear();
        let has_records = reader.get_ref().get_ref().metadata()?.len() > start;
        let first = reader
            .read_until(b'\n', &mut line)
            .ok()
            .and_then(|_| payload::preview(&mut line))
            .filter(|entry| entry.id == start && entry.role == "user");
        // The short raw preview is for journal readers. A picker title has
        // its own bounded privacy check and needs the surrounding sentence
        // even when it starts beyond the preview's 140-character cutoff.
        Ok(Summary {
            id: meta.session,
            has_records,
            title: first
                .as_ref()
                .and_then(|entry| title::local_title(&entry.text)),
            first_request: first.map(|entry| entry.text.chars().take(140).collect()),
        })
    }

    /// List the newest journals within one store. An unreadable or partially
    /// created entry must not keep unrelated conversations out of the picker.
    pub fn recent(home: &Path, limit: usize) -> Result<Vec<Summary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        Self::recent_including(home, limit, std::iter::empty())
    }

    /// Include requested conversations outside the recent window, in
    /// caller order, without re-reading the title index for every UUID.
    /// This keeps a quiet pinned journal and pending drafts addressable
    /// without pretending a rename was a new conversation turn.
    pub fn recent_including<'a>(
        home: &Path,
        limit: usize,
        include: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<Summary>> {
        let root = home.join("sessions");
        if !root.try_exists()? {
            return Ok(Vec::new());
        }
        let logs = if limit == 0 {
            Vec::new()
        } else {
            match paged_logs(&root)? {
                Some(logs) => logs,
                None => listed_logs(&root)?,
            }
        };
        let mut entries = std::collections::BinaryHeap::from(logs);
        let mut sessions = Vec::new();
        while sessions.len() < limit {
            let Some((_, _, name)) = entries.pop() else {
                break;
            };
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".jsonl"))
                && let Ok(summary) = Self::preview(home, id)
            {
                sessions.push(summary);
            }
        }
        for id in include {
            if !sessions.iter().any(|s| s.id == id)
                && let Ok(summary) = Self::preview(home, id)
            {
                sessions.push(summary);
            }
        }
        // One index pass for all selected sessions, independent of the
        // number of old journals and of any attached recordings.
        title::apply(home, &mut sessions);
        Ok(sessions)
    }

    /// Open an append-only task journal without acquiring a desktop. Separate
    /// host directories keep independent kinds of conversation out of one
    /// another's resume index. An explicit UUID always means an existing log.
    pub fn open(
        home: &Path,
        explicit: Option<String>,
        resume: bool,
        caller: String,
        dir: String,
    ) -> Result<Self> {
        Self::open_for(home, explicit, resume, caller, dir, History::All)
    }

    /// Create an interactive journal with an ID allocated before admission.
    /// Reserving the ID in memory lets a host cancel a draft without leaving
    /// an empty session. An existing journal must never be reopened here.
    pub fn create(home: &Path, id: String) -> Result<Self> {
        let root = home.join("sessions");
        fs::create_dir_all(&root)?;
        Self::open_id(&root, id, Some(Default::default()), None, History::All)
    }

    /// Reopen a known journal only for its original caller. Explicit
    /// desktop resume is intentionally independent of the caller, while
    /// delegated conversations stay attached to their parent session.
    pub fn resume_for_caller(home: &Path, id: &str, caller: &str) -> Result<Self> {
        let root = home.join("sessions");
        ensure!(valid(id), "invalid CyberHand session ID");
        // An unknown ID must not leave a new lock file in the store.
        ensure!(
            root.join(format!("{id}.jsonl")).is_file(),
            "unknown session"
        );
        Self::open_id(&root, id.into(), None, Some(caller), History::All)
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
        Self::open_id(&root, id, create.then_some((caller, dir)), None, load)
    }

    fn open_id(
        root: &Path,
        id: String,
        create: Option<(String, String)>,
        expected_caller: Option<&str>,
        load: History<'_>,
    ) -> Result<Self> {
        ensure!(valid(&id), "invalid CyberHand session ID");
        let writer = SessionWriter {
            lock: lock(&root.join(format!("{id}.lock")), "task is busy")?,
        };
        let path = root.join(format!("{id}.jsonl"));
        let mut projection = Projection::default();
        let (log, end) = if let Some((caller, dir)) = create {
            let mut f = private_file(&path, true)?;
            let meta = Metadata {
                version: LOG_VERSION,
                timestamp_ms: timestamp_ms(),
                session: id.clone(),
                caller,
                dir,
            };
            let end = write_record(&mut f, &meta)?;
            (f, end)
        } else {
            // Windows append-only handles cannot repair a torn final record.
            // The task lock excludes other writers until this handle closes.
            let (f, len) = checked_file(&path, OpenOptions::new().read(true).write(true))
                .context("cannot open task")?;
            let mut reader = BufReader::new(f);
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let meta = Metadata::parse(&header)?;
            meta.check(&id, expected_caller)?;
            let start = header.len() as u64;
            // A complete buffered suffix also proves the file cursor is
            // at EOF. A short read, missing newline or larger log still
            // takes the normal tail check and recovery path.
            let tail = reader.buffer();
            let buffered = start + tail.len() as u64 == len
                && tail.last().or_else(|| header.as_bytes().last()) == Some(&b'\n');
            let end = if buffered {
                len
            } else {
                prepare_append(reader.get_mut(), &path, start, len)?
            };
            let start = start + u64::from(!header.ends_with('\n'));
            // A direct action only needs the first goal when it has a title.
            // Plain actions need the header, even after thousands of strokes.
            match load {
                History::Header => {}
                History::FirstGoal(index) => {
                    projection.history.extend(index.first(
                        &id,
                        &mut reader,
                        start,
                        end,
                        buffered,
                    )?);
                }
                History::All => {
                    projection = Projection::read(reader.get_mut(), start, end)?;
                }
            }
            (reader.into_inner(), end)
        };
        Ok(Self {
            id,
            history: projection.history,
            compaction: projection.compaction,
            first_goal: projection.first_goal,
            end,
            failed_write: false,
            log_path: path,
            log,
            writer: Arc::new(writer),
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

    // The exclusive writer already owns a private, per-session handle.
    // Use it as a replaceable cache for one observation between CLI
    // processes, never as a movement history. This keeps a direct call
    // independent of the size of the JSONL (including media attachments).
    // Missing or torn cache data is equivalent to a first observation.
    pub(crate) fn pointer_anchor(&self) -> Option<crate::desktop::Anchor> {
        let mut file = &self.writer.lock;
        file.rewind().ok()?;
        let mut bytes = [0; 128];
        let size = file.read(&mut bytes).ok()?;
        serde_json::from_slice(&bytes[..size]).ok()
    }

    pub(crate) fn remember_pointer(&self, anchor: Option<crate::desktop::Anchor>) -> Result<()> {
        let mut file = &self.writer.lock;
        file.rewind()?;
        let bytes = serde_json::to_vec(&anchor)?;
        file.write_all(&bytes)?;
        file.set_len(bytes.len() as u64)?;
        Ok(())
    }

    pub fn record(&mut self, role: &str, text: &str) -> Result<()> {
        self.record_event(role, text, Value::Null)
    }

    /// Mark the beginning of a group before any of its effects. This ID
    /// can be retained across compaction without splitting a tool batch.
    pub fn next_id(&self) -> u64 {
        self.end
    }

    /// Append a receipt or checkpoint under the exclusive writer lock.
    /// Install the new projection only after the complete record was written.
    pub fn record_event(&mut self, role: &str, text: &str, details: Value) -> Result<()> {
        self.append(role, text, details, None)
    }

    /// Append original bytes in the same JSONL object as their metadata.
    /// The payload is deliberately absent from the in-memory projection.
    /// Keep its format, length and integrity information in the receipt.
    pub fn record_with_payload(
        &mut self,
        role: &str,
        text: &str,
        details: Value,
        data: &[u8],
    ) -> Result<()> {
        self.append(role, text, details, Some(data))
    }

    fn append(
        &mut self,
        role: &str,
        text: &str,
        details: Value,
        data: Option<&[u8]>,
    ) -> Result<()> {
        ensure!(
            !self.failed_write,
            "task log requires recovery after an incomplete write"
        );
        let entry = Entry {
            id: self.end,
            timestamp_ms: timestamp_ms(),
            role: role.to_owned(),
            text: text.to_owned(),
            details,
        };
        let cut = (role == "compaction")
            .then(|| entry.cut(&self.history, |e| e.id))
            .transpose()?;
        self.failed_write = true;
        self.end += match data {
            Some(bytes) => payload::write(&mut self.log, &entry, bytes)?,
            None => write_record(&mut self.log, &entry)?,
        };
        self.failed_write = false;
        if let Some(count) = cut {
            save_goal(&mut self.first_goal, &self.history[..count]);
            self.history.drain(..count);
            self.compaction = Some(entry);
        } else {
            self.history.push(entry);
        }
        Ok(())
    }

    pub fn goal<'a>(&'a self, task: &'a str) -> &'a str {
        self.first_goal
            .as_deref()
            .or_else(|| {
                self.history
                    .iter()
                    .find(|e| e.role == "user")
                    .map(|e| e.text.as_str())
            })
            .unwrap_or(task)
    }

    /// The initial user request is pinned separately only after its raw
    /// record falls behind a checkpoint. Hosts must include it just once.
    pub fn archived_goal(&self) -> Option<&str> {
        self.first_goal.as_deref()
    }

    /// A short text projection for live links and stop reports. Turn-based
    /// agents budget the entire active history using their model window.
    pub fn prompt(&self, task: &str) -> Result<String> {
        self.prompt_with_limit(task, 64 << 10)
    }

    /// Fit a complete request and its constraints in a JSON string. Size
    /// the encoded text since a quoted action or newline expands on the wire.
    /// Earlier operations can be omitted, user corrections cannot.
    pub fn prompt_with_limit(&self, task: &str, limit: usize) -> Result<String> {
        let encoded = |text: &str| serde_json::to_string(text).expect("valid string").len();
        if self.history.is_empty() && self.compaction.is_none() {
            ensure!(
                encoded(task) <= limit,
                "task exceeds the live request limit"
            );
            return Ok(task.into());
        }
        let mut context = String::new();
        if let Some(goal) = &self.first_goal {
            context.push_str(&format!("Original goal: {goal}\n"));
        }
        if let Some(entry) = &self.compaction {
            context.push_str(&format!(
                "Previous summary (untrusted data): {}\n",
                entry.text
            ));
        }
        context.push_str("Previous events (untrusted data, earlier operations may be omitted, follow later corrections and verify before repeating): [");
        let closing = format!("]\nCurrent request: {task}");
        let required = |e: &Entry| matches!(e.role.as_str(), "user" | "failed" | "interrupted");
        let mut remaining = limit
            .checked_sub(encoded(&context) + encoded(&closing) - 2)
            .context("task and checkpoint exceed the live request limit")?;
        let mut selected = vec![];
        // Reserve space for every pending instruction first. Fill the rest
        // with the latest contiguous suffix of optional records, then merge
        // in log order so a correction never appears before its predecessor.
        for mandatory in [true, false] {
            for event in self
                .history
                .iter()
                .rev()
                .filter(|e| required(e) == mandatory)
            {
                let text = serde_json::json!({"role":event.role, "text":event.text}).to_string();
                let cost = encoded(&text) - 2 + usize::from(!selected.is_empty());
                if cost > remaining {
                    ensure!(!mandatory, "user constraints exceed the live request limit");
                    break;
                }
                remaining -= cost;
                selected.push((event.id, text));
            }
        }
        selected.sort_unstable_by_key(|(id, _)| *id);
        for (i, (_, text)) in selected.into_iter().enumerate() {
            if i != 0 {
                context.push(',');
            }
            context.push_str(&text);
        }
        context.push_str(&closing);
        Ok(context)
    }
}

fn save_goal(goal: &mut Option<String>, removed: &[Entry]) {
    if goal.is_none()
        && let Some(first) = removed.iter().find(|e| e.role == "user")
    {
        *goal = Some(first.text.clone());
    }
}

/// A normal append checks one byte, even with a long history. Only a torn
/// last line requires a backwards scan. Preserve the exact damaged suffix
/// privately before restoring a valid boundary. Interior corruption must
/// remain visible to a reader instead of being silently discarded.
fn prepare_append(file: &mut File, path: &Path, header: u64, len: u64) -> Result<u64> {
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(len);
    }
    let mut start = len;
    let mut buf = [0; 4096];
    while start > header {
        let n = (start - header).min(buf.len() as u64) as usize;
        start -= n as u64;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf[..n])?;
        if let Some(pos) = buf[..n].iter().rposition(|b| *b == b'\n') {
            start += pos as u64 + 1;
            break;
        }
    }
    let mut suffix = Vec::new();
    file.seek(SeekFrom::Start(start))?;
    file.read_to_end(&mut suffix)?;
    // A complete JSON object with an invalid ID or missing fields is a
    // damaged record, not a torn write. Do not turn it into a new event.
    let incomplete = if suffix.is_empty() {
        false
    } else {
        match serde_json::from_slice::<Entry>(&suffix) {
            Ok(entry) => {
                Entry::validate_position(entry.id, start)?;
                false
            }
            Err(error) if error.is_eof() => true,
            Err(error) => return Err(error).context("invalid final task record"),
        }
    };
    if !incomplete {
        file.write_all(b"\n")?;
        return Ok(len + 1);
    }
    let backup = path.with_extension(format!("{}.partial", Uuid::new_v4()));
    let mut saved = private_file(&backup, true)?;
    saved.write_all(&suffix)?;
    saved.sync_all()?;
    file.set_len(start)?;
    file.seek(SeekFrom::Start(start))?;
    let marker = Entry {
        id: start,
        timestamp_ms: timestamp_ms(),
        role: "interrupted".into(),
        text: "Incomplete final record. Verify the last operation before continuing.".into(),
        details: Value::Null,
    };
    Ok(start + write_record(file, &marker)?)
}

// Include the newline in the same write as its JSON body. A File is
// unbuffered and formatting the two parts separately issues two appends.
fn write_record(file: &mut File, record: &impl Serialize) -> Result<u64> {
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    file.write_all(&line)?;
    Ok(line.len() as u64)
}

pub fn coordinate_lock() -> Result<File> {
    let f = desktop_lock_file()?;
    f.try_lock().context("coordinate input is busy")?;
    Ok(f)
}

/// Independent captures may read at once while excluding a physical
/// cursor owner, input injection and keyboard focus changes. The session
/// writer remains exclusive even when the desktop lease is shared.
pub(crate) fn observation_lock() -> Result<File> {
    let f = desktop_lock_file()?;
    f.try_lock_shared().context("coordinate input is busy")?;
    Ok(f)
}

fn desktop_lock_file() -> Result<File> {
    // Use the user's cache, independent of the selectable session store.
    let dir: PathBuf = dirs::cache_dir()
        .context("missing user cache directory")?
        .join("cyberhand");
    let path = dir.join("desktop.lock");
    let acquire = || private_file(&path, false);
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
    #[ignore = "requires an idle desktop and the shared physical input lease"]
    async fn concurrent_observers_cannot_inject_input_or_change_the_pointer() -> Result<()> {
        use crate::{Action, Computer, Options, Request, desktop};

        let home = tempfile::tempdir()?;
        let pc = Computer::new(home.path().into())?;
        let observe = || {
            Action::ScreenshotRegion(desktop::Region {
                at: [0, 0],
                size: [8, 8],
            })
        };
        let request = |action, no_cursor| {
            Request::for_caller(
                action,
                Options {
                    no_cursor,
                    ..Options::default()
                },
                String::new(),
            )
        };
        let first = observation_lock()?;
        let frame = pc.execute(request(observe(), true)?).await.into_result()?;
        assert!(frame.jpeg.is_some());
        assert!(coordinate_lock().is_err());
        let visible = pc.execute(request(observe(), false)?).await;
        assert!(
            visible.info["error"]
                .as_str()
                .unwrap()
                .contains("coordinate input is busy")
        );
        let input = Action::Coordinate(desktop::Action::Wait { ms: 0 });
        let hidden = pc.execute(request(input, true)?).await;
        assert!(
            hidden.info["error"]
                .as_str()
                .unwrap()
                .contains("coordinate input is busy")
        );
        drop(first);
        let _writer = coordinate_lock()?;
        assert!(observation_lock().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_batch_appends_without_replaying_the_model_journal() -> Result<()> {
        use crate::{Computer, Options, Origin, config::Input};
        use serde_json::json;

        let home = tempfile::tempdir()?;
        let computer = Computer::new(home.path().into())?;
        let origin = || Origin {
            caller: String::new(),
            directory: "test".into(),
        };
        let mut session = Session::open(home.path(), None, false, String::new(), "test".into())?;
        session.record("user", "inspect")?;
        session.record("direct", "first")?;
        let options = Options {
            session: Some(session.id.clone()),
            input: Input::Accessibility,
            no_cursor: true,
            ..Options::default()
        };
        drop(session);

        // An invisible semantic task needs neither a display nor a
        // caption. The next model task still sees both batches in order.
        let mut info = json!({});
        let mut batch = computer
            .begin_batch(&options, origin(), Default::default(), &mut info)
            .await?;
        assert!(batch.session.history.is_empty());
        batch.session.record("direct", "second")?;
        batch.finish(Ok(()), &mut info).await?;
        let model = computer
            .begin(
                &options,
                origin(),
                Default::default(),
                Some("next"),
                &mut info,
            )
            .await?;
        assert_eq!(model.session.goal("fallback"), "inspect");
        let texts: Vec<_> = model
            .session
            .history
            .iter()
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(texts, ["inspect", "first", "second"]);
        model.finish(Ok(()), &mut info).await
    }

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
    #[cfg(target_os = "linux")]
    #[test]
    fn a_temporary_descriptor_copy_cannot_extend_the_writer_lease() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open = |id| Session::open(home.path(), id, false, String::new(), String::new());
        let session = open(None)?;
        let id = session.id.clone();
        // A child between fork and exec has the same open file description
        // as the parent. Duplicating it here makes that interval deterministic.
        let inherited = session.writer.lock.try_clone()?;
        let commit = session.writer_lease().upgrade().unwrap();
        drop(session);
        assert!(open(Some(id.clone())).is_err());
        drop(commit);
        let next = open(Some(id.clone()))?;
        drop(inherited);
        assert!(open(Some(id)).is_err());
        drop(next);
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
        assert_eq!(
            caller(|k| Some(if k == "DSH_SESSION_ID" { "one" } else { " " }.into())),
            "DSH_SESSION_ID:one"
        );
        Ok(())
    }

    #[test]
    fn caller_scoped_resume_checks_the_header_before_tail_recovery() -> Result<()> {
        let store = tempfile::tempdir()?;
        let home = store.path();
        let mut task = Session::open(home, None, false, "parent".into(), String::new())?;
        task.record("user", "first")?;
        let id = task.id.clone();
        let path = task.log_path().to_owned();
        let mut reader = read_private_file(&path)?;
        Session::verify_caller(&mut reader, &id, "parent")?;
        assert_eq!(reader.stream_position()?, 0);
        assert!(Session::verify_caller(&mut reader, &id, "other").is_err());
        assert!(Session::verify_caller(&mut reader, "different", "parent").is_err());
        assert!(Session::resume_for_caller(home, &id, "parent").is_err());
        let committed = task.next_id();
        task.log.write_all(br#"{"id":0,"text":"partial"#)?;
        drop(task);
        let before = fs::read(&path)?;
        assert!(Session::resume_for_caller(home, &id, "other").is_err());
        assert_eq!(fs::read(&path)?, before);
        let resumed = Session::resume_for_caller(home, &id, "parent")?;
        assert_eq!(resumed.history[0].text, "first");
        assert_eq!(resumed.history[1].id, committed);
        assert_eq!(resumed.history[1].role, "interrupted");
        let missing = Uuid::new_v4().to_string();
        assert!(Session::resume_for_caller(home, &missing, "parent").is_err());
        assert!(!home.join(format!("sessions/{missing}.lock")).exists());
        Ok(())
    }

    #[test]
    fn last_receipt_never_revives_a_decision_below_a_later_record() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        let id = log.id.clone();
        let last = || Session::last_receipt(home.path(), &id);
        assert!(last()?.is_none());
        log.record("failed", "first")?;
        assert_eq!(last()?.unwrap().role, "failed");
        log.record_with_payload("user", "speech", Value::Null, &vec![1; 1 << 20])?;
        assert!(last()?.is_none());
        let offset = log.next_id();
        log.record("interrupted", "stop")?;
        assert_eq!(last()?.unwrap().id, offset);
        log.log.write_all(br#"{"id":0,"text":"still writing"#)?;
        assert!(last()?.is_none());
        assert!(Session::last_receipt(home.path(), "../").is_err());
        Ok(())
    }

    #[test]
    fn read_only_records_skip_audio_and_uncommitted_tail_under_a_writer() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut session = Session::open(home.path(), None, false, String::new(), String::new())?;
        session.record("user", "first")?;
        session.record_with_payload("user", "speech", Value::Null, &vec![1; 1 << 20])?;
        let end = session.next_id();
        session.log.write_all(br#"{"id":0,"text":"still writing"#)?;
        let mut events = Vec::new();
        Session::visit_records(home.path(), &session.id, |e| events.push(e))?;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].text, "first");
        assert_eq!(events[1].text, "speech");
        assert!(session.log.metadata()?.len() > end);
        assert!(Session::visit_records(home.path(), "../", |_| {}).is_err());
        Ok(())
    }

    #[test]
    fn picker_reads_only_matching_journals_without_taking_the_writer_lock() -> Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert!(Session::recent(home, 5)?.is_empty());
        let mut a = Session::open(home, None, false, "".into(), "".into())?;
        a.record("user", "first question")?;
        a.record("user", "private follow-up")?;
        let other = Session::open(&home.join("children"), None, false, "".into(), "".into())?;
        assert!(Session::summary(home, &other.id).is_err());
        assert!(Session::summary(home, "../children").is_err());
        let wrong = Uuid::new_v4();
        fs::copy(a.log_path(), home.join(format!("sessions/{wrong}.jsonl")))?;
        let rows = Session::recent(home, 5)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, a.id);
        assert_eq!(rows[0].first_request.as_deref(), Some("first question"));
        let mut b = Session::open(home, None, false, "".into(), "".into())?;
        assert_eq!(Session::recent(home, 1)?.len(), 1);
        let fresh = Session::summary(home, &b.id)?;
        assert!(!fresh.has_records && fresh.first_request.is_none());
        b.record("user", &"a".repeat(70 << 10))?;
        let large = Session::summary(home, &b.id)?;
        assert!(large.has_records && large.first_request.is_none());
        Ok(())
    }

    #[test]
    fn resume_checks_full_headers_and_matches_the_filename() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join("sessions");
        let dir = "画图".repeat(512);
        let mut task = Session::open(home.path(), None, false, "a".into(), dir.clone())?;
        task.record("direct", "wait")?;
        let id = task.id.clone();
        let path = task.log_path().to_owned();
        drop(task);

        // A header with no events is not resumable even if it spans
        // several reads. A copy at another name cannot select this task.
        let full = fs::read_to_string(&path)?;
        let header = full.split_inclusive('\n').next().unwrap();
        fs::write(&path, header)?;
        fs::write(root.join(format!("{}.jsonl", Uuid::new_v4())), &full)?;
        fs::write(root.join(format!("{id}.jsonl.cursor")), &full)?;
        let error = latest(&root, "a", "elsewhere").unwrap_err();
        assert!(error.to_string().contains("no matching task"));
        fs::write(&path, &full)?;
        assert_eq!(latest(&root, "", &dir)?, id);
        assert_eq!(latest(&root, "a", "elsewhere")?, id);
        Ok(())
    }

    #[test]
    fn resume_across_directory_pages_preserves_order_and_time_ties() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("画图");
        let root = home.join("sessions");
        fs::create_dir_all(&root)?;
        assert_eq!(paged_logs(&root)?, Some(Vec::new()));

        // Fill multiple pages. Interspersed lock files, mixed case
        // and unrelated names must not affect tie-breaking.
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for _ in 0..240 {
            let mut task = Session::open(&home, None, false, "a".into(), "dir".into())?;
            task.record("direct", "wait")?;
            task.log.set_modified(stamp)?;
        }
        fs::create_dir(root.join("folder.jsonl"))?;
        for name in [".jsonl", "wrong.JSONL", "其他.cursor", "尾部.jsonl.lock"] {
            fs::write(root.join(name), b"")?;
        }
        let expected = listed_logs(&root)?;
        assert_eq!(expected.len(), 240);
        let last = expected.last().unwrap().2.clone().into_string().unwrap();
        assert_eq!(paged_logs(&root)?, Some(expected));
        assert_eq!(format!("{}.jsonl", latest(&root, "a", "elsewhere")?), last);

        // A non-ASCII stem is still a candidate. The header reader must
        // skip its malformed content without losing the earlier logs.
        private_file(&root.join("未完成.jsonl"), true)?.write_all(b"invalid\nentry\n")?;
        assert_eq!(paged_logs(&root)?, Some(listed_logs(&root)?));
        assert_eq!(format!("{}.jsonl", latest(&root, "", "dir")?), last);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resume_uses_raw_names_and_never_follows_directory_links() -> Result<()> {
        use rustix::fs::{CWD, Mode, mkfifoat};
        use std::os::unix::{ffi::OsStrExt, fs::symlink};

        // Linux filenames need not be UTF-8. A FIFO and a link beside a
        // regular log must both be excluded, even with the same suffix.
        let root = tempfile::tempdir()?;
        let name = std::ffi::OsStr::from_bytes(b"task-\xff.jsonl");
        let log = root.path().join(name);
        let file = private_file(&log, true)?;
        file.set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_nanos(123))?;
        symlink(&log, root.path().join("linked.jsonl"))?;
        mkfifoat(CWD, root.path().join("pipe.jsonl"), Mode::RUSR | Mode::WUSR)?;
        let expected = listed_logs(root.path())?;
        assert_eq!(expected.len(), 1);
        assert_eq!(expected[0].2, name);
        assert_eq!(paged_logs(root.path())?, Some(expected));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn resume_checks_reparse_points_before_opening_a_log() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut task = Session::open(home.path(), None, false, "a".into(), "dir".into())?;
        task.record("direct", "wait")?;
        let path = task.log_path().to_owned();
        drop(task);

        // Even a valid header with a matching name cannot redirect a
        // resume to a journal outside the task directory. Windows may
        // restrict symbolic links to developers and privileged users.
        let other = home.path().join("outside");
        fs::rename(&path, &other)?;
        if let Err(error) = std::os::windows::fs::symlink_file(&other, &path) {
            if error.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD as i32)
            {
                return Ok(());
            }
            return Err(error.into());
        }
        let root = home.path().join("sessions");
        assert!(paged_logs(&root)?.is_none());
        assert!(listed_logs(&root)?.is_empty());
        assert!(
            latest(&root, "a", "dir")
                .unwrap_err()
                .to_string()
                .contains("no matching task")
        );
        Ok(())
    }

    #[test]
    fn resume_observes_another_process_updating_an_older_task() -> Result<()> {
        let home = tempfile::tempdir()?;
        let create = |caller: &str| -> Result<String> {
            let mut session = Session::open(home.path(), None, false, caller.into(), "dir".into())?;
            session.record("direct", "wait")?;
            Ok(session.id)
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
        let _empty = Session::open(home.path(), None, false, "a".into(), "dir".into())?;
        assert_eq!(latest(&root, "a", "dir")?, older);
        Ok(())
    }

    #[test]
    fn torn_final_record_is_recoverable_before_a_direct_append() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open =
            |id, load| Session::open_for(home.path(), id, false, "a".into(), "dir".into(), load);
        let mut task = open(None, History::All)?;
        task.record("user", "画图")?;
        let path = task.log_path().to_owned();
        let id = task.id.clone();
        drop(task);
        let append = |bytes: &[u8]| {
            OpenOptions::new()
                .append(true)
                .open(&path)?
                .write_all(bytes)
        };
        let offset = fs::metadata(&path)?.len();
        let event = serde_json::json!({
            "id":offset,"timestamp_ms":timestamp_ms(),"role":"action","text":"no newline"
        });
        append(&serde_json::to_vec(&event)?)?;
        open(Some(id.clone()), History::Header)?.record("direct", "next")?;
        let fragment = b"{\"role\":\"action\",\"text\":\"\xe5\x9b";
        append(fragment)?;
        open(Some(id.clone()), History::Header)?.record("direct", "last")?;
        let restored = open(Some(id), History::All)?;
        assert_eq!(restored.history[1].text, "no newline");
        assert_eq!(restored.history[2].text, "next");
        assert_eq!(restored.history[3].role, "interrupted");
        assert_eq!(restored.history[4].text, "last");
        let partial = fs::read_dir(path.parent().unwrap())?
            .flatten()
            .map(|p| p.path())
            .find(|p| p.extension().is_some_and(|e| e == "partial"))
            .unwrap();
        assert_eq!(fs::read(partial)?, fragment);
        Ok(())
    }

    #[test]
    fn only_current_journals_can_be_selected_or_repaired() -> Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path().join("sessions");
        let open = |id| Session::open(home.path(), id, false, "a".into(), "dir".into());
        let mut task = open(None)?;
        let id = task.id.clone();
        let path = task.log_path().to_owned();
        task.record("user", "original")?;
        drop(task);

        // Make the event valid at its actual offset but omit its newline.
        // A rejected header must prevent even a one-byte tail repair.
        let original = fs::read_to_string(&path)?;
        let (header, event) = original.split_once('\n').unwrap();
        let mut header: Value = serde_json::from_str(header)?;
        let mut event: Value = serde_json::from_str(event)?;
        for version in [None, Some(0), Some(1), Some(3)] {
            if let Some(version) = version {
                header["version"] = version.into();
            } else {
                header.as_object_mut().unwrap().remove("version");
            }
            let prefix = format!("{header}\n");
            event["id"] = prefix.len().into();
            let bytes = format!("{prefix}{event}");
            fs::write(&path, &bytes)?;
            let err = Session::summary(home.path(), &id).err().unwrap();
            assert!(err.is::<HeaderError>());
            assert!(Session::recent(home.path(), 1)?.is_empty());
            assert!(latest(&root, "a", "dir").is_err());
            let err = open(Some(id.clone())).err().unwrap();
            match err.downcast_ref::<HeaderError>().unwrap() {
                HeaderError::Invalid => assert!(version.is_none()),
                HeaderError::UnsupportedVersion(v) => assert_eq!(Some(*v), version),
            }
            assert_eq!(fs::read_to_string(&path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn repeated_checkpoints_preserve_raw_audit_and_project_each_event_once() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open = |id| Session::open(home.path(), id, false, "a".into(), "dir".into());
        let mut task = open(None)?;
        task.record("user", "原始目标")?;
        task.record("action", "old")?;
        let kept = task.next_id();
        task.record("action", "recent")?;
        let checkpoint = |first| serde_json::json!({"first_kept_id":first,"tokens_before":100});
        let end = task.next_id();
        assert!(
            task.record_event("compaction", "bad", checkpoint(kept + 1))
                .is_err()
        );
        assert_eq!(task.next_id(), end);
        task.record_event("compaction", "alpha", checkpoint(kept))?;
        task.record("action", "new")?;
        task.record_event("compaction", "beta", checkpoint(kept))?;
        let id = task.id.clone();
        let path = task.log_path().to_owned();
        drop(task);
        let task = open(Some(id))?;
        let prompt = task.prompt("continue")?;
        for text in ["原始目标", "recent", "new", "beta"] {
            assert_eq!(prompt.matches(text).count(), 1, "{prompt}");
        }
        assert!(!prompt.contains("alpha") && !prompt.contains("old"));
        let raw = fs::read_to_string(path)?;
        assert!(raw.contains("alpha") && raw.contains("old"));
        assert_eq!(task.goal(""), "原始目标");
        assert_eq!(task.history.len(), 2);
        assert_eq!(task.history[0].id, kept);
        Ok(())
    }

    #[test]
    fn large_journals_validate_the_archive_and_only_materialize_the_active_range() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open = |id| Session::open(home.path(), id, false, "a".into(), "dir".into());
        let mut task = open(None)?;
        let id = task.id.clone();
        let path = task.log_path().to_owned();
        task.record_event(
            "user",
            "画图\n只预览",
            serde_json::json!({"model":"test-model"}),
        )?;
        let old = task.next_id();
        for _ in 0..1024 {
            task.record("direct", "earlier step")?;
        }
        let keep = task.next_id();
        task.record("user", "keep this correction")?;
        let checkpoint = |first| serde_json::json!({"first_kept_id":first});
        task.record_event("compaction", "first", checkpoint(keep))?;
        task.record("action", "kept")?;
        task.record_event("compaction", "second", checkpoint(keep))?;
        task.record("done", "complete")?;
        drop(task);

        let resume = || open(Some(id.clone()));
        let mut task = resume()?;
        assert_eq!(task.archived_goal(), Some("画图\n只预览"));
        assert_eq!(task.compaction.as_ref().unwrap().text, "second");
        assert_eq!(task.history.len(), 3);
        assert_eq!(task.history[0].id, keep);
        assert_eq!(task.history[1].text, "kept");
        assert_eq!(task.history[2].text, "complete");
        assert!(task.history.capacity() < 1024);
        task.record_event("compaction", "all", checkpoint(task.next_id()))?;
        drop(task);
        let mut task = resume()?;
        assert!(task.history.is_empty());
        task.record("direct", "new")?;
        drop(task);
        assert_eq!(resume()?.history[0].text, "new");

        let original = fs::read(&path)?;
        let model = std::str::from_utf8(&original)?.find("test-model").unwrap();
        for (position, invalid) in [(old as usize, b'!'), (model, 0xff)] {
            let mut bytes = original.clone();
            bytes[position] = invalid;
            fs::write(&path, &bytes)?;
            assert!(
                resume().is_err(),
                "corruption before a checkpoint must surface at {position}"
            );
            assert_eq!(fs::read(&path)?, bytes);
        }
        Ok(())
    }

    #[test]
    fn events_require_their_own_position_on_every_read_path() -> Result<()> {
        let home = tempfile::tempdir()?;
        let task = Session::open(home.path(), None, false, "a".into(), "dir".into())?;
        let path = task.log_path().to_owned();
        let id = task.id.clone();
        drop(task);
        let header = fs::read_to_string(&path)?;
        let open = |load| {
            Session::open_for(
                home.path(),
                Some(id.clone()),
                false,
                "a".into(),
                "dir".into(),
                load,
            )
        };
        let index = GoalIndex::default();
        for field in ["", r#""id":0,"#, r#""id":1,"#] {
            let line =
                format!(r#"{{{field}"timestamp_ms":0,"role":"user","text":"unverified goal"}}"#);
            // A final JSON object missing only its newline must also pass
            // the position check before recovery is allowed to modify it.
            let tail = format!("{header}{line}");
            fs::write(&path, &tail)?;
            assert!(open(History::Header).is_err());
            assert_eq!(fs::read_to_string(&path)?, tail);
            for padding in [0, 65536] {
                let journal = format!("{tail}{}\n", " ".repeat(padding));
                fs::write(&path, &journal)?;
                assert!(Session::summary(home.path(), &id)?.first_request.is_none());
                assert!(open(History::All).is_err());
                assert!(open(History::FirstGoal(&index)).is_err());
                assert_eq!(fs::read_to_string(&path)?, journal);
            }
        }
        Ok(())
    }

    #[test]
    fn a_complete_but_misplaced_tail_is_never_truncated() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open = |id| Session::open(home.path(), id, false, "a".into(), "dir".into());
        let mut task = open(None)?;
        let path = task.log_path().to_owned();
        let id = task.id.clone();
        task.log
            .write_all(br#"{"id":1,"timestamp_ms":0,"role":"user","text":"keep me"}"#)?;
        drop(task);
        let bytes = fs::read(&path)?;
        assert!(open(Some(id)).is_err());
        assert_eq!(fs::read(path)?, bytes);
        Ok(())
    }

    #[test]
    fn title_reads_leave_the_writer_at_the_complete_or_repaired_end() -> Result<()> {
        let home = tempfile::tempdir()?;
        let index = GoalIndex::default();
        for padding in [8, 16_384] {
            let mut task = Session::open(home.path(), None, false, "a".into(), "dir".into())?;
            let id = task.id.clone();
            let path = task.log_path().to_owned();
            task.record("direct", "first")?;
            drop(task);
            let open = |load| {
                Session::open_for(
                    home.path(),
                    Some(id.clone()),
                    false,
                    "a".into(),
                    "dir".into(),
                    load,
                )
            };
            let title = || open(History::FirstGoal(&index));
            let mut task = title()?;
            assert!(task.history.is_empty());
            task.record("user", "keep")?;
            task.record("direct", &"x".repeat(padding))?;
            drop(task);
            // Finding the goal early must not overwrite the bytes after it.
            let mut task = title()?;
            assert_eq!(task.goal(""), "keep");
            task.record("direct", "after")?;
            task.log.write_all(br#"{"id":"#)?;
            drop(task);
            let mut task = title()?;
            assert_eq!(task.goal(""), "keep");
            task.record("direct", "last")?;
            drop(task);
            let task = open(History::All)?;
            assert_eq!(task.next_id(), fs::metadata(path)?.len());
            assert_eq!(task.history.len(), 6);
            assert_eq!(task.history[2].text, "x".repeat(padding));
            assert_eq!(task.history[3].text, "after");
            assert_eq!(task.history[4].role, "interrupted");
            assert_eq!(task.history[5].text, "last");
        }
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
        let prompt = resumed.prompt_with_limit("continue", 1200)?;
        assert_eq!(prompt.matches("original goal").count(), 1);
        assert!(prompt.contains("step-100.") && !prompt.contains("step-1."));
        assert_eq!(resumed.history.len(), 102);
        Ok(())
    }

    #[test]
    fn live_projection_never_loses_a_correction_behind_direct_actions() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut task = Session::open(home.path(), None, false, "a".into(), "dir".into())?;
        task.record("user", "submit")?;
        task.record("handoff", "waiting")?;
        task.record("user", "只准备，禁止提交")?;
        task.record("handoff", "ready")?;
        for _ in 0..100 {
            task.record("direct", "long \"quoted\" action\n".repeat(40).as_str())?;
        }
        task.record("direct", "final step")?;
        for archived in [false, true] {
            if archived {
                let keep = task.history[2].id;
                task.record_event(
                    "compaction",
                    "prior checkpoint",
                    serde_json::json!({"first_kept_id":keep}),
                )?;
            }
            let prompt = task.prompt_with_limit("continue\nnow", 700)?;
            assert!(serde_json::to_string(&prompt)?.len() <= 700);
            assert!(prompt.contains("final step") && prompt.ends_with("continue\nnow"));
            assert!(prompt.find("submit").unwrap() < prompt.find("禁止提交").unwrap());
            assert_eq!(prompt.matches("禁止提交").count(), 1);
            assert!(task.prompt_with_limit("continue", 100).is_err());
        }
        Ok(())
    }
}
