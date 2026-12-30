//! A pointer can move while the caller is thinking. Compare observations
//! at input boundaries, independently of the held-key state and the stop
//! token. A position alone cannot identify who moved the system pointer.
use super::{Action, Desktop, InputError, Point};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    hash::{DefaultHasher, Hash, Hasher},
    time::Duration,
};

/// Evidence from the shared system pointer, never a request to stop a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerChange {
    /// The pointer changed between observations outside a confirmed move.
    Moved,
    /// Movement continued during the input check or a gesture.
    Moving,
    /// The pointer and the focused destination both changed.
    FocusChanged,
    /// The requested pixel was not confirmed before the deadline.
    TargetMissed,
    /// The compositor does not expose an independent pointer position.
    Unverified,
}

/// All positions are physical desktop pixels, even for a scoped display.
/// A changed pointer may have crossed onto another output. Converting it
/// to the selected display or clamping it would invent a false position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerNotice {
    pub kind: PointerChange,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Point>,
}

impl PointerNotice {
    /// Use the same small, trusted vocabulary in native, CLI and model
    /// receipts. Never interpolate application names or window text.
    pub fn receipt(self) -> Value {
        let message = match self.kind {
            PointerChange::Moved => {
                "The pointer moved outside this action. The user may have interacted with the desktop. Check the current target."
            }
            PointerChange::Moving => {
                "The pointer is moving independently. Wait for it to settle and inspect the desktop before continuing."
            }
            PointerChange::FocusChanged => {
                "The pointer moved and focus changed. Inspect the current window before continuing."
            }
            PointerChange::TargetMissed => {
                "The pointer did not reach the target. Check the current pointer and desktop before retrying."
            }
            PointerChange::Unverified => {
                "The compositor did not expose the pointer position. The landing could not be verified."
            }
        };
        let mut receipt = json!(self);
        receipt["space"] = json!("desktop");
        receipt["message"] = json!(message);
        receipt
    }
}

// The last observation, unlike expected.at, is never an unconfirmed move.
// A focus fingerprint is meaningful only for equality on this desktop.
// It must never be used to address a window or exposed to a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Anchor {
    at: Point,
    focus: Option<u64>,
    // A passive wait can report a change, but the model has not received
    // a new view. Keep the original target for the next input check and
    // remember just the last point reported to avoid duplicate notices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reported: Option<Point>,
}

impl Anchor {
    fn changed_focus(self, current: Self) -> bool {
        matches!((self.focus, current.focus), (Some(old), Some(new)) if old != new)
    }

    fn classify(self, first: Point, current: Self) -> PointerChange {
        if current.at != first {
            PointerChange::Moving
        } else if self.changed_focus(current) {
            PointerChange::FocusChanged
        } else {
            PointerChange::Moved
        }
    }
}

#[derive(Default)]
pub(super) struct PointerState {
    initial: Cell<Option<Anchor>>,
    anchor: Cell<Option<Anchor>>,
    notice: Cell<Option<PointerNotice>>,
    // A delegated execution and its parent have separate receipt channels.
    // The worker drains each notice once. Its caller sees only the latest.
    delivered: Cell<Option<PointerNotice>>,
}

impl PointerState {
    fn note(&self, kind: PointerChange, actual: Option<Point>, target: Option<Point>) {
        // Keep one receipt per tool call, regardless of the number of
        // samples or actions. A failed landing takes precedence over an
        // earlier, harmless change in the same batch.
        if kind == PointerChange::Moved
            && self
                .notice
                .get()
                .is_some_and(|n| n.kind != PointerChange::Moved)
        {
            return;
        }
        self.notice.set(Some(PointerNotice {
            kind,
            previous: self.anchor.get().map(|a| a.at),
            actual,
            target,
        }));
    }
}

impl Desktop {
    /// Consume once per receipt. A fresh desktop or an ordinary successful
    /// gesture produces no notice. There is no idle polling or event log.
    pub fn take_pointer_notice(&self) -> Option<PointerNotice> {
        let notice = self.pointer.notice.take()?;
        self.pointer.delivered.set(Some(notice));
        Some(notice)
    }

    pub(crate) fn final_pointer_notice(&self) -> Option<PointerNotice> {
        self.pointer.notice.get().or(self.pointer.delivered.get())
    }

    pub(crate) fn restore_pointer(&self, anchor: Option<Anchor>) {
        self.pointer.initial.set(anchor);
        self.pointer.anchor.set(anchor);
        self.pointer.notice.set(None);
        self.pointer.delivered.set(None);
    }

    pub(crate) fn pointer_changed(&self) -> bool {
        self.pointer.initial.get() != self.pointer.anchor.get()
    }

