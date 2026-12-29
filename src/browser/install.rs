//! Explicit browser provisioning belongs to the local CLI. Neither the
//! interpreter nor browser startup can request an installation. Packages
//! contain the target application only, never a driver or a media tool.
use super::Engine;
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::BrowserPackage as Package;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

/// The top-level browser installer and the session CLI use one package
/// selector. Omitted archive and checksum options stay absent because
/// their presence opts out of cache reuse.
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Install {
    /// chromium, chromium-headless-shell, firefox or webkit. Defaults to all.
    browsers: Vec<String>,
    /// Also install the operating system libraries for the chosen targets.
    #[arg(long)]
    with_deps: bool,
    /// Print the installation plan without downloading or changing files.
    #[arg(long)]
    dry_run: bool,
    /// Show installed targets and reusable Playwright browser locations.
    #[arg(long)]
    list: bool,
    /// Install a fresh generation even when a browser is available.
    #[arg(long)]
    force: bool,
    /// Select only the headless shell when installing Chromium.
    #[arg(long, conflicts_with = "no_shell")]
    only_shell: bool,
    /// Omit Chromium's headless shell.
    #[arg(long)]
    no_shell: bool,
    /// Suppress progress bars. JSON output already does this.
    #[arg(long)]
    #[serde(skip)]
    no_progress: bool,
    /// Keep existing versions. CyberHand always retains them on install.
    #[arg(long)]
    #[serde(skip)]
    no_remove: bool,
    /// Supply a local ZIP of one target browser.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    archive: Option<PathBuf>,
    /// Verify a single archive against its SHA-256 digest.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

impl Install {
    pub(super) async fn execute(self, home: &Path) -> Result<Value> {
        let mut out = browsers(home, &serde_json::to_value(self)?).await?;
        out["status"] = json!("ok");
        Ok(out)
    }
}

/// The image builder and the test process can have different UIDs.
/// Publish only the public SDK version and image name, never a local path,
/// configuration or workspace value. Existing image metadata is immutable.
pub(super) fn mark_image(template: &str, path: &Path) -> Result<Value> {
    use cyberhand_computer_use::browser::PLAYWRIGHT_VERSION;
    ensure!(
        !template.is_empty() && !template.chars().any(char::is_whitespace),
        "expected a container image name template"
    );
    let path = std::path::absolute(path)?;
    let dir = path.parent().context("expected a metadata file")?;
    fs::create_dir_all(dir)?;
    let data = json!({
        "driverVersion":PLAYWRIGHT_VERSION,
        "dockerImageName":template.replacen("%version%",PLAYWRIGHT_VERSION,1)
    });
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut temp, &data)?;
    temp.flush()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    temp.persist_noclobber(&path)?;
    Ok(json!({"status":"ok","result":data,"path":path}))
}

pub(super) fn dependencies(names: Vec<String>, dry: bool) -> Result<Value> {
    let selected = packages(&json!({"browsers":names}))?;
    #[cfg(target_os = "linux")]
    let deps = system_packages(&selected, if dry { Apt::Check } else { Apt::Install })?;
    #[cfg(not(target_os = "linux"))]
    let deps: Vec<String> = vec![];
    Ok(json!({"status":"ok","result":{"browsers":selected,"dryRun":dry,"systemPackages":deps}}))
}

