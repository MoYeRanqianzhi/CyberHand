//! Offline trace queries share one model with the local viewer. Filtering
//! never renumbers rows. Ordinary commands return compact JSON and the
//! explicit --json form exposes the corresponding array without a wrapper.
mod model;
mod show;
mod snapshot;
mod source;
pub(super) use show::{Show, Viewer};

use super::viewer::Selection;
use crate::browser::Controller;
use anyhow::{Context, Result, bail, ensure};
use model::{Model, content, failed, field, nth};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use source::Source;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct Args {
    /// Inspect this trace without changing the current selection.
    #[arg(long, global = true)]
    trace: Option<PathBuf>,
    /// Keep the selected trace private to this controller and workspace.
    #[arg(long, global = true)]
    controller: Option<String>,
    /// Emit unwrapped rows for list queries.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(clap::Subcommand)]
enum Command {
    /// Select a ZIP archive or a live .trace log.
    Open { file: PathBuf },
    /// Forget this controller's selection. The trace is untouched.
    Close,
    /// Report timing and diagnostic counts.
    Summary,
    /// List actions with stable, one-based ordinals.
    Actions {
        #[arg(long)]
        grep: Option<String>,
        #[arg(long)]
        errors_only: bool,
    },
    /// Inspect parameters, result, source location, log and phases.
    Action { action_id: String },
    /// Filter recorded network exchanges.
    Requests {
        #[arg(long)]
        grep: Option<String>,
        #[arg(long)]
        method: Option<String>,
        #[arg(long)]
        status: Option<i64>,
        #[arg(long)]
        failed: bool,
    },
    /// Show the recorded exchange, with text previews when available.
    Request { request_id: usize },
    /// Inspect browser messages or test output.
    Console {
        #[arg(long)]
        grep: Option<String>,
        #[arg(long)]
        errors_only: bool,
        #[arg(long)]
        warnings: bool,
        #[arg(long, conflicts_with = "stdio")]
        browser: bool,
        #[arg(long)]
        stdio: bool,
    },
    /// List action, page, console and test errors with source locations.
    Errors,
    /// Export a recorded image or the nearest screencast frame.
    Screenshot {
        action_id: String,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long,value_parser=["before","action","after"])]
        phase: Option<String>,
    },
    /// Inspect one recorded DOM, optionally serving it or running a browser query.
    Snapshot(snapshot::Args),
    /// List recorded attachments without reading their binary bodies.
    Attachments,
    /// Save a single attachment to a new file.
    Attachment {
        attachment_id: usize,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Install the bundled CLI guide, including offline trace commands.
    InstallSkill,
}

fn regex(pattern: Option<&str>) -> Result<Option<Regex>> {
    pattern
        .map(|pattern| {
            RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(2 << 20)
                .build()
                .context("invalid trace filter")
        })
        .transpose()
}

