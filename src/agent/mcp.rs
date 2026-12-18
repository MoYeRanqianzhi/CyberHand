//! A stdio MCP server is started only when its catalog is requested. Keep
//! one initialized connection per server and discard it on timeout or error.
//! Remote names remain scoped to the configured server. The executable
//! runs with the user's permissions, independently of the shell tool.
use super::{Output, files::string};
use anyhow::{Context, Result, ensure};
use cyberhand_config::McpServer;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

pub(super) struct Connection {
    process: Child,
    output: BufReader<ChildStdout>,
    next: u64,
    names: BTreeSet<String>,
}

impl Connection {
    async fn start(program: &McpServer, cwd: &Path) -> Result<Self> {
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
            output: BufReader::new(child.stdout.take().unwrap()),
            process: child,
            next: 0,
            names: BTreeSet::new(),
        };
        let result = this
            .request(
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"cyberhand","version":env!("CARGO_PKG_VERSION")}}),
            )
            .await?;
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
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&data)
            .await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        self.write(json!({"jsonrpc":"2.0","method":method,"id":self.next,"params":params}))
            .await?;
        for _ in 0..128 {
            let mut line = Vec::new();
            (&mut self.output)
                .take(1 << 20)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.last() == Some(&b'\n'),
                "closed or oversized MCP message"
            );
            let mut msg: Value = serde_json::from_slice(&line)?;
            ensure!(msg["jsonrpc"] == "2.0", "invalid MCP envelope");
            if msg["method"].is_string() {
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
            ensure!(
                msg["id"] == self.next && msg["error"].is_null() && msg["result"].is_object(),
                "MCP request failed"
            );
            return Ok(msg["result"].take());
        }
        anyhow::bail!("too many MCP notifications")
    }

    async fn tool(&mut self, args: &Value) -> Result<Output> {
        if let Some(tool) = args.get("tool") {
            let name = tool.as_str().context("invalid tool name")?;
            ensure!(self.names.contains(name), "list this server's tools first");
            let params = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
            ensure!(params.is_object(), "expected an arguments object");
            let result = self
                .request("tools/call", json!({"name":name,"arguments":params}))
                .await?;
            return Ok(Output::data(result));
        }
        let mut params = json!({});
        let mut list = vec![];
        let mut names = BTreeSet::new();
        let mut size = 0;
        loop {
            let page = self.request("tools/list", params).await?;
            let items = page["tools"].as_array().context("missing tools")?;
            for item in items {
                let name = string(item, "name")?;
                ensure!(names.insert(name.to_owned()), "duplicate MCP tool");
                size += item.to_string().len();
                ensure!(
                    size <= 64 << 10 && list.len() < 128,
                    "MCP catalog too large"
                );
                list.push(item.clone());
            }
            let Some(cursor) = page["nextCursor"].as_str() else {
                break;
            };
            ensure!(!items.is_empty(), "invalid MCP pagination");
            params = json!({"cursor":cursor});
        }
        self.names = names;
        Ok(Output::data(json!({"tools":list})))
    }
}

pub(super) async fn call(
    servers: &BTreeMap<String, McpServer>,
    connections: &mut BTreeMap<String, Connection>,
    cwd: &Path,
    args: &Value,
) -> Result<Output> {
    let name = string(args, "server")?;
    let command = servers.get(name).context("unknown MCP server")?;
    // Take ownership across awaits. A canceled exchange must never leave a
    // late response in the next call's input buffer.
    let old = connections.remove(name);
    timeout(Duration::from_secs(45), async {
        let mut connection = if let Some(conn) = old {
            conn
        } else {
            Connection::start(command, cwd).await?
        };
        let result = connection.tool(args).await?;
        connections.insert(name.to_owned(), connection);
        Ok(result)
    })
    .await
    .context("MCP timeout")?
}
