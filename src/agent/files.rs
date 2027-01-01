//! Paths are resolved by the filesystem, independently of shell access.
//! The session directory is always the relative base. Only the workspace
//! policy also treats it as a boundary.
use super::{Output, Part, voice::Recording};
use crate::{
    config::{Agent, FileAccess, Modality},
    session,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

/// Personal instructions have one fixed location, independent of the launch
/// directory and the store selected by CYBERHAND_HOME. A missing or relative
/// home must never turn a file in the current project into a system prompt.
pub(super) fn user_instructions() -> Result<Option<String>> {
    // Honor the active process profile, including a deliberately isolated
    // profile. Do not fall back to a different user's profile on Windows.
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(unix)]
    let home = std::env::home_dir();
    let Some(home) = home.filter(|path| path.is_absolute()) else {
        return Ok(None);
    };
    let path = home.join("cyberhand/AGENTS.md");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("cannot inspect ~/cyberhand/AGENTS.md"),
        Ok(meta) => ensure!(
            meta.is_file(),
            "~/cyberhand/AGENTS.md must be a regular file"
        ),
    }
    let mut text = regular(&path)
        .and_then(read_text)
        .context("cannot read ~/cyberhand/AGENTS.md")?;
    // Some Windows editors write a UTF-8 signature. Keep Markdown indentation.
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Ok((!text.trim().is_empty()).then_some(text))
}

// The public app guide is also installable. Tool guides are private to
// Harness so installing the CLI never advertises a workflow interpreter.
// All virtual pages come from this manifest, never from a filesystem path.
type Guide = (&'static str, &'static [(&'static str, &'static str)]);
macro_rules! tool_guide {
    ($name:literal) => {
        (
            $name,
            &[(
                "SKILL.md",
                include_str!(concat!("../../.agents/builtin/", $name, "/SKILL.md")),
            )],
        )
    };
}

const GUIDES: &[Guide] = &[
    crate::install::HARNESS,
    tool_guide!("cyberhand-browser"),
    tool_guide!("cyberhand-run"),
    tool_guide!("cyberhand-workflows"),
];

/// The request shares a snapshot of configured skills across descendants.
/// Filter only bundled pages by the tools available to the current speaker.
/// A configured guide with the same name remains an ordinary local skill.
#[derive(Clone, Copy)]
pub(super) struct SkillScope {
    pub browser: bool,
    pub run: bool,
    pub workflows: bool,
}

impl SkillScope {
    pub fn lists(self, (file, name, _): &(PathBuf, String, String)) -> bool {
        file.is_absolute()
            || match name.as_str() {
                "cyberhand-browser" => self.browser,
                "cyberhand-run" => self.run,
                "cyberhand-workflows" => self.workflows,
                _ => true,
            }
    }
}

fn metadata(head: &str) -> Option<(&str, &str)> {
    let mut lines = head.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut name = None;
    let mut description = None;
    for line in lines.take_while(|s| s.trim() != "---") {
        if let Some(value) = line.strip_prefix("name:") {
            name = Some(value.trim());
        }
        if let Some(value) = line.strip_prefix("description:") {
            description = Some(value.trim());
        }
    }
    Some((name?, description?))
}

/// Only metadata enters the stable prompt. Local guides take precedence
/// over bundled guides with the same name. Discover them at request time
/// so editing the model catalog never needs access to skill directories.
pub(super) fn discover(
    home: &Path,
    agent: &Agent,
    harness: bool,
) -> Result<Vec<(PathBuf, String, String)>> {
    // The implicit directory is optional on a fresh profile. An explicit
    // path is always required, even if it points at that same directory.
    let default = (!agent.disable_default_skills_dir).then(|| home.join("skills"));
    let roots = agent
        .skills
        .iter()
        .map(|dir| (dir, false))
        .chain(default.as_ref().map(|dir| (dir, true)));
    let mut scanned = HashSet::new();
    let mut entries = Vec::new();
    for (dir, optional) in roots {
        ensure!(dir.is_absolute(), "skill directory must be absolute");
        let dir = match dir.canonicalize() {
            Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => continue,
            result => {
                result.with_context(|| format!("cannot open skill directory {}", dir.display()))?
            }
        };
        if !scanned.insert(dir.clone()) {
            continue;
        }
        let mut candidates = vec![dir.join("SKILL.md")];
        if !candidates[0].is_file() {
            for sub in fs::read_dir(&dir)
                .with_context(|| format!("cannot list skill directory {}", dir.display()))?
            {
                let sub = sub?;
                if sub.file_type()?.is_dir() {
                    candidates.push(sub.path().join("SKILL.md"));
                }
            }
        }
        for file in candidates {
            if !file.is_file() {
                continue;
            }
            let path = file.canonicalize()?;
            ensure!(path.starts_with(&dir), "skill outside its configured root");
            // Listing a pack and one of its children must not consume two
            // catalog slots for the same file, even at the 128-skill limit.
            if entries.iter().any(|(seen, _, _)| seen == &path) {
                continue;
            }
            let mut head = Vec::new();
            fs::File::open(&path)?.take(8192).read_to_end(&mut head)?;
            let head = String::from_utf8_lossy(&head);
            if let Some((n, d)) = metadata(&head) {
                ensure!(
                    entries.len() < 128 && n.len() + d.len() <= 2048,
                    "skill catalog too large"
                );
                entries.push((path, n.to_owned(), d.to_owned()));
            }
        }
    }
    if harness {
        for &(name, pages) in GUIDES {
            if entries.iter().any(|(_, n, _)| n == name) {
                continue;
            }
            let (key, description) = metadata(pages[0].1).context("invalid embedded skill")?;
            ensure!(key == name, "embedded skill name mismatch for {name}");
            entries.push((
                PathBuf::from(format!("builtin://{name}/SKILL.md")),
                name.to_string(),
                description.to_string(),
            ));
        }
    }
    entries.sort_unstable();
    Ok(entries)
}

