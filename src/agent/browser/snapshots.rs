//! File snapshots use the host's normal workspace policy. A name selects
//! a baseline, never a command or an arbitrary output directory. Opening a
//! baseline and publishing a new one are separate, exclusive operations.
use super::{Engine as _, FileAccess, Path, PathBuf, Read, STANDARD, Value, files, json};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::browser::{PixelTolerance, ScreenshotComparator};
use std::{
    io::{ErrorKind, Write},
    path::Component,
};

const MAX_BYTES: usize = 12 << 20;

// Only the Rust test runner can grant replacement. Untrusted arguments
// may narrow the policy to read-only, never elevate a run script.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    serde::Serialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SnapshotUpdate {
    #[default]
    Default,
    None,
    Missing,
    Changed,
    All,
}

pub(crate) async fn snapshot(root: Option<&Path>, access: FileAccess, p: Value) -> Result<Value> {
    check(root, access, p, SnapshotUpdate::Default, None).await
}

pub(crate) async fn test_snapshot(
    root: &Path,
    output: &Path,
    p: Value,
    update: SnapshotUpdate,
) -> Result<Value> {
    check(
        Some(root),
        FileAccess::Workspace,
        p,
        update,
        Some(output.to_owned()),
    )
    .await
}

async fn check(
    root: Option<&Path>,
    access: FileAccess,
    p: Value,
    update: SnapshotUpdate,
    output: Option<PathBuf>,
) -> Result<Value> {
    let update = if p["update"] == "none" {
        SnapshotUpdate::None
    } else {
        update
    };
    ensure!(p.get("_site").is_some(), "snapshots require a script");
    let dir = root
        .context("snapshot files require --browser-root")?
        .to_owned();
    // Image decoding and compression cannot occupy the async thread
    // responsible for stopping the workflow and dispatching input.
    let check = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut staged = vec![];
        let result = compare(&dir, access, &p, &mut staged, update, output.as_deref())?;
        Ok((result, staged))
    });
    let (result, staged) = check.await??;
    // A blocking decoder can finish after its client has disconnected.
    // Only the still-live request may publish a prepared file. Dropping
    // the receiver instead drops all private temporary files.
    for Pending {
        file,
        path,
        expected,
    } in staged
    {
        if let Some(expected) = expected {
            // Two workers can select the same explicit name. Do not
            // replace another worker's newer bytes or a newly linked file.
            let mut bytes = Vec::new();
            files::regular(&path)?
                .take(expected.len() as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(bytes == expected, "snapshot changed during update");
            file.persist(path)?;
        } else {
            file.persist_noclobber(path)?;
        }
    }
    let mut row = json!({});
    row["result"] = result;
    Ok(row)
}

struct Pending {
    file: tempfile::NamedTempFile,
    path: PathBuf,
    expected: Option<Vec<u8>>,
}

type Staged = Vec<Pending>;

struct Baseline<'a> {
    root: &'a Path,
    access: FileAccess,
    name: &'a str,
    // Only the test runner can select a separate directory. All files
    // from one failed comparison share a key, even across soft assertions
    // against the same baseline, parallel workers and retries.
    output: Option<&'a Path>,
    group: Option<String>,
    staged: &'a mut Staged,
}