/// Prepare a project without loading executable configuration from it.
/// Keep private browser output ignored even when the workspace is moved
/// into a Git checkout later. Leave existing project ignore rules alone.
pub(crate) fn workspace(p: &Value) -> Result<Value> {
    let global = p["global"] == true;
    ensure!(
        !global || p.get("skills").is_some(),
        "--global requires --skills"
    );
    let root = if global {
        std::env::home_dir().context("missing home directory")?
    } else {
        std::env::current_dir()?
    };
    let skills = match p.get("skills") {
        None => None,
        Some(value) => Some(match value.as_str() {
            Some("agents") => ".agents",
            Some("claude") => ".claude",
            _ => bail!("use --skills or --skills=claude"),
        }),
    };
    let mut result = json!({"root":root,"global":global});
    if !global {
        let work = root.join(".playwright");
        fs::create_dir_all(&work)?;
        let output = root.join(".playwright-cli");
        fs::create_dir_all(&output)?;
        ensure!(
            output.canonicalize()? == root.canonicalize()?.join(".playwright-cli"),
            "expected local output directory"
        );
        match File::create_new(output.join(".gitignore")) {
            Ok(mut file) => file.write_all(b"*\n")?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        result["workspace"] = json!(work);
    }
    if let Some(dir) = skills {
        result["skills"] = install_skills(&root, dir)?["skills"].take();
    }
    Ok(json!({"result":result}))
}

// Both initializers install the identical offline bundle. A skills-only
// invocation does not need to create browser workspace directories.
pub(crate) fn install_skills(root: &Path, dir: &str) -> Result<Value> {
    use crate::install::{Command, Component, Skill};
    let base = root.canonicalize()?;
    for path in [PathBuf::from(dir), Path::new(dir).join("skills")] {
        if let Ok(meta) = root.join(&path).symlink_metadata() {
            ensure!(
                meta.is_dir() && root.join(&path).canonicalize()? == base.join(&path),
                "unexpected skill directory link"
            );
        }
    }
    Command::Skill(Skill::Install {
        component: Component::Cli,
        dir: Some(root.join(dir).join("skills")),
    })
    .run()
}

#[cfg(target_os = "linux")]
fn distribution() -> Result<String> {
    let release = fs::read_to_string("/etc/os-release")?;
    let property = |key: &str| {
        release
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap_or("")
            .trim_matches('"')
    };
    let distro = property("ID=");
    let version = property("VERSION_ID=");
    ensure!(
        matches!(
            (distro, version),
            ("ubuntu", "22.04" | "24.04" | "26.04") | ("debian", "12" | "13")
        ),
        "no matching browser package for this distribution. Use --archive"
    );
    Ok(format!("{distro}-{version}"))
}

#[cfg(target_os = "linux")]
enum Apt {
    Plan,
    Check,
    Install,
}

/// Keep a download preview offline. The separate dependency check asks
/// APT what it would change, without elevating or invoking a shell.
/// No user-supplied path or argument is passed to the package manager.
#[cfg(target_os = "linux")]
fn system_packages(packages: &[Package], mode: Apt) -> Result<Vec<String>> {
    let platform = distribution()?;
    let distro = platform.as_str();
    let t64 = !matches!(distro, "ubuntu-22.04" | "debian-12");
    let mut deps = std::collections::BTreeSet::new();
    let mut add = |names: &str| {
        for name in names.split_ascii_whitespace() {
            deps.insert(name.replace('*', if t64 { "t64" } else { "" }));
        }
    };
    add(
        "fonts-noto-color-emoji fonts-liberation fonts-wqy-zenhei libfontconfig1 libfreetype6 libglib2.0-0* libcairo2 libdbus-1-3 libatk1.0-0* libpango-1.0-0 libx11-6 libxcomposite1 libxdamage1",
    );
    for package in packages {
        match package {
            Package::Chromium | Package::ChromiumHeadlessShell => add(
                "libasound2* libatk-bridge2.0-0* libatspi2.0-0* libcups2* libdrm2 libgbm1 libnspr4 libnss3 libxcb1 libxext6 libxfixes3 libxkbcommon0 libxrandr2 libwayland-client0",
            ),
            Package::Firefox => {
                add("libgtk-3-0* libasound2* libx11-xcb1 libxcb-shm0 libxtst6 libdbus-glib-1-2");
                add(match distro {
                    "ubuntu-22.04" => "libavcodec58",
                    "ubuntu-24.04" => "libavcodec60",
                    "ubuntu-26.04" => "libavcodec62",
                    "debian-12" => "libavcodec59",
                    _ => "libavcodec61",
                });
            }
            Package::WebKit => {
                // Even the headless WPE build links the Wayland server,
                // EGL and both WebP container libraries. Xvfb only
                // supplies a display, and minimal desktop images can
                // provide the WebP decoder without its muxer.
                add(
                    "libwayland-client0 libwayland-egl1 libwayland-server0 libwebpmux3 libxkbcommon0 libepoxy0 libdrm2 liblcms2-2 libopus0",
                );
                add(
                    "libgtk-4-1 libatk-bridge2.0-0* libevent-2.1-7* libpng16-16* libegl1 libgles2 libgbm1 libglx0 libatomic1 libharfbuzz-icu0 libhyphen0 libmanette-0.2-0 libenchant-2-2 libnotify4 libsecret-1-0 libwebpdemux2 libwoff1 libxslt1.1 libsoup-3.0-0 libopenjp2-7 libproxy1v5 libopengl0 libgstreamer-gl1.0-0 gstreamer1.0-libav gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad",
                );
                add(match distro {
                    "ubuntu-22.04" => "libjpeg-turbo8 libavif13 libicu70 libxml2 libx264-163",
                    "ubuntu-24.04" => {
                        "libjpeg-turbo8 libavif16 libicu74 libxml2 libflite1 libvpx9 libx264-164"
                    }
                    "ubuntu-26.04" => {
                        "libjpeg-turbo8 libavif16 libicu78 libxml2-16 libflite1 libvpx12 libx264-165"
                    }
                    "debian-12" => "libjpeg62-turbo libavif15 libicu72 libxml2",
                    _ => "libjpeg62-turbo libavif16 libicu76 libxml2",
                });
            }
        }
    }
    if !matches!(mode, Apt::Plan) {
        let mut apt = std::process::Command::new("/usr/bin/apt-get");
        apt.env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("DEBIAN_FRONTEND", "noninteractive")
            .env("LC_ALL", "C")
            .args(["install", "--no-remove", "--no-install-recommends", "-y"])
            .args(&deps)
            .stdin(std::process::Stdio::null());
        if matches!(mode, Apt::Check) {
            let preview = apt
                .arg("--simulate")
                .output()
                .context("checking target browser packages")?;
            ensure!(
                preview.status.success(),
                "cannot resolve browser dependencies: {}",
                String::from_utf8_lossy(&preview.stderr).trim()
            );
            // APT returns success if a transaction is possible, including
            // when libraries still need to be installed or upgraded.
            let required = String::from_utf8_lossy(&preview.stdout)
                .lines()
                .filter_map(|line| line.strip_prefix("Inst ")?.split_ascii_whitespace().next())
                .collect::<Vec<_>>()
                .join(", ");
            ensure!(
                required.is_empty(),
                "browser dependencies require installation: {required}"
            );
        } else {
            let status = apt
                .stdout(std::process::Stdio::from(
                    std::os::fd::AsFd::as_fd(&io::stderr()).try_clone_to_owned()?,
                ))
                .status()
                .context("installing target browser system packages")?;
            ensure!(
                status.success(),
                "system package installation failed ({status})"
            );
        }
    }
    Ok(deps.into_iter().collect())
}

// Target browser builds selected for CDP, Juggler and WebKit.
// Keep the package revision explicit so previews are stable and offline.
fn url(package: Package) -> Result<String> {
    let cdn = "https://cdn.playwright.dev/builds";
    let arm = cfg!(all(unix, target_arch = "aarch64"));
    ensure!(
        cfg!(any(target_arch = "x86_64", target_arch = "aarch64")),
        "supply a browser archive for this architecture"
    );
    if matches!(package, Package::Chromium | Package::ChromiumHeadlessShell) {
        let platform = if cfg!(windows) {
            "win64"
        } else if cfg!(target_os = "macos") {
            if arm { "mac-arm64" } else { "mac-x64" }
        } else if arm {
            "linux-arm64"
        } else {
            "linux64"
        };
        let app = if package == Package::Chromium {
            "chrome"
        } else {
            "chrome-headless-shell"
        };
        return Ok(format!(
            "{cdn}/cft/161.0.8219.4/{platform}/{app}-{platform}.zip"
        ));
    }
    #[cfg(windows)]
    let platform = "win64";
    #[cfg(target_os = "linux")]
    let platform = format!("{}{}", distribution()?, if arm { "-arm64" } else { "" });
    #[cfg(target_os = "macos")]
    let platform = if package == Package::Firefox {
        if arm { "mac-arm64" } else { "mac" }
    } else if arm {
        "mac-26-arm64"
    } else {
        "mac-26"
    };
    let revision = if package == Package::Firefox {
        1589
    } else {
        2417
    };
    let name = package.name();
    Ok(format!("{cdn}/{name}/{revision}/{name}-{platform}.zip"))
}

const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const MAX_EXPANDED: u64 = 3 * MAX_ARCHIVE;

// Use one temporary file, even for a local archive. This pins the bytes
// checked by the digest and bounds memory independently of browser size.
async fn acquire(source: &str, local: bool, expected: Option<&str>) -> Result<(File, String)> {
    let mut dest = tempfile::tempfile()?;
    let mut size = 0u64;
    let mut digest = Sha256::new();
    let mut append = |data: &[u8]| -> Result<()> {
        size += data.len() as u64;
        ensure!(size <= MAX_ARCHIVE, "browser package exceeds 1 GiB");
        digest.update(data);
        dest.write_all(data)?;
        Ok(())
    };
    if local {
        let mut file = File::open(source)?;
        ensure!(file.metadata()?.is_file(), "expected a browser ZIP file");
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            append(&buffer[..count])?;
        }
    } else {
        // Only this explicit install verb makes a request. TLS is also
        // mandatory after CDN redirects. No private browser headers,
        // cookies, profiles or custom launch flags enter this client.
        let mut response = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(900))
            .connect_timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()?
            .get(source)
            .send()
            .await?
            .error_for_status()?;
        ensure!(
            response.status() == reqwest::StatusCode::OK
                && response.content_length().is_none_or(|n| n <= MAX_ARCHIVE),
            "expected a complete browser archive up to 1 GiB"
        );
        while let Some(chunk) = response.chunk().await? {
            append(&chunk)?
        }
    }
    let hash = format!("{:x}", digest.finalize());
    ensure!(
        expected.is_none_or(|value| value.eq_ignore_ascii_case(&hash)),
        "browser package SHA-256 mismatch"
    );
    dest.rewind()?;
    Ok((dest, hash))
}