    pub(crate) fn pointer_anchor(&self) -> Option<Anchor> {
        self.pointer.anchor.get()
    }

    fn sample(&self, at: Point) -> Anchor {
        // Missing focus information (e.g. an empty X11 root) must not
        // disable pointer actions or be mistaken for a window switch.
        let focus = self.native.keyboard_target().ok().map(|id| {
            let mut hash = DefaultHasher::new();
            id.hash(&mut hash);
            hash.finish()
        });
        Anchor {
            at,
            focus,
            reported: None,
        }
    }

    fn observed_point(&self) -> Option<Point> {
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            return n.observed_point();
        }
        self.native.point().ok()
    }

    /// Mark a frame actually supplied to the caller. Continuous capture
    /// workers must not advance this baseline for frames the model never
    /// saw. A fresh observation supersedes the old focus check.
    pub fn observe_pointer(&self) {
        self.observe_boundary(true);
    }

    pub(super) fn observe_boundary(&self, fresh_view: bool) {
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            n.take_deviation();
        }
        if let Some(at) = self.observed_point() {
            if let Some(mut last) = self.pointer.anchor.get()
                && last.at != at
            {
                if last.reported != Some(at) {
                    self.pointer.note(PointerChange::Moved, Some(at), None);
                }
                // A passive wait inside a batch is not a new observation.
                // The next input must still check for continued movement,
                // an invalid scroll target or a switch to another window.
                if !fresh_view {
                    last.reported = Some(at);
                    self.pointer.anchor.set(Some(last));
                    return;
                }
            }
            self.pointer.anchor.set(Some(self.sample(at)));
        }
    }

    pub(super) fn remember_landing(&self, at: Point) {
        // Wayland reports the observed hotspot with output-dependent
        // rounding. Never store its virtual device's commanded position
        // as if the compositor had independently reported that pixel.
        #[cfg(target_os = "linux")]
        if self.wayland().is_some() {
            self.pointer
                .anchor
                .set(self.observed_point().map(|p| self.sample(p)));
            return;
        }
        self.pointer.anchor.set(Some(self.sample(at)));
    }

    // A glide or held stroke already reads the seat on each sample. Use
    // the previous physical pixel so a display-local path is not compared
    // to global coordinates. Wayland acknowledges a coalesced trajectory
    // separately and must never be checked against its synthetic seat.
    pub(super) fn check_path(&self, expected: Point, actual: Point) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            if let Some(at) = n.take_deviation() {
                self.pointer
                    .note(PointerChange::Moving, Some(at), Some(expected));
                self.remember_landing(at);
                return Err(InputError::PointerBusy.into());
            }
            return Ok(());
        }
        if actual != expected {
            self.pointer
                .note(PointerChange::Moving, Some(actual), Some(expected));
            self.remember_landing(actual);
            return Err(InputError::PointerBusy.into());
        }
        Ok(())
    }

    // Use the position already collected with held inputs. Only a drift
    // pays for a second sample. No synthetic mouse event is sent while
    // checking whether the user is still moving or has switched windows.
    pub(super) async fn before_input(&self, action: &Action) -> Result<Point> {
        let at = if action.at().is_some() || matches!(action, Action::Scroll { .. }) {
            self.ready().await.inspect_err(|error| {
                // A held button or focus switch can fail the existing
                // preflight before it returns a point. Preserve that error
                // and still report any drift while no input has been sent.
                if error.is::<InputError>() {
                    self.observe_boundary(false);
                }
            })?
        } else {
            // Keyboard gestures have their own held-input checks.
            self.native.point()?
        };
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            n.take_deviation();
        }
        let Some(previous) = self.pointer.anchor.get() else {
            return Ok(at);
        };
        #[cfg(target_os = "linux")]
        let at = if self.wayland().is_some() {
            let Some(point) = self.observed_point() else {
                return Ok(at);
            };
            point
        } else {
            at
        };
        if previous.at == at {
            return Ok(at);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.native.interrupt.check()?;
        let now = self.ready().await?;
        #[cfg(target_os = "linux")]
        let now = if self.wayland().is_some() {
            let Some(observed) = self.observed_point() else {
                // Losing the metadata stream mid-check cannot certify
                // that the pointer stopped at the virtual seat's pixel.
                self.pointer.note(PointerChange::Unverified, None, None);
                return Err(InputError::PointerBusy.into());
            };
            observed
        } else {
            now
        };
        let sample = self.sample(now);
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            n.take_deviation();
        }
        let kind = previous.classify(at, sample);
        // A wheel gesture without an explicit point inherits the user's
        // new location. Even a stationary change can redirect that input.
        let implicit_scroll = matches!(action, Action::Scroll { at: None, .. });
        if kind != PointerChange::Moved || implicit_scroll || previous.reported != Some(now) {
            self.pointer.note(kind, Some(now), None);
        }
        self.pointer.anchor.set(Some(sample));
        ensure!(kind != PointerChange::Moving, InputError::PointerBusy);
        ensure!(
            kind != PointerChange::FocusChanged,
            InputError::FocusChanged
        );
        ensure!(!implicit_scroll, InputError::PointerMoved);
        Ok(now)
    }

    // Do not keep grabbing the pointer back while someone is using it.
    // A compositor may lag a sent move, so re-read briefly on a mismatch.
    // A timely match has no sleeps, and no confirmation sends more input.
    pub(super) async fn verify_landing(&self, mut actual: Point) -> Result<()> {
        let target = self.expected.get().at;
        #[cfg(target_os = "linux")]
        if let Some(n) = self.wayland() {
            if let Err(error) = n.confirm().await {
                if error.is::<InputError>() {
                    self.pointer.note(
                        PointerChange::TargetMissed,
                        n.observed_point(),
                        Some(target),
                    );
                }
                return Err(error);
            }
            if let Some(at) = n.take_deviation() {
                self.pointer
                    .note(PointerChange::TargetMissed, Some(at), Some(target));
                self.remember_landing(at);
                return Err(InputError::PointerUnreachable.into());
            }
            if n.observed_point().is_none() {
                self.pointer
                    .note(PointerChange::Unverified, None, Some(target));
            }
            return Ok(());
        }
        for delay in [2, 4, 8] {
            if actual == target {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
            self.native.interrupt.check()?;
            actual = self.ready().await?;
        }
        if actual != target {
            self.pointer
                .note(PointerChange::TargetMissed, Some(actual), Some(target));
            self.remember_landing(actual);
            return Err(InputError::PointerUnreachable.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn distinguish_a_stationary_change_from_a_live_conflict() {
        let last = Anchor {
            at: [13, 17],
            focus: Some(8),
            reported: None,
        };
        let now = Anchor {
            at: [-20, 64],
            focus: Some(8),
            reported: None,
        };
        assert_eq!(last.classify(now.at, now), PointerChange::Moved);
        assert_eq!(last.classify([0, 0], now), PointerChange::Moving);
        let other = Anchor {
            focus: Some(11),
            ..now
        };
        assert_eq!(last.classify(other.at, other), PointerChange::FocusChanged);
        let unknown = Anchor {
            focus: None,
            ..other
        };
        assert_eq!(last.classify(unknown.at, unknown), PointerChange::Moved);
    }

    #[test]
    fn a_missed_landing_wins_over_an_earlier_movement() -> Result<()> {
        let state = PointerState::default();
        state.note(PointerChange::Moved, Some([4, 8]), None);
        state.note(PointerChange::TargetMissed, Some([-4, 8]), Some([55, 1]));
        state.note(PointerChange::Moved, Some([33, 2]), None);
        let notice = state.notice.take().unwrap();
        let value = notice.receipt();
        assert_eq!(value["kind"], "target_missed");
        assert_eq!(value["space"], "desktop");
        assert_eq!(value["target"], json!([55, 1]));
        assert_eq!(value["actual"], json!([-4, 8]));
        assert_eq!(serde_json::from_value::<PointerNotice>(value)?, notice);
        assert!(state.notice.get().is_none());
        Ok(())
    }

    #[test]
    fn pointer_cache_is_private_to_one_desktop_session() -> Result<()> {
        let home = tempfile::tempdir()?;
        let open = |id| Session::open(home.path(), id, false, String::new(), String::new());
        let first = open(None)?;
        let id = first.id.clone();
        let old = Anchor {
            at: [i32::MIN + 1, i32::MAX],
            focus: Some(u64::MAX),
            reported: Some([i32::MAX, i32::MIN]),
        };
        let new = Anchor {
            at: [1, 1],
            focus: None,
            reported: None,
        };
        assert_eq!(first.pointer_anchor(), None);
        first.remember_pointer(Some(old))?;
        assert_eq!(first.pointer_anchor(), Some(old));
        assert_eq!(open(None)?.pointer_anchor(), None);
        drop(first);
        let resumed = open(Some(id))?;
        assert_eq!(resumed.pointer_anchor(), Some(old));
        resumed.remember_pointer(Some(new))?;
        assert_eq!(resumed.pointer_anchor(), Some(new));
        resumed.remember_pointer(None)?;
        assert_eq!(resumed.pointer_anchor(), None);
        assert!(resumed.history.is_empty());
        Ok(())
    }
}
