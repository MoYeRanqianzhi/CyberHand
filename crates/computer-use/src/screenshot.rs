//! File delivery is exclusive to direct screenshots. Internal observations
//! already have a consumer in memory and must never accumulate in temp storage.
use crate::session;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{self, Path, PathBuf},
};
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "screenshot", disable_help_flag = true)]
pub struct Screenshot {
    #[arg(long, num_args = 4, value_names = ["X", "Y", "WIDTH", "HEIGHT"], allow_negative_numbers = true)]
    pub(crate) region: Vec<i32>,
    #[arg(value_name = "FILE", conflicts_with = "output")]
    file: Option<PathBuf>,
    #[arg(long, value_name = "FILE")]
    output: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["file", "output"])]
    base64: bool,
}

impl Screenshot {
    pub fn deliver(self, session_id: &str, jpeg: &[u8], out: &mut Value) -> Result<()> {
        if self.base64 {
            // Move the encoder's String into the result. Serializing through
            // json! would allocate and copy the entire Base64 frame again.
            out["jpeg_base64"] = Value::String(STANDARD.encode(jpeg));
            return Ok(());
        }
        let file = match self.output.or(self.file) {
            Some(file) => path::absolute(file)?,
            None => temporary_path(&env::temp_dir(), session_id)?,
        };
        // The next process may run in another directory. Only advertise a
        // complete, unambiguous path once the exclusive write has succeeded.
        let name = file
            .to_str()
            .context("screenshot path is not valid UTF-8")?;
        let error = || format!("cannot save screenshot to {name}");
        session::private_file(&file, true)
            .with_context(error)?
            .write_all(jpeg)
            .with_context(error)?;
        out["path"] = json!(name);
        Ok(())
    }
}

fn temporary_path(root: &Path, session_id: &str) -> Result<PathBuf> {
    // A library caller or IPC peer can provide arbitrary text. The task
    // component must be a single canonical ID before any directory is made.
    ensure!(session::valid(session_id), "invalid screenshot session ID");
    ensure!(
        root.is_absolute(),
        "system temporary directory must be absolute"
    );
    #[cfg(windows)]
    let app = "cyberhand";
    #[cfg(target_os = "linux")]
    let app = &format!("cyberhand-{}", rustix::process::geteuid().as_raw());
    let mut dir = root.to_path_buf();
    // Check each component before descending. In a shared /tmp another user
    // can pre-create a predictable name, including a link to a different path.
    for name in [app, "screenshots", session_id] {
        dir.push(name);
        private_directory(&dir).with_context(|| {
            format!(
                "unsafe or unavailable screenshot directory {}",
                dir.display()
            )
        })?;
    }
    // Readers can still be opening an earlier frame from this same task.
    // Lifetime is left to the system, even after the producing process exits.
    Ok(dir.join(format!("{}.jpg", Uuid::new_v4())))
}

fn private_directory(dir: &Path) -> Result<()> {
    // A burst normally finds all three directories in place. Inspect
    // each current entry without following links, and only issue a create
    // on a miss. After a race, validate whoever won before descending.
    let meta = match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let builder = &mut fs::DirBuilder::new();
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            if let Err(e) = builder.create(dir)
                && e.kind() != ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
            fs::symlink_metadata(dir)?
        }
        result => result?,
    };
    ensure!(meta.is_dir(), "expected a directory without symlinks");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
            "expected a private directory owned by the current user"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "unexpected directory reparse point"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_readers_get_independent_paths() -> Result<()> {
        let root = tempfile::tempdir()?;
        let id = Uuid::new_v4().to_string();
        let path = || temporary_path(root.path(), &id);
        let (first, second) = std::thread::scope(|scope| {
            let concurrent = scope.spawn(path);
            (path(), concurrent.join().unwrap())
        });
        let (first, second) = (first?, second?);
        assert_ne!(first, second);
        assert_eq!(first.parent(), second.parent());
        assert!(
            first
                .parent()
                .unwrap()
                .ends_with(Path::new("screenshots").join(&id))
        );
        let other = temporary_path(root.path(), &Uuid::new_v4().to_string())?;
        assert_ne!(other.parent(), first.parent());
        assert!(temporary_path(Path::new("relative"), &id).is_err());
        for invalid in ["", ".", "..", "../outside", "C:\\temp", "/tmp/other"] {
            assert!(temporary_path(root.path(), invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn an_existing_file_is_not_a_screenshot_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let id = Uuid::new_v4().to_string();
        let path = temporary_path(root.path(), &id)?;
        let other = Uuid::new_v4().to_string();
        let blocked = path.parent().unwrap().with_file_name(&other);
        fs::write(&blocked, b"occupied")?;
        assert!(temporary_path(root.path(), &other).is_err());
        assert_eq!(fs::read(blocked)?, b"occupied");
        Ok(())
    }

    #[test]
    fn output_choices_are_exclusive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("test image.jpg");
        let name = file.to_str().unwrap();
        let mut out = json!({});
        Screenshot::try_parse_from(["screenshot", "--output", name])?
            .deliver("unused", b"first", &mut out)?;
        assert_eq!(out["path"], name);
        let again = Screenshot::try_parse_from(["screenshot", name])?;
        assert!(again.deliver("unused", b"second", &mut json!({})).is_err());
        assert_eq!(fs::read(&file)?, b"first");
        for args in [
            vec!["--output"],
            vec!["--unknown"],
            vec![name, "--output", name],
            vec!["--base64", name],
            vec!["--base64", "--output", name],
        ] {
            assert!(Screenshot::try_parse_from(std::iter::once("screenshot").chain(args)).is_err());
        }
        let mut inline = json!({});
        Screenshot::try_parse_from(["screenshot", "--base64"])?.deliver(
            "unused",
            b"jpeg",
            &mut inline,
        )?;
        assert_eq!(inline, json!({"jpeg_base64":"anBlZw=="}));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shared_or_redirected_temp_directories_are_rejected() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir()?;
        let id = Uuid::new_v4().to_string();
        let first = temporary_path(root.path(), &id)?;
        let task = first.parent().unwrap();
        assert_eq!(fs::metadata(task)?.permissions().mode() & 0o777, 0o700);
        let other = Uuid::new_v4().to_string();
        symlink(task, task.with_file_name(&other))?;
        assert!(temporary_path(root.path(), &other).is_err());
        fs::set_permissions(task, fs::Permissions::from_mode(0o755))?;
        assert!(temporary_path(root.path(), &id).is_err());
        Ok(())
    }
}
