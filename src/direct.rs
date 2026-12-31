//! One JSON grammar for direct desktop batches, shared by the script
//! host and the model tool. Validate the whole request before any input.
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::{
    Action, Options,
    config::Input,
    desktop::{Action as Gesture, Region},
};
use serde::Deserialize;
use serde_json::Value;

// The observation name also identifies its frame count and screen size
// in a tool result, including when compaction separates it from the frames.
pub(crate) const LIVE: &str = "live";

/// Keep the confirmed prefix even when a stop drops the desktop future.
/// The native batch updates its in-place receipt after every action. An
/// unfinished action can already have affected the target, even at zero.
pub(crate) struct Delivery<'a, F: FnMut(u64, bool)> {
    pub info: &'a mut Value,
    pub report: F,
}

impl<F: FnMut(u64, bool)> Drop for Delivery<'_, F> {
    fn drop(&mut self) {
        let count = self.info["executed"]
            .as_u64()
            .or_else(|| self.info["actions"].as_u64())
            .unwrap_or(0);
        // Validation rejects the complete batch before any dispatch.
        // Both a dropped future and a native error can lack a final status.
        let partial = self.info["reason"] == "user_stop"
            || self.info["status"].is_null() && self.info["error_code"] != "invalid_action";
        (self.report)(count, partial);
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Direct {
    pub pointer_id: Option<String>,
    pub cursor_name: Option<String>,
    pub cursor_summary: Option<String>,
    pub background: bool,
    pub actions: Vec<Value>,
    pub observe: Option<String>,
    pub region: Option<Region>,
    pub display: Option<String>,
    pub app: Option<String>,
    pub window_id: Option<String>,
}

/// Share the presentation contract between the lead and desktop worker.
/// Optional captions cannot change a window, pointer or session selector.
pub(crate) fn cursor_fields(fields: &mut Value) {
    fields["cursor_name"] = serde_json::json!({
        "type":"string", "maxLength":32,
        "description":"Optional short public name for this pointer until the task ends. This is a label only. Omit private details."
    });
    fields["cursor_summary"] = serde_json::json!({
        "type":"string", "maxLength":48,
        "description":"Optional public description of this step in the user's language. Omit sensitive data. Defaults to the current gesture and activity."
    });
}

pub(crate) fn validate_target(options: &Options) -> Result<()> {
    // Give model-facing field names and a concrete correction before
    // starting a desktop journal or contacting an execution model. Never
    // pick one of two conflicting targets on the model's behalf.
    if options.input == Input::Accessibility {
        ensure!(
            options.app.is_none() || options.window_id.is_none(),
            "Conflicting window selectors. For an exact window, keep window_id and omit app entirely. No actions ran."
        );
        ensure!(
            options.display.is_none(),
            "Omit display for accessibility. No actions ran."
        );
    } else {
        ensure!(
            options.app.is_none() && options.window_id.is_none(),
            "Only accessibility accepts app or window_id. Use accessibility for a window or omit both for coordinates. No actions ran."
        );
    }
    ensure!(
        options
            .app
            .iter()
            .chain(&options.window_id)
            .all(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')),
        "Use a nonempty app or window_id from list-windows, or omit both. No actions ran."
    );
    ensure!(
        options.display.as_ref().is_none_or(|s| !s.trim().is_empty()
            && s.len() <= 256
            && !s.chars().any(char::is_control)),
        "Use a display ID from list-displays, or omit display. No actions ran."
    );
    Ok(())
}

// A malformed gesture never reaches the core's batch validator. Keep
// its position just as we do for a well-formed but out-of-bounds action.
// Serde's underlying error can quote the supplied text or field name.
#[derive(Debug)]
pub(crate) struct InvalidAction(pub usize, &'static str);

impl std::fmt::Display for InvalidAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Invalid actions[{}]. {} No actions ran.", self.0, self.1)
    }
}

pub(crate) fn actions(args: &Direct, images: bool, live: bool) -> Result<Vec<Action>> {
    ensure!(args.actions.len() <= 32, "at most 32 actions");
    let mut ops = Vec::new();
    for (i, a) in args.actions.iter().enumerate() {
        let op = if a.get("ref").is_some() || a["type"] == "find" {
            Action::Accessibility(serde_json::from_value(a.clone()).context(InvalidAction(
                i,
                "Use find or a control ref without coordinates.",
            ))?)
        } else {
            Action::Coordinate(serde_json::from_value(a.clone()).context(InvalidAction(
                i,
                "Check the action type and fields. Use at for pixels or ref for a control.",
            ))?)
        };
        ops.push(op);
    }
    ensure!(
        args.region.is_none() || args.observe.as_deref() == Some("screenshot"),
        "region requires screenshot"
    );
    if let Some(view) = args.observe.as_deref() {
        let observation = match view {
            "screenshot" => {
                ensure!(images, "this model cannot receive images, use snapshot");
                args.region
                    .map(Action::ScreenshotRegion)
                    .unwrap_or(Action::Screenshot)
            }
            LIVE => {
                ensure!(
                    live && !args.background,
                    "live requires foreground computer_use on a main agent with live_video input"
                );
                // Observe-only requests need a real interval between samples.
                if ops.is_empty() {
                    ops.push(Action::Coordinate(Gesture::Wait { ms: 1000 }));
                }
                Action::Screenshot
            }
            "snapshot" => Action::Snapshot,
            "list-windows" => Action::ListWindows,
            "list-displays" | "pointer" if !ops.is_empty() => {
                bail!("Request {view} alone without actions. No actions ran.")
            }
            "list-displays" => Action::ListDisplays,
            "pointer" => Action::Pointer,
            _ => bail!(
                "Unknown observe value. Choose from the listed observations or omit observe for actions only."
            ),
        };
        ops.push(observation);
    }
    ensure!(!ops.is_empty(), "provide actions or observe");
    ensure!(
        ops.iter().all(|a| a.input() == ops[0].input()),
        "use separate calls for accessibility and coordinate operations"
    );
    Ok(ops)
}
