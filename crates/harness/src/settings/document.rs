//! Local settings have two possible filenames and their contents can
//! change while a form is open. Bind each write to both the chosen name
//! and the bytes that the user actually saw.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(crate) struct File {
    home: PathBuf,
    name: &'static str,
    path: PathBuf,
    // This is also used for auth.json. Keep its original text out of
    // diagnostics and wipe the snapshot once the editor releases it.
    original: Option<Zeroizing<String>>,
}

impl File {
    pub fn open(home: &Path, name: &'static str) -> Result<Self> {
        let json = home.join(format!("{name}.json"));
        let jsonc = home.join(format!("{name}.jsonc"));
        let path = if jsonc.try_exists()? {
            ensure!(
                !json.try_exists()?,
                "choose either {name}.json or {name}.jsonc"
            );
            jsonc
        } else {
            json
        };
        let original = match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(meta.is_file(), "{name} must be a regular file");
                Some(Zeroizing::new(fs::read_to_string(&path)?))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            home: home.to_owned(),
            name,
            path,
            original,
        })
    }

    pub fn source<'a>(&'a self, missing: &'a str) -> &'a str {
        self.original.as_ref().map_or(missing, |text| text.as_str())
    }

    pub fn check(&self) -> Result<()> {
        let current = Self::open(&self.home, self.name)?;
        ensure!(
            self.path == current.path && self.original == current.original,
            "{} changed on disk, reload before saving",
            self.name
        );
        Ok(())
    }

    // A failed edit or interrupted write must never leave a truncated
    // configuration. NamedTempFile creates a private file on Unix.
    pub fn replace(&self, text: &str) -> Result<()> {
        fs::create_dir_all(&self.home)?;
        let mut pending = tempfile::NamedTempFile::new_in(&self.home)?;
        pending.write_all(text.as_bytes())?;
        pending.as_file().sync_all()?;
        if self.original.is_none() {
            self.check()?;
            pending.persist_noclobber(&self.path).map_err(|e| e.error)?;
            return Ok(());
        }
        // On Windows a reader without FILE_SHARE_DELETE can briefly
        // prevent replacement. Recheck the snapshot after every wait.
        let mut backoff = [2, 4, 8, 16, 32].into_iter();
        loop {
            self.check()?;
            let Err(error) = pending.persist(&self.path) else {
                return Ok(());
            };
            if cfg!(windows)
                && matches!(error.error.raw_os_error(), Some(5 | 32))
                && let Some(ms) = backoff.next()
            {
                pending = error.file;
                std::thread::sleep(std::time::Duration::from_millis(ms));
            } else {
                return Err(error.error).context("cannot replace settings file");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuse_edits_across_file_or_spelling_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let missing = File::open(home, "models")?;
        fs::write(home.join("models.jsonc"), "{}")?;
        assert!(missing.replace("stale").is_err());
        let original = File::open(home, "models")?;
        fs::write(home.join("models.jsonc"), "{ /* new */ }")?;
        assert!(original.replace("stale").is_err());
        fs::write(home.join("models.json"), "{}")?;
        assert!(File::open(home, "models").is_err());
        assert_eq!(
            fs::read_to_string(home.join("models.jsonc"))?,
            "{ /* new */ }"
        );
        Ok(())
    }
}
