//! A stdio MCP server is started only when its catalog is requested. Keep
//! one initialized connection per server and discard it on timeout or error.
//! Remote names remain scoped to the configured server. The executable
//! runs with the user's permissions, independently of the shell tool.
use super::{
    Output,
    files::{Media, string},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::{McpServer, Modality};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
    rc::Rc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    task::JoinSet,
    time::timeout,
};

/// The main request and its children share one retirement queue. A caller
/// may destroy its Tokio runtime as soon as the request returns, so do not
/// leave cancellation notifications in detached tasks at that boundary.
#[derive(Clone, Default)]
pub(super) struct Retirement(Rc<RefCell<JoinSet<()>>>);

impl Retirement {
    pub(super) async fn drain(&self) {
        let mut tasks = self.0.take();
        while tasks.join_next().await.is_some() {}
    }
}

pub(super) struct Connection {
    process: Option<Child>,
    retirement: Retirement,
    output: BufReader<ChildStdout>,
    next: u64,
    in_flight: Option<u64>,
    stateless: bool,
    names: BTreeSet<String>,
}

const STATELESS: &str = "2026-07-28";
const MAX_MEDIA: usize = 32 << 20;
const MAX_TEXT: usize = 1 << 20;

impl Drop for Connection {
    fn drop(&mut self) {
        // An interrupted call may have changed external state. Signal only
        // the precise request that was still pending and retire the pipe.
        // The child retains kill_on_drop if the runtime goes away first.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Some(mut child) = self.process.take() else {
            return;
        };
        let pending = self.in_flight.filter(|_| !self.stateless);
        let mut tasks = self.retirement.0.borrow_mut();
        while tasks.try_join_next().is_some() {}
        tasks.spawn_on(
            async move {
                let _ = timeout(Duration::from_millis(250), async {
                    if let (Some(id), Some(mut input)) = (pending, child.stdin.take()) {
                        let message = json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                        "params":{"requestId":id,"reason":"Agent operation cancelled"}});
                        let _ = input.write_all(format!("{message}\n").as_bytes()).await;
                    }
                    let _ = child.wait().await;
                })
                .await;
            },
            &runtime,
        );
    }
}

fn client_info() -> Value {
    json!({"name":"cyberhand","version":env!("CARGO_PKG_VERSION")})
}

/// A tool's content is for the model, while MCP metadata belongs to the
/// client. Extract media once, preserving the order of blocks in the receipt.
/// In particular, a remote audio block never becomes a spoken instruction.
fn tool_output(mut result: Value) -> Result<Output> {
    let fields = result.as_object_mut().context("invalid MCP tool result")?;
    fields.retain(|key, _| matches!(key.as_str(), "isError" | "content" | "structuredContent"));
    let failed = fields
        .get("isError")
        .map(|value| value.as_bool().context("invalid MCP error flag"))
        .transpose()?
        .unwrap_or(false);
    let blocks = fields
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .context("missing MCP tool content")?;
    let mut media = Vec::new();
    let mut remaining = MAX_MEDIA;
    for block in blocks {
        let fields = block.as_object_mut().context("invalid MCP content block")?;
        fields.remove("_meta");
        let kind = match fields.get("type").and_then(Value::as_str) {
            Some("image") => Modality::Image,
            Some("audio") => Modality::Audio,
            Some("resource") => {
                // A generic blob may be an archive or executable. Never
                // infer a model input or pass encoded bytes as prompt text.
                let resource = fields
                    .get_mut("resource")
                    .and_then(Value::as_object_mut)
                    .context("invalid MCP resource")?;
                resource.remove("_meta");
                if resource.remove("blob").is_some() {
                    resource.insert("omitted".into(), json!("Unsupported binary resource"));
                }
                continue;
            }
            Some("text" | "resource_link") => continue,
            _ => bail!("unsupported MCP content block"),
        };
        let encoded = fields.remove("data").context("missing MCP media")?;
        if failed {
            fields.insert("omitted".into(), json!("Tool reported an error"));
            continue;
        }
        ensure!(media.len() < 63, "too many MCP media items");
        let encoded = encoded.as_str().context("invalid MCP media")?;
        ensure!(
            encoded.len() <= remaining.div_ceil(3) * 4,
            "MCP media exceeds 32 MiB"
        );
        let data = STANDARD
            .decode(encoded)
            .context("invalid Base64 in MCP media")?;
        ensure!(
            !data.is_empty() && data.len() <= remaining,
            "invalid MCP media length"
        );
        remaining -= data.len();
        let mime = fields
            .get("mimeType")
            .and_then(Value::as_str)
            .filter(|mime| (1..=128).contains(&mime.len()))
            .context("invalid MCP media type")?
            .to_owned();
        fields.insert("bytes".into(), json!(data.len()));
        media.push(Media::Remote { kind, mime, data });
    }
    if failed {
        result["error"] = json!("MCP tool reported an error. Verify any effects before retrying.");
    }
    ensure!(
        result.to_string().len() <= MAX_TEXT,
        "MCP text exceeds 1 MiB"
    );
    Ok(Output {
        data: result,
        media,
    })
}

