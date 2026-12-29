//! Browser contexts can close before a test fails. Keep their ZIPs in
//! private files until teardown, then add one test timeline to the primary
//! trace. Even an assertion-only test can produce a self-contained trace.
use super::{
    blob::{RESOURCE_LIMIT, TOTAL_LIMIT},
    report,
    worker::unexpected,
};
use crate::{agent::files, config::FileAccess};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Default)]
pub(super) struct Traces {
    enabled: bool,
    always: bool,
    skip_attachments: bool,
    archives: Vec<(NamedTempFile, PathBuf)>,
    size: u64,
}

impl Traces {
    pub fn configure(&mut self, p: &Value) {
        self.enabled = true;
        self.always |= p["always"] == true;
        self.skip_attachments |= p["attachments"] == false;
    }

    pub fn stage(
        &mut self,
        root: &Path,
        output: &Path,
        prefix: &Value,
        bytes: Vec<u8>,
    ) -> Result<()> {
        ensure!(
            self.enabled && self.archives.len() < 64,
            "unexpected or excessive trace archives"
        );
        ensure!(
            bytes.len() as u64 <= TOTAL_LIMIT - self.size,
            "deferred traces exceed 1 GiB"
        );
        let prefix = prefix.as_str().context("missing trace prefix")?;
        ensure!(
            prefix.len() <= 48
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid trace prefix"
        );
        let path = report::destination(root, &output.join(format!("{prefix}trace.zip")))?;
        let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(&bytes)?;
        self.size += bytes.len() as u64;
        self.archives.push((file, path));
        Ok(())
    }

    pub fn publish(
        mut self,
        root: &Path,
        output: &Path,
        files: &[Value],
        row: &mut Value,
        title: &str,
    ) -> Result<()> {
        if !self.enabled || !self.always && !unexpected(row) {
            return Ok(());
        }
        // Prefer the default context, even if another context was closed
        // first. Only this archive pays for copies of test attachments.
        if self.archives.is_empty() {
            let path = report::destination(root, &output.join("trace.zip"))?;
            self.archives
                .push((NamedTempFile::new_in(path.parent().unwrap())?, path));
        } else if let Some(i) = self
            .archives
            .iter()
            .position(|(_, path)| path.ends_with("trace.zip"))
        {
            self.archives.swap(0, i);
        }
        let primary = &mut self.archives[0].0;
        let mut zip = if primary.as_file().metadata()?.len() == 0 {
            ZipWriter::new(&mut *primary)
        } else {
            ZipWriter::new_append(&mut *primary)?
        };
        let mut resources = BTreeMap::new();
        if !self.skip_attachments {
            // Only descriptors issued by Rust are eligible. The test can
            // edit its JS attachment list, but it cannot nominate a path
            // from that list for inclusion in a trace.
            for item in files.iter().filter(|f| f["name"] != "trace") {
                let path = item["path"].as_str().context("missing attachment path")?;
                let (_, file) = files::browser_input(root, FileAccess::Workspace, path)?;
                let length = file.metadata()?.len();
                ensure!(
                    length <= RESOURCE_LIMIT && length <= TOTAL_LIMIT - self.size,
                    "trace attachments exceed size limit"
                );
                self.size += length;
                let name = format!("attachments/{}", uuid::Uuid::new_v4().simple());
                zip.start_file(
                    &name,
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )?;
                ensure!(
                    std::io::copy(&mut file.take(length + 1), &mut zip)? == length,
                    "trace attachment changed"
                );
                resources.insert(
                    path,
                    json!({"name":item["name"],"contentType":item["contentType"],"file":name}),
                );
            }
        }
        zip.start_file(
            "test.trace",
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        timeline(&mut zip, row, title, resources)?;
        zip.finish()?;
        ensure!(
            primary.as_file().metadata()?.len() <= TOTAL_LIMIT,
            "trace exceeds 1 GiB"
        );
        let list = row["attachments"]
            .as_array_mut()
            .context("invalid test attachments")?;
        for (file, path) in self.archives {
            file.persist_noclobber(&path)?;
            list.push(json!({"name":"trace","contentType":"application/zip","path":path}));
        }
        Ok(())
    }
}

// Each log has its own clock. Its wall-time anchor aligns the renderer
// and runner even when fixtures ran before the browser was launched.
fn timeline(
    out: &mut impl Write,
    row: &Value,
    title: &str,
    mut resources: BTreeMap<&str, Value>,
) -> Result<()> {
    let start = row["startTime"].as_u64().unwrap_or_default();
    let end = row["duration"].as_u64().unwrap_or_default();
    let mut event = |data: Value| -> Result<()> {
        serde_json::to_writer(&mut *out, &data)?;
        out.write_all(b"\n")?;
        Ok(())
    };
    event(
        json!({"type":"context-options","version":9,"origin":"testRunner","browserName":"",
        "options":{},"platform":std::env::consts::OS,"sdkLanguage":"javascript","title":title,
        "wallTime":start,"monotonicTime":0}),
    )?;
    event(
        json!({"type":"before","callId":"test@case","class":"Test","method":"test",
        "title":title,"params":{},"startTime":0}),
    )?;
    for step in row["steps"].as_array().into_iter().flatten() {
        let time = step["startTime"]
            .as_u64()
            .unwrap_or(start)
            .saturating_sub(start);
        let id = format!("test@{}", step["id"].as_str().unwrap_or_default());
        let parent = step["parentStepId"].as_str().unwrap_or("case");
        let mut before = json!({"type":"before","callId":id,"parentId":format!("test@{parent}"),
            "startTime":time,"class":"Test","title":step["title"],"method":step["category"],"params":{}});
        for key in ["params", "subtitle", "group"] {
            if let Some(value) = step.get(key) {
                before[key] = value.clone()
            }
        }
        if step["location"].is_object() {
            before["stack"] = json!([step["location"]])
        }
        event(before)?;
        let attachments = step["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| resources.remove(item["path"].as_str()?))
            .collect::<Vec<_>>();
        let mut after = json!({"type":"after","callId":id,
            "endTime":time.saturating_add(step["duration"].as_u64().unwrap_or_default()),
            "attachments":attachments,"annotations":step["annotations"]});
        if let Some(error) = step.get("error") {
            after["error"] = error.clone()
        }
        event(after)?;
    }
    for kind in ["stdout", "stderr"] {
        for entry in row[kind].as_array().into_iter().flatten() {
            event(json!({"type":kind,"timestamp":end,"text":entry["text"]}))?;
        }
    }
    let mut after = json!({"type":"after","callId":"test@case","endTime":end,
        "attachments":resources.into_values().collect::<Vec<_>>()});
    if let Some(error) = row["errors"].get(0) {
        after["error"] = error.clone()
    }
    event(after)
}
