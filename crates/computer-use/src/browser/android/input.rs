//! Touch paths are computed and paced on the Rust side. The Android
//! adapter accepts one timestamped input event at a time and retains
//! only the active fingers needed to terminate an interrupted gesture.
use super::{AndroidBounds, ui::Display};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AndroidPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AndroidDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Widget gestures use fractions of the visible bounds, pixels per
/// second and milliseconds. Input paths use 5 ms steps per segment.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AndroidAction {
    Fill {
        text: String,
    },
    Tap {
        duration: Option<f64>,
    },
    LongTap,
    Press {
        key: String,
    },
    Drag {
        dest: AndroidPoint,
        speed: Option<f64>,
    },
    Swipe {
        direction: AndroidDirection,
        percent: f64,
        speed: Option<f64>,
    },
    Scroll {
        direction: AndroidDirection,
        percent: f64,
        speed: Option<f64>,
    },
    Fling {
        direction: AndroidDirection,
        speed: Option<f64>,
    },
    PinchOpen {
        percent: f64,
        speed: Option<f64>,
    },
    PinchClose {
        percent: f64,
        speed: Option<f64>,
    },
    InputType {
        text: String,
    },
    InputTap {
        point: AndroidPoint,
    },
    InputSwipe {
        from: AndroidPoint,
        segments: Vec<AndroidPoint>,
        steps: u32,
    },
    InputDrag {
        from: AndroidPoint,
        to: AndroidPoint,
        steps: u32,
    },
}

impl AndroidPoint {
    fn check(self) -> Result<()> {
        ensure!(
            [self.x, self.y]
                .into_iter()
                .all(|p| (0.0..=1_000_000.0).contains(&p)),
            "invalid Android screen coordinate"
        );
        Ok(())
    }
    fn at(self, to: Self, t: f64) -> Self {
        Self {
            x: self.x + (to.x - self.x) * t,
            y: self.y + (to.y - self.y) * t,
        }
    }
    fn offset(self, x: f64, y: f64) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
        }
    }
    fn steps(self, to: Self, speed: Option<f64>, default: f64) -> Result<u32> {
        let speed = speed.unwrap_or(default);
        ensure!(
            speed > 0.0 && speed.is_finite(),
            "expected a positive Android gesture speed"
        );
        let distance = (self.x - to.x).hypot(self.y - to.y);
        Ok((distance * 200.0 / speed).ceil().max(1.0) as u32)
    }
}

impl AndroidBounds {
    fn center(self) -> Result<AndroidPoint> {
        ensure!(
            self.width > 0 && self.height > 0,
            "empty Android widget bounds"
        );
        Ok(AndroidPoint {
            x: f64::from(self.x) + f64::from(self.width) / 2.0,
            y: f64::from(self.y) + f64::from(self.height) / 2.0,
        })
    }
    fn axis(self, direction: AndroidDirection, fraction: f64) -> Result<[AndroidPoint; 2]> {
        ensure!(
            fraction > 0.0 && fraction <= 1.0,
            "expected Android gesture percent in (0,1]"
        );
        let x = f64::from(self.width - 1) * fraction / 2.0;
        let y = f64::from(self.height - 1) * fraction / 2.0;
        let (dx, dy) = match direction {
            AndroidDirection::Up => (0.0, -y),
            AndroidDirection::Down => (0.0, y),
            AndroidDirection::Left => (-x, 0.0),
            AndroidDirection::Right => (x, 0.0),
        };
        let center = self.center()?;
        Ok([center.offset(-dx, -dy), center.offset(dx, dy)])
    }
}

// Android encodes a changed pointer's index in bits 8..15. The second
// finger goes down after the first and comes up before the last release.
async fn frame(
    display: &mut Display,
    action: u32,
    points: &[AndroidPoint],
    node: Option<usize>,
) -> Result<()> {
    let mut request = json!({"op":"touch","action":action,"points":points});
    if let Some(index) = node {
        request["node"] = json!(index)
    }
    display.call(request).await?;
    Ok(())
}

