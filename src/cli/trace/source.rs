//! Open only the selected trace and named resources. Never expand a ZIP
//! into the project or use a page URL, stack path or attachment path as
//! a local filename. A live .trace may be growing between two commands.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

const ENTRY_LIMIT: u64 = 128 << 20;
pub(super) trait Reader: Read + Seek + Send {}
impl<T: Read + Seek + Send> Reader for T {}

pub(super) enum Source {
    Zip(ZipArchive<Box<dyn Reader>>),
    Live { root: PathBuf, name: String },
}

fn regular(path: &Path) -> Result<File> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected a regular trace file"
    );
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a regular trace file");
    Ok(file)
}

pub(crate) fn read_limited(mut input: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "trace resource exceeds size limit"
    );
    Ok(bytes)
}

impl Source {
    pub fn local(path: &Path) -> Result<Self> {
        let path = path.canonicalize().context("cannot locate trace")?;
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("trace"))
        {
            regular(&path)?;
            return Ok(Self::Live {
                root: path.parent().context("missing trace directory")?.to_owned(),
                name: path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("invalid trace filename")?
                    .to_owned(),
            });
        }
        let file = regular(&path)?;
        ensure!(file.metadata()?.len() <= 1 << 30, "trace exceeds 1 GiB");
        Self::archive(Box::new(file))
    }
    fn archive(reader: Box<dyn Reader>) -> Result<Self> {
        let zip = ZipArchive::new(reader).context("expected a trace ZIP or .trace file")?;
        ensure!(zip.len() <= 65536, "too many trace entries");
        Ok(Self::Zip(zip))
    }
    pub fn entries(&self) -> Result<Vec<String>> {
        let mut entries = BTreeSet::new();
        match self {
            Self::Zip(zip) => {
                for file in zip.file_names() {
                    let name = file?;
                    if !name.contains(['/', '\\']) && name.ends_with(".trace") {
                        ensure!(entries.insert(name.into_owned()), "duplicate trace log");
                    }
                }
            }
            Self::Live { name, .. } => {
                entries.insert(format!("{name}.trace"));
            }
        }
        ensure!(
            !entries.is_empty() && entries.len() <= 256,
            "expected one to 256 trace logs"
        );
        Ok(entries.into_iter().collect())
    }
    pub fn log(&mut self, name: &str, budget: &mut u64) -> Result<Option<Vec<u8>>> {
        let limit = (*budget).min(ENTRY_LIMIT);
        let result = match self {
            Self::Zip(zip) => {
                let file = match zip.by_name(name) {
                    Ok(file) => file,
                    Err(zip::result::ZipError::FileNotFound) => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                ensure!(file.size() <= limit, "trace log exceeds size limit");
                read_limited(file, limit)?
            }
            Self::Live { root, .. } => {
                let path = root.join(name);
                if !path.try_exists()? {
                    return Ok(None);
                }
                ensure!(
                    path.parent() == Some(root.as_path()),
                    "invalid trace log path"
                );
                read_limited(regular(&path)?, limit)?
            }
        };
        *budget -= result.len() as u64;
        Ok(Some(result))
    }

    // Older traces refer to a digest, newer ones include the folder.
    // Restrict standalone log references to the recorder's fixed layout.
    pub fn resource(&mut self, reference: &str) -> Result<Vec<u8>> {
        let (dir, leaf) = reference
            .split_once('/')
            .unwrap_or(("resources", reference));
        ensure!(
            matches!(
                dir,
                "resources"
                    | "screenshots"
                    | "screencast"
                    | "src"
                    | "aria"
                    | "attachments"
                    | "videos"
                    | "video"
                    | "snapshots"
            ) && (1..=256).contains(&leaf.len())
                && !leaf.starts_with('.')
                && !leaf.ends_with('.')
                && leaf
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_@".contains(&b)),
            "invalid trace resource name"
        );
        let path = format!("{dir}/{leaf}");
        match self {
            Self::Zip(zip) => {
                let file = zip.by_name(&path).context("missing trace resource")?;
                ensure!(
                    !file.is_dir() && file.size() <= ENTRY_LIMIT,
                    "invalid trace resource"
                );
                read_limited(file, ENTRY_LIMIT)
            }
            Self::Live { root, .. } => {
                // A live trace cannot grant access to arbitrary neighboring
                // files. Require a content-addressed resource in its folder.
                ensure!(
                    leaf.split(['.', '-', '@'])
                        .any(|token| matches!(token.len(), 40 | 64)
                            && token.bytes().all(|c| c.is_ascii_hexdigit())),
                    "invalid live resource digest"
                );
                let target = root.join(path);
                ensure!(
                    target.canonicalize()? == target,
                    "unexpected link in trace resource"
                );
                read_limited(regular(&target)?, ENTRY_LIMIT)
            }
        }
    }
}

/// An open trace is a private pointer, not a directory of extracted files.
/// Store it independently for each controller and canonical workspace.
/// Replacing or closing a selection never changes the archive.
pub(super) struct Selection(PathBuf);
impl Selection {
    pub fn new(home: &Path, owner: &crate::browser::Controller) -> Result<Self> {
        let root = std::env::current_dir()?.canonicalize()?;
        let key = Sha256::digest(
            [
                owner.storage_key().as_bytes(),
                root.as_os_str().as_encoded_bytes(),
            ]
            .concat(),
        );
        Ok(Self(home.join("traces").join(format!("{key:x}.json"))))
    }
    fn read(&self) -> Result<Option<PathBuf>> {
        if !self.0.try_exists()? {
            return Ok(None);
        }
        let data: Value = serde_json::from_slice(&read_limited(regular(&self.0)?, 128 << 10)?)?;
        ensure!(
            data["type"] == "cyberhand-trace",
            "unrecognized trace selection"
        );
        match &data["file"] {
            Value::Null => Ok(None),
            Value::String(path) => Ok(Some(PathBuf::from(path))),
            _ => bail!("invalid trace selection"),
        }
    }
    pub fn selected(&self) -> Result<PathBuf> {
        self.read()?
            .context("no active trace. Use ch trace open <file> or --trace <file>")
    }
    pub fn save(&self, path: Option<&Path>) -> Result<()> {
        let dir = self.0.parent().unwrap();
        if self.read()?.is_none() && path.is_none() {
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "unexpected trace selection directory"
        );
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        let data = json!({"type":"cyberhand-trace","file":path});
        staged.write_all(&serde_json::to_vec(&data)?)?;
        staged.persist(&self.0)?;
        Ok(())
    }
}