pub(super) fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Supply {key} as a nonempty string."))
}

/// Only materialize a workspace when a tool needs it. Verify both new
/// path components against the existing session store before granting a
/// subprocess a working directory or using it as a file access boundary.
pub(super) fn workspace(root: &Path) -> Result<PathBuf> {
    let parent = root.parent().context("missing workspace parent")?;
    for dir in [parent, root] {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(e) = builder.recursive(false).create(dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let meta = dir.symlink_metadata()?;
        ensure!(meta.is_dir(), "invalid workspace directory");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "workspace reparse point"
            );
        }
    }
    Ok(root.canonicalize()?)
}

fn resolve(
    root: &Path,
    access: FileAccess,
    skills: &[(PathBuf, String, String)],
    path: &str,
    write: bool,
) -> Result<PathBuf> {
    ensure!(
        !path.starts_with("builtin://"),
        "embedded resources are read-only"
    );
    let input = Path::new(path);
    let restricted = access == FileAccess::Workspace;
    ensure!(
        !restricted
            || !input
                .components()
                .any(|c| matches!(c, Component::ParentDir)),
        "parent traversal is not allowed"
    );
    #[cfg(windows)]
    ensure!(
        !input
            .components()
            .any(|c| matches!(c,Component::Normal(x) if x.to_string_lossy().contains(':'))),
        "invalid path component"
    );
    let path = root.join(input);
    // A dangling link reports false from try_exists but would redirect a
    // create. Inspect the directory entry itself before resolving parents.
    let dest = match path.symlink_metadata() {
        Ok(meta) => {
            // With full access resolve an existing link to its target.
            // Replacing the link itself would silently disconnect it from
            // the edited file. A dangling link still fails canonicalization.
            ensure!(
                !restricted || !meta.is_symlink(),
                "file links are not allowed"
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                ensure!(
                    !restricted || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                    "file reparse points are not allowed"
                );
            }
            path.canonicalize()?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && write => {
            let parent = path
                .parent()
                .context("missing parent")?
                .canonicalize()
                .context(
                    "Cannot open the parent directory. Choose an existing, accessible directory.",
                )?;
            parent.join(path.file_name().context("missing file name")?)
        }
        Err(e) => return Err(e.into()),
    };
    if !restricted {
        // A journal is append-only and its byte offsets identify recordings.
        // Replacing it or its lock would split a running session between two
        // files. This check uses the resolved target, including link aliases.
        ensure!(
            !write || !session_storage(root, &dest),
            "session storage is read-only"
        );
        return Ok(dest);
    }
    ensure!(
        dest.starts_with(root)
            || (!write
                && skills.iter().any(|(entry, ..)| entry.is_absolute()
                    && entry.parent().is_some_and(|p| dest.starts_with(p)))),
        "path outside workspace"
    );
    ensure!(
        !dest
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git")),
        "repository internals are not accessible"
    );
    Ok(dest)
}

/// The canonical root is `<home>/agent/workspaces/<id>`. Match only the
/// managed directories, never an unrelated project's sessions folder.
fn session_storage(root: &Path, path: &Path) -> bool {
    let Some(agent) = root.ancestors().nth(2) else {
        return false;
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    // The presentation index is a separate writer. Replacing either
    // file through write/edit could discard an active user's rename.
    if matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("session_index.jsonl" | "session_index.lock")
    ) && (dir == agent || Some(dir) == agent.parent() || dir == agent.join("children"))
    {
        return true;
    }
    dir == agent.join("sessions")
        || dir == agent.join("children/sessions")
        || agent
            .parent()
            .is_some_and(|home| dir == home.join("sessions"))
}

/// Keep the stable spelling of the session root in receipts. On Windows
/// ordinary drive paths also need to work in programs without support for
/// the verbatim prefix added by canonicalize.
fn reported(root: &Path, canonical: &Path, path: PathBuf) -> PathBuf {
    if let Ok(relative) = path.strip_prefix(canonical) {
        return root.join(relative);
    }
    #[cfg(windows)]
    if let Some(plain) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && Path::new(plain).is_absolute()
    {
        return PathBuf::from(plain);
    }
    path
}

/// Validate the opened file, not only its name. In particular an apparently
/// local hard link may alias data outside the workspace on the same volume.
pub(crate) fn regular(path: &Path) -> Result<fs::File> {
    open_regular(path, FileAccess::Workspace)
}

/// Keep approval bound to the opened bytes. A browser can read its file
/// input well after the tool returns, when a workspace name may have
/// been replaced. Give it a private snapshot owned by the live session.
pub(crate) fn browser_input(
    root: &Path,
    access: FileAccess,
    name: &str,
) -> Result<(PathBuf, fs::File)> {
    let path = resolve(&workspace(root)?, access, &[], name, false)?;
    let file = open_regular(&path, access)?;
    Ok((path, file))
}

/// A file input can retain its files after the script finishes. Snapshot
/// every entry through the ordinary workspace checks before publishing
/// the directory. The browser never walks a mutable workspace tree.
pub(super) fn browser_upload(
    root: &Path,
    access: FileAccess,
    name: &str,
    parent: &Path,
    directory: bool,
    remaining: &mut u64,
) -> Result<PathBuf> {
    let root = workspace(root)?;
    let source = resolve(&root, access, &[], name, false)?;
    ensure!(
        !parent.canonicalize()?.starts_with(&source),
        "upload contains its own staging directory"
    );
    let target = parent.join(source.file_name().context("missing upload name")?);
    ensure!(
        !source.is_dir() || directory,
        "pass one directory or individual files"
    );
    let mut work = vec![(source.clone(), target.clone(), 0)];
    let mut entries = 0;
    let mut count = 0;
    while let Some((path, dest, depth)) = work.pop() {
        let actual = resolve(
            &root,
            access,
            &[],
            path.to_str().context("invalid upload path")?,
            false,
        )?;
        ensure!(
            actual == path && actual.starts_with(&source),
            "upload entry changed or links outside its directory"
        );
        let metadata = actual.symlink_metadata()?;
        if metadata.is_dir() {
            ensure!(depth < 64, "upload directory too deep");
            fs::create_dir(&dest)?;
            for item in fs::read_dir(&actual)? {
                let item = item?;
                entries += 1;
                ensure!(entries <= 1024, "too many directory entries");
                let kind = item.file_type()?;
                ensure!(
                    kind.is_file() || kind.is_dir(),
                    "expected regular files and directories"
                );
                work.push((item.path(), dest.join(item.file_name()), depth + 1));
            }
        } else {
            count += 1;
            ensure!(count <= 256, "too many uploaded files");
            let file = open_regular(&actual, access)?;
            let modified = file.metadata()?.modified()?;
            let mut out = fs::File::create_new(&dest)?;
            let size = std::io::copy(&mut file.take(*remaining + 1), &mut out)?;
            *remaining = remaining
                .checked_sub(size)
                .context("upload exceeds 64 MiB")?;
            out.set_modified(modified)?;
        }
    }
    Ok(target)
}

pub(super) fn browser_output(root: &Path, access: FileAccess, name: &str) -> Result<PathBuf> {
    destination(resolve(&workspace(root)?, access, &[], name, true)?)
}

/// Create missing parents one at a time under the same authorization
/// as a single browser directory. Resolve each newly created component
/// again before descending so a link cannot redirect later creations.
pub(crate) fn browser_parents(root: &Path, access: FileAccess, name: &str) -> Result<()> {
    let input = Path::new(name);
    ensure!(input.file_name().is_some(), "expected an output file name");
    ensure!(
        access != FileAccess::Workspace || !input.components().any(|c| c == Component::ParentDir),
        "parent traversal is not allowed"
    );
    let path = workspace(root)?.join(input);
    let mut missing = Vec::new();
    for parent in path.ancestors().skip(1) {
        if parent.try_exists()? {
            break;
        }
        ensure!(missing.len() < 128, "browser output path is too deep");
        missing.push(parent);
    }
    for dir in missing.into_iter().rev() {
        browser_directory(
            root,
            access,
            dir.to_str().context("invalid output directory")?,
        )?;
    }
    Ok(())
}

/// Only an explicit HAR update can replace an existing archive. Check
/// both read and write permissions before handing the original bytes
/// to the archive validator. New destinations remain create-only.
pub(super) fn har_destination(
    root: &Path,
    access: FileAccess,
    name: &str,
) -> Result<(PathBuf, Option<fs::File>)> {
    let path = resolve(&workspace(root)?, access, &[], name, true)?;
    if path.try_exists()? {
        let input = open_regular(&path, access)?;
        Ok((path, Some(input)))
    } else {
        Ok((destination(path)?, None))
    }
}

/// A context may create many videos. Resolve their shared parent here so
/// even a late popup uses the same workspace policy as an explicit save.
pub(crate) fn browser_directory(root: &Path, access: FileAccess, name: &str) -> Result<PathBuf> {
    let dir = resolve(&workspace(root)?, access, &[], name, true)?;
    if !dir.try_exists()?
        && let Err(error) = fs::create_dir(&dir)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let actual = resolve(&workspace(root)?, access, &[], name, true)?;
    ensure!(actual.is_dir(), "expected a browser artifact directory");
    Ok(actual)
}

// Pinning an image is a file read. Use exactly the same canonicalization
// and descriptor checks, including links, as the other workspace tools.
pub(super) fn annotation_picture(
    root: &Path,
    access: FileAccess,
    name: &str,
) -> Result<cyberhand_computer_use::annotation::Picture> {
    let path = resolve(&workspace(root)?, access, &[], name, false)?;
    cyberhand_computer_use::annotation::Picture::read(open_regular(&path, access)?)
}

fn open_regular(path: &Path, access: FileAccess) -> Result<fs::File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected an existing regular file"
    );
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "expected a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            access == FileAccess::Full || meta.nlink() == 1,
            "hard links are not allowed"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The file owns this handle for the duration of the synchronous call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "reparse points are not allowed"
        );
        ensure!(
            access == FileAccess::Full || info.nNumberOfLinks == 1,
            "hard links are not allowed"
        );
    }
    Ok(file)
}

