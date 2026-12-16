//! A strictly semantic agent-desktop adapter. A model can name a control
//! within its task's snapshot namespace, never a program, path or CLI switch.
use crate::{cursor::Overlay, desktop::Point};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{env, path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Action {
    Click {
        r#ref: String,
    },
    SetValue {
        r#ref: String,
        text: String,
    },
    Toggle {
        r#ref: String,
    },
    Check {
        r#ref: String,
    },
    Uncheck {
        r#ref: String,
    },
    Expand {
        r#ref: String,
    },
    Collapse {
        r#ref: String,
    },
    ScrollTo {
        r#ref: String,
    },
    Scroll {
        r#ref: String,
        direction: String,
        amount: u8,
    },
}

impl Action {
    fn args(&self) -> Result<(&str, &str, &str)> {
        let (op, id, label) = match self {
            Self::Click { r#ref } => ("click", r#ref, "单击控件"),
            Self::SetValue { r#ref, text } => {
                ensure!(
                    text.len() <= 65536 && !text.contains('\0'),
                    "invalid field text"
                );
                ("set-value", r#ref, "填写控件")
            }
            Self::Check { r#ref } => ("check", r#ref, "勾选"),
            Self::Uncheck { r#ref } => ("uncheck", r#ref, "取消勾选"),
            Self::Toggle { r#ref } => ("toggle", r#ref, "切换"),
            Self::Expand { r#ref } => ("expand", r#ref, "展开"),
            Self::Collapse { r#ref } => ("collapse", r#ref, "折叠"),
            Self::ScrollTo { r#ref } => ("scroll-to", r#ref, "滚动到控件"),
            Self::Scroll {
                r#ref,
                direction,
                amount,
            } => {
                ensure!(
                    matches!(direction.as_str(), "left" | "right" | "up" | "down")
                        && (1..=100).contains(amount),
                    "invalid scroll direction or amount"
                );
                ("scroll", r#ref, "滚动控件")
            }
        };
        let (snapshot, index) = id
            .strip_prefix("@s")
            .and_then(|s| s.split_once(":e"))
            .context("expected a qualified @s…:e… control ref")?;
        ensure!(
            id.len() <= 128
                && !snapshot.is_empty()
                && snapshot.bytes().all(|b| b.is_ascii_alphanumeric())
                && !index.is_empty()
                && index.bytes().all(|b| b.is_ascii_digit()),
            "invalid control ref"
        );
        Ok((op, id, label))
    }
    pub fn summary(&self) -> Result<String> {
        let (op, id, _) = self.args()?;
        Ok(serde_json::json!({"type":op,"ref":id}).to_string())
    }
}

pub struct Client {
    program: PathBuf,
    session: String,
    target: Option<String>,
}

// On Windows invoke the actual executable. Passing arbitrary field text to
// npm's cmd.exe shim would make the shell an unintended second parser.
fn program() -> Result<PathBuf> {
    if let Some(path) = env::var_os("CYBERHAND_AGENT_DESKTOP") {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute() && path.is_file(),
            "CYBERHAND_AGENT_DESKTOP must name an absolute executable"
        );
        #[cfg(windows)]
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("exe")),
            "expected agent-desktop.exe"
        );
        return Ok(path);
    }
    // A portable installation can keep both signed-off binaries together.
    // Never resolve an executable relative to a task's working directory.
    #[cfg(windows)]
    if let Some(dir) = env::current_exe()?.parent() {
        let exe = dir.join("agent-desktop.exe");
        if exe.is_file() {
            return Ok(exe);
        }
    }
    for dir in
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute())
    {
        let program = dir.join(if cfg!(windows) {
            "agent-desktop.exe"
        } else {
            "agent-desktop"
        });
        if program.is_file() {
            return Ok(program);
        }
        #[cfg(windows)]
        {
            let arch = if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            };
            let exe = dir.join(format!(
                "node_modules/agent-desktop/bin/agent-desktop-win32-{arch}.exe"
            ));
            if exe.is_file() {
                return Ok(exe);
            }
        }
    }
    bail!("accessibility requires agent-desktop on PATH or CYBERHAND_AGENT_DESKTOP")
}

impl Client {
    pub async fn new(session: &str, app: Option<&str>, window: Option<&str>) -> Result<Self> {
        ensure!(
            app.is_none() || window.is_none(),
            "choose --app or --window-id"
        );
        let target = app
            .map(|a| format!("--app={a}"))
            .or_else(|| window.map(|w| format!("--window-id={w}")));
        let program = program()?;
        #[cfg(windows)]
        {
            // Earlier Windows adapters left UIA AutoSetFocus on. Even a
            // semantic checkbox toggle could then activate another window.
            let output = timeout(
                Duration::from_secs(5),
                Command::new(&program)
                    .arg("--version")
                    .creation_flags(0x08000000)
                    .kill_on_drop(true)
                    .output(),
            )
            .await??;
            ensure!(
                output.status.success() && headless_version(&output.stdout),
                "Windows accessibility requires agent-desktop 1.4.0 or newer to avoid stealing focus; set CYBERHAND_AGENT_DESKTOP to its absolute .exe path"
            );
        }
        Ok(Self {
            program,
            session: session.into(),
            target,
        })
    }
    async fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value> {
        let mut cmd = Command::new(&self.program);
        cmd.args(["--session", &self.session])
            .args(args)
            .env_remove("AGENT_DESKTOP_AGENT_ID")
            .env("AGENT_DESKTOP_CURSOR", "off")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let result = timeout(Duration::from_secs(15), async {
            let mut child = cmd.spawn()?;
            if let Some(text) = input {
                let mut stdin = child.stdin.take().unwrap();
                stdin.write_all(text.as_bytes()).await?;
            }
            child.wait_with_output().await
        })
        .await
        .context("accessibility command timed out; inspect before retrying")??;
        let body: Value =
            serde_json::from_slice(&result.stdout).context("invalid agent-desktop response")?;
        if body["ok"] != true || !result.status.success() {
            let err = &body["error"];
            bail!(
                "agent-desktop {}: {} (delivery: {})",
                args[0],
                err["code"].as_str().unwrap_or("failed"),
                err["disposition"]["delivery"].as_str().unwrap_or("unknown")
            )
        }
        Ok(body["data"].clone())
    }
    pub async fn snapshot(&self) -> Result<Value> {
        let mut args = vec!["snapshot", "--include-bounds", "--compact"];
        if let Some(target) = &self.target {
            args.push(target)
        }
        self.call(&args, None).await
    }
    pub async fn windows(&self) -> Result<Value> {
        self.call(&["list-windows"], None).await
    }
    pub async fn act(&self, action: &Action, ui: &mut Overlay) -> Result<Value> {
        let (op, id, label) = action.args()?;
        if ui.visible() {
            // Missing bounds are possible for semantic controls. Their actions
            // are still valid; never guess a physical click from a rectangle.
            let bounds = self
                .call(&["get", id, "--property", "bounds"], None)
                .await
                .ok();
            let point = bounds.as_ref().and_then(|data| center(&data["value"]));
            ui.show(point, label, true)?;
        }
        match action {
            Action::SetValue { text, .. } => self.call(&[op, id, "--stdin"], Some(text)).await,
            Action::Scroll {
                direction, amount, ..
            } => {
                self.call(
                    &[
                        op,
                        id,
                        "--direction",
                        direction,
                        "--amount",
                        &amount.to_string(),
                    ],
                    None,
                )
                .await
            }
            _ => self.call(&[op, id], None).await,
        }
    }
}

#[cfg(any(windows, test))]
fn headless_version(stdout: &[u8]) -> bool {
    let Some(version) = std::str::from_utf8(stdout)
        .ok()
        .and_then(|s| s.trim().strip_prefix("agent-desktop "))
    else {
        return false;
    };
    let mut parts = version.split('.').map(str::parse::<u32>);
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(_)), None) if (major,minor) >= (1,4))
}

fn center(v: &Value) -> Option<Point> {
    let (x, y, w, h) = (
        v["x"].as_f64()?,
        v["y"].as_f64()?,
        v["width"].as_f64()?,
        v["height"].as_f64()?,
    );
    // The far edge of an accessibility rectangle is exclusive. Keep
    // single-pixel controls inside their bounds even at odd dimensions.
    (w > 0. && h > 0.).then(|| [(x + w / 2.).floor() as i32, (y + h / 2.).floor() as i32])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_windows_adapter_without_auto_focus() {
        assert!(!headless_version(b"agent-desktop 1.2.0"));
        assert!(!headless_version(b"agent-desktop 1.3.99"));
        assert!(!headless_version(b"1.4.0"));
        assert!(headless_version(b"agent-desktop 1.4.0\r\n"));
        assert!(headless_version(b"agent-desktop 1.10.0"));
    }
    #[test]
    fn semantic_input_cannot_select_physical_delivery() {
        for s in [
            r#"{"type":"click","at":[8,9]}"#,
            r#"{"type":"press","key":"enter"}"#,
            r#"{"type":"click","ref":"--headed"}"#,
            r#"{"type":"click","ref":"@e1"}"#,
        ] {
            assert!(
                serde_json::from_str::<Action>(s)
                    .ok()
                    .and_then(|a| a.summary().ok())
                    .is_none()
            )
        }
        let a = Action::SetValue {
            r#ref: "@s123abc:e4".into(),
            text: "secret".into(),
        };
        assert!(!a.summary().unwrap().contains("secret"));
        assert_eq!(
            center(&serde_json::json!({"x":2,"y":3,"width":12,"height":10})),
            Some([8, 8])
        );
    }
}