impl Connection {
    async fn start(program: &McpServer, cwd: &Path, retirement: &Retirement) -> Result<Self> {
        let mut cmd = Command::new(&program.command);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd
            .args(&program.args)
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut this = Self {
            retirement: retirement.clone(),
            output: BufReader::new(child.stdout.take().unwrap()),
            process: Some(child),
            next: 0,
            in_flight: None,
            stateless: false,
            names: BTreeSet::new(),
        };
        let result = this
            .request(
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":client_info()}),
            )
            .await?;
        if result.is_null() {
            // Only an explicit rejection of the handshake enables the
            // stateless protocol. A failed tool is never replayed.
            this.stateless = true;
            let discovery = this.request("server/discover", json!({})).await?;
            ensure!(
                discovery["supportedVersions"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|s| s == STATELESS))
                    && discovery["capabilities"]["tools"].is_object(),
                "MCP server did not negotiate stateless tools"
            );
            return Ok(this);
        }
        ensure!(
            matches!(
                result["protocolVersion"].as_str(),
                Some("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05")
            ) && result["capabilities"]["tools"].is_object(),
            "MCP server did not negotiate tools"
        );
        this.write(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        Ok(this)
    }

    async fn write(&mut self, message: Value) -> Result<()> {
        let mut data = serde_json::to_vec(&message)?;
        data.push(b'\n');
        self.process
            .as_mut()
            .unwrap()
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&data)
            .await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, mut params: Value) -> Result<Value> {
        self.next += 1;
        if self.stateless {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":STATELESS,
                "io.modelcontextprotocol/clientInfo":client_info(),
                "io.modelcontextprotocol/clientCapabilities":{}
            });
        }
        self.write(json!({"jsonrpc":"2.0","method":method,"id":self.next,"params":params}))
            .await?;
        if method != "initialize" {
            self.in_flight = Some(self.next);
        }
        // Size is a ceiling, not a reservation. Only a tool result can
        // contain 32 MiB of Base64-encoded media in addition to its text.
        let mut budget = if method == "tools/call" {
            MAX_MEDIA.div_ceil(3) * 4 + MAX_TEXT
        } else {
            MAX_TEXT
        };
        for _ in 0..128 {
            let mut line = Vec::new();
            (&mut self.output)
                .take(budget as u64)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.last() == Some(&b'\n'),
                "closed or oversized MCP message"
            );
            budget -= line.len();
            let mut msg: Value = serde_json::from_slice(&line)?;
            drop(line);
            ensure!(msg["jsonrpc"] == "2.0", "invalid MCP envelope");
            if msg["method"].is_string() {
                if msg["method"] == "notifications/tools/list_changed" {
                    self.names.clear();
                }
                if !msg["id"].is_null() {
                    let mut reply = json!({"jsonrpc":"2.0","id":msg["id"]});
                    if msg["method"] == "ping" {
                        reply["result"] = json!({});
                    } else {
                        reply["error"] = json!({"code":-32601,"message":"Unsupported method"});
                    }
                    self.write(reply).await?;
                }
                continue;
            }
            ensure!(msg["id"] == self.next, "unexpected MCP response ID");
            self.in_flight = None;
            if !msg["error"].is_null() {
                let code = msg["error"]["code"].as_i64().context("invalid MCP error")?;
                if method == "initialize" && matches!(code, -32601 | -32022) {
                    return Ok(Value::Null);
                }
                bail!("MCP {method} failed with code {code}");
            }
            ensure!(msg["result"].is_object(), "invalid MCP result");
            if self.stateless {
                ensure!(
                    msg["result"]["resultType"]
                        .as_str()
                        .is_none_or(|t| t == "complete"),
                    "MCP server requested an unsupported follow-up"
                );
            }
            return Ok(msg["result"].take());
        }
        anyhow::bail!("too many MCP notifications")
    }

    async fn tool(&mut self, args: &Value) -> Result<Output> {
        if let Some(tool) = args.get("tool") {
            let name = tool.as_str().context("invalid tool name")?;
            let params = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
            ensure!(params.is_object(), "expected an arguments object");
            let result = self
                .request("tools/call", json!({"name":name,"arguments":params}))
                .await?;
            return tool_output(result);
        }
        let mut params = json!({});
        let mut list = vec![];
        let mut names = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        // Count the array wrapper and separators too. A catalogue that
        // reaches the host truncation threshold would cease to be JSON.
        let mut size = r#"{"tools":[]}"#.len();
        loop {
            let page = self.request("tools/list", params).await?;
            let items = page["tools"].as_array().context("missing tools")?;
            for item in items {
                let mut item = item.clone();
                if let Some(fields) = item.as_object_mut() {
                    fields.remove("_meta");
                }
                let name = string(&item, "name")?;
                ensure!(names.insert(name.to_owned()), "duplicate MCP tool");
                size += item.to_string().len() + usize::from(!list.is_empty());
                ensure!(
                    size <= 64 << 10 && list.len() < 128,
                    "MCP catalog too large"
                );
                list.push(item);
            }
            if page["nextCursor"].is_null() {
                break;
            }
            let cursor = page["nextCursor"].as_str().context("invalid MCP cursor")?;
            ensure!(
                !cursor.is_empty()
                    && cursor.len() <= 4096
                    && cursors.len() < 127
                    && cursors.insert(cursor.to_owned()),
                "invalid or repeated MCP cursor"
            );
            params = json!({"cursor":cursor});
        }
        self.names = names;
        Ok(Output::data(json!({"tools":list})))
    }
}

