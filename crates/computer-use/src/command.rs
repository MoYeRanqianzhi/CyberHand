//! Desktop requests contain only validated action types and caller identity.
//! File destinations stay with the caller, including when using IPC.
use crate::{
    access,
    config::{Detail, Input},
    desktop,
    screenshot::Screenshot,
    session,
};
use anyhow::{Result, bail, ensure};
use clap::{Args, Parser};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::env;

#[derive(Args, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Options {
    /// Resume a CyberHand task UUID. Defaults to CYBERHAND_SESSION, then a new task.
    #[arg(long, conflicts_with = "resume")]
    pub session: Option<String>,
    /// Resume the latest task for the calling agent, or this directory if unidentified.
    #[arg(long = "continue")]
    pub resume: bool,
    #[arg(long, value_enum, default_value = "coordinate")]
    pub input: Input,
    /// Select a display for this request. Pointer coordinates start at its top left.
    #[arg(long)]
    pub display: Option<String>,
    /// Hide the agent cursor if allowed in the user configuration.
    #[arg(long)]
    pub no_cursor: bool,
    #[arg(long, value_enum)]
    pub cursor_detail: Option<Detail>,
    /// Set and remember an accessibility cursor color in #RRGGBB format.
    #[arg(long)]
    pub cursor_color: Option<String>,
    #[arg(long, conflicts_with = "window_id")]
    pub app: Option<String>,
    #[arg(long)]
    pub window_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "action",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum Action {
    ListDisplays,
    /// Inspect the live system pointer without acquiring physical input.
    Pointer,
    Screenshot,
    /// Capture a single rectangle. Its origin is a signed desktop point
    /// unless the request explicitly selects a display.
    ScreenshotRegion(desktop::Region),
    Coordinate(desktop::Action),
    Snapshot,
    ListWindows,
    Accessibility(access::Action),
}

// Parse the flat coordinate list directly into typed points. A drawing can
// contain thousands of numbers and needs no intermediate JSON value tree.
#[derive(Parser)]
#[command(name = "stroke", disable_help_flag = true)]
struct Stroke {
    #[arg(long, value_name = "MS")]
    duration_ms: u64,
    #[arg(long, value_enum, default_value = "left")]
    button: desktop::Button,
    #[arg(num_args = 4.., allow_negative_numbers = true, value_name = "X Y")]
    coordinates: Vec<i32>,
}

impl Stroke {
    fn action(self) -> Result<desktop::Action> {
        let (points, extra) = self.coordinates.as_chunks::<2>();
        ensure!(
            extra.is_empty() && (2..=desktop::MAX_STROKE_POINTS).contains(&points.len()),
            "stroke requires 2 to {} coordinate pairs",
            desktop::MAX_STROKE_POINTS
        );
        Ok(desktop::Action::Stroke {
            points: points.to_vec(),
            duration_ms: self.duration_ms,
            button: self.button,
        })
    }
}

impl Action {
    pub fn input(&self) -> Input {
        match self {
            Self::ListDisplays
            | Self::Pointer
            | Self::Screenshot
            | Self::ScreenshotRegion(_)
            | Self::Coordinate(_) => Input::Coordinate,
            Self::Snapshot | Self::ListWindows | Self::Accessibility(_) => Input::Accessibility,
        }
    }

