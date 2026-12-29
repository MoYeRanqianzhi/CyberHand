//! A private ADB stream to Android's platform APIs. The bytecode is
//! compiled from Display.java and embedded at build time, so neither
//! an installed test package nor a desktop Java runtime is needed.
use super::{AndroidAction, AndroidDevice, AndroidElementInfo, AndroidSelector, selector::Tree};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const DISPLAY: &[u8] = include_bytes!("display.dex");

pub(super) struct Display(TcpStream);
impl Display {
    async fn open(device: &AndroidDevice) -> Result<Self> {
        // No package installation or public service. Use an exclusive
        // temporary file, read-only before loading, with device-side
        // cleanup on normal exit and on loss of the controller.
        let command = format!(
            r#"exec:file=$(mktemp /data/local/tmp/chui.XXXXXXXXXX) || exit 1
trap 'unlink "$file"' EXIT
trap 'exit 1' HUP INT TERM
head -c {} > "$file" && chmod 400 "$file" && CLASSPATH="$file" app_process /system/bin org.cyberhand.Display"#,
            DISPLAY.len()
        );
        let mut stream = device.target.service(&command).await?;
        stream.write_all(DISPLAY).await?;
        let mut header = Vec::new();
        // A device may emit an ART warning when attaching. It is not
        // part of our framed data and is never forwarded to a script.
        while !header.ends_with(b"CHUI1\n") {
            ensure!(header.len() < 8192, "Android display handshake too long");
            header.push(
                stream
                    .read_u8()
                    .await
                    .context("Android platform display API unavailable")?,
            );
        }
        let mut display = Self(stream);
        display
            .call(json!({"op":"configure","packages":device.grant.ui}))
            .await?;
        Ok(display)
    }
    pub(super) async fn call(&mut self, command: Value) -> Result<Value> {
        let bytes = serde_json::to_vec(&command)?;
        ensure!(bytes.len() <= 256 << 10, "Android input too large");
        self.0.write_u32(bytes.len() as u32).await?;
        self.0.write_all(&bytes).await?;
        let size = self.0.read_u32().await? as usize;
        ensure!(size <= 4 << 20, "Android display response too large");
        let mut bytes = vec![0; size];
        self.0.read_exact(&mut bytes).await?;
        let mut response: Value = serde_json::from_slice(&bytes)?;
        if let Some(message) = response["error"].as_str() {
            bail!("{message}")
        }
        Ok(response
            .get_mut("result")
            .context("incomplete Android display reply")?
            .take())
    }
    async fn tree(&mut self) -> Result<Tree> {
        Tree::new(serde_json::from_value(
            self.call(json!({"op":"tree"})).await?,
        )?)
    }
}

impl AndroidDevice {
    // Remove the stream from the reusable slot until the last reply is
    // consumed. A dropped future cannot leave a gesture or a partial
    // reply for the next request to inherit.
    async fn display<T>(&self, command: impl AsyncFnOnce(&mut Display) -> Result<T>) -> Result<T> {
        ensure!(
            !self.grant.ui.is_empty()
                && self.grant.ui.len() <= 64
                && self
                    .grant
                    .ui
                    .iter()
                    .all(|pkg| !pkg.is_empty() && pkg.len() <= 255),
            "Android UI requires authorized test packages"
        );
        self.perform(async {
            let mut slot = self.display.lock().await;
            let mut display = match slot.take() {
                Some(display) => display,
                None => Display::open(self).await?,
            };
            let result = command(&mut display).await?;
            *slot = Some(display);
            Ok(result)
        })
        .await
    }

    /// Read the first matching widget. An inactive or unauthorized
    /// application never contributes a tree, even to a wildcard query.
    pub async fn info(&self, selector: &AndroidSelector) -> Result<Option<AndroidElementInfo>> {
        self.display(async |display| {
            let tree = display.tree().await?;
            Ok(tree.find(selector)?.map(|index| tree.subtree(index)))
        })
        .await
    }

    /// Try one operation. A missing widget returns false without issuing
    /// any input. Callers may interleave another operation between retries.
    /// Once input starts, a failure is never treated as a retryable miss.
    pub async fn act(
        &self,
        selector: Option<&AndroidSelector>,
        action: AndroidAction,
    ) -> Result<bool> {
        self.display(async |display| {
            let target = if let Some(selector) = selector {
                let tree = display.tree().await?;
                let Some(index) = tree.find(selector)? else {
                    return Ok(false);
                };
                Some((index, tree.rows[index].info.bounds))
            } else {
                None
            };
            action.apply(display, target).await?;
            Ok(true)
        })
        .await
    }
}
