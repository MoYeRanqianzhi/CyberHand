//! Input held across separate requests on one exclusive desktop. Ownership
//! lives with this guard so a cancelled operation cannot strand a button or
//! key while the application waits for a later release instruction.
use super::{Action, Button, Desktop, Hold, KeyboardTarget, Point, Takeover};
#[cfg(target_os = "linux")]
use super::{Native, x11};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

#[cfg(windows)]
type Source = (usize, u32);
#[cfg(target_os = "linux")]
type Source = u32;

impl Desktop {
    /// Continue a gesture across command boundaries on the current output.
    /// Keep a single guard per desktop. Check it regularly while waiting for
    /// another command and drop it immediately on cancellation or takeover.
    pub fn input_sequence(&self) -> Result<InputSequence<'_>> {
        let expected = self.expected.get();
        ensure!(
            expected.keys == [0; 32] && expected.buttons == 0,
            "input already held"
        );
        ensure!(
            !self.sequence_active.replace(true),
            "input sequence already active"
        );
        Ok(InputSequence {
            desktop: self,
            keys: Vec::new(),
            drag: None,
            target: None,
            since: None,
            marker: Default::default(),
        })
    }

    /// The current pointer in the same coordinates as actions. A scoped
    /// desktop cannot use a pointer on another display as an implicit origin.
    pub fn pointer_position(&self) -> Result<Point> {
        let physical = self.native.point()?;
        self.selected
            .as_ref()
            .map_or(Ok(physical), |d| d.local_point(physical))
    }

    pub(super) fn begin_drag(&self, button: Button) -> Result<(Source, Hold<'_>)> {
        #[cfg(windows)]
        return Ok((self.native.pointer_window()?, self.down(button)?));
        #[cfg(target_os = "linux")]
        match &self.native {
            Native::X11(native) => Ok((native.pointer_window()?, self.down(button)?)),
            Native::Wayland(native) => {
                // A foreign toplevel reports keyboard focus, not the window
                // under the pointer. A press can activate a different window.
                // Pin that focus only after the seat acknowledges the press.
                let hold = self.down(button)?;
                Ok((native.keyboard_target()?.0, hold))
            }
        }
    }
}

/// A scoped set of held keys and at most one drag. Ordinary pointer moves
/// and distinct key taps continue through [Desktop::act]. Drop releases the
/// drag first, then the keys in reverse order, including after a stop.
pub struct InputSequence<'d> {
    desktop: &'d Desktop,
    keys: Vec<(String, u8)>,
    drag: Option<(Source, Hold<'d>)>,
    target: Option<KeyboardTarget>,
    since: Option<Instant>,
    // A second desktop observer must distinguish a synthetic chord from
    // physical takeover. X11 publishes a single bitmap for the whole seat.
    #[cfg(windows)]
    marker: Vec<std::os::windows::io::OwnedHandle>,
    #[cfg(target_os = "linux")]
    marker: Option<x11::ActiveHold<'d>>,
}