fn save(output: Option<PathBuf>, ext: &str, bytes: &[u8]) -> Result<Value> {
    // Even an attachment's display name can contain absolute paths or
    // shell syntax. Generate the default name independently of the data.
    let path = output.unwrap_or_else(|| {
        Path::new(".playwright-cli").join(format!("trace-{}.{ext}", Uuid::new_v4().simple()))
    });
    let dest = std::path::absolute(path)?;
    let dir = dest.parent().context("missing output directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist_noclobber(&dest)?;
    Ok(json!({"path":dest,"bytes":bytes.len()}))
}

const PHASES: [&str; 3] = ["before", "action", "after"];
fn matches_action(row: &Value, action: &Value) -> bool {
    row["scope"] == action["scope"] && row["callId"] == action["callId"]
}
fn phases<'a>(source: &'a [Value], action: &Value, phase: Option<&str>) -> Vec<&'a Value> {
    let mut rows = source
        .iter()
        .filter(|v| matches_action(v, action) && phase.is_none_or(|p| v["phase"] == p))
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| {
        (
            !row["isMainFrame"].as_bool().unwrap_or(true),
            PHASES.iter().position(|p| row["phase"] == *p).unwrap_or(3),
        )
    });
    rows
}
impl Model {
    fn image(&self, action: &Value, phase: Option<&str>) -> Result<&Value> {
        if let Some(image) = phases(&self.images, action, phase).first() {
            return Ok(image);
        }
        let frames = phases(&self.frames, action, phase);
        let frame = frames.first().copied();
        let page = frame
            .and_then(|r| r["pageId"].as_str())
            .or_else(|| action["pageId"].as_str());
        let stamp = frame
            .and_then(|r| r["timestamp"].as_f64())
            .or_else(|| {
                if phase == Some("after") {
                    action["endTime"].as_f64()
                } else {
                    action["startTime"].as_f64()
                }
            })
            .unwrap_or_default();
        let candidates = self.images.iter().filter(|r| {
            r["scope"] == action["scope"]
                && r["type"] == "screencast-frame"
                && page.is_none_or(|id| r["pageId"] == id)
        });
        if page.is_none() {
            let mut all = candidates.clone();
            if let Some(first) = all.next() {
                ensure!(
                    all.all(|r| r["pageId"] == first["pageId"]),
                    "no unambiguous page for this action"
                );
            }
        }
        candidates
            .min_by(|a, b| {
                let distance = |v: &Value| (v["timestamp"].as_f64().unwrap_or(0.) - stamp).abs();
                distance(a).total_cmp(&distance(b))
            })
            .context("no screenshot recorded for this action")
    }
    fn attachments(&self) -> Vec<Value> {
        self.attachments.iter().map(|row|json!({"ordinal":row["ordinal"],"actionOrdinal":row["actionOrdinal"],"name":row["name"],"contentType":row["contentType"]})).collect()
    }
    fn network(&self) -> impl Iterator<Item = Value> + '_ {
        self.requests.iter().enumerate().map(|(i,row)|json!({"ordinal":i+1,"method":row["request"]["method"],"url":row["request"]["url"],"status":row["response"]["status"],
            "duration":row["time"],"failure":row["response"]["_failureText"],"failed":failed(row),"startTime":row["_monotonicTime"]}))
    }
    fn detail(&self, action: &Value) -> Value {
        let mut data = action.clone();
        data["phases"] = json!(
            PHASES
                .into_iter()
                .filter(|p| self
                    .frames
                    .iter()
                    .any(|f| matches_action(f, action) && f["phase"] == *p))
                .collect::<Vec<_>>()
        );
        data["attachments"] = Value::Array(
            self.attachments()
                .into_iter()
                .filter(|a| a["actionOrdinal"] == action["ordinal"])
                .collect(),
        );
        data["timing"] = self.brief(action);
        data
    }
}
fn request(source: &mut Source, row: &Value) -> Value {
    let mut data = row.clone();
    for (section, key) in [("request", "postData"), ("response", "content")] {
        let body = &row[section][key];
        if let Ok(bytes) = content(source, body) {
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min(8192)]);
            if !text.contains('\0') {
                data[section][key]["preview"] = json!(text);
                data[section][key]["truncated"] = json!(bytes.len() > 8192);
            }
        }
    }
    data
}
impl Args {
    pub(super) async fn execute(self, home: PathBuf) -> Result<Value> {
        let owner = Controller::cli(self.controller.as_deref())?;
        let selection = Selection::new(&home, &owner, "traces")?;
        match self.command {
            Command::InstallSkill => {
                return crate::browser::install::workspace(&json!({"skills":"agents"}));
            }
            Command::Open { file } => {
                ensure!(self.trace.is_none(), "choose open or --trace");
                let path = file.canonicalize().context("cannot open trace")?;
                let model = Model::load(&mut Source::local(&path)?)?;
                selection.save(Some(&path))?;
                return Ok(json!({"file":path,"summary":model.summary()}));
            }
            Command::Close => {
                ensure!(
                    self.trace.is_none(),
                    "close applies to the current selection"
                );
                selection.save(None)?;
                return Ok(json!({"closed":true}));
            }
            _ => {}
        }
        let path = if let Some(file) = self.trace {
            file
        } else {
            selection
                .read()?
                .context("no active trace. Use ch trace open <file> or --trace <file>")?
        };
        let mut source = Source::local(&path)?;
        let model = Model::load(&mut source)?;
        let list = |name: &str, rows: Vec<Value>| {
            if self.json {
                Value::Array(rows)
            } else {
                json!({"count":rows.len(),(name):rows})
            }
        };
        Ok(match self.command {
            Command::Summary => model.summary(),
            Command::Snapshot(args) => Box::pin(args.execute(&model, &mut source)).await?,
            Command::Actions { grep, errors_only } => {
                let re = regex(grep.as_deref())?;
                list(
                    "actions",
                    model
                        .actions
                        .iter()
                        .filter(|a| {
                            (!errors_only || !a["error"].is_null())
                                && re.as_ref().is_none_or(|r| r.is_match(field(a, "title")))
                        })
                        .map(|a| model.brief(a))
                        .collect(),
                )
            }
            Command::Action { action_id } => model.detail(model.action(&action_id)?),
            Command::Requests {
                grep,
                method,
                status,
                failed,
            } => {
                let re = regex(grep.as_deref())?;
                list(
                    "requests",
                    model
                        .network()
                        .filter(|row| {
                            (!failed || row["failed"] == true)
                                && status.is_none_or(|s| row["status"] == s)
                                && method
                                    .as_ref()
                                    .is_none_or(|m| field(row, "method").eq_ignore_ascii_case(m))
                                && re.as_ref().is_none_or(|r| r.is_match(field(row, "url")))
                        })
                        .collect(),
                )
            }
            Command::Request { request_id } => {
                request(&mut source, nth(&model.requests, request_id)?)
            }
            Command::Console {
                grep,
                errors_only,
                warnings,
                browser,
                stdio,
            } => {
                let re = regex(grep.as_deref())?;
                list(
                    "console",
                    model
                        .console
                        .into_iter()
                        .filter(|row| {
                            (!errors_only || row["level"] == "error")
                                && (!warnings
                                    || matches!(field(row, "level"), "error" | "warning" | "warn"))
                                && (!browser || row["type"] == "browser")
                                && (!stdio || row["type"] != "browser")
                                && re.as_ref().is_none_or(|r| r.is_match(field(row, "text")))
                        })
                        .collect(),
                )
            }
            Command::Errors => list("errors", model.errors),
            Command::Attachments => list("attachments", model.attachments()),
            Command::Attachment {
                attachment_id,
                output,
            } => {
                let row = nth(&model.attachments, attachment_id)?;
                save(output, "bin", &content(&mut source, row)?)?
            }
            Command::Screenshot {
                action_id,
                output,
                phase,
            } => {
                let image = model.image(model.action(&action_id)?, phase.as_deref())?;
                let bytes = content(&mut source, image)?;
                let ext = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    "png"
                } else if bytes.starts_with(b"\xff\xd8\xff") {
                    "jpg"
                } else {
                    bail!("invalid screenshot")
                };
                save(output, ext, &bytes)?
            }
            Command::Open { .. } | Command::Close | Command::InstallSkill => unreachable!(),
        })
    }
}