/// Bound the actual read even if a file grows after its metadata was checked.
fn read_text(file: fs::File) -> Result<String> {
    let mut content = String::new();
    file.take((4 << 20) + 1).read_to_string(&mut content)?;
    ensure!(content.len() <= 4 << 20, "text file exceeds 4 MiB");
    Ok(content)
}

const PAGE: usize = 24 * 1024;

fn offset(args: &Value) -> Result<u64> {
    Ok(args
        .get("offset")
        .map(|v| {
            v.as_u64()
                .context("offset must be a nonnegative integer. Use next_offset for the next page.")
        })
        .transpose()?
        .unwrap_or(0))
}

/// Read text directly from disk, keeping a UTF-8 code point at a page
/// boundary intact even when the file is too large for an edit.
fn page(mut file: fs::File, args: &Value) -> Result<Output> {
    let offset = offset(args)?;
    ensure!(offset <= file.metadata()?.len(), "offset past end of file");
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take((PAGE + 1) as u64).read_to_end(&mut bytes)?;
    text_page(&bytes, offset)
}

// Embedded pages and disk files expose identical UTF-8 byte offsets.
fn text_page(bytes: &[u8], offset: u64) -> Result<Output> {
    let more = bytes.len() > PAGE;
    let data = &bytes[..bytes.len().min(PAGE)];
    let text = match std::str::from_utf8(data) {
        Ok(s) => s,
        Err(e) if more && e.error_len().is_none() => std::str::from_utf8(&data[..e.valid_up_to()])?,
        Err(_) => bail!("invalid UTF-8 offset or unsupported binary file"),
    };
    ensure!(!text.contains('\0'), "unsupported binary file");
    // C0 controls can expand to six bytes in JSON. Only advance the
    // cursor by text actually delivered, including on an escaped last
    // page. Ordinary UTF-8 needs at most two bytes per source byte.
    let mut end = text.len();
    while end * 6 > super::tools::RECEIPT_BYTES - 64
        && json!(&text[..end]).to_string().len() > super::tools::RECEIPT_BYTES - 64
    {
        end = text.floor_char_boundary(end / 2);
    }
    Ok(Output::data(
        json!({"text":&text[..end],"next_offset":(more || end < text.len()).then_some(offset + end as u64)}),
    ))
}