    /// The optional delivery policy is deliberately absent from the wire action.
    pub fn parse(input: Input, args: &[String]) -> Result<(Self, Option<Screenshot>)> {
        let name = args.first().map(String::as_str);
        let action = match (input, name) {
            (Input::Coordinate, Some("list-displays")) if args.len() == 1 => Self::ListDisplays,
            (Input::Coordinate, Some("pointer")) if args.len() == 1 => Self::Pointer,
            (Input::Coordinate, Some("screenshot")) => {
                let options = Screenshot::try_parse_from(args)?;
                let action = match options.region.as_slice() {
                    [] => Self::Screenshot,
                    &[x, y, w, h] => Self::ScreenshotRegion(desktop::Region {
                        at: [x, y],
                        size: [w, h],
                    }),
                    // A Vec collects every occurrence of the four arguments.
                    // Reject ambiguity before opening a session or a file.
                    _ => bail!("specify --region only once"),
                };
                return Ok((action, Some(options)));
            }
            (Input::Coordinate, Some("stroke")) => {
                Self::Coordinate(Stroke::try_parse_from(args)?.action()?)
            }
            (Input::Accessibility, Some("snapshot")) if args.len() == 1 => Self::Snapshot,
            (Input::Accessibility, Some("list-windows")) if args.len() == 1 => Self::ListWindows,
            (Input::Coordinate, _) => {
                Self::Coordinate(serde_json::from_value(action_value(input, args)?)?)
            }
            (Input::Accessibility, _) => {
                Self::Accessibility(serde_json::from_value(action_value(input, args)?)?)
            }
        };
        Ok((action, None))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub(crate) caller: String,
    pub(crate) directory: String,
}

impl Options {
    // Resolve environment selectors in the invoking process. A service started
    // in another repository or agent thread must never supply these defaults.
    pub fn resolve(&mut self) -> Result<Origin> {
        if self.session.is_none() && !self.resume {
            self.session = env::var("CYBERHAND_SESSION").ok().filter(|s| !s.is_empty());
        }
        Ok(Origin {
            caller: session::caller(|k| env::var(k).ok()),
            directory: session::directory()?,
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            !(self.resume && self.session.is_some()),
            "--session and --continue are mutually exclusive"
        );
        // Reject malformed selectors before competing for physical input.
        // The store also checks IDs at the point where they become paths.
        if let Some(id) = &self.session {
            ensure!(session::valid(id), "invalid CyberHand session ID");
        }
        ensure!(
            self.app.is_none() || self.window_id.is_none(),
            "choose --app or --window-id"
        );
        for target in self.app.iter().chain(&self.window_id) {
            ensure!(
                (1..=4096).contains(&target.len()) && !target.contains('\0'),
                "invalid accessibility target"
            );
        }
        if let Some(id) = &self.display {
            ensure!(
                self.input == Input::Coordinate,
                "--display requires coordinate input"
            );
            ensure!(
                !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control),
                "invalid display ID"
            );
        }
        if self.input == Input::Coordinate {
            ensure!(
                self.cursor_color.is_none(),
                "coordinate cursor is always black; --cursor-color requires accessibility"
            );
            ensure!(
                self.app.is_none() && self.window_id.is_none(),
                "--app and --window-id require accessibility"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub options: Options,
    pub action: Action,
    pub(crate) origin: Origin,
}

impl Request {
    pub(crate) fn validate(&self) -> Result<()> {
        // A peer supplies the origin as data for history matching. Neither
        // string is ever resolved as a path or used as a service setting.
        let Origin { caller, directory } = &self.origin;
        ensure!(
            caller.len() <= 4096
                && !caller.contains('\0')
                && (1..=128 * 1024).contains(&directory.len())
                && !directory.contains('\0'),
            "invalid desktop request origin"
        );
        ensure!(
            self.action.input() == self.options.input,
            "action does not match input mode"
        );
        Ok(())
    }

    /// A typed action determines its backend. Reusing a task is always explicit.
    pub fn new(action: Action, mut options: Options) -> Result<Self> {
        options.input = action.input();
        let origin = options.resolve()?;
        Ok(Self {
            options,
            action,
            origin,
        })
    }
}

fn action_value(mode: Input, args: &[String]) -> Result<Value> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let n = |s: &str| s.parse::<i32>();
    Ok(match (mode, words.as_slice()) {
        (Input::Coordinate, [op @ ("move" | "click" | "double"), x, y]) => {
            json!({"type":op,"at":[n(x)?,n(y)?]})
        }
        (Input::Coordinate, [op @ ("click" | "double"), x, y, b]) => {
            json!({"type":op,"at":[n(x)?,n(y)?],"button":b})
        }
        (Input::Coordinate, ["drag", x, y, a, b, button @ ..]) if button.len() <= 1 => {
            json!({"type":"drag","at":[n(x)?,n(y)?],"to":[n(a)?,n(b)?],
                "button":button.first().copied().unwrap_or("left")})
        }
        (Input::Coordinate, ["scroll", dx, dy]) => json!({"type":"scroll","dx":n(dx)?,"dy":n(dy)?}),
        (Input::Coordinate, ["scroll", dx, dy, "--at", x, y]) => {
            json!({"type":"scroll","dx":n(dx)?,"dy":n(dy)?,"at":[n(x)?,n(y)?]})
        }
        (Input::Coordinate, ["press", key]) => json!({"type":"press","key":key}),
        (Input::Coordinate, ["text", text]) => json!({"type":"text","text":text}),
        (Input::Coordinate, ["wait", ms]) => json!({"type":"wait","ms":n(ms)?}),
        (
            Input::Accessibility,
            [
                op @ ("click" | "toggle" | "check" | "uncheck" | "expand" | "collapse"
                | "scroll-to"),
                id,
            ],
        ) => json!({"type":op,"ref":id}),
        (Input::Accessibility, ["set-value", id, text]) => {
            json!({"type":"set-value","ref":id,"text":text})
        }
        (Input::Accessibility, ["scroll", id, direction, amount]) => {
            json!({"type":"scroll","ref":id,"direction":direction,"amount":n(amount)?})
        }
        _ => bail!("invalid action or arguments for selected input mode"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointer_is_a_read_only_coordinate_query() -> Result<()> {
        let args = ["pointer".to_owned()];
        let (action, delivery) = Action::parse(Input::Coordinate, &args)?;
        assert!(matches!(action, Action::Pointer));
        assert!(delivery.is_none());
        assert_eq!(serde_json::to_value(action)?, json!({"kind":"pointer"}));
        assert!(Action::parse(Input::Accessibility, &args).is_err());
        assert!(Action::parse(Input::Coordinate, &["pointer".into(), "1".into()]).is_err());
        Ok(())
    }

    #[test]
    fn screenshot_region_keeps_file_delivery_out_of_ipc() -> Result<()> {
        let parse = |args: &str| {
            let args = args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            Action::parse(Input::Coordinate, &args)
        };
        let (action, delivery) = parse("screenshot --region -125 -4 101 75 --output private.jpg")?;
        assert!(delivery.is_some());
        let wire = serde_json::to_value(action)?;
        assert_eq!(
            wire,
            json!({
                "kind":"screenshot-region", "action":{"at":[-125,-4],"size":[101,75]}
            })
        );
        assert!(matches!(
            serde_json::from_value::<Action>(wire)?,
            Action::ScreenshotRegion(_)
        ));
        assert!(matches!(
            parse("screenshot --base64")?.0,
            Action::Screenshot
        ));
        for invalid in [
            "screenshot --region 0 1 2",
            "screenshot --region 0 0 4 4 --region 0 0 5 5",
            "screenshot --region 0 0 4 4 --base64 file.jpg",
            "screenshot --region 2147483648 0 1 1",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn coordinate_arguments() {
        let args = |a: &str| a.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        for cmd in [
            "drag 3 1 5 8",
            "click 0 0 right",
            "scroll 0 -1",
            "press ctrl+l",
            "text value",
        ] {
            let value = action_value(Input::Coordinate, &args(cmd)).unwrap();
            serde_json::from_value::<crate::desktop::Action>(value).unwrap();
        }
        assert!(action_value(Input::Accessibility, &args("click 2 3")).is_err());
    }

    #[test]
    fn gestures_keep_signed_points_buttons_and_scroll_targets() -> Result<()> {
        let parse = |cmd: &str| -> Result<desktop::Action> {
            let args = cmd
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let (Action::Coordinate(action), None) = Action::parse(Input::Coordinate, &args)?
            else {
                bail!("expected coordinate input")
            };
            Ok(action)
        };
        assert!(matches!(
            parse("double 30 40 right")?,
            desktop::Action::Double {
                at: [30, 40],
                button: desktop::Button::Right
            }
        ));
        assert!(matches!(
            parse("drag -50 12 99 74 middle")?,
            desktop::Action::Drag {
                at: [-50, 12],
                to: [99, 74],
                button: desktop::Button::Middle
            }
        ));
        assert!(matches!(
            parse("scroll -2 3 --at -100 40")?,
            desktop::Action::Scroll {
                dx: -2,
                dy: 3,
                at: Some([-100, 40])
            }
        ));
        let action = parse("stroke --duration-ms 500 --button middle -7 9 8 10 0 -1")?;
        assert_eq!(
            serde_json::to_value(action)?,
            json!({
                "type":"stroke","button":"middle","duration_ms":500,"points":[[-7,9],[8,10],[0,-1]]
            })
        );
        assert!(matches!(
            parse("stroke --duration-ms 20 3 4 5 6")?,
            desktop::Action::Stroke {
                button: desktop::Button::Left,
                ..
            }
        ));
        for bad in [
            "double 1 2 mystery",
            "drag 1 2 3 4 left right",
            "scroll 0 1 --at 2",
            "stroke 1 2 3 4",
            "stroke --duration-ms 50 1 2",
            "stroke --duration-ms 50 1 2 3 4 5",
            "stroke --button other --duration-ms 50 1 2 3 4",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }
}
