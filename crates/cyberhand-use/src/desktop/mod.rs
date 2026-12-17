//! Common physical input boundary. Mouse and key events are only issued here,
//! never by an accessibility target or an untrusted transport command.
#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows::Native;
#[cfg(windows)]
pub use windows::ScreenCapture;
#[cfg(target_os = "linux")]
mod linux;
use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "linux")]
pub(crate) use linux::Native;
#[cfg(target_os = "linux")]
pub use linux::ScreenCapture;
use serde::{Deserialize, Serialize};
use std::{cell::Cell, time::Duration};
use tokio::time::sleep;

pub type Point = [i32; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Middle,
    Right,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Move {
        at: Point,
    },
    Click {
        at: Point,
        #[serde(default)]
        button: Button,
    },
    Double {
        at: Point,
        #[serde(default)]
        button: Button,
    },
    Drag {
        at: Point,
        to: Point,
        #[serde(default)]
        button: Button,
    },
    Scroll {
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        at: Option<Point>,
    },
    Press {
        key: String,
    },
    Text {
        text: String,
    },
    Wait {
        ms: u64,
    },
}

impl Action {
    pub fn validate(&self, size: Point) -> Result<()> {
        let inside = |[x, y]: Point| (0..size[0]).contains(&x) && (0..size[1]).contains(&y);
        if let Some(p) = self.at() {
            ensure!(inside(p), "point outside display")
        }
        match self {
            Self::Drag { to, .. } => ensure!(inside(*to), "drag ends outside display"),
            Self::Scroll { dx, dy, .. } => ensure!(
                (1..=100).contains(&dx.unsigned_abs().max(dy.unsigned_abs())),
                "expected 1 to 100 scroll steps per axis"
            ),
            Self::Press { key } => ensure!((1..=100).contains(&key.len()), "invalid key chord"),
            Self::Text { text } => ensure!(
                (1..=65536).contains(&text.len()) && !text.contains('\0'),
                "expected 1 to 65536 bytes without NUL"
            ),
            Self::Wait { ms } => ensure!(*ms <= 60000, "wait must be at most 60000 ms"),
            _ => (),
        }
        Ok(())
    }
    pub fn at(&self) -> Option<Point> {
        match self {
            Self::Move { at }
            | Self::Click { at, .. }
            | Self::Double { at, .. }
            | Self::Drag { at, .. } => Some(*at),
            Self::Scroll { at, .. } => *at,
            _ => None,
        }
    }
    pub fn summary(&self) -> String {
        match self {
            Self::Text { .. } => r#"{"type":"text","text":"[redacted]"}"#.into(),
            _ => serde_json::to_string(self).expect("serializable action"),
        }
    }
    pub fn caption(&self) -> String {
        match self {
            Self::Move { .. } => "移动".into(),
            Self::Click {
                button: Button::Right,
                ..
            } => "右键单击".into(),
            Self::Click { .. } => "单击".into(),
            Self::Double { .. } => "双击".into(),
            Self::Drag { .. } => "拖动".into(),
            Self::Scroll { dy, dx, .. } => if *dy > 0 {
                "向下滚动"
            } else if *dy < 0 {
                "向上滚动"
            } else if *dx > 0 {
                "向右滚动"
            } else {
                "向左滚动"
            }
            .into(),
            Self::Text { text } => format!("输入 {} 个字符", text.chars().count()),
            Self::Press { .. } => "按下快捷键".into(),
            Self::Wait { ms } => format!("等待 {ms} ms"),
        }
    }
}

#[derive(Debug)]
pub struct Takeover;
impl std::fmt::Display for Takeover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("user input detected; control returned to the user")
    }
}
impl std::error::Error for Takeover {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    at: Point,
    buttons: u8,
    key: bool,
}

pub struct Desktop {
    native: Native,
    expected: Cell<State>,
}

impl Desktop {
    pub fn open() -> Result<Self> {
        let native = Native::open()?;
        let at = native.point()?;
        Ok(Self {
            native,
            expected: Cell::new(State {
                at,
                ..State::default()
            }),
        })
    }
    pub fn size(&self) -> Point {
        self.native.size
    }
    // Rebase only between actions. Movement during an active operation still
    // hands control back to the user, including on a reused connection.
    pub(crate) fn refresh(&mut self) -> Result<()> {
        self.native.refresh()?;
        self.expected.set(State {
            at: self.native.point()?,
            ..State::default()
        });
        Ok(())
    }
    pub fn pixels(&self) -> Result<Vec<u8>> {
        self.native.pixels()
    }