/// A journal offset is a physical byte position, even after a large
/// recording is hidden from the text view. Find its enclosing line first
/// so an offset in the middle of a recording cannot expose encoded bytes.
fn journal_page(mut file: fs::File, offset: u64) -> Result<Output> {
    let len = file.metadata()?.len();
    ensure!(offset <= len, "offset past end of file");
    let mut start = offset;
    let mut block = [0; 4096];
    while start > 0 {
        let n = start.min(block.len() as u64) as usize;
        start -= n as u64;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut block[..n])?;
        if let Some(i) = block[..n].iter().rposition(|&b| b == b'\n') {
            start += i as u64 + 1;
            break;
        }
    }
    file.seek(SeekFrom::Start(start))?;
    // A parent can inspect a child while its next record is being
    // appended. Freeze the file length and expose only records whose
    // terminating newline was present at that boundary.
    let mut reader = BufReader::new(file.take(len - start));
    let mut next = None;
    let mut text = String::new();
    let mut line = Vec::new();
    while start < len {
        let n = session::read_metadata(&mut reader, &mut line);
        if !line.ends_with(b"\n") && reader.buffer().is_empty() && reader.get_ref().limit() == 0 {
            break;
        }
        let n = n?;
        ensure!(n > 0, "journal changed during read");
        let skip = offset.saturating_sub(start) as usize;
        let fragment = std::str::from_utf8(&line)?
            .get(skip..)
            .context("invalid journal offset, use next_offset")?;
        if text.len() + fragment.len() > PAGE {
            // Keep complete events together whenever possible. Split a
            // single oversized text event only at a character boundary.
            if text.is_empty() {
                let take = fragment.floor_char_boundary(PAGE);
                text.push_str(&fragment[..take]);
                start = offset + take as u64;
            }
            // Only advertise another page for committed data. A torn
            // final record would otherwise return the same offset forever.
            next = Some(start);
            break;
        }
        text.push_str(fragment);
        start += n as u64;
    }
    Ok(Output::data(json!({"text":text, "next_offset":next})))
}

