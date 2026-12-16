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
    #[cfg(windows)]
    owner_file: PathBuf,
    #[cfg(windows)]
    _adapter: std::fs::File,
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

// Older Windows adapters enabled UIA AutoSetFocus. Check the executable
// once per file revision, including when several agents arrive together.
#[cfg(windows)]
async fn verified_adapter(program: &std::path::Path) -> Result<std::fs::File> {
    use std::{
        fs::File,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle,
    };

    #[derive(PartialEq)]
    struct Revision {
        path: PathBuf,
        volume: u32,
        index: [u32; 2],
        modified: [u32; 2],
        length: [u32; 2],
    }
    static VERIFIED: tokio::sync::Mutex<Option<Revision>> = tokio::sync::Mutex::const_new(None);

    // Deny writes and replacement only while operating. No idle handle
    // prevents an upgrade. The next file identity or revision needs a probe.
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(program)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns this handle for the entire query and action.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let revision = Revision {
        path: program.into(),
        volume: info.dwVolumeSerialNumber,
        index: [info.nFileIndexHigh, info.nFileIndexLow],
        modified: [
            info.ftLastWriteTime.dwHighDateTime,
            info.ftLastWriteTime.dwLowDateTime,
        ],
        length: [info.nFileSizeHigh, info.nFileSizeLow],
    };
    let mut verified = VERIFIED.lock().await;
    if verified.as_ref() != Some(&revision) {
        let output = timeout(
            Duration::from_secs(5),
            Command::new(program)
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
        *verified = Some(revision);
    }
    Ok(file)
}

impl Client {
    pub async fn new(
        _home: &std::path::Path,
        session: &str,
        app: Option<&str>,
        window: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            crate::session::valid(session),
            "invalid accessibility session ID"
        );
        ensure!(
            app.is_none() || window.is_none(),
            "choose --app or --window-id"
        );
        let target = app
            .map(|a| format!("--app={a}"))
            .or_else(|| window.map(|w| format!("--window-id={w}")));
        let program = program()?;
        Ok(Self {
            #[cfg(windows)]
            _adapter: verified_adapter(&program).await?,
            program,
            session: session.into(),
            target,
            #[cfg(windows)]
            owner_file: _home.join("sessions").join(format!("{session}.window")),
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
        let data = self.call(&args, None).await?;
        #[cfg(windows)]
        if let (Some(snapshot), Some(window)) =
            (data["snapshot_id"].as_str(), data["window"]["id"].as_str())
            && let Some(hwnd) = window
                .strip_prefix("w-")
                .and_then(|s| s.parse::<isize>().ok())
                .filter(|h| *h > 0)
        {
            // A ref may be used by another process. Keep only one owner per
            // task, never the window title, UI tree or cached pixel bounds.
            use std::io::Write;
            let mut file = crate::session::private_file(&self.owner_file, false)?;
            file.set_len(0)?;
            write!(file, "{snapshot} {hwnd}")?;
        }
        Ok(data)
    }
    pub async fn windows(&self) -> Result<Value> {
        self.call(&["list-windows"], None).await
    }
    async fn cursor_target(&self, id: &str) -> Option<Point> {
        // A qualified ref survives across CLI invocations. Read its role and
        // current bounds in one adapter process, without saving a second tree.
        // Read geometry last so a moving window has less time to drift.
        let batch = ["role", "bounds"].map(|property| {
            serde_json::json!({"command": "get", "args": {"ref_id": id, "property": property}})
        });
        let args = serde_json::to_string(&batch).ok()?;
        let data = self.call(&["batch", &args], None).await.ok()?;
        let results = data["results"].as_array()?;
        let role = results.first()?["data"]["value"].as_str()?;
        let bounds = &results.get(1)?["data"];
        // A cached rectangle can describe a window's previous position.
        // Suppress the badge when the adapter reports that fallback.
        if bounds["live"] == false {
            return None;
        }
        #[cfg(windows)]
        let owner = if matches!(role, "checkbox" | "radiobutton") {
            self.snapshot_owner(id)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let owner = None;
        cursor_point(&bounds["value"], role, owner)
    }
    #[cfg(windows)]
    fn snapshot_owner(&self, id: &str) -> Option<isize> {
        use std::io::Read;
        let mut text = String::new();
        let file = crate::session::private_file(&self.owner_file, false).ok()?;
        file.take(256).read_to_string(&mut text).ok()?;
        let (snapshot, hwnd) = text.split_once(' ')?;
        if id.strip_prefix('@')?.split_once(':')?.0 != snapshot {
            return None;
        }
        hwnd.parse().ok().filter(|h| *h > 0)
    }
    pub async fn act(&self, action: &Action, ui: &mut Overlay) -> Result<Value> {
        let (op, id, label) = action.args()?;
        if ui.visible() {
            // Missing bounds are possible for semantic controls. Their actions
            // are still valid; never guess a physical click from a rectangle.
            ui.show(self.cursor_target(id).await, label, true)?;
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

fn cursor_point(v: &Value, role: &str, _owner: Option<isize>) -> Option<Point> {
    let (x, y, w, h) = (
        v["x"].as_f64()?,
        v["y"].as_f64()?,
        v["width"].as_f64()?,
        v["height"].as_f64()?,
    );
    if w <= 0. || h <= 0. {
        return None;
    }
    // A checkbox or radio can own the entire row, including blank space
    // beyond its text. Aim at its indicator. Ordinary buttons, switches and
    // fields have no separate glyph, so their center remains the target.
    let center = [(x + w / 2.).floor() as i32, (y + h / 2.).floor() as i32];
    if !matches!(role, "checkbox" | "radiobutton") {
        return Some(center);
    }
    #[cfg(windows)]
    let Some((extent, right)) = indicator_layout(center, [w, h], role, _owner) else {
        return Some(center);
    };
    #[cfg(target_os = "linux")]
    // AT-SPI includes the label in a GTK check button's allocation. Its
    // leading square includes the indicator and the theme's outer padding.
    let (extent, right) = (24., false);
    let inset = w.min(h).min(extent) / 2.;
    let tip = if right { x + w - inset } else { x + inset };
    Some([tip.floor() as i32, center[1]])
}

#[cfg(windows)]
fn indicator_layout(
    [x, y]: Point,
    [width, height]: [f64; 2],
    role: &str,
    owner: Option<isize>,
) -> Option<(f64, bool)> {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::{
            Foundation::{HWND, POINT, RECT, SIZE},
            Graphics::Gdi::ScreenToClient,
            UI::{
                Controls::*,
                HiDpi::{GetDpiForWindow, OpenThemeDataForDpi},
                WindowsAndMessaging::*,
            },
        },
        core::w,
    };
    // SAFETY: the point is already in physical pixels. These queries neither
    // focus the window nor send input. A disappearing HWND yields no style.
    unsafe {
        // UIA bounds are physical. A DPI-virtualized caller can hit a different
        // child (or even a different window) at a scaled desktop position.
        let _physical = crate::desktop::windows::PhysicalPixels::enter().ok()?;
        let hwnd = if let Some(owner) = owner {
            // Walk the snapshot's window even if another app is in front.
            // This is a read-only style lookup, independent of input delivery.
            let mut parent = owner as HWND;
            for _ in 0..32 {
                let mut point = POINT { x, y };
                if ScreenToClient(parent, &mut point) == 0 {
                    break;
                }
                let child =
                    ChildWindowFromPointEx(parent, point, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
                if child.is_null() || child == parent {
                    break;
                }
                parent = child;
            }
            parent
        } else {
            WindowFromPoint(POINT { x, y })
        };
        let mut rect = RECT::default();
        let measured = GetWindowRect(hwnd, &mut rect) != 0;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut class = [0; 32];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        let mut right = false;
        // An occluding control must not dictate the target's layout.
        if measured
            && rect.right - rect.left == width as i32
            && rect.bottom - rect.top == height as i32
            && rect.left + (width / 2.) as i32 == x
            && rect.top + (height / 2.) as i32 == y
            && String::from_utf16_lossy(&class[..len as usize]).eq_ignore_ascii_case("button")
        {
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            if style & BS_PUSHLIKE != 0 {
                // A push-like toggle paints the whole face, without a box.
                return None;
            }
            let mirrored = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL != 0;
            right = (style & BS_LEFTTEXT != 0) ^ mirrored;
        }
        // Use the theme's actual glyph width at the target DPI. A null HWND
        // keeps the theme handle independent of the application being marked.
        let theme = OpenThemeDataForDpi(null_mut(), w!("Button"), dpi);
        let mut size = SIZE::default();
        if theme != 0 {
            let (part, state) = if role == "checkbox" {
                (BP_CHECKBOX, CBS_UNCHECKEDNORMAL)
            } else {
                (BP_RADIOBUTTON, RBS_UNCHECKEDNORMAL)
            };
            let ok = GetThemePartSize(theme, null_mut(), part, state, null(), TS_TRUE, &mut size);
            CloseThemeData(theme);
            if ok >= 0 && size.cx > 0 {
                return Some((size.cx as f64, right));
            }
        }
        // Classic Win32 check marks occupy 13 logical pixels at 96 DPI.
        Some((13. * dpi as f64 / 96., right))
    }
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
    }
    #[test]
    fn indicator_targets_stay_inside_the_visible_end_of_a_wide_row() {
        // Negative screen origins are valid on a monitor left of the primary
        // display. The right/bottom edges of a UIA or AT-SPI rect are exclusive.
        let wide = serde_json::json!({"x":-480,"y":5,"width":255,"height":21});
        for role in ["button", "switch", "textfield"] {
            assert_eq!(cursor_point(&wide, role, None), Some([-353, 15]));
        }
        for role in ["checkbox", "radiobutton"] {
            let [x, y] = cursor_point(&wide, role, None).unwrap();
            assert!((-480..-459).contains(&x));
            assert_eq!(y, 15);
            let tiny = serde_json::json!({"x":-5,"y":8,"width":1,"height":1});
            assert_eq!(cursor_point(&tiny, role, None), Some([-5, 8]));
        }
        let empty = serde_json::json!({"x":1,"y":0,"width":0,"height":12});
        assert_eq!(cursor_point(&empty, "checkbox", None), None);
        assert_eq!(cursor_point(&Value::Null, "button", None), None);
    }
}