impl Baseline<'_> {
    fn open(&self) -> Result<Option<std::fs::File>> {
        let (_, file) = match files::browser_input(self.root, self.access, self.name) {
            Ok(input) => input,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        ensure!(
            file.metadata()?.len() <= MAX_BYTES as u64,
            "snapshot too large"
        );
        Ok(Some(file))
    }

    fn read(&self) -> Result<Option<Vec<u8>>> {
        let Some(file) = self.open()? else {
            return Ok(None);
        };
        let mut bytes = vec![];
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_BYTES, "snapshot too large");
        Ok(Some(bytes))
    }

    fn create(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        // Resolve each parent before creating the next, including when
        // another worker races to create the same snapshot hierarchy.
        if let Some(parent) = Path::new(name).parent() {
            let mut path = PathBuf::new();
            for dir in parent.components() {
                path.push(dir);
                files::browser_directory(
                    self.root,
                    self.access,
                    path.to_str().context("invalid snapshot directory")?,
                )?;
            }
        }
        let dest = files::browser_output(self.root, self.access, name)?;
        self.stage(dest, bytes, None)
    }

    fn stage(&mut self, dest: PathBuf, bytes: &[u8], expected: Option<Vec<u8>>) -> Result<()> {
        let mut pending =
            tempfile::NamedTempFile::new_in(dest.parent().context("missing snapshot directory")?)?;
        pending.write_all(bytes)?;
        pending.flush()?;
        self.staged.push(Pending {
            file: pending,
            path: dest,
            expected,
        });
        Ok(())
    }

    fn artifact(&mut self, kind: &str, bytes: &[u8]) -> Result<String> {
        let base = Path::new(self.name);
        let stem = base
            .file_stem()
            .and_then(|s| s.to_str())
            .context("invalid snapshot file name")?;
        let suffix = if kind == "diff" {
            ".png".to_owned()
        } else {
            base.extension()
                .and_then(|s| s.to_str())
                .map_or_else(String::new, |ext| format!(".{ext}"))
        };
        // Diagnostics never overwrite a prior failure or a baseline,
        // even when parallel cases have been given the same name.
        let id = self
            .group
            .get_or_insert_with(|| uuid::Uuid::new_v4().simple().to_string());
        let file = format!("{stem}-{}-{kind}{suffix}", &id[..12]);
        let name = match self.output {
            Some(output) => output.join(file),
            None => base.with_file_name(file),
        };
        let name = name.to_str().context("invalid snapshot path")?;
        self.create(name, bytes)?;
        Ok(name.into())
    }
}