/// Opening files in parallel captures the correct version relative to an
/// ordered write. Allocate their buffers in call order under one byte limit.
pub(super) enum Media {
    File {
        file: fs::File,
        mime: &'static str,
        bytes: u64,
    },
    Screenshot(Vec<u8>),
    // MCP delivers a counted sequence of binary blocks. Keep the declared
    // kind separate so a MIME mismatch cannot change how a block is used.
    Remote {
        kind: Modality,
        mime: String,
        data: Vec<u8>,
    },
    Speech(Recording),
}

impl Media {
    pub(super) fn format(&self) -> (Modality, &str) {
        let mime = match self {
            Self::File { mime, .. } => *mime,
            Self::Screenshot(_) => "image/jpeg",
            Self::Remote { kind, mime, .. } => return (*kind, mime),
            Self::Speech(clip) => return (Modality::Audio, &clip.mime),
        };
        let kind = match mime.split_once('/').unwrap().0 {
            "image" => Modality::Image,
            "audio" => Modality::Audio,
            "video" => Modality::Video,
            _ => unreachable!(),
        };
        (kind, mime)
    }

    pub(super) async fn load(
        self,
        remaining: usize,
        live: Option<(String, String)>,
    ) -> Result<Part> {
        let bytes = match &self {
            Self::File { bytes, .. } => *bytes,
            Self::Screenshot(data) | Self::Remote { data, .. } => data.len() as u64,
            Self::Speech(clip) => clip.bytes as u64,
        };
        ensure!(bytes > 0, "empty media file");
        ensure!(
            bytes <= remaining as u64,
            "media in this response exceeds 32 MiB"
        );
        let (kind, mime) = self.format();
        let mime = mime.into();
        let data = match self {
            Self::File { mut file, .. } => {
                tokio::task::spawn_blocking(move || {
                    let mut data = vec![0; bytes as usize];
                    file.read_exact(&mut data)?;
                    ensure!(file.read(&mut [0])? == 0, "media file grew during read");
                    Ok::<_, anyhow::Error>(data)
                })
                .await??
            }
            Self::Screenshot(data) | Self::Remote { data, .. } => data,
            Self::Speech(clip) => {
                return tokio::task::spawn_blocking(move || clip.decode(live)).await?;
            }
        };
        Ok(match kind {
            Modality::Image => Part::Image { mime, data },
            Modality::Audio => Part::Audio { mime, data },
            Modality::Video => Part::Video { mime, data },
            Modality::Text | Modality::LiveAudio | Modality::LiveVideo => unreachable!(),
        })
    }
}

/// The child store is shared by all levels. Resolve an ID in that store
/// only, then check the immutable parent in the opened journal. This works
/// after compaction without retaining a growing list of past children.
fn child_page(root: &Path, log: &Path, id: &str, args: &Value) -> Result<Output> {
    ensure!(session::valid(id), "Expected a session UUID.");
    ensure!(
        args.get("modality").is_none(),
        "Child journals support text history only. Omit modality."
    );
    let parent = log
        .file_stem()
        .and_then(|s| s.to_str())
        .context("Missing current session ID.")?;
    let agent = root.ancestors().nth(2).context("Missing session store.")?;
    let path = agent.join("children/sessions").join(format!("{id}.jsonl"));
    let mut file = regular(&path)
        .context("Cannot read child history. Use the session UUID from subagent start.")?;
    session::Session::verify_caller(&mut file, id, parent)
        .context("Use your own session ID or a direct child's session ID.")?;
    journal_page(file, offset(args)?)
}