/// Extract only into a new private directory. No archive entry can supply
/// a root, drive, stream, upward traversal or a link followed by a writer.
fn extract(file: File, root: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(file)?;
    ensure!(zip.len() <= 32_768, "too many browser archive members");
    let mut remaining = MAX_EXPANDED;
    #[cfg(unix)]
    let mut links = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry
            .enclosed_name()
            .context("unsafe browser archive member")?;
        ensure!(
            !name.as_os_str().is_empty()
                && !entry.name()?.contains(['\\', ':', '\0'])
                && name.components().all(|v| matches!(v, Component::Normal(_)))
                && !entry.encrypted(),
            "invalid browser archive member"
        );
        let path = root.join(&name);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        let length = entry.size();
        remaining = remaining
            .checked_sub(length)
            .context("expanded browser package exceeds 3 GiB")?;
        fs::create_dir_all(path.parent().unwrap())?;
        #[cfg(unix)]
        if entry.is_symlink() {
            // WebKit packages contain relative links to shared objects.
            // Resolve them after all regular files have been written.
            let mut target = String::new();
            ensure!(
                entry.take(4097).read_to_string(&mut target)? <= 4096,
                "browser archive link too long"
            );
            ensure!(
                Path::new(&target).is_relative(),
                "absolute browser archive link"
            );
            links.push((path, target));
            continue;
        }
        ensure!(
            entry.is_file() && !entry.is_symlink(),
            "unsupported browser archive member"
        );
        let mut dest = File::create_new(&path)?;
        ensure!(
            io::copy(&mut (&mut entry).take(length + 1), &mut dest)? == length,
            "browser package length mismatch"
        );
        #[cfg(unix)]
        if entry.unix_mode().is_some_and(|m| m & 0o111 != 0) {
            use std::os::unix::fs::PermissionsExt;
            dest.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
    }
    #[cfg(unix)]
    {
        let canonical = root.canonicalize()?;
        for (path, target) in links {
            // Link targets must already resolve inside the same package.
            ensure!(
                path.parent()
                    .unwrap()
                    .join(&target)
                    .canonicalize()?
                    .starts_with(&canonical),
                "external browser archive link"
            );
            std::os::unix::fs::symlink(target, path)?;
        }
    }
    Ok(())
}

