//! One black pointer follows the actual desktop during exclusive input. An
//! accessibility session gets an independently positioned, colored indicator.
mod render;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Window;
#[cfg(target_os = "linux")]
mod linux;
use crate::{
    config::{self, Cursor, Detail, Input},
    desktop::Point,
    session::private_file,
};
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "linux")]
use linux::Window;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PALETTE: [u32; 10] = [
    0x2563eb, 0xc2410c, 0x007963, 0x8743d2, 0xc52b65, 0x007b9d, 0x986300, 0x4656ae, 0x498023,
    0xaf3542,
];

pub fn parse_color(value: &str) -> Result<u32> {
    ensure!(
        value.len() == 7
            && value.starts_with('#')
            && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit),
        "cursor color must be #RRGGBB"
    );
    Ok(u32::from_str_radix(&value[1..], 16)?)
}

// Lock only this compact allocation log. Distinct tasks can render and act in
// parallel; restoring a task uses its last assignment, even across CLI calls.
pub fn assign(home: &Path, id: &str, requested: Option<u32>) -> Result<u32> {
    let mut file = private_file(&home.join("cursor-colors"), false)?;
    file.lock()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let mut used = HashSet::new();
    let mut saved = None;
    for row in text.lines() {
        let (sid, hex) = row.split_once(' ').context("invalid cursor color record")?;
        let color = parse_color(hex)?;
        used.insert(color);
        if sid == id {
            saved = Some(color)
        }
    }
    // Odd stride produces a full cycle in RGB after the hand-picked hues.
    let color = requested.or(saved).unwrap_or_else(|| {
        PALETTE
            .into_iter()
            .chain((1u32..=0xffffff).map(|i| i.wrapping_mul(0x9e3779) & 0xffffff))
            .find(|c| !used.contains(c))
            .unwrap_or(PALETTE[0])
    });
    if Some(color) != saved {
        writeln!(file, "{id} #{color:06x}")?;
    }
    Ok(color)
}