/// Session selectors and exact log paths share the same paged view.
/// Recording offsets are meaningful only for the current conversation.
pub(super) fn read(
    root: &Path,
    access: FileAccess,
    log: &Path,
    skills: &[(PathBuf, String, String)],
    scope: SkillScope,
    args: &Value,
) -> Result<Output> {
    ensure!(
        args.get("path").is_some() != args.get("session").is_some(),
        "Supply exactly one of path or session."
    );
    let input = if args.get("session").is_some() {
        let id = string(args, "session")?;
        if log.file_stem().is_none_or(|stem| stem != id) {
            return child_page(root, log, id, args);
        }
        log.to_str().context("Session path is not UTF-8.")?
    } else {
        string(args, "path")?
    };
    if let Some(uri) = input.strip_prefix("builtin://") {
        // Only an exact manifest key can name an embedded page. No disk
        // lookup or path normalization can widen this read-only grant.
        let (name, relative) = uri.split_once('/').context("missing embedded skill page")?;
        let (_, pages) = GUIDES
            .iter()
            .find(|(key, _)| *key == name)
            .context("unknown embedded skill")?;
        let guide = format!("builtin://{name}/SKILL.md");
        ensure!(
            skills
                .iter()
                .any(|entry| entry.0.as_os_str() == guide.as_str() && scope.lists(entry)),
            "skill not listed"
        );
        ensure!(args.get("modality").is_none(), "skill pages are text");
        let (_, text) = pages
            .iter()
            .find(|(key, _)| *key == relative)
            .context("unknown embedded skill page")?;
        let start = offset(args)?;
        ensure!(start <= text.len() as u64, "offset past end of file");
        return text_page(&text.as_bytes()[start as usize..], start);
    }
    if Path::new(input) == log {
        let id = offset(args)?;
        if args["modality"] == "audio" {
            let clip = Recording::open(log, id, None)?;
            return Ok(Output {
                data: json!({"id":id, "mime":clip.mime, "bytes":clip.bytes}),
                media: vec![Media::Speech(clip)],
            });
        }
        ensure!(
            args.get("modality").is_none(),
            "use audio to read a spoken event"
        );
        return journal_page(regular(log)?, id);
    }
    // Only the exact child filename gets a workspace exception. A
    // path obtained from a tool result is data, never a directory grant.
    // Full access retains its ordinary filesystem semantics below.
    let requested = Path::new(input);
    if access == FileAccess::Workspace
        && let Some(agent) = root.ancestors().nth(2)
        && requested
            .parent()
            .is_some_and(|dir| dir == agent.join("children/sessions"))
        && requested.extension().is_some_and(|ext| ext == "jsonl")
        && let Some(id) = requested.file_stem().and_then(|s| s.to_str())
    {
        return child_page(root, log, id, args);
    }
    let canonical = workspace(root)?;
    let path = resolve(&canonical, access, skills, input, false)?;
    if path.is_dir() {
        let entries = fs::read_dir(path)?
            .take(513)
            .map(|v| v.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<Vec<_>>>()?;
        return Ok(Output::data(
            json!({"entries":&entries[..entries.len().min(512)],"truncated":entries.len()>512}),
        ));
    }
    // Keep large recording payloads out of plain text even when the model
    // reads a different journal or uses another spelling of this path.
    if session_storage(&canonical, &path)
        && path.parent().is_some_and(|p| p.ends_with("sessions"))
        && path.extension().is_some_and(|ext| ext == "jsonl")
    {
        ensure!(
            args.get("modality").is_none(),
            "use the current session log for speech"
        );
        return journal_page(regular(&path)?, offset(args)?);
    }
    let file = open_regular(&path, access)?;
    let hint = match args.get("modality") {
        None => None,
        Some(v) if v == "audio" => Some(Modality::Audio),
        Some(v) if v == "video" => Some(Modality::Video),
        Some(_) => bail!("Use audio or video for modality, or omit it for automatic detection."),
    };
    let mime = Part::file_mime(&path, hint);
    if mime == "text/plain" {
        return page(file, args);
    }
    ensure!(
        args.get("offset").is_none_or(|v| v.as_u64() == Some(0)),
        "offset is for text only"
    );
    let bytes = file.metadata()?.len();
    Ok(Output {
        data: json!({"mime":mime,"bytes":bytes}),
        media: vec![Media::File { file, mime, bytes }],
    })
}

pub(super) fn write(root: &Path, access: FileAccess, name: &str, args: &Value) -> Result<Output> {
    let canonical = workspace(root)?;
    let path = resolve(&canonical, access, &[], string(args, "path")?, true)?;
    let text = if name == "edit" {
        let content = read_text(open_regular(&path, access)?)?;
        let old = string(args, "old_text")?;
        let replacement = args["new_text"]
            .as_str()
            .context("Supply new_text as a string.")?;
        // A forward iterator skips overlapping candidates. The first
        // and last position agree only when the edit is unambiguous.
        let first = content
            .find(old)
            .context("old_text was not found. Read the current file and match it exactly.")?;
        ensure!(
            content.rfind(old) == Some(first),
            "old_text matches multiple locations. Include more surrounding text."
        );
        content.replacen(old, replacement, 1)
    } else {
        args["content"]
            .as_str()
            .context("Supply content as a string.")?
            .to_owned()
    };
    // Commit in one rename, so cancellation or a short write cannot
    // leave the destination truncated or follow a replaced symlink.
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    if path.try_exists()? {
        let permissions = open_regular(&path, access)?.metadata()?.permissions();
        ensure!(!permissions.readonly(), "file is read-only");
        file.as_file().set_permissions(permissions)?;
    }
    file.write_all(text.as_bytes())?;
    file.persist(&path).map_err(|e| e.error)?;
    Ok(Output::data(
        json!({"bytes":text.len(), "path":reported(root, &canonical, path)}),
    ))
}

/// A handoff can publish files by name without listing unrelated work files.
pub(super) fn deliverable(root: &Path, access: FileAccess, input: &str) -> Result<PathBuf> {
    open_deliverable(root, access, input).map(|(path, _)| path)
}

/// Image previews consume the exact handle that passed the workspace,
/// hard-link and reparse-point checks. Its display name alone cannot
/// authorize a second open after a rename or directory replacement.
pub(super) fn open_deliverable(
    root: &Path,
    access: FileAccess,
    input: &str,
) -> Result<(PathBuf, fs::File)> {
    let canonical = workspace(root)?;
    let path = resolve(&canonical, access, &[], input, false)?;
    let file = open_regular(&path, access)?;
    Ok((reported(root, &canonical, path), file))
}

/// Fail early on an unusable caller-selected destination. This check is
/// advisory only. The final publish must still be exclusive after inference.
pub(super) fn destination(path: PathBuf) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    ensure!(
        path.file_name().is_some() && path.parent().is_some_and(Path::is_dir),
        "output needs a file name in an existing directory"
    );
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
        Err(e) => Err(e.into()),
        Ok(_) => bail!("output path already exists"),
    }
}