    // A grab by a human takes precedence. Check while the model is waiting,
    // and again before each event so a stale response cannot move the mouse
    // back onto an old target after a takeover.
    fn check(&self) -> Result<()> {
        if self.native.state()? != self.expected.get() {
            return Err(Takeover.into());
        }
        Ok(())
    }
    pub async fn monitor(&self) -> Result<()> {
        loop {
            self.check()?;
            sleep(Duration::from_millis(12)).await
        }
    }
    fn move_to(&self, at: Point) -> Result<()> {
        self.check()?;
        self.native.move_to(at)?;
        self.expected.set(State {
            at,
            ..self.expected.get()
        });
        Ok(())
    }
    fn down(&self, button: Button) -> Result<Hold<'_>> {
        self.check()?;
        self.native.button(button, true)?;
        self.expected.set(State {
            buttons: 1 << (button as u8),
            ..self.expected.get()
        });
        Ok(Hold {
            device: self,
            button,
            held: true,
        })
    }
    pub async fn act(&self, a: &Action) -> Result<()> {
        a.validate(self.size())?;
        if let Some(p) = a.at() {
            self.move_to(p)?
        }
        match a {
            Action::Move { .. } => (),
            Action::Wait { ms: 0 } => (),
            Action::Wait { ms } => sleep(Duration::from_millis(*ms)).await,
            Action::Press { key } => {
                self.check()?;
                self.native.chord(key)?;
            }
            Action::Text { text } => {
                for ch in text.chars() {
                    self.check()?;
                    self.native.character(ch)?;
                    // A character includes its key releases and any temporary
                    // keymap restoration. Only then may IPC cancellation run.
                    tokio::task::yield_now().await;
                }
            }
            Action::Scroll { dx, dy, .. } => {
                for (horizontal, delta) in [(false, *dy), (true, *dx)] {
                    for _ in 0..delta.unsigned_abs() {
                        self.check()?;
                        self.native.wheel(horizontal, delta.signum())?;
                        tokio::task::yield_now().await;
                    }
                }
            }
            Action::Double { button, .. } | Action::Click { button, .. } => {
                self.down(*button)?.release()?;
                if matches!(a, Action::Double { .. }) {
                    sleep(Duration::from_millis(50)).await;
                    self.down(*button)?.release()?;
                }
            }
            Action::Drag { at, to, button } => {
                let hold = self.down(*button)?;
                for i in 1..=12 {
                    sleep(Duration::from_millis(8)).await;
                    self.move_to(std::array::from_fn(|n| at[n] + (to[n] - at[n]) * i / 12))?;
                }
                hold.release()?;
            }
        }
        Ok(())
    }
}

// A cancelled future drops its held button before it gives up the desktop
// lease. Release never warps the pointer back to its pre-interruption point.
struct Hold<'a> {
    device: &'a Desktop,
    button: Button,
    held: bool,
}
impl Hold<'_> {
    fn release(mut self) -> Result<()> {
        self.device.native.button(self.button, false)?;
        self.held = false;
        self.device.expected.set(State {
            buttons: 0,
            ..self.device.expected.get()
        });
        Ok(())
    }
}
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        if self.held {
            let _ = self.device.native.button(self.button, false);
        }
    }
}

pub fn jpeg(data: &[u8], size: Point) -> Result<Vec<u8>> {
    let [w, h] = size;
    ensure!(
        data.len() == w as usize * h as usize * 4,
        "unexpected desktop pixel format"
    );
    let mut bytes = Vec::new();
    jpeg_encoder::Encoder::new(&mut bytes, 85).encode(
        data,
        w.try_into()?,
        h.try_into()?,
        jpeg_encoder::ColorType::Bgra,
    )?;
    Ok(bytes)
}

// Map the entire chord before pressing the first key. The reverse release
// loop also runs when injection of a later key fails.
fn chord<T: Copy>(
    s: &str,
    resolve: impl Fn(&str) -> Result<T>,
    send: impl Fn(T, bool) -> Result<()>,
) -> Result<()> {
    let keys = s
        .to_ascii_lowercase()
        .split('+')
        .map(|s| resolve(s.trim()))
        .collect::<Result<Vec<_>>>()?;
    let mut result = Ok(());
    let mut held = 0;
    for key in &keys {
        if let Err(e) = send(*key, true) {
            result = Err(e);
            break;
        }
        held += 1;
    }
    for key in keys[..held].iter().rev() {
        let released = send(*key, false);
        if result.is_ok() {
            result = released
        }
    }
    result
}

fn key_index(s: &str) -> Result<u16> {
    let i = s
        .strip_prefix('f')
        .context("unknown key")?
        .parse::<u16>()
        .context("unknown key")?;
    if !(1..=12).contains(&i) {
        bail!("expected F1 to F12")
    }
    Ok(i - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_actions_and_redacts_text() {
        for a in [
            Action::Move { at: [-1, 0] },
            Action::Move { at: [640, 10] },
            Action::Wait { ms: 60001 },
            Action::Scroll {
                dx: 0,
                dy: 0,
                at: None,
            },
        ] {
            assert!(a.validate([640, 480]).is_err())
        }
        let a = Action::Text {
            text: "secret".into(),
        };
        assert!(!a.caption().contains("secret") && !a.summary().contains("secret"));
        assert!(
            serde_json::from_str::<Action>(r#"{"type":"click","at":[0,1],"ref":"e1"}"#).is_err()
        )
    }
    #[test]
    fn failed_chord_releases_in_reverse() {
        let sent = std::cell::RefCell::new(Vec::new());
        assert!(
            chord(
                "a+b+c",
                |k| Ok(k.as_bytes()[0]),
                |k, d| {
                    ensure!(k != b'c', "rejected");
                    sent.borrow_mut().push((k, d));
                    Ok(())
                }
            )
            .is_err()
        );
        assert_eq!(
            sent.into_inner(),
            [(b'a', true), (b'b', true), (b'b', false), (b'a', false)]
        );
    }
}
