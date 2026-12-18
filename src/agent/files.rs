//! Built-in file tools operate inside the chosen workspace. They never use
//! the execution model's notebook or launch a shell to interpret a path.
use super::Output;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

/// Return only public metadata from explicitly configured skill directories.
/// Read full instructions through the file tool when a task matches.
pub(super) fn discover(roots: &[PathBuf]) -> Result<Vec<(PathBuf, String)>> {
    let mut entries = Vec::new();
    for dir in roots {
        let mut candidates = vec![dir.join("SKILL.md")];
        if !candidates[0].is_file() {
            for sub in fs::read_dir(dir)? {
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
            ensure!(
                path.starts_with(dir.canonicalize()?),
                "skill outside its configured root"
            );
            let mut head = Vec::new();
            fs::File::open(&path)?.take(8192).read_to_end(&mut head)?;
            let head = String::from_utf8_lossy(&head);
            let mut lines = head.lines();
            if lines.next().map(str::trim) != Some("---") {
                continue;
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
            if let (Some(n), Some(d)) = (name, description) {
                ensure!(
                    entries.len() < 128 && n.len() + d.len() <= 2048,
                    "skill catalog too large"
                );
                entries.push((path, format!("{n} — {d}")));
            }
        }
    }
    entries.sort_unstable();
    entries.dedup();
    Ok(entries)
}

pub(super) fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("expected nonempty {key}"))
}

fn resolve(root: &Path, skills: &[(PathBuf, String)], path: &str, write: bool) -> Result<PathBuf> {
    let input = Path::new(path);
    ensure!(
        !input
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
            ensure!(!meta.is_symlink(), "file links are not allowed");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                ensure!(
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                    "file reparse points are not allowed"
                );
            }
            path.canonicalize()?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && write => {
            let parent = path.parent().context("missing parent")?.canonicalize()?;
            parent.join(path.file_name().context("missing file name")?)
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(
        dest.starts_with(root)
            || (!write
                && skills
                    .iter()
                    .any(|(entry, _)| entry.parent().is_some_and(|p| dest.starts_with(p)))),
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

/// Validate the opened file, not only its name. In particular an apparently
/// local hard link may alias data outside the workspace on the same volume.
fn regular(path: &Path) -> Result<fs::File> {
    ensure!(path.is_file(), "expected an existing regular file");
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "expected a regular file");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "hard links are not allowed");
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The file owns this handle for the duration of the synchronous call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(info.nNumberOfLinks == 1, "hard links are not allowed");
    }
    Ok(file)
}

pub(super) fn file(
    root: &Path,
    skills: &[(PathBuf, String)],
    images: bool,
    name: &str,
    args: &Value,
) -> Result<Output> {
    let path = resolve(root, skills, string(args, "path")?, name != "read")?;
    if name == "read" && path.is_dir() {
        let entries = fs::read_dir(path)?
            .take(513)
            .map(|v| v.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<Vec<_>>>()?;
        return Ok(Output::data(
            json!({"entries":&entries[..entries.len().min(512)],"truncated":entries.len()>512}),
        ));
    }
    let mut content = String::new();
    if name != "write" {
        let file = regular(&path)?;
        let mime = match path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "jpg" | "jpeg" => Some("image/jpeg"),
            "png" => Some("image/png"),
            "webp" => Some("image/webp"),
            "gif" => Some("image/gif"),
            _ => None,
        };
        if name == "read"
            && let Some(mime) = mime
        {
            ensure!(images, "model does not accept images");
            let mut bytes = vec![];
            file.take((8 << 20) + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 8 << 20, "image exceeds 8 MiB");
            return Ok(Output {
                data: json!({"mime":mime,"bytes":bytes.len()}),
                image: Some((mime.into(), bytes)),
            });
        }
        file.take((4 << 20) + 1).read_to_string(&mut content)?;
        ensure!(content.len() <= 4 << 20, "text file exceeds 4 MiB");
    }
    match name {
        "read" => {
            let offset = args
                .get("offset")
                .map(|v| v.as_u64().context("expected byte offset"))
                .transpose()?
                .unwrap_or(0) as usize;
            ensure!(content.is_char_boundary(offset), "invalid UTF-8 offset");
            let end = content.floor_char_boundary((offset + 24 * 1024).min(content.len()));
            Ok(Output::data(
                json!({"text":&content[offset..end],"next_offset":(end<content.len()).then_some(end)}),
            ))
        }
        "edit" | "write" => {
            let text = if name == "edit" {
                let old = string(args, "old_text")?;
                let replacement = args["new_text"].as_str().context("missing new_text")?;
                ensure!(
                    content.matches(old).count() == 1,
                    "old_text must match exactly once"
                );
                content.replacen(old, replacement, 1)
            } else {
                args["content"]
                    .as_str()
                    .context("missing content")?
                    .to_owned()
            };
            // Commit in one rename, so cancellation or a short write cannot
            // leave the destination truncated or follow a replaced symlink.
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
            if path.try_exists()? {
                let permissions = regular(&path)?.metadata()?.permissions();
                ensure!(!permissions.readonly(), "file is read-only");
                file.as_file().set_permissions(permissions)?;
            }
            file.write_all(text.as_bytes())?;
            file.persist(&path).map_err(|e| e.error)?;
            Ok(Output::data(json!({"bytes":text.len()})))
        }
        _ => bail!("unknown file tool"),
    }
}

/// The shell runs with the user's privileges. Drain both pipes concurrently
/// and bound the captured bytes even if a subprocess never closes its output.
pub(super) async fn shell(root: &Path, args: &Value) -> Result<Output> {
    let command = string(args, "command")?;
    #[cfg(windows)]
    let mut cmd = {
        let system = std::env::var_os("SystemRoot").context("missing Windows system directory")?;
        let mut cmd = Command::new(
            PathBuf::from(system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );
        cmd.creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-Command", command]);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", command]);
        cmd
    };
    let mut child = cmd
        .current_dir(root)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    async fn collect(mut reader: impl tokio::io::AsyncRead + Unpin) -> Result<String> {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n.min(16384 - bytes.len())]);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (status, out, err) = timeout(Duration::from_secs(60), async {
        tokio::try_join!(
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
            collect(stdout),
            collect(stderr)
        )
    })
    .await
    .context("shell timed out")??;
    Ok(Output::data(
        json!({"exit_code":status.code(),"stdout":out,"stderr":err}),
    ))
}
