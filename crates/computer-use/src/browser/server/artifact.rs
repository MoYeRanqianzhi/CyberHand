//! Artifact channels only grant access to files created by this browser.
//! The peer can request bytes, but never choose a path on the server.
use super::channel::{Channel, Command, Object, Outcome, Scope, reference};
use crate::browser::actions::text;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::{fs::File, io::AsyncReadExt, sync::Mutex};

pub(super) type Streams = HashMap<String, Arc<Mutex<File>>>;

impl Channel {
    pub(super) fn publish_download(
        &mut self,
        page: &str,
        context: &str,
        scope: &Scope,
        data: &Value,
    ) -> Result<()> {
        // The page may close before a consumer starts reading. The
        // context retains the native directory and owns the artifact.
        let id = text(data, "id")?;
        let artifact = self.create(
            context,
            "Artifact",
            scope,
            json!({"absolutePath":""}),
            json!({"download":id}),
        );
        self.emit(page,"download",json!({"url":data["url"],"suggestedFilename":data["suggestedFilename"],"artifact":reference(&artifact)}));
        Ok(())
    }

    pub(super) fn artifact_command(&self, object: &Object, method: &str) -> Result<Command> {
        let browser = self.browser.view();
        let scope = object.scope.clone();
        let id = text(&object.data, "download")?.to_owned();
        let action = method.to_owned();
        Ok(Command::Work(Box::pin(async move {
            let context = browser
                .contexts
                .get(&scope.context)
                .context("download context closed")?;
            let downloads = browser.transfers(&scope.tab, context)?;
            match action.as_str() {
                "stream" | "saveAsStream" => {
                    return Ok(Outcome::Stream(downloads.file(&id).await?));
                }
                "failure" => {
                    let item = downloads.transfer(&id, true).await?;
                    if item.state != "completed" {
                        return Ok(Outcome::Value(json!({"error":item.state})));
                    }
                }
                "delete" => downloads.delete(&id).await?,
                "cancel" => downloads.cancel(&id).await?,
                "saveAs" | "pathAfterFinished" => bail!("remote artifacts require a stream"),
                _ => bail!("unsupported artifact operation"),
            }
            Ok(Outcome::Value(json!({})))
        })))
    }

    pub(super) fn publish_stream(
        &mut self,
        parent: &str,
        scope: &Scope,
        file: std::fs::File,
    ) -> Result<Value> {
        ensure!(self.streams.len() < 128, "too many open artifact streams");
        let key = self.create(parent, "Stream", scope, json!({}), Value::Null);
        self.streams
            .insert(key.clone(), Arc::new(Mutex::new(File::from_std(file))));
        Ok(json!({"stream":reference(&key)}))
    }

    pub(super) fn stream_command(
        &mut self,
        guid: &str,
        method: &str,
        p: &Value,
    ) -> Result<Command> {
        if method == "close" {
            self.dispose(guid);
            return Ok(Command::Reply(json!({})));
        }
        ensure!(method == "read", "unsupported stream operation");
        let source = self.streams.get(guid).context("stream closed")?.clone();
        let size = p
            .get("size")
            .map(|s| s.as_u64().context("expected a byte count"))
            .transpose()?
            .unwrap_or(256 << 10)
            .min(256 << 10);
        ensure!(size > 0, "expected a positive byte count");
        // Serialize reads of a single cursor. A slow reader never holds
        // the channel loop or an unrelated independent cursor.
        Ok(Command::operation(Box::pin(async move {
            let mut file = source.lock().await;
            let mut bytes = vec![0; size as usize];
            let count = file.read(&mut bytes).await?;
            Ok(json!({"binary":STANDARD.encode(&bytes[..count])}))
        })))
    }
}