// A version-shaped directory alone is never evidence of ownership. The
// installer records each generation inside the staged tree before it is
// published. The selector and receipt can only name the same direct child.
const RECEIPT: &str = ".cyberhand-generation";

fn generation(path: &Path) -> Result<String> {
    let mut file = crate::agent::files::regular(path)?;
    ensure!(
        file.metadata()?.len() == 32,
        "invalid browser generation record"
    );
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    ensure!(
        bytes.iter().all(u8::is_ascii_hexdigit),
        "invalid browser generation"
    );
    Ok(String::from_utf8(bytes.to_vec())?)
}

pub(super) fn uninstall(home: &Path, all: bool, dry: bool) -> Result<Value> {
    let mut guards = Vec::new();
    let mut removals = Vec::new();
    let mut rows = Vec::new();
    let mut unmanaged = Vec::new();
    // Validate and reserve the complete selection before touching the
    // first directory. The package lock lives outside retired trees, so
    // Windows can move each one while launches are still excluded.
    for package in packages(&Value::Null)? {
        let relative = Path::new("browser/targets").join(package.name());
        let dir = home.join(&relative);
        if !dir.try_exists()? {
            continue;
        }
        ensure!(
            dir.symlink_metadata()?.is_dir()
                && dir.canonicalize()? == home.canonicalize()?.join(&relative),
            "unexpected browser package directory"
        );
        let lock = dir.join(Package::INSTALLATION_LOCK);
        if !lock.try_exists()? {
            unmanaged.push(dir);
            continue;
        }
        let guard = crate::agent::files::regular(&lock)?;
        guard
            .try_lock()
            .with_context(|| format!("{} is being installed or in use", package.name()))?;
        guards.push(guard);
        let selector = dir.join("current");
        let selected = selector
            .try_exists()?
            .then(|| generation(&selector))
            .transpose()?;
        let mut versions = std::collections::BTreeSet::new();
        if let Some(id) = &selected {
            versions.insert(id.clone());
        }
        if all {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                if let Some(id) = name
                    .to_str()
                    .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                    && entry.file_type()?.is_dir()
                {
                    versions.insert(id.to_owned());
                }
            }
        }
        for id in versions {
            let path = dir.join(&id);
            ensure!(
                path.symlink_metadata()?.is_dir()
                    && path.canonicalize()? == dir.canonicalize()?.join(&id),
                "unexpected browser generation directory"
            );
            let receipt = path.join(RECEIPT);
            if !receipt.try_exists()? {
                unmanaged.push(path);
                continue;
            }
            ensure!(
                generation(&receipt)? == id,
                "browser generation receipt does not match"
            );
            let active = selected.as_ref() == Some(&id);
            rows.push(json!({"browser":package,"path":path,"current":active}));
            removals.push((path, active.then(|| selector.clone())));
        }
    }
    if !dry {
        for (path, selector) in removals {
            // Only the checked generation is moved. Neither the package
            // directory nor an unrelated file in it is ever removed.
            let retired = tempfile::Builder::new()
                .prefix(".retired-")
                .tempdir_in(path.parent().context("missing package directory")?)?;
            let moved = retired.path().join("browser");
            fs::rename(&path, &moved).context("could not retire browser")?;
            if let Some(selector) = selector
                && let Err(error) = fs::rename(selector, retired.path().join("current"))
            {
                // A selector held open by another program must not leave
                // a stale active path pointing at a discarded browser.
                if let Err(rollback) = fs::rename(&moved, &path) {
                    let saved = retired.keep();
                    bail!(
                        "could not retire browser selector ({error}) or restore browser ({rollback}). Preserved {}",
                        saved.display()
                    );
                }
                return Err(error).context("could not retire browser selector");
            }
            retired
                .close()
                .context("could not finish removing the browser")?;
        }
    }
    Ok(json!({"status":"ok","result":{"dryRun":dry,"packages":rows,"unmanaged":unmanaged}}))
}