fn title(task: &str) -> &'static str {
    if task.is_empty() {
        return "直接操作";
    }
    let task = task.to_lowercase();
    for (label, terms) in [
        ("整理邮件", &["邮件", "邮箱", "email", "inbox"][..]),
        ("编辑表格", &["表格", "excel", "spreadsheet"]),
        (
            "处理文档",
            &["文档", "编辑器", "记事本", "notepad", "document"],
        ),
        ("管理文件", &["文件", "目录", "file", "folder"]),
        ("搜索信息", &["搜索", "查询", "search", "look up"]),
        (
            "浏览网页",
            &["网页", "浏览器", "网站", "browser", "website", "https://"],
        ),
        ("操作游戏", &["游戏", "通关", "minecraft", "game"]),
        (
            "检查界面",
            &["检查", "截图", "查看", "inspect", "screenshot", "verify"],
        ),
        ("调整设置", &["设置", "配置", "settings", "configure"]),
    ] {
        if terms.iter().any(|term| task.contains(term)) {
            return label;
        }
    }
    "桌面任务"
}
fn clean_name(s: &str) -> String {
    let name: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(32).collect();
    if name.is_empty() {
        "CyberHand".into()
    } else {
        name
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct View {
    follow: bool,
    color: u32,
    name: String,
    title: String,
    summary: String,
    at: Option<Point>,
    pulse: bool,
    hide: bool,
}

// An embedded controller uses a native UI thread. The CLI can opt into
// a subprocess for a semantic badge that must outlive its short-lived parent.
enum Worker {
    Local {
        send: mpsc::SyncSender<View>,
        ack: mpsc::Receiver<()>,
        thread: thread::JoinHandle<Result<()>>,
    },
    External {
        child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    },
}

pub struct Overlay {
    pending: bool,
    worker: Option<Worker>,
    external: bool,
    marker: PathBuf,
    token: String,
    view: View,
    summarize: bool,
}

impl Overlay {
    pub fn new(
        home: &Path,
        id: &str,
        input: Input,
        style: &Cursor,
        active: bool,
        color: u32,
        goal: &str,
    ) -> Result<Self> {
        ensure!(
            Uuid::parse_str(id)?.to_string() == id,
            "invalid cursor task"
        );
        let marker = home.join("sessions").join(format!("{id}.cursor"));
        let token = Uuid::new_v4().to_string();
        // Supersede only this task's previous badge. Coordinate actions also
        // publish a fresh generation for observers waiting on a new action.
        let mut file = private_file(&marker, false)?;
        file.set_len(0)?;
        file.write_all(token.as_bytes())?;
        let mut view = View {
            follow: input == Input::Coordinate,
            color,
            ..View::default()
        };
        if active && style.detail != Detail::Pointer {
            view.name = clean_name(&style.name);
        }
        if active && matches!(style.detail, Detail::Title | Detail::Summary) {
            view.title = title(goal).into();
        }
        Ok(Self {
            pending: active,
            worker: None,
            external: false,
            marker,
            token,
            view,
            summarize: style.detail == Detail::Summary,
        })
    }
    pub(crate) fn use_cli_helper(&mut self) {
        self.external = true;
    }
    pub fn visible(&self) -> bool {
        self.pending || self.worker.is_some()
    }
    fn start(&self) -> Result<Worker> {
        if self.external {
            let mut cmd = Command::new(std::env::current_exe()?);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            let id = self.marker.file_stem().context("missing cursor task")?;
            let mut child = cmd
                .args(["_cursor".as_ref(), id, self.token.as_ref()])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let input = child.stdin.take().unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            Ok(Worker::External {
                child,
                input,
                output,
            })
        } else {
            let (send, rx) = mpsc::sync_channel(1);
            let (tx, ack) = mpsc::sync_channel(1);
            let marker = self.marker.clone();
            let token = self.token.clone();
            let thread = thread::Builder::new()
                .name("cyberhand-cursor".into())
                .spawn(move || {
                    render_loop(rx, &marker, &token, || {
                        tx.send(()).context("cursor owner closed")
                    })
                })?;
            Ok(Worker::Local { send, ack, thread })
        }
    }
    pub fn show(&mut self, at: Option<Point>, summary: &str, pulse: bool) -> Result<()> {
        if self.summarize {
            self.view.summary = summary.into()
        }
        // A semantic operation with unknown bounds has no pointer target.
        // Neither a placeholder nor a previous control is a valid location.
        self.view.at = at;
        self.view.pulse = pulse;
        self.send(false)
    }
    pub fn send(&mut self, hide: bool) -> Result<()> {
        // Capture pixels before the first window is mapped. A tree read with
        // no target needs neither a renderer nor a placeholder cursor.
        if self.pending && !hide && (self.view.follow || self.view.at.is_some()) {
            self.worker = Some(self.start()?);
            self.pending = false;
        }
        self.view.hide = hide;
        match &mut self.worker {
            None => (),
            Some(Worker::Local { send, ack, .. }) => {
                if send.send(self.view.clone()).is_err() || ack.recv().is_err() {
                    self.finish()?;
                    anyhow::bail!("cursor closed unexpectedly");
                }
            }
            Some(Worker::External { input, output, .. }) => {
                writeln!(input, "{}", serde_json::to_string(&self.view)?)?;
                let mut reply = String::new();
                ensure!(
                    output.read_line(&mut reply)? > 0,
                    "cursor closed unexpectedly"
                );
                ensure!(reply.trim() == "ok", "cursor: {}", reply.trim());
            }
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<()> {
        match self.worker.take() {
            None => (),
            Some(Worker::Local { send, thread, .. }) => {
                drop(send);
                // A semantic badge owns no system pointer and may fade after
                // the action. Coordinate visibility is restored before unlock.
                if self.view.follow || thread.is_finished() {
                    thread
                        .join()
                        .map_err(|_| anyhow::anyhow!("cursor thread panicked"))??;
                }
            }
            Some(Worker::External {
                mut child, input, ..
            }) => {
                drop(input);
                thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
        Ok(())
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub fn helper(id: &str, token: &str) -> Result<()> {
    ensure!(
        Uuid::parse_str(id)?.to_string() == id,
        "invalid cursor task"
    );
    let marker = config::home()?
        .join("sessions")
        .join(format!("{id}.cursor"));
    ensure!(fs::read_to_string(&marker)? == token, "cursor superseded");
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(view) = serde_json::from_str::<View>(&line) else {
                break;
            };
            if view.follow || tx.send(view).is_err() {
                break;
            }
        }
    });
    render_loop(rx, &marker, token, || {
        let mut out = io::stdout().lock();
        writeln!(out, "ok")?;
        out.flush()?;
        Ok(())
    })
}

fn render_loop(
    rx: mpsc::Receiver<View>,
    marker: &Path,
    token: &str,
    mut acknowledge: impl FnMut() -> Result<()>,
) -> Result<()> {
    let mut window = Window::new()?;
    let mut renderer = None;
    let mut v = View::default();
    let mut last = None;
    let mut pulse = Instant::now();
    loop {
        window.pump();
        let update = match rx.recv_timeout(Duration::from_millis(8)) {
            Ok(view) => {
                v = view;
                if v.pulse {
                    pulse = Instant::now() + Duration::from_millis(150)
                }
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if !v.follow && last.is_some() && !v.hide {
                    let end = Instant::now() + Duration::from_millis(650);
                    while Instant::now() < end
                        && fs::read_to_string(marker).is_ok_and(|s| s == token)
                    {
                        window.pump();
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                return Ok(());
            }
        };
        if !update && renderer.is_none() {
            continue;
        }
        let clear = v.pulse && Instant::now() >= pulse;
        if clear {
            v.pulse = false;
        }
        if v.hide || !v.follow && v.at.is_none() {
            if update {
                if last.is_some() {
                    window.hide(v.hide)?;
                }
                last = None;
            }
        } else {
            let at = if v.follow {
                window.point()?
            } else {
                v.at.expect("visible semantic cursors have a target")
            };
            if update || clear || last != Some(at) {
                let r = renderer.get_or_insert_with(|| render::Renderer::new(window.scale, &v));
                let (pix, pos) = r.render(&v, at, window.size)?;
                window.show(&pix, pos, v.follow)?;
                last = Some(at);
            }
        }
        if update {
            acknowledge()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_observation_without_a_target_never_spawns_a_pointer() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("sessions"))?;
        let mut ui = Overlay::new(
            home.path(),
            &Uuid::new_v4().to_string(),
            Input::Accessibility,
            &Cursor::default(),
            true,
            PALETTE[0],
            "inspect",
        )?;
        ui.show(None, "查看控件", false)?;
        assert!(ui.visible() && ui.worker.is_none());
        Ok(())
    }
    #[test]
    fn first_capture_keeps_the_pointer_pending_until_pixels_are_read() -> Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join("sessions"))?;
        let mut ui = Overlay::new(
            home.path(),
            &Uuid::new_v4().to_string(),
            Input::Coordinate,
            &Cursor::default(),
            true,
            0,
            "",
        )?;
        ui.send(true)?;
        // The configured pointer still has to appear after the screen read.
        assert!(ui.pending && ui.worker.is_none());
        Ok(())
    }
    #[test]
    fn concurrent_colors_and_override() -> Result<()> {
        let home = tempfile::tempdir()?;
        let colors = thread::scope(|s| {
            let jobs: Vec<_> = (0..16)
                .map(|i| {
                    let path = home.path();
                    s.spawn(move || assign(path, &i.to_string(), None).unwrap())
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<HashSet<_>>()
        });
        assert_eq!(colors.len(), 16);
        assert!(!colors.contains(&0));
        assert!(colors.contains(&assign(home.path(), "1", None)?));
        assign(home.path(), "1", Some(parse_color("#DE30b5")?))?;
        assert_eq!(assign(home.path(), "1", None)?, 0xde30b5);
        for bad in ["blue", "#123", "112233", "#+12345", "#112233ff"] {
            assert!(parse_color(bad).is_err())
        }
        assert_eq!(clean_name("A\u{202e}B"), "AB");
        assert_eq!(title("please search for secret"), "搜索信息");
        Ok(())
    }
}
