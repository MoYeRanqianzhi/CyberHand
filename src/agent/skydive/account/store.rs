//! One native login per catalog profile. The model ID is local and may
//! contain path separators. Only fixed-length digests become filenames.
//! The issuer and destination are part of the grant, so editing the
//! catalog can never send a previous login to a replacement service.
use super::{Model, http_endpoint};
use crate::{agent::files::regular, session::private_file};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use zeroize::{Zeroize, Zeroizing};

#[cfg(windows)]
mod windows;

const MAX_RECORD: usize = 128 * 1024;

pub(super) fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// Keep credentials out of Debug, session events and errors. A fresh
// interactive sign-in creates a new history partition. Refreshing a
// grant may rotate both tokens without changing that partition.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Login {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_at: Option<u64>,
    pub refresh_at: Option<u64>,
    pub identity: Option<[u8; 32]>,
    pub partition: [u8; 16],
}

impl Drop for Login {
    fn drop(&mut self) {
        self.access.zeroize();
        self.refresh.zeroize();
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record<T> {
    binding: [u8; 32],
    login: T,
}

#[derive(Clone)]
pub(super) struct Store {
    path: PathBuf,
    binding: [u8; 32],
}

impl Store {
    pub fn new(home: &Path, model: &Model) -> Result<Self> {
        let auth = model
            .skydive_oauth
            .as_ref()
            .context("Skydive OAuth not configured")?;
        http_endpoint(&auth.issuer)?;
        http_endpoint(if model.skydive_backend_url.is_empty() {
            &model.skydive_url
        } else {
            &model.skydive_backend_url
        })?;
        let name = Sha256::digest(serde_json::to_vec(&(&model.provider, &model.id))?);
        let binding = Sha256::digest(serde_json::to_vec(&(
            &model.provider,
            &model.id,
            &model.skydive_url,
            &model.skydive_backend_url,
            &auth.issuer,
            &auth.client_id,
            &auth.scope,
            auth.redirect_port,
        ))?);
        Ok(Self {
            path: home.join("skydive").join(format!("{name:x}.json")),
            binding: binding.into(),
        })
    }

    // Atomic replacement makes a read-only status check safe even while
    // an interactive browser is open. It creates neither a file nor a lock.
    pub fn load(&self) -> Result<Option<Login>> {
        if !self.path.try_exists()? {
            return Ok(None);
        }
        directory(self.path.parent().unwrap())?;
        let file = regular(&self.path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata()?;
            ensure!(
                meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
                "Skydive login file must be private"
            );
        }
        #[cfg(windows)]
        windows::verify(&file)?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_RECORD as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_RECORD, "Skydive login file too large");
        let record: Option<Record<Login>> = serde_json::from_slice(&bytes)
            .ok()
            .context("Invalid Skydive login file")?;
        match record {
            Some(data) if data.binding == self.binding => Ok(Some(data.login)),
            _ => Ok(None),
        }
    }

    // Serializing the read-refresh-replace sequence across processes
    // prevents two consumers from redeeming a rotating refresh token.
    // Interactive changes fail promptly when another sign-in is active.
    pub async fn lock(&self, wait: bool) -> Result<Writer> {
        let dir = self.path.parent().unwrap();
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
        directory(dir)?;
        let lock = private_file(&self.path.with_extension("lock"), false)?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut delay = Duration::from_millis(20);
        loop {
            match lock.try_lock() {
                Ok(()) => {
                    return Ok(Writer {
                        store: self.clone(),
                        lease: lock,
                    });
                }
                Err(fs::TryLockError::WouldBlock) if wait && Instant::now() < deadline => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
                Err(fs::TryLockError::WouldBlock) => bail!("Skydive sign-in busy"),
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }
}

fn directory(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "Invalid Skydive login directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
            "Skydive login directory must be private"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Invalid Skydive login directory"
        );
    }
    Ok(())
}

pub(super) struct Writer {
    store: Store,
    lease: File,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // Release explicitly. On Unix a child between fork and exec may
        // still hold a duplicate of the underlying open file description.
        let _ = self.lease.unlock();
    }
}