async fn path<const N: usize>(
    d: &mut Display,
    node: Option<usize>,
    mut from: [AndroidPoint; N],
    segments: &[[AndroidPoint; N]],
    steps: u32,
    hold: f64,
) -> Result<()> {
    ensure!(
        (0.0..=25000.0).contains(&hold)
            && steps > 0
            && segments.len() <= 256
            && segments.len() as u64 * u64::from(steps) <= 5000,
        "invalid Android gesture duration or steps"
    );
    for point in from.iter().chain(segments.iter().flatten()) {
        point.check()?
    }
    frame(d, 0, &from[..1], node).await?;
    if N == 2 {
        frame(d, 5 | (1 << 8), &from, None).await?
    }
    if hold > 0.0 {
        sleep(Duration::from_secs_f64(hold / 1000.0)).await
    }
    for to in segments {
        let start = Instant::now();
        for step in 1..=steps {
            sleep_until(start + Duration::from_millis(5 * u64::from(step))).await;
            let t = f64::from(step) / f64::from(steps);
            let next: [AndroidPoint; N] = std::array::from_fn(|i| from[i].at(to[i], t));
            frame(d, 2, &next, None).await?;
        }
        from = *to;
    }
    if N == 2 {
        frame(d, 6 | (1 << 8), &from, None).await?
    }
    frame(d, 1, &from[..1], None).await
}

fn key_code(key: &str) -> Result<String> {
    ensure!(!key.is_empty() && key.len() <= 32, "invalid Android key");
    let special = match key {
        "DialUp" => "DPAD_UP",
        "DialDown" => "DPAD_DOWN",
        "DialLeft" => "DPAD_LEFT",
        "DialRight" => "DPAD_RIGHT",
        "DialCenter" => "DPAD_CENTER",
        "EndCall" => "ENDCALL",
        "HeadsetHook" => "HEADSETHOOK",
        "Envelop" => "ENVELOPE",
        "*" => "STAR",
        "#" => "POUND",
        "," => "COMMA",
        "." => "PERIOD",
        "\t" => "TAB",
        " " => "SPACE",
        "\n" => "ENTER",
        "-" => "MINUS",
        "=" => "EQUALS",
        "(" => "LEFT_BRACKET",
        ")" => "RIGHT_BRACKET",
        "\\" => "BACKSLASH",
        ";" => "SEMICOLON",
        "\x60" | "'" => "APOSTROPHE",
        "/" => "SLASH",
        "@" => "AT",
        "+" => "PLUS",
        _ => "",
    };
    if !special.is_empty() {
        return Ok(format!("KEYCODE_{special}"));
    }
    ensure!(
        key.bytes().all(|c| c.is_ascii_alphanumeric()),
        "invalid Android key"
    );
    let mut result = String::from("KEYCODE_");
    for (i, c) in key.chars().enumerate() {
        if i != 0 && c.is_ascii_uppercase() {
            result.push('_')
        }
        result.push(c.to_ascii_uppercase());
    }
    Ok(result)
}

