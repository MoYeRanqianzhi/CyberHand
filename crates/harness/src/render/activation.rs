//! One short light pass per mode activation. Keep this state in the app:
//! editor windows are recreated after every hide and must not replay a
//! celebration on every hotkey press.

use std::time::{Duration, Instant};

pub(crate) const ULTRAHAND: u8 = 1;
pub(crate) const PERSISTENT: u8 = 2;
const DURATION: Duration = Duration::from_millis(1150);

#[derive(Default)]
pub(crate) struct ActivationLight {
    enabled: u8,
    pending: u8,
    playing: u8,
    start: Option<Instant>,
}

impl ActivationLight {
    /// A tray or IPC activation stays pending until there is a visible
    /// input surface. Never map a window, request focus, or keep an idle
    /// event loop awake solely to play an effect.
    pub fn sample(&mut self, enabled: u8, visible: bool, now: Instant) -> f32 {
        self.pending = (self.pending | (enabled & !self.enabled)) & enabled;
        self.enabled = enabled;
        self.playing &= enabled;
        if !visible || enabled == 0 {
            self.start = None;
            self.playing = 0;
            return 0.;
        }
        if self.pending != 0 {
            self.playing = std::mem::take(&mut self.pending);
            self.start = Some(now);
        }
        let Some(start) = self.start else { return 0. };
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= DURATION || self.playing == 0 {
            self.start = None;
            return 0.;
        }
        // Use the spare scalar in the appearance row. The integer part
        // selects the effect, the fraction is a monotonic phase. Keep
        // the last subpixel of time from rounding into a different ID.
        f32::from(self.playing) + (elapsed.as_secs_f32() / DURATION.as_secs_f32()).min(0.99999)
    }
}

#[test]
fn activation_waits_for_the_editor_and_never_replays_on_refocus() {
    let mut light = ActivationLight::default();
    let now = Instant::now();
    let shown = now + DURATION * 10;
    assert_eq!(light.sample(ULTRAHAND, false, now), 0.);
    assert_eq!(light.sample(ULTRAHAND, true, shown), 1.);
    assert_eq!(light.sample(ULTRAHAND, true, shown + DURATION / 2), 1.5);
    let end = shown + DURATION;
    assert_eq!(light.sample(ULTRAHAND, true, end), 0.);
    assert_eq!(light.sample(ULTRAHAND, false, end), 0.);
    assert_eq!(light.sample(ULTRAHAND, true, end), 0.);
    assert_eq!(light.sample(0, true, end), 0.);
    assert_eq!(light.sample(ULTRAHAND, true, end), 1.);
    assert_eq!(light.sample(0, true, end), 0.);
    assert_eq!(light.sample(ULTRAHAND, false, end), 0.);
    assert_eq!(light.sample(0, true, end), 0.);
}

#[test]
fn activation_joins_pending_modes_and_only_lights_newly_enabled_bits() {
    let now = Instant::now();
    let mut light = ActivationLight::default();
    let both = ULTRAHAND | PERSISTENT;
    assert_eq!(light.sample(PERSISTENT, false, now), 0.);
    assert_eq!(light.sample(both, false, now), 0.);
    assert_eq!(light.sample(both, true, now), 3.);
    assert_eq!(light.sample(PERSISTENT, true, now + DURATION / 2), 2.5);
    assert_eq!(light.sample(PERSISTENT, true, now + DURATION), 0.);
    assert_eq!(light.sample(both, true, now + DURATION), 1.);
    assert_eq!(light.sample(ULTRAHAND, true, now + DURATION * 2), 0.);
    assert_eq!(light.sample(both, true, now + DURATION * 2), 2.);
}