// New generations have fresh paths. A --force install can update the
// selector atomically without replacing files of a running browser.
fn activate(home: &Path, package: Package, input: File) -> Result<PathBuf> {
    let dir = home.join("browser/targets").join(package.name());
    fs::create_dir_all(&dir)?;
    ensure!(
        dir.canonicalize()?
            == home
                .canonicalize()?
                .join("browser/targets")
                .join(package.name()),
        "unexpected browser package directory"
    );
    // Publishing and running may overlap. Only retirement requires
    // exclusive access, including across independent CLI processes.
    let lease = dir.join(Package::INSTALLATION_LOCK);
    match File::create_new(&lease) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let guard = crate::agent::files::regular(&lease)?;
    guard
        .try_lock_shared()
        .context("browser package is being uninstalled")?;
    let stage = tempfile::tempdir_in(&dir)?;
    extract(input, stage.path())?;
    let relative = package.relative_executable(false).unwrap();
    let binary = stage.path().join(relative);
    ensure!(
        binary
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0),
        "browser archive missing {relative}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    }
    let version = uuid::Uuid::new_v4().simple().to_string();
    File::create_new(stage.path().join(RECEIPT))?.write_all(version.as_bytes())?;
    let dest = dir.join(&version);
    let mut selector = tempfile::NamedTempFile::new_in(&dir)?;
    selector.write_all(version.as_bytes())?;
    selector.flush()?;
    fs::rename(stage.path(), &dest)?;
    selector.persist(dir.join("current"))?;
    Ok(std::path::absolute(dest.join(relative))?)
}

