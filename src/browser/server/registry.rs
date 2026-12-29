//! Opt-in discovery by local Playwright clients. A descriptor grants
//! access to a browser. Only the host can publish one or resolve a name.
//! No launch arguments, environment or profile directory are exported.
use super::{Access, Binding, Browser, Profile};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
};
use uuid::Uuid;

fn directory() -> Result<PathBuf> {
    if let Some(root) = env::var_os("PWTEST_SERVER_REGISTRY").filter(|s| !s.is_empty()) {
        return Ok(std::path::absolute(root)?);
    }
    #[cfg(windows)]
    let cache = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join("AppData").join("Local")));
    #[cfg(target_os = "linux")]
    let cache = env::var_os("XDG_CACHE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".cache")));
    #[cfg(target_os = "macos")]
    let cache = env::home_dir().map(|p| p.join("Library/Caches"));
    let cache = cache
        .filter(|dir| dir.is_absolute())
        .context("no local browser cache")?;
    Ok(cache.join("ms-playwright").join("b"))
}

fn check_title(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 480 && !name.chars().any(char::is_control),
        "expected a browser title of up to 480 bytes"
    );
    Ok(())
}

type Active = Rc<RefCell<BTreeSet<String>>>;
pub(in crate::browser) struct Registry {
    root: PathBuf,
    workspace: PathBuf,
    title: Option<String>,
    preset: Option<String>,
    active: Active,
}

pub(super) struct Registration {
    active: Active,
    title: String,
    path: PathBuf,
    content: Vec<u8>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.active.borrow_mut().remove(&self.title);
        // The dashboard may have removed a stale record or another
        // process may have replaced it. Retire only our own descriptor.
        if !self.content.is_empty() && read(&self.path).is_some_and(|bytes| bytes == self.content) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Registry {
    pub(in crate::browser) fn new(
        title: Option<String>,
        preset: Option<String>,
        workspace: Option<PathBuf>,
    ) -> Result<Self> {
        if let Some(title) = &title {
            check_title(title)?;
        }
        Ok(Self {
            root: directory()?,
            // The resident broker can outlive the CLI that started
            // it and serve projects from several working directories.
            workspace: match workspace {
                Some(path) => path,
                None => env::current_dir()?,
            },
            title,
            preset,
            active: Active::default(),
        })
    }

    // A model can explicitly open a different named preset. The
    // invitation to share the default browser does not extend to it.
    pub(in crate::browser) fn includes(&self, p: &Value) -> bool {
        p.get("preset").map_or(self.preset.is_none(), |v| {
            v.as_str() == self.preset.as_deref()
        })
    }

    pub(in crate::browser) async fn publish(
        &self,
        browser: &mut Browser,
        profile: &Profile,
        client: Option<&str>,
    ) -> Result<Binding> {
        let name = self
            .title
            .as_deref()
            .or(client)
            .context("missing MCP client name")?;
        check_title(name)?;
        let title = {
            let names = self.active.borrow();
            let mut title = name.to_owned();
            let mut number = 1;
            while names.contains(&title) {
                number += 1;
                title = format!("{name} ({number})");
            }
            title
        };
        // Reserve the title across the asynchronous pipe setup. A
        // cancelled launch drops the reservation without leaving a file.
        let guid = Uuid::new_v4().simple().to_string();
        let mut registration = Registration {
            active: self.active.clone(),
            title: title.clone(),
            path: self.root.join(&guid),
            content: Vec::new(),
        };
        self.active.borrow_mut().insert(title.clone());
        let mut binding = Binding::publish(
            browser,
            profile,
            Access::Direct,
            &json!({"title":title}),
            false,
        )
        .await?;
        // The reader resolves its own installed package. Never ask a
        // client to load code from a path supplied by a workspace or VM.
        let data = serde_json::to_vec(&json!({
            "title":title, "workspaceDir":self.workspace, "endpoint":binding.endpoint,
            "playwrightVersion":cyberhand_computer_use::browser::PLAYWRIGHT_VERSION, "playwrightLib":"playwright-core",
            "browser":{"guid":guid, "browserName":browser.engine().family(),
                       "launchOptions":{"headless":!profile.launch.headed}},
            "metadata":{"provider":"CyberHand","version":env!("CARGO_PKG_VERSION")}
        }))?;
        let mut dirs = fs::DirBuilder::new();
        dirs.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dirs.mode(0o700);
        }
        dirs.create(&self.root)?;
        // Registry watchers treat every file in the top directory as
        // live. Stage one level below and publish the complete JSON once.
        let stage = tempfile::tempdir_in(&self.root)?;
        let mut file = tempfile::NamedTempFile::new_in(stage.path())?;
        file.write_all(&data)?;
        file.persist_noclobber(&registration.path)?;
        registration.content = data;
        binding.registration = Some(registration);
        Ok(binding)
    }
}

// Ignore non-regular files and bound both the per-record read and the
// number scanned. Discovery is passive and never contacts other sessions.
fn read(path: &Path) -> Option<Vec<u8>> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > (256 << 10) {
        return None;
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .ok()?
        .take((256 << 10) + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= 256 << 10).then_some(data)
}

fn local(endpoint: &str) -> bool {
    if let Ok(url) = reqwest::Url::parse(endpoint)
        && matches!(url.scheme(), "ws" | "wss")
    {
        return url.username().is_empty()
            && url.password().is_none()
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    }
    #[cfg(windows)]
    {
        endpoint
            .strip_prefix(r"\\.\pipe\")
            .is_some_and(|tail| !tail.is_empty() && !tail.contains(['/', '\\']))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let path = Path::new(endpoint);
        path.is_absolute()
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
    }
}

/// Use only the local address and engine of an exact, unique match.
/// The library, launch and filesystem fields are untrusted metadata.
pub(in crate::browser) fn find(title: &str) -> Result<(String, String)> {
    check_title(title)?;
    let mut found = None;
    let mut budget: usize = 16 << 20;
    for (i, item) in fs::read_dir(directory()?)
        .context("opening local browser directory")?
        .enumerate()
    {
        ensure!(
            i < 4096,
            "too many registered browsers, use an explicit endpoint"
        );
        let Some(bytes) = read(&item?.path()) else {
            continue;
        };
        budget = budget
            .checked_sub(bytes.len())
            .context("browser directory too large")?;
        let Ok(row) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if row["title"] != title {
            continue;
        }
        ensure!(
            found.is_none(),
            "ambiguous browser binding, use an explicit endpoint"
        );
        let endpoint = row["endpoint"]
            .as_str()
            .context("missing browser endpoint")?;
        ensure!(
            local(endpoint),
            "named connections require a local endpoint"
        );
        let engine = row["browser"]["browserName"]
            .as_str()
            .filter(|s| matches!(*s, "chromium" | "firefox" | "webkit"))
            .context("unknown browser type")?;
        found = Some((endpoint.to_owned(), engine.to_owned()));
    }
    let Some(found) = found else {
        bail!("no registered browser with this title")
    };
    Ok(found)
}