impl InputSequence<'_> {
    /// Whether input monitoring is needed between requests.
    pub fn active(&self) -> bool {
        !self.keys.is_empty() || self.drag.is_some()
    }

    /// Canonical names of keys still held, in press order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(|(key, _)| key.as_str())
    }

    /// Stop on a lost source, a changed target, unexpected physical input
    /// or an abandoned hold. Idle guards do no native work.
    pub fn check(&self) -> Result<()> {
        let Some(since) = self.since else {
            return Ok(());
        };
        let d = self.desktop;
        d.native.interrupt.check()?;
        ensure!(
            since.elapsed() < Duration::from_secs(60),
            "held input timeout"
        );
        let state = d
            .native
            .stroke_state(d.capture_display(), self.drag.as_ref().map(|(s, _)| *s))?;
        let expected = d.expected.get();
        if !state.matches(&expected)
            || self.drag.is_some() && state.at != expected.at
            || self.target.is_some() && Some(d.native.keyboard_target()?) != self.target
        {
            return Err(Takeover.into());
        }
        Ok(())
    }

    fn mark(&mut self) -> Result<()> {
        self.marker = if self.keys.is_empty() {
            self.target = None;
            Default::default()
        } else {
            let codes: Vec<_> = self.keys.iter().map(|k| k.1).collect();
            self.desktop.native.publish_hold(&codes)?
        };
        if !self.active() {
            self.since = None;
        }
        Ok(())
    }

    /// Press one named physical key until released. A second press of
    /// the same resolved key (even under another spelling) is rejected.
    pub async fn hold(&mut self, name: &str) -> Result<()> {
        self.check()?;
        let d = self.desktop;
        d.native.interrupt.check()?;
        let name = name.trim().to_ascii_lowercase();
        ensure!(
            self.keys.len() < 16 && !name.contains('+'),
            "expected one unheld key"
        );
        let code = d.native.resolve_keys(std::iter::once(name.as_str()))?[0];
        ensure!(!d.expected.get().has_key(code), "key already held");
        #[cfg(target_os = "linux")]
        if let Some(n) = d.wayland() {
            d.authorize_input().await?;
            n.prepare(false, true).await?;
        }
        d.ready().await?;
        let target = d.native.keyboard_target()?;
        ensure!(
            self.target.is_none_or(|t| t == target),
            "keyboard target changed"
        );
        // Publish before press, roll back the marker if injection fails.
        self.keys.push((name, code));
        if let Err(error) = self.mark().and_then(|()| d.native.key(code, true)) {
            self.keys.pop();
            self.mark()?;
            return Err(error);
        }
        let mut state = d.expected.get();
        state.set_key(code, true);
        d.expected.set(state);
        self.target = Some(target);
        self.since.get_or_insert_with(Instant::now);
        d.native.interrupt.check()
    }

    /// Move to the specified origin, then press a mouse button. Subsequent
    /// moves retain the original drag source across output and focus checks.
    pub async fn drag(&mut self, at: Point, button: Button) -> Result<()> {
        self.check()?;
        ensure!(self.drag.is_none(), "drag already active");
        let d = self.desktop;
        d.act(&Action::Move { at }).await?;
        d.target().await?;
        self.drag = Some(d.begin_drag(button)?);
        self.since.get_or_insert_with(Instant::now);
        d.native.interrupt.check()
    }

    fn up(&self, code: u8) -> Result<()> {
        let d = self.desktop;
        d.native.key(code, false)?;
        let mut state = d.expected.get();
        state.set_key(code, false);
        d.expected.set(state);
        Ok(())
    }

    /// Release only a key owned by this sequence, even after a layout
    /// change. Never resolve the name again against a different keymap.
    pub fn release_key(&mut self, name: &str) -> Result<()> {
        let index = self
            .keys
            .iter()
            .position(|k| k.0.eq_ignore_ascii_case(name.trim()))
            .context("key is not held")?;
        self.up(self.keys[index].1)?;
        self.keys.remove(index);
        self.mark()
    }

    /// End this sequence's drag without affecting any held modifiers.
    pub fn release_button(&mut self, button: Button) -> Result<()> {
        ensure!(
            self.drag
                .as_ref()
                .is_some_and(|(_, hold)| hold.button == button),
            "button is not held"
        );
        self.drag.take().unwrap().1.release()?;
        if !self.active() {
            self.since = None;
        }
        Ok(())
    }

    /// Attempt every release even if a native transition fails. Releases
    /// remain permitted after the stop token has been signalled.
    pub fn release(&mut self) -> Result<()> {
        let mut result = self
            .drag
            .take()
            .map_or(Ok(()), |(_, button)| button.release());
        while let Some((_, code)) = self.keys.pop() {
            result = result.and(self.up(code));
        }
        self.marker = Default::default();
        self.target = None;
        self.since = None;
        result
    }
}

impl Drop for InputSequence<'_> {
    fn drop(&mut self) {
        let _ = self.release();
        self.desktop.sequence_active.set(false);
    }
}
