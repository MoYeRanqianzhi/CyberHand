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
use clap::{Args, Parser, ValueEnum};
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
    /// Glide to coordinate targets. Use --smooth=false for instant movement.
    #[arg(long = "smooth", alias = "smooth-pointer", num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smooth_pointer: Option<bool>,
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
    /// A click-through presentation, independent of both input backends.
    Annotate(Vec<crate::annotation::Edit>),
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

// Keep the suffix outside the individual pointer grammars. In particular,
// a text payload that looks like an option is always literal text.
fn coordinate(args: &[String]) -> Result<desktop::Action> {
    use desktop::Action as A;
    let (args, modifiers) = match args {
        [rest @ .., option, names] if option == "--modifiers" && !rest.is_empty() => {
            let modifiers = names
                .split('+')
                .map(|name| desktop::Modifier::from_str(name, true).map_err(anyhow::Error::msg))
                .collect::<Result<Vec<_>>>()?;
            (rest, Some(modifiers))
        }
        _ => (args, None),
    };
    let action = match args {
        [op, ..] if op == "stroke" => Stroke::try_parse_from(args)?.action()?,
        [op, key, flag, ms] if op == "press" && flag == "--duration-ms" => A::Hold {
            key: key.clone(),
            duration_ms: ms.parse()?,
        },
        [op, rest @ .., flag, ms] if op == "click" && flag == "--duration-ms" => {
            // An unmoving stroke has the same cancellation, display checks
            // and button guard as a drag that pauses on its first vertex.
            let raw = action_value(Input::Coordinate, &args[..rest.len() + 1])?;
            let A::Click { at, button } = serde_json::from_value(raw)? else {
                unreachable!("click grammar only parses click actions")
            };
            A::Stroke {
                points: vec![at, at],
                duration_ms: ms.parse()?,
                button,
            }
        }
        _ => serde_json::from_value(action_value(Input::Coordinate, args)?)?,
    };
    if let Some(modifiers) = modifiers {
        let modified = A::Modified {
            modifiers,
            action: Box::new(action),
        };
        modified.gesture()?;
        Ok(modified)
    } else {
        Ok(action)
    }
}

impl Action {
    // Only new tasks and implicit resumes consult the agent and working
    // directory. A pointer probe never creates or resumes a task.
    fn needs_origin(&self, options: &Options) -> bool {
        options.session.is_none() && !matches!(self, Self::ListDisplays | Self::Pointer)
    }