fn packages(p: &Value) -> Result<Vec<Package>> {
    let only = p["onlyShell"] == true;
    let full = p["noShell"] == true;
    ensure!(!(only && full), "choose --only-shell or --no-shell");
    let mut requested = Vec::new();
    if let Some(items) = p.get("browsers") {
        requested = serde_json::from_value::<Vec<Package>>(items.clone())?;
    }
    if requested.is_empty() {
        requested = vec![Package::Chromium, Package::Firefox, Package::WebKit];
    }
    let mut result = Vec::new();
    for item in requested {
        if item == Package::Chromium {
            if !only {
                result.push(item)
            }
            if !full && (only || p.get("archive").is_none()) {
                result.push(Package::ChromiumHeadlessShell)
            }
        } else {
            ensure!(
                !full || item != Package::ChromiumHeadlessShell,
                "headless shell conflicts with --no-shell"
            );
            result.push(item)
        }
    }
    result.sort_by_key(|item| item.name());
    result.dedup();
    ensure!(
        result.len() == 1 || (p.get("archive").is_none() && p.get("sha256").is_none()),
        "select one browser for --archive or --sha256. Use --no-shell for a Chromium download"
    );
    Ok(result)
}

pub(crate) async fn browsers(home: &Path, p: &Value) -> Result<Value> {
    let list = p["list"] == true;
    let dry = p["dryRun"] == true;
    let local = p
        .get("archive")
        .map(|v| v.as_str().context("expected --archive file"))
        .transpose()?;
    let expected = p
        .get("sha256")
        .map(|v| {
            v.as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .context("expected a SHA-256 hex digest")
        })
        .transpose()?;
    let packages = packages(p)?;
    ensure!(
        !list || (!dry && local.is_none() && p["force"] != true && p["withDeps"] != true),
        "use --list by itself or with browser names"
    );
    #[cfg(target_os = "linux")]
    let deps = if p["withDeps"] == true {
        system_packages(&packages, if dry { Apt::Plan } else { Apt::Install })?
    } else {
        Vec::new()
    };
    #[cfg(not(target_os = "linux"))]
    let deps: Vec<String> = Vec::new();
    let mut rows = Vec::new();
    for package in packages {
        let installed = package.installed(home, false);
        let cached = package.cached(false);
        let mut row = json!({"browser":package,"installed":installed,"playwrightCache":cached});
        if !list {
            let source = match local {
                Some(path) => std::path::absolute(path)?
                    .to_str()
                    .context("expected UTF-8 archive path")?
                    .to_owned(),
                None => url(package)?,
            };
            let reuse = local.is_none()
                && expected.is_none()
                && p["force"] != true
                && (installed.is_some() || cached.is_some());
            row["source"] = json!(source);
            row["reused"] = json!(reuse);
            if !dry && !reuse {
                let (file, hash) = acquire(&source, local.is_some(), expected).await?;
                let path = activate(home, package, file)?;
                row["installed"] = json!(path);
                row["sha256"] = json!(hash);
            }
        }
        rows.push(row);
    }
    let mut result = json!({"packages":rows,"dryRun":dry});
    if p["withDeps"] == true {
        result["systemPackages"] = json!(deps);
    }
    if list {
        let mut channels = json!({});
        for name in super::CHANNELS.into_iter().filter(|name| *name != "edge") {
            let engine: Engine = serde_json::from_value(json!(name))?;
            channels[name] = json!(engine.executable().ok());
        }
        result["channels"] = channels;
    }
    Ok(json!({"result":result}))
}
