//! A file name from a script is always a single portable prefix. Only
//! the host chooses the directory. Open the directory once and bind all
//! later file creation and discard operations to that identity.
use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags, mkdirat, openat, statat, unlinkat};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(super) struct Directory {
    path: PathBuf,
    handle: File,
    temp: Option<tempfile::TempDir>,
}

// The Windows temp directory may include a DOS short name such as
// RUNNER~1. Expanding that spelling preserves the path through a
// junction, unlike canonicalize(), which resolves its destination.
// Accept a spelling change only when both names still agree.
#[cfg(windows)]
fn matches_directory(path: &Path, actual: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
    if path == actual {
        return true;
    }
    let Some(normal) = actual.to_str().and_then(|p| p.strip_prefix(r"\\?\")) else {
        return false;
    };
    if path
        .to_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(normal))
    {
        return true;
    }
    let short = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    // Include room for the terminator. A longer result could not
    // match the canonical path and is rejected without another lookup.
    let mut long = vec![0u16; actual.as_os_str().encode_wide().count() + 1];
    // SAFETY: the input is terminated. The writable buffer contains
    // exactly the number of UTF-16 units supplied to the system call.
    let n =
        unsafe { GetLongPathNameW(short.as_ptr(), long.as_mut_ptr(), long.len() as u32) } as usize;
    n > 0
        && n < long.len()
        && String::from_utf16(&long[..n]).is_ok_and(|p| {
            p.strip_prefix(r"\\?\")
                .unwrap_or(&p)
                .eq_ignore_ascii_case(normal)
        })
}

impl Directory {
    pub fn open(path: Option<&Path>) -> Result<Arc<Self>> {
        let mut temp = None;
        let path = if let Some(path) = path {
            let absolute = std::path::absolute(path)?;
            // macOS returns /var/folders/... for a normal temporary
            // directory. Expand the OS alias before the namespace check
            // and before walking any missing components from their parent.
            #[cfg(target_os = "macos")]
            let absolute = crate::session::macos_system_path(&absolute)?.into_owned();
            // Create missing parents from an already verified handle.
            // A new link in an ancestor must not receive even an empty
            // subdirectory as a side effect of a rejected recording.
            if !absolute.try_exists()? {
                let mut missing = Vec::new();
                let mut existing = absolute.as_path();
                while !existing.try_exists()? {
                    ensure!(missing.len() < 128, "trace directory is too deep");
                    missing.push(
                        existing
                            .file_name()
                            .and_then(|s| s.to_str())
                            .context("missing trace folder name")?,
                    );
                    existing = existing.parent().context("missing trace parent")?;
                }
                let mut parent = Self::open(Some(existing))?;
                for part in missing.into_iter().rev() {
                    parent = parent.child(part)?;
                }
                return Ok(parent);
            }
            let actual = absolute.canonicalize()?;
            // A workspace grants its canonical directory. Do not silently
            // follow a link installed between launch and tracing.start.
            #[cfg(windows)]
            let matches = matches_directory(&absolute, &actual);
            #[cfg(unix)]
            let matches = actual == absolute;
            ensure!(matches, "trace directory changed or contains a link");
            actual
        } else {
            let dir = tempfile::Builder::new()
                .prefix("cyberhand-trace-")
                .tempdir()?;
            let path = dir.path().canonicalize()?;
            temp = Some(dir);
            path
        };
        let handle = Self::directory(&path)?;
        let folder = Arc::new(Self { path, handle, temp });
        folder.check()?;
        Ok(folder)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn temporary(&self) -> bool {
        self.temp.is_some()
    }

    fn directory(path: &Path) -> io::Result<File> {
        #[cfg(windows)]
        {
            // Deny renames while this directory receives files. Opening
            // reparse points themselves prevents a redirection on open.
            File::options()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(path)
        }
        #[cfg(unix)]
        {
            Ok(rustix::fs::open(
                path,
                OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY,
                Mode::empty(),
            )?
            .into())
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.path.canonicalize()? == self.path && self.handle.metadata()?.is_dir(),
            "trace directory changed"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let a = self.handle.metadata()?;
            let b = self.path.symlink_metadata()?;
            ensure!(
                (a.dev(), a.ino()) == (b.dev(), b.ino()),
                "trace directory replaced"
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            ensure!(
                self.handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "trace directory is a reparse point"
            );
        }
        Ok(())
    }

    pub fn child(&self, name: &str) -> Result<Arc<Self>> {
        self.check()?;
        let path = self.path.join(name);
        #[cfg(windows)]
        let result = std::fs::create_dir(&path);
        #[cfg(unix)]
        let result = mkdirat(&self.handle, name, Mode::RWXU).map_err(io::Error::from);
        if let Err(error) = result
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error.into());
        }
        #[cfg(windows)]
        let handle = Self::directory(&path)?;
        #[cfg(unix)]
        let handle = openat(
            &self.handle,
            name,
            OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY,
            Mode::empty(),
        )?
        .into();
        let folder = Arc::new(Self {
            path,
            handle,
            temp: None,
        });
        folder.check()?;
        Ok(folder)
    }

    fn file(&self, name: &str, create: bool) -> io::Result<File> {
        #[cfg(windows)]
        {
            File::options()
                .read(!create)
                .write(create)
                .create_new(create)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ)
                .open(self.path.join(name))
        }
        #[cfg(unix)]
        {
            let flags = if create {
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY
            } else {
                OFlags::RDONLY
            };
            Ok(openat(
                &self.handle,
                name,
                flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
            )?
            .into())
        }
    }

    pub fn create(self: &Arc<Self>, name: &str) -> Result<Output> {
        self.check()?;
        let file = self
            .file(name, true)
            .with_context(|| format!("cannot create trace file {name}"))?;
        let entry = Entry::new(self.clone(), name, &file)?;
        Ok(Output { file, entry })
    }

    // Images have chunk-specific names. Shared binaries and source
    // files can be reused only if their bytes agree exactly. Never
    // truncate a file left by another browser or an earlier recording.
    pub fn resource(
        self: &Arc<Self>,
        name: &str,
        bytes: &[u8],
        shared: bool,
    ) -> Result<Option<Entry>> {
        self.check()?;
        match self.file(name, true) {
            Ok(mut file) => {
                let mut entry = Entry::new(self.clone(), name, &file)?;
                let result = file.write_all(bytes);
                drop(file);
                result?;
                if shared {
                    entry.keep = true;
                    Ok(None)
                } else {
                    Ok(Some(entry))
                }
            }
            Err(e) if shared && e.kind() == io::ErrorKind::AlreadyExists => {
                let mut file = self.file(name, false)?;
                let meta = file.metadata()?;
                ensure!(
                    meta.is_file() && meta.len() == bytes.len() as u64,
                    "trace resource conflict"
                );
                let mut buf = [0; 8192];
                for block in bytes.chunks(buf.len()) {
                    file.read_exact(&mut buf[..block.len()])?;
                    ensure!(&buf[..block.len()] == block, "trace resource conflict");
                }
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}

// Release the writer before attempting removal. Do not unlink the
// caller's replacement if a previously published name was reused.
pub(super) struct Output {
    pub file: File,
    pub entry: Entry,
}

pub(super) struct Entry {
    parent: Arc<Directory>,
    name: String,
    id: (u64, u64),
    pub keep: bool,
}

impl Entry {
    fn new(parent: Arc<Directory>, name: &str, file: &File) -> Result<Self> {
        Ok(Self {
            parent,
            name: name.into(),
            id: identity(file)?,
            keep: false,
        })
    }
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed file outlives the query and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber as u64,
        (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64,
    ))
}

impl Drop for Entry {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        // Darwin dev_t is signed, whereas MetadataExt::dev returns u64.
        #[cfg(unix)]
        #[allow(clippy::unnecessary_cast)]
        if let Ok(m) = statat(&self.parent.handle, &self.name, AtFlags::SYMLINK_NOFOLLOW)
            && (m.st_dev as u64, m.st_ino) == self.id
        {
            let _ = unlinkat(&self.parent.handle, &self.name, AtFlags::empty());
        }
        #[cfg(windows)]
        if self.parent.check().is_ok() {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_DISPOSITION_INFO, FILE_READ_ATTRIBUTES, FileDispositionInfo,
                SetFileInformationByHandle,
            };
            if let Ok(file) = File::options()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ)
                .open(self.parent.path.join(&self.name))
                && identity(&file).ok() == Some(self.id)
            {
                let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
                // SAFETY: remove only the object whose open handle just
                // passed the identity check. No second lookup by name.
                unsafe {
                    SetFileInformationByHandle(
                        file.as_raw_handle(),
                        FileDispositionInfo,
                        (&raw const disposition).cast(),
                        std::mem::size_of_val(&disposition) as u32,
                    );
                }
            }
        }
    }
}