    pub fn input(&self) -> Input {
        match self {
            Self::ListDisplays
            | Self::Annotate(_)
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
            (Input::Coordinate, Some("annotate")) => {
                Self::Annotate(crate::annotation::parse(&args[1..])?)
            }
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
            (Input::Accessibility, Some("snapshot")) if args.len() == 1 => Self::Snapshot,
            (Input::Accessibility, Some("list-windows")) if args.len() == 1 => Self::ListWindows,
            (Input::Accessibility, Some("find")) => {
                let query = access::Query::try_parse_from(args)?;
                query.validate()?;
                Self::Accessibility(access::Action::Find(query))
            }
            (Input::Coordinate, _) => Self::Coordinate(coordinate(args)?),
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

impl Origin {
    fn current() -> Result<Self> {
        Ok(Self {
            caller: session::caller(|k| env::var(k).ok()),
            directory: session::directory()?,
        })
    }
}

impl Options {
    // Resolve environment selectors in the invoking process. A service started
    // in another repository or agent thread must never supply these defaults.
    fn apply_environment(&mut self) {
        if self.session.is_none() && !self.resume {
            self.session = env::var("CYBERHAND_SESSION").ok().filter(|s| !s.is_empty());
        }
    }
    pub fn resolve(&mut self) -> Result<Origin> {
        self.apply_environment();
        Origin::current()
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
        } else {
            ensure!(
                self.smooth_pointer.is_none(),
                "--smooth requires coordinate input"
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
                && directory.len() <= 128 * 1024
                && (!directory.is_empty() || !self.action.needs_origin(&self.options))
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
        options.apply_environment();
        Self::build(action, options, Origin::current)
    }

    /// Construct a request for a host that multiplexes conversations in
    /// one process. Use the same namespaced ID as `session::caller` to share
    /// a task with a shell client. Environment variables are intentionally
    /// ignored here. A missing identity cannot safely resume by directory
    /// in a shared host. A concrete task UUID remains an explicit selector.
    pub fn for_caller(action: Action, options: Options, caller: String) -> Result<Self> {
        ensure!(
            !options.resume || !caller.trim().is_empty(),
            "missing caller identity for resume, pass a CyberHand session UUID"
        );
        Self::build(action, options, || {
            Ok(Origin {
                caller,
                directory: session::directory()?,
            })
        })
    }

    fn build(
        action: Action,
        mut options: Options,
        origin: impl FnOnce() -> Result<Origin>,
    ) -> Result<Self> {
        options.input = action.input();
        // Canonicalizing a path can touch the filesystem or a network
        // mount. Never do it for a query or an already identified task.
        let origin = if action.needs_origin(&options) {
            origin()?
        } else {
            Origin {
                caller: String::new(),
                directory: String::new(),
            }
        };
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
                op @ ("read" | "focus" | "select" | "click" | "toggle" | "check" | "uncheck"
                | "expand" | "collapse" | "scroll-to"),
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
    fn multiplexed_requests_require_an_identity_to_resume() -> Result<()> {
        let resume = || Options {
            resume: true,
            ..Options::default()
        };
        assert!(Request::for_caller(Action::Screenshot, resume(), String::new()).is_err());
        let first = Request::for_caller(
            Action::Screenshot,
            Options::default(),
            "PI_SESSION_ID:one".into(),
        )?;
        let second = Request::for_caller(Action::Screenshot, resume(), "PI_SESSION_ID:two".into())?;
        assert_eq!(first.origin.caller, "PI_SESSION_ID:one");
        assert!(first.options.session.is_none());
        assert_eq!(second.origin.caller, "PI_SESSION_ID:two");
        assert_eq!(first.origin.directory, second.origin.directory);
        Ok(())
    }

    #[test]
    fn semantic_queries_round_trip_over_the_same_wire_as_cli_requests() -> Result<()> {
        let parse = |cmd: &str| {
            let words = cmd.split_whitespace().map(String::from).collect::<Vec<_>>();
            Action::parse(Input::Accessibility, &words)
        };
        let (find, None) = parse("find --role Button --name Blue --focused")? else {
            unreachable!()
        };
        let wire = serde_json::to_value(find)?;
        assert_eq!(
            wire,
            json!({"kind":"accessibility","action":{
                "type":"find","role":"Button","name":"Blue","focused":true
            }})
        );
        assert!(matches!(
            serde_json::from_value::<Action>(wire)?,
            Action::Accessibility(access::Action::Find(_))
        ));
        for op in ["read", "focus", "select"] {
            assert_eq!(
                serde_json::to_value(parse(&format!("{op} @sabc:e2"))?.0)?,
                json!({"kind":"accessibility","action":{"type":op,"ref":"@sabc:e2"}})
            );
            assert!(parse(&format!("{op} 1 2")).is_err());
        }
        for invalid in [
            "find",
            "find --name",
            "find --value secret",
            "find --role a --role b",
            "read",
            "read a b",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn missing_origin_is_valid_only_when_history_lookup_is_unnecessary() -> Result<()> {
        let mut request = Request::new(Action::Pointer, Options::default())?;
        assert!(request.origin.directory.is_empty() && request.origin.caller.is_empty());
        request.validate()?;
        request.action = Action::Screenshot;
        request.options.session = None;
        assert!(request.validate().is_err());
        request.options.resume = true;
        assert!(request.validate().is_err());
        let request = Request::new(
            Action::Screenshot,
            Options {
                session: Some(uuid::Uuid::new_v4().to_string()),
                ..Default::default()
            },
        )?;
        assert!(request.origin.directory.is_empty());
        request.validate()?;
        let implicit = Request::new(
            Action::Screenshot,
            Options {
                resume: true,
                ..Default::default()
            },
        )?;
        assert_eq!(implicit.origin.directory, session::directory()?);
        implicit.validate()
    }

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
        assert_eq!(
            serde_json::to_value(parse(
                "click 1 2 right --duration-ms 75 --modifiers Ctrl+shift"
            )?)?,
            json!({"type":"modified","modifiers":["ctrl","shift"],"action":{
                "type":"stroke","points":[[1,2],[1,2]],"duration_ms":75,"button":"right"
            }})
        );
        assert!(matches!(
            parse("press ctrl+w --duration-ms 60")?,
            desktop::Action::Hold {
                duration_ms: 60,
                ..
            }
        ));
        assert!(matches!(
            parse("text --modifiers")?,
            desktop::Action::Text { .. }
        ));
        for command in [
            "click 1 2 --modifiers ctrl",
            "double 1 2 --modifiers super+alt",
            "drag -8 -2 3 4 middle --modifiers shift",
            "stroke --duration-ms 20 3 4 5 6 --modifiers ctrl+shift+alt+super",
            "scroll -2 3 --at -100 40 --modifiers ctrl",
        ] {
            let action = parse(command)?;
            assert!(matches!(action, desktop::Action::Modified { .. }));
            let wire = serde_json::to_vec(&action)?;
            let roundtrip: desktop::Action = serde_json::from_slice(&wire)?;
            assert_eq!(action.summary(), roundtrip.summary());
        }
        for bad in [
            "double 1 2 mystery",
            "drag 1 2 3 4 left right",
            "scroll 0 1 --at 2",
            "stroke 1 2 3 4",
            "stroke --duration-ms 50 1 2",
            "stroke --duration-ms 50 1 2 3 4 5",
            "stroke --button other --duration-ms 50 1 2 3 4",
            "click 1 2 --modifiers ctrl+ctrl",
            "drag 1 2 3 4 --modifiers ctrl+x",
            "double 1 2 --modifiers alt+",
            "text x --modifiers ctrl",
            "move 1 2 --modifiers ctrl",
            "wait 1 --modifiers shift",
            "press shift --duration-ms -1",
            "double 0 1 --duration-ms 2",
            "scroll 0 1 --modifiers ctrl --modifiers shift",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        Ok(())
    }
}