/// Publish only complete files. A destination created during the task
/// belongs to somebody else, even if it is a dangling link.
pub(super) fn export(source: &Path, destination: &Path) -> Result<()> {
    let mut input = regular(source)?;
    let mut pending = tempfile::NamedTempFile::new_in(destination.parent().unwrap())?;
    std::io::copy(&mut input, pending.as_file_mut())?;
    pending
        .persist_noclobber(destination)
        .map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_do_not_skip_bytes_between_text_pages() -> Result<()> {
        let source = "\u{0001}\u{0002}\u{0003}界".repeat(5300);
        let mut text = String::new();
        loop {
            let data = text_page(&source.as_bytes()[text.len()..], text.len() as u64)?.data;
            assert!(data.to_string().len() <= super::super::tools::RECEIPT_BYTES);
            let part = data["text"].as_str().unwrap();
            assert!(!part.is_empty());
            text.push_str(part);
            if data["next_offset"].is_null() {
                break;
            }
            assert_eq!(data["next_offset"], text.len());
        }
        assert_eq!(text, source);
        Ok(())
    }

    #[test]
    fn directory_upload_checks_each_open_file_and_shares_the_byte_limit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("workspace");
        let outside = dir.path().join("other");
        fs::create_dir_all(root.join("files/deep"))?;
        fs::write(&outside, "other")?;
        fs::hard_link(&outside, root.join("files/deep/link"))?;
        let snapshot = |name, mut remaining| {
            let stage = tempfile::tempdir()?;
            let path = browser_upload(
                &root,
                FileAccess::Workspace,
                name,
                stage.path(),
                true,
                &mut remaining,
            )?;
            Ok::<_, anyhow::Error>((stage, path, remaining))
        };
        assert!(snapshot("files", 100).is_err());
        #[cfg(unix)]
        {
            fs::create_dir(root.join("links"))?;
            std::os::unix::fs::symlink(&outside, root.join("links/file"))?;
            assert!(snapshot("links", 100).is_err());
        }
        fs::create_dir_all(root.join("batch/sub"))?;
        fs::write(root.join("batch/sub/name"), "first")?;
        fs::write(root.join("batch/name"), "last")?;
        assert!(snapshot("batch", 8).is_err());
        let (_stage, path, remaining) = snapshot("batch", 9)?;
        fs::write(root.join("batch/sub/name"), "changed")?;
        assert_eq!(remaining, 0);
        assert_eq!(fs::read(path.join("sub/name"))?, b"first");
        assert_eq!(fs::read(path.join("name"))?, b"last");
        Ok(())
    }

    #[test]
    fn journal_read_stops_at_the_last_committed_record() -> Result<()> {
        let mut file = tempfile::tempfile()?;
        let record = "{\"text\":\"first\"}\n";
        file.write_all(record.as_bytes())?;
        file.write_all(br#"{"text":"partial"#)?;
        let page = journal_page(file, 0)?;
        assert_eq!(page.data["text"], record);
        assert!(page.data["next_offset"].is_null());
        Ok(())
    }

    #[test]
    fn only_the_implicit_skills_directory_may_be_missing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let mut agent = Agent::default();
        let default = home.join("skills");
        assert!(discover(home, &agent, false)?.is_empty());
        assert!(!default.exists());

        // Explicitly selecting the default path makes it a required
        // directory, even when implicit loading has been switched off.
        agent.skills.push(default.clone());
        for disabled in [false, true] {
            agent.disable_default_skills_dir = disabled;
            let err = discover(home, &agent, false).unwrap_err();
            assert!(err.to_string().contains(&default.display().to_string()));
        }
        fs::create_dir(&default)?;
        fs::write(
            default.join("SKILL.md"),
            "---\nname: explicit\ndescription: Local guide\n---\n",
        )?;
        for disabled in [false, true] {
            agent.disable_default_skills_dir = disabled;
            let entries = discover(home, &agent, false)?;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].1, "explicit");
        }
        Ok(())
    }

    #[test]
    fn embedded_skills_are_lazy_read_only_and_scoped_to_available_tools() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("workspace");
        let log = dir.path().join("log.jsonl");
        let mut agent = Agent {
            disable_default_skills_dir: true,
            ..Agent::default()
        };
        let cli = discover(dir.path(), &agent, false)?;
        let harness = discover(dir.path(), &agent, true)?;
        assert!(cli.is_empty());
        let main = SkillScope {
            browser: true,
            run: true,
            workflows: true,
        };
        let read_guide = |skills: &[_], scope, args: &Value| {
            read(&root, FileAccess::Workspace, &log, skills, scope, args)
        };
        for &(name, pages) in GUIDES {
            for &(key, content) in pages {
                let path = format!("builtin://{name}/{key}");
                let args = json!({"path":path, "offset":1});
                assert!(read_guide(&cli, main, &args).is_err());
                assert_eq!(
                    read_guide(&harness, main, &args)?.data["text"],
                    &content[1..]
                );
                assert!(resolve(&root, FileAccess::Full, &[], &path, true).is_err());
            }
        }
        for page in ["../secret", "references/../SKILL.md", "missing.md", ""] {
            let args = json!({"path":format!("builtin://cyberhand-harness/{page}")});
            assert!(read_guide(&harness, main, &args).is_err());
        }
        let run = json!({"path":"builtin://cyberhand-run/SKILL.md"});
        let workflows = json!({"path":"builtin://cyberhand-workflows/SKILL.md"});
        let browser = json!({"path":"builtin://cyberhand-browser/SKILL.md"});
        let single = SkillScope {
            workflows: false,
            ..main
        };
        let child = SkillScope {
            run: false,
            ..single
        };
        let duplex = SkillScope {
            browser: false,
            ..child
        };
        assert!(read_guide(&harness, single, &workflows).is_err());
        read_guide(&harness, single, &run)?;
        assert!(read_guide(&harness, child, &run).is_err());
        read_guide(&harness, child, &browser)?;
        assert!(read_guide(&harness, duplex, &browser).is_err());
        assert!(!root.exists());
        // A local replacement shadows only its own virtual directory.
        let custom = dir.path().join("custom");
        fs::create_dir(&custom)?;
        fs::write(
            custom.join("SKILL.md"),
            "---\nname: cyberhand-run\ndescription: Custom guide\n---\n",
        )?;
        agent.skills.push(custom);
        let selected = discover(dir.path(), &agent, true)?;
        assert!(selected.iter().any(|(path, name, desc)| path.is_absolute()
            && name == "cyberhand-run"
            && desc == "Custom guide"));
        assert!(read_guide(&selected, main, &run).is_err());
        read_guide(&selected, main, &workflows)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn editing_through_a_symlink_keeps_the_link_and_respects_the_resolved_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let agent = dir.path().join("agent");
        let root = agent.join("workspaces/session");
        let log = agent.join("sessions/session.jsonl");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(log.parent().unwrap())?;
        fs::write(&log, "record")?;
        let outside = dir.path().join("note");
        fs::write(&outside, "before")?;
        std::os::unix::fs::symlink(&outside, root.join("note"))?;
        std::os::unix::fs::symlink(&log, root.join("journal"))?;
        let edit = json!({"path":"note","old_text":"before","new_text":"after"});
        assert!(write(&root, FileAccess::Workspace, "edit", &edit).is_err());
        write(&root, FileAccess::Full, "edit", &edit)?;
        assert!(root.join("note").is_symlink());
        assert_eq!(fs::read_to_string(outside)?, "after");
        let replace = json!({"path":"journal","content":"replace"});
        assert!(write(&root, FileAccess::Full, "write", &replace).is_err());
        assert_eq!(fs::read_to_string(log)?, "record");
        Ok(())
    }
}
