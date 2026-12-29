//! A report may be a CI artifact from a different machine. Serve the
//! selected index and packaged report assets only, without running its
//! test configuration or extracting an archive to the current directory.
use super::viewer::{Asset, HTML, Selection, Site, Window, read_limited, regular};
use crate::{browser::Controller, cli::trace::Viewer};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::file_content_type;
use serde_json::Value;
use std::{
    cell::RefCell,
    fs::File,
    path::{Path, PathBuf},
};
use zip::ZipArchive;

#[derive(clap::Args)]
pub(super) struct Args {
    /// Defaults to the last HTML report produced here by this controller.
    report: Option<PathBuf>,
    #[command(flatten)]
    window: Window,
}

fn selection(home: &Path) -> Result<Selection> {
    Selection::new(home, &Controller::cli(None)?, "reports")
}
pub(super) fn remember(home: &Path, file: &Path) -> Result<()> {
    selection(home)?.save(Some(file))
}

enum Files {
    Directory(PathBuf),
    Zip(RefCell<ZipArchive<File>>),
}

const MAX: u64 = 128 << 20;
impl Files {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Directory(root) => {
                let file = root.join(path);
                if !file.try_exists()? {
                    return Ok(None);
                }
                ensure!(file.canonicalize()? == file, "unexpected link in report");
                Ok(Some(read_limited(regular(&file)?, MAX)?))
            }
            Self::Zip(zip) => {
                let mut zip = zip.borrow_mut();
                let file = match zip.by_name(path) {
                    Ok(f) => f,
                    Err(zip::result::ZipError::FileNotFound) => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                ensure!(!file.is_dir() && file.size() <= MAX, "invalid report entry");
                Ok(Some(read_limited(file, MAX)?))
            }
        }
    }
}

struct Report {
    index: hyper::body::Bytes,
    files: Files,
    // Keep at most one parsed recording. A second tab for a different
    // trace can reload its own hash without ever seeing the first model.
    trace: RefCell<Option<(String, Viewer)>>,
}

impl Site for Report {
    fn get(&self, path: &str) -> Result<Option<Asset>> {
        if path.is_empty() || path == "index.html" {
            return Ok(Some(Asset::new(HTML, self.index.clone())));
        }
        if path == "trace/available" {
            return Ok(Some(Asset::json(&Value::Bool(true))?));
        }
        // Resolve only content-addressed ZIPs under the report's data
        // directory. Never interpret a URL or host path from an archive.
        if let Some((key, route)) = path.strip_prefix("trace/").and_then(|s| s.split_once('/'))
            && let Some(hash) = key.strip_suffix(".zip")
            && hash.len() == 64
            && hash.bytes().all(|c| c.is_ascii_hexdigit())
        {
            let mut current = self.trace.borrow_mut();
            if current.as_ref().is_none_or(|(name, _)| name != key) {
                let Some(bytes) = self.files.read(&format!("data/{key}"))? else {
                    return Ok(None);
                };
                *current = Some((key.to_owned(), Viewer::from_archive(bytes.into())?));
            }
            return current.as_ref().unwrap().1.get(route);
        }
        // Selecting a standalone index in a project must never turn its
        // parent into a file server. Report data and viewer assets live
        // in dedicated, relative folders. Only the known coverage exports
        // accompany a coverage index in the same directory.
        let data = path.strip_prefix("data/").is_some_and(|file| {
            let hash = file.split('.').next().unwrap_or_default();
            matches!(hash.len(), 40 | 64)
                && hash.bytes().all(|v| v.is_ascii_hexdigit())
                && !file.contains('/')
        });
        let assets = (path.starts_with("trace/") || path.starts_with("assets/"))
            && matches!(
                path.rsplit_once('.').map(|v| v.1),
                Some(
                    "js" | "mjs"
                        | "css"
                        | "svg"
                        | "png"
                        | "html"
                        | "woff2"
                        | "ttf"
                        | "ico"
                        | "wasm"
                )
            );
        let coverage = matches!(path, "coverage-final.json" | "lcov.info")
            && self.index.windows(path.len()).any(|s| s == path.as_bytes());
        if !(data || assets || coverage) {
            return Ok(None);
        }
        let mime = file_content_type(Path::new(path));
        Ok(self.files.read(path)?.map(|data| Asset::new(mime, data)))
    }
    fn policy(&self) -> &'static str {
        // Third-party HTML reports contain inline bundles. Keep their
        // origin separate from the test runner and deny remote fetches,
        // service workers, form submissions and embedding.
        "default-src 'none'; script-src 'self' 'unsafe-inline' blob:; style-src 'self' 'unsafe-inline'; worker-src blob:; img-src 'self' data: blob:; media-src 'self' data: blob:; frame-src 'self' blob:; connect-src 'self' blob: data:; font-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    }
}

impl Args {
    /// A project may select the local endpoint, never a browser program
    /// or launch flags. The same loopback restriction applies here.
    pub(super) fn generated(report: PathBuf, settings: &Value) -> Self {
        Self {
            report: Some(report),
            window: Window {
                host: settings["host"].as_str().map(str::to_owned),
                port: settings["port"].as_u64().map(|p| p as u16),
                ..Window::default()
            },
        }
    }

    pub async fn execute(mut self, home: PathBuf) -> Result<Value> {
        let target = match self.report {
            Some(path) => path,
            None => selection(&home)?
                .read()?
                .unwrap_or_else(|| PathBuf::from("playwright-report")),
        }
        .canonicalize()
        .context("no HTML report here. Supply a report directory, HTML file or ZIP")?;
        let (files, index) = if target.is_dir() {
            (Files::Directory(target), String::from("index.html"))
        } else if target
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
        {
            let input = regular(&target)?;
            ensure!(
                input.metadata()?.len() <= 1 << 30,
                "report archive exceeds 1 GiB"
            );
            let zip = ZipArchive::new(input)?;
            ensure!(zip.len() <= 65_536, "too many report entries");
            (Files::Zip(RefCell::new(zip)), String::from("index.html"))
        } else {
            ensure!(
                target.extension().is_some_and(
                    |s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm")
                ),
                "expected an HTML report"
            );
            let name = target
                .file_name()
                .and_then(|s| s.to_str())
                .context("invalid report filename")?;
            (
                Files::Directory(target.parent().unwrap().to_owned()),
                name.to_owned(),
            )
        };
        let index = files
            .read(&index)?
            .context("report is missing index.html")?
            .into();
        self.window.port.get_or_insert(9323);
        self.window
            .serve(&Report {
                files,
                index,
                trace: RefCell::new(None),
            })
            .await
    }
}