pub(super) async fn call(
    servers: &BTreeMap<String, McpServer>,
    retirement: &Retirement,
    connections: &mut BTreeMap<String, Connection>,
    cwd: &Path,
    args: &Value,
) -> Result<Output> {
    let name = string(args, "server")?;
    let command = servers.get(name).context("unknown MCP server")?;
    if let Some(tool) = args.get("tool") {
        let tool = tool.as_str().context("invalid tool name")?;
        ensure!(
            connections
                .get(name)
                .is_some_and(|c| c.names.contains(tool)),
            "list this server's tools first"
        );
    }
    // Take ownership across awaits. A canceled exchange must never leave a
    // late response in the next call's input buffer.
    let old = connections.remove(name);
    let action = args.get("tool").is_some();
    let result = timeout(Duration::from_secs(45), async {
        let mut connection = if let Some(conn) = old {
            conn
        } else {
            Connection::start(command, cwd, retirement).await?
        };
        let result = connection.tool(args).await?;
        connections.insert(name.to_owned(), connection);
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .context("MCP timeout")
    .and_then(|r| r);
    result.map_err(|error| {
        if action {
            anyhow::anyhow!("MCP call failed. Verify any effects before retrying. {error}")
        } else {
            anyhow::anyhow!("MCP tool discovery failed. {error}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_media_never_becomes_text_or_a_partial_observation() -> Result<()> {
        let image = json!({"type":"image","mimeType":"image/png","data":"AQID"});
        let allowed = tool_output(json!({"content":vec![image.clone();63]}))?;
        assert_eq!(allowed.media.len(), 63);
        assert!(!allowed.data.to_string().contains("AQID"));
        assert!(tool_output(json!({"content":vec![image.clone();64]})).is_err());
        for invalid in [
            json!({"type":"image","mimeType":"image/png","data":"incomplete!"}),
            json!({"type":"audio","mimeType":"audio/wav","data":""}),
            json!({"type":"audio","data":"AQID"}),
        ] {
            assert!(tool_output(json!({"content":[image,invalid]})).is_err());
        }
        Ok(())
    }
}
