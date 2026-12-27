//! Remote CDP sessions cannot open a path on the controlling computer.
//! Hold the partially built Files in the same isolated world as the input.
//! Group release discards them on navigation, error or cancellation. The
//! document receives a single FileList only after every transfer succeeds.
use super::{Page, actions::text, locator::Group};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{path::Path, time::UNIX_EPOCH};
use tokio::io::AsyncReadExt;

impl Page<'_> {
    pub(super) async fn remote_files(
        &self,
        world: i64,
        group: &Group<'_, '_>,
        paths: &[Value],
    ) -> Result<Value> {
        let transfer = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world, "objectGroup":group.name,
                    "functionDeclaration":"()=>({files:[],parts:[]})"
                }),
            )
            .await?;
        let id = text(&transfer["result"], "objectId")?;
        let mut buffer = vec![0; 384 << 10];
        let mut remaining = 64u64 << 20;
        for path in paths {
            let path = Path::new(path.as_str().context("expected a file path")?);
            ensure!(
                tokio::fs::metadata(path).await?.is_file(),
                "remote CDP uploads require individual files"
            );
            let mut input = tokio::fs::File::open(path).await?;
            let info = input.metadata().await?;
            ensure!(
                info.is_file() && info.len() <= remaining,
                "upload exceeds 64 MiB"
            );
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("invalid file name")?;
            let modified = info
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            loop {
                let n = input.read(&mut buffer).await?;
                if n == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(n as u64)
                    .context("upload exceeds 64 MiB")?;
                // Keep one bounded message in flight. A disconnected
                // browser can never leave a background file reader running.
                super::value(self.call("Runtime.callFunctionOn",json!({
                    "objectId":id,"returnByValue":true,
                    "functionDeclaration":"function(s){const b=atob(s), a=new Uint8Array(b.length);for(let i=0;i<b.length;i++)a[i]=b.charCodeAt(i);this.parts.push(a)}",
                    "arguments":[{"value":STANDARD.encode(&buffer[..n])}]
                })).await?)?;
            }
            super::value(self.call("Runtime.callFunctionOn",json!({
                "objectId":id,"returnByValue":true,
                "functionDeclaration":"function(name,options){this.files.push(new File(this.parts,name,options));this.parts=[]}",
                "arguments":[{"value":name},{"value":{"type":file_content_type(path),"lastModified":modified}}]
            })).await?)?;
        }
        Ok(json!({"objectId":id}))
    }
}

/// Infer a response or upload content type from the original filename.
/// Unknown extensions describe opaque bytes, even when the host can
/// display them as text.
pub fn file_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "pdf" => "application/pdf",
        "gz" => "application/gzip",
        "zip" => "application/zip",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "vtt" => "text/vtt",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}