impl AndroidAction {
    pub(super) async fn apply(
        self,
        d: &mut Display,
        target: Option<(usize, AndroidBounds)>,
    ) -> Result<()> {
        let widget = || target.context("expected an Android widget selector");
        let node = target.map(|v| v.0);
        match self {
            Self::Fill { text } => {
                let (index, _) = widget()?;
                d.call(json!({"op":"fill","text":text,"node":index}))
                    .await?;
            }
            Self::InputType { text } => {
                // Avoid queuing long sequences in the system input API.
                // Each batch requires a fresh foreground package check.
                if !text.is_empty() {
                    let mut chars = text.chars().peekable();
                    while chars.peek().is_some() {
                        let chunk = chars.by_ref().take(32).collect::<String>();
                        d.call(json!({"op":"type","text":chunk})).await?;
                    }
                }
            }
            Self::Press { key } => {
                let code = key_code(&key)?;
                if let Some((_, area)) = target {
                    path(d, node, [area.center()?], &[], 1, 0.0).await?;
                }
                d.call(json!({"op":"press","key":code})).await?;
            }
            Self::Tap { duration } => {
                path(
                    d,
                    node,
                    [widget()?.1.center()?],
                    &[],
                    1,
                    duration.unwrap_or_default(),
                )
                .await?
            }
            Self::LongTap => path(d, node, [widget()?.1.center()?], &[], 1, 750.0).await?,
            Self::InputTap { point } => path(d, None, [point], &[], 1, 0.0).await?,
            Self::Drag { dest, speed } => {
                let from = widget()?.1.center()?;
                path(
                    d,
                    node,
                    [from],
                    &[[dest]],
                    from.steps(dest, speed, 1200.0)?,
                    600.0,
                )
                .await?;
            }
            Self::InputDrag { from, to, steps } => {
                path(d, None, [from], &[[to]], steps, 600.0).await?
            }
            Self::InputSwipe {
                from,
                segments,
                steps,
            } => {
                ensure!(!segments.is_empty(), "expected Android swipe segments");
                let points = segments.into_iter().map(|p| [p]).collect::<Vec<_>>();
                path(d, None, [from], &points, steps, 0.0).await?;
            }
            Self::Swipe {
                direction,
                percent,
                speed,
            } => {
                let [a, b] = widget()?.1.axis(direction, percent)?;
                path(d, node, [a], &[[b]], a.steps(b, speed, 2000.0)?, 0.0).await?;
            }
            Self::Scroll {
                direction,
                percent,
                speed,
            } => {
                ensure!(
                    percent > 0.0 && percent <= 16.0,
                    "expected a positive scroll percentage up to 16"
                );
                let mut remaining = percent;
                let mut target = node;
                while remaining > 0.0 {
                    // Scrolling content down moves the finger up. After
                    // the first stroke the original node may have moved.
                    let [b, a] = widget()?.1.axis(direction, remaining.min(1.0))?;
                    path(d, target, [a], &[[b]], a.steps(b, speed, 1000.0)?, 0.0).await?;
                    target = None;
                    remaining -= 1.0;
                }
            }
            Self::Fling { direction, speed } => {
                let [b, a] = widget()?.1.axis(direction, 0.8)?;
                path(d, node, [a], &[[b]], a.steps(b, speed, 7500.0)?, 0.0).await?;
            }
            Self::PinchOpen { percent, speed } | Self::PinchClose { percent, speed } => {
                let area = widget()?.1;
                let outer = area.axis(AndroidDirection::Right, percent)?;
                let inner = area.axis(AndroidDirection::Right, 0.04 * percent)?;
                let (from, to) = if matches!(self, Self::PinchOpen { .. }) {
                    (inner, outer)
                } else {
                    (outer, inner)
                };
                path(
                    d,
                    node,
                    from,
                    &[to],
                    from[0].steps(to[0], speed, 1500.0)?,
                    0.0,
                )
                .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directions_and_key_names() -> Result<()> {
        let area = AndroidBounds {
            x: 10,
            y: 20,
            width: 100,
            height: 60,
        };
        let [a, b] = area.axis(AndroidDirection::Left, 1.0)?;
        assert!(a.x > b.x && a.x < 110.0 && b.x >= 10.0);
        assert!(area.axis(AndroidDirection::Up, 1.1).is_err());
        assert_eq!(key_code("MediaPlayPause")?, "KEYCODE_MEDIA_PLAY_PAUSE");
        assert_eq!(key_code("DialCenter")?, "KEYCODE_DPAD_CENTER");
        assert_eq!(key_code("\n")?, "KEYCODE_ENTER");
        Ok(())
    }
}