impl Writer {
    /// Sign-out atomically replaces the selected record with JSON null.
    /// Never truncate a live file or follow a link while writing a token.
    pub fn save(&self, login: Option<&Login>) -> Result<()> {
        let data = login.map(|login| Record {
            binding: self.store.binding,
            login,
        });
        let bytes = Zeroizing::new(serde_json::to_vec(&data)?);
        ensure!(bytes.len() <= MAX_RECORD, "Skydive login file too large");
        let dir = self.store.path.parent().unwrap();
        #[cfg(unix)]
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(windows)]
        let mut tmp = tempfile::Builder::new().make_in(dir, windows::create)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.store.path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Status, logout, status};
    use super::*;
    use crate::config::Config;

    fn setup(home: &Path) -> Result<Model> {
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"lab":{"models":[{
            "id":"work","type":"skydive","skydive_backend_url":"https://service.invalid",
            "input":["text","live_video","live_audio"],"output":["text","live_audio"],
            "skydive_oauth":{"issuer":"https://issuer.invalid","client_id":"desktop"}
        }]}}}"#,
        )?;
        Ok(Config::read(home)?.models.remove("lab/work").unwrap())
    }

    fn fixture() -> Login {
        Login {
            access: "local-test-access".into(),
            refresh: Some("secret-for-test".into()),
            expires_at: Some(9),
            refresh_at: Some(8),
            identity: None,
            partition: [91; 16],
        }
    }

    #[tokio::test]
    async fn locks_and_file_permissions_protect_only_the_selected_profile() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let model = setup(home)?;
        let store = Store::new(home, &model)?;
        assert_eq!(status(home, &model)?, Status::SignedOut);
        assert!(!home.join("skydive").exists());
        let mut other = model.clone();
        other.id = "../../team".into();
        let writer = store.lock(false).await?;
        assert!(store.lock(false).await.is_err());
        let team = Store::new(home, &other)?;
        assert_eq!(team.path.parent(), store.path.parent());
        team.lock(false).await?.save(Some(&fixture()))?;
        writer.save(Some(&fixture()))?;
        assert_eq!(status(home, &model)?, Status::RefreshDue);
        for destination in ["backend", "client", "issuer", "scope", "fixed"] {
            let mut changed = model.clone();
            let auth = changed.skydive_oauth.as_mut().unwrap();
            match destination {
                "backend" => changed.skydive_backend_url.push_str("/other"),
                "client" => auth.client_id.push('2'),
                "issuer" => auth.issuer.push_str("/other"),
                "scope" => auth.scope = "more".into(),
                _ => changed.skydive_url = std::mem::take(&mut changed.skydive_backend_url),
            }
            assert_eq!(status(home, &changed)?, Status::SignedOut);
        }
        let mut grant = store.load()?.unwrap();
        grant.access = "replacement".into();
        grant.refresh = None;
        writer.save(Some(&grant))?;
        assert_eq!(status(home, &model)?, Status::Expired);
        grant.expires_at = None;
        writer.save(Some(&grant))?;
        assert_eq!(status(home, &model)?, Status::SignedIn);
        assert_eq!(store.load()?.unwrap().access, "replacement");
        assert!(!fs::read_to_string(&store.path)?.contains("secret-for-test"));
        drop(writer);
        logout(home, &model).await?;
        assert_eq!(status(home, &model)?, Status::SignedOut);
        assert_eq!(fs::read_to_string(&store.path)?, "null");
        assert_eq!(status(home, &other)?, Status::RefreshDue);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_shared_or_linked_grants_and_untrusted_data() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let model = setup(home)?;
        let store = Store::new(home, &model)?;
        let writer = store.lock(false).await?;
        writer.save(Some(&fixture()))?;
        fs::write(&store.path, br#"{"private-untrusted-body":123}"#)?;
        let error = status(home, &model).unwrap_err();
        assert!(!format!("{error:#}").contains("private-untrusted-body"));
        writer.save(Some(&fixture()))?;
        fs::hard_link(&store.path, home.join("link"))?;
        assert!(status(home, &model).is_err());
        writer.save(Some(&fixture()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&store.path)?.permissions().mode() & 0o777,
                0o600
            );
            fs::set_permissions(&store.path, fs::Permissions::from_mode(0o644))?;
            assert!(status(home, &model).is_err());
        }
        Ok(())
    }
}