fn compare(
    root: &Path,
    access: FileAccess,
    p: &Value,
    staged: &mut Staged,
    update: SnapshotUpdate,
    output: Option<&Path>,
) -> Result<Value> {
    let name = files::string(p, "name")?;
    let path = Path::new(name);
    ensure!(
        path.file_name().is_some()
            && !name.ends_with(['/', '\\'])
            && path.components().count() <= 32
            && path
                .components()
                .all(|item| matches!(item, Component::Normal(_) | Component::CurDir)),
        "expected a relative snapshot name within the workspace"
    );
    let mut base = Baseline {
        root,
        access,
        name,
        output,
        group: None,
        staged,
    };
    let kind = files::string(p, "kind")?;
    let aria = kind == "aria";
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let image = matches!(ext.as_str(), "png" | "webp" | "jpeg" | "jpg")
        && matches!(kind, "bytes" | "screenshot");
    if kind == "screenshot" {
        ensure!(
            matches!(ext.as_str(), "png" | "webp"),
            "expected a .png or .webp screenshot name"
        );
        if p["read"] == true {
            // Expose existence only. A new baseline still needs a
            // fresh comparison and exclusive publication after capture.
            return Ok(json!({"missing":base.open()?.is_none()}));
        }
    }
    if aria {
        ensure!(
            name.ends_with(".aria.yml"),
            "expected a .aria.yml snapshot name"
        );
        if p["read"] == true {
            return match base.read()? {
                Some(bytes) => {
                    ensure!(bytes.len() <= 4 << 20, "ARIA template exceeds 4 MiB");
                    Ok(
                        json!({"template":String::from_utf8(bytes)?,"regenerate":update==SnapshotUpdate::All && p["negated"]!=true}),
                    )
                }
                None => Ok(json!({"missing":true})),
            };
        }
    }
    let tolerance: PixelTolerance =
        serde_json::from_value(p.get("tolerance").cloned().unwrap_or_else(|| json!({})))?;
    tolerance.validate()?;
    let comparator: ScreenshotComparator = serde_json::from_value(
        p.get("comparator")
            .cloned()
            .unwrap_or_else(|| json!("pixelmatch")),
    )?;
    let actual = match kind {
        "bytes" | "screenshot" => {
            STANDARD.decode(p["base64"].as_str().context("expected base64 bytes")?)?
        }
        "text" | "aria" => p["text"]
            .as_str()
            .context("expected snapshot text")?
            .as_bytes()
            .to_vec(),
        _ => bail!("invalid snapshot type"),
    };
    ensure!(actual.len() <= MAX_BYTES, "snapshot exceeds 12 MiB");
    let final_attempt = p["final"] == true || kind != "screenshot";
    let negate = p["negated"] == true;
    if kind == "screenshot" && !negate {
        // Unstable captures are evidence against each other. In
        // particular they must never become a new baseline, even when
        // this was the first run and the deadline allowed only one shot.
        let previous = p["previous"]
            .as_str()
            .map(|s| STANDARD.decode(s))
            .transpose()?;
        let delta = previous
            .as_ref()
            .map(|bytes| tolerance.compare_with(comparator, bytes, &actual, final_attempt))
            .transpose()?;
        if p["unstable"] == true || delta.as_ref().is_some_and(|d| !d.matches) {
            let mut result = json!({"stable":false});
            if final_attempt {
                result["actual"] = json!(base.artifact("actual", &actual)?);
                if let Some(bytes) = previous {
                    result["previous"] = json!(base.artifact("previous", &bytes)?);
                }
                if let Some(diff) = delta.and_then(|d| d.png) {
                    result["diff"] = json!(base.artifact("diff", &diff)?);
                }
            }
            return Ok(result);
        }
    }
    let Some(expected) = base.read()? else {
        ensure!(
            !negate,
            "missing baseline for a negated snapshot assertion: {name}"
        );
        if kind == "screenshot" && p["probe"] == true {
            return Ok(json!({"missing":true}));
        }
        if image {
            tolerance.compare_with(comparator, &actual, &actual, false)?;
        }
        let create = update != SnapshotUpdate::None;
        if create {
            base.create(name, &actual)?;
        }
        let updated = create && update != SnapshotUpdate::Default;
        let mut row = json!({"missing":true,"created":create,
            "updated":updated,"review":create && !updated});
        if output.is_some() && image && !updated {
            row["actual"] = json!(base.artifact("actual", &actual)?);
        }
        return Ok(row);
    };
    let mut result = json!({"stable":true});
    let mut diff = None;
    // All uses byte identity even for perceptually equal images.
    // Changed uses the configured comparator. Neither mode accepts an
    // unstable frame or replaces a baseline in a negated assertion.
    let pass = if update == SnapshotUpdate::All && !negate {
        if image {
            tolerance.compare_with(comparator, &actual, &actual, false)?;
        }
        actual == expected
    } else if image {
        let summary =
            tolerance.compare_with(comparator, &expected, &actual, final_attempt && !negate)?;
        result["pixels"] = json!(summary.pixels);
        result["ratio"] = json!(summary.ratio);
        result["expectedSize"] = json!(summary.expected);
        result["actualSize"] = json!(summary.actual);
        diff = summary.png;
        summary.matches
    } else if aria {
        // The script has already compared the parsed template against
        // the live accessibility tree. Do not reinterpret its regular
        // expressions as literal YAML when saving failure diagnostics.
        false
    } else {
        result["expectedBytes"] = json!(expected.len());
        result["actualBytes"] = json!(actual.len());
        if actual != expected {
            result["offset"] = json!(
                actual
                    .iter()
                    .zip(&expected)
                    .take_while(|(a, b)| a == b)
                    .count()
            );
        }
        actual == expected
    };
    result["pass"] = json!(pass);
    if !negate
        && !pass
        && p["probe"] != true
        && matches!(update, SnapshotUpdate::Changed | SnapshotUpdate::All)
    {
        let (dest, _) = files::browser_input(root, access, name)?;
        base.stage(dest, &actual, Some(expected))?;
        result["updated"] = json!(true);
        result["pass"] = json!(true);
        return Ok(result);
    }
    if final_attempt && (!pass && aria || pass == negate) {
        // Copy only a decoded image that participated in a comparison.
        // A report must describe those exact pixels even if the baseline
        // is replaced before the reporter or trace writer runs.
        if image && output.is_some() && !negate {
            result["expected"] = json!(base.artifact("expected", &expected)?);
        }
        result["actual"] = json!(base.artifact("actual", &actual)?);
        if let Some(diff) = diff {
            result["diff"] = json!(base.artifact("diff", &diff)?);
        }
    }
    Ok(result)
}
