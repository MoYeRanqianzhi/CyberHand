//! A wake gesture is a sequence of registered desktop shortcuts. No raw
//! keyboard stream, draft or timer is needed while the editor sleeps.
use crate::audio::State;
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Deserializer};
use std::{fmt, str::FromStr};

// The low four bits match RegisterHotKey. The X11 backend resolves each
// bit against the keyboard's modifier map rather than assuming Mod1/Mod4.
pub const ALT: u8 = 1;
pub const CTRL: u8 = 2;
pub const SHIFT: u8 = 4;
pub const SUPER: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Wake,
    Attach,
    Quote,
    Snip,
    Focus,
    Dismiss,
    DismissAll,
    HideAll,
    ForceStop,
    ToggleInput,
    VoiceOnce,
    Pause,
    Resume,
    Retake,
}

impl Shortcut {
    pub const ALL: [Self; 14] = [
        Self::Wake,
        Self::Attach,
        Self::ForceStop,
        Self::Focus,
        Self::Dismiss,
        Self::DismissAll,
        Self::HideAll,
        Self::ToggleInput,
        Self::VoiceOnce,
        Self::Pause,
        Self::Resume,
        Self::Retake,
        Self::Quote,
        Self::Snip,
    ];

    pub fn field(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Attach => "attach",
            Self::Quote => "quote",
            Self::Snip => "snip",
            Self::ForceStop => "force_stop",
            Self::Focus => "focus",
            Self::Dismiss => "dismiss",
            Self::DismissAll => "dismiss_all",
            Self::HideAll => "hide_all",
            Self::ToggleInput => "toggle_input",
            Self::VoiceOnce => "voice_once",
            Self::Pause => "pause_recording",
            Self::Resume => "resume_recording",
            Self::Retake => "retake_recording",
        }
    }

    pub fn preset(self) -> Wake {
        let mut wake = Wake::default();
        let chord = &mut wake.keys[0];
        chord.key = match self {
            Self::Wake => b'X',
            Self::Focus => b'Z',
            Self::Dismiss => b'D',
            Self::DismissAll => {
                chord.modifiers |= SHIFT;
                b'D'
            }
            Self::HideAll => b'H',
            Self::ForceStop => {
                chord.modifiers |= CTRL;
                b'X'
            }
            Self::Attach => {
                chord.modifiers |= SHIFT;
                b'X'
            }
            Self::Quote => {
                chord.modifiers |= SHIFT;
                b'Q'
            }
            Self::Snip => {
                chord.modifiers |= SHIFT;
                b'S'
            }
            Self::ToggleInput => b'S',
            Self::VoiceOnce => b'V',
            Self::Pause => b' ',
            Self::Resume => b'C',
            Self::Retake => b'R',
        };
        wake
    }
}

/// Reserve contextual keys only while they have a target. This leaves
/// Alt+D available to a browser and Alt+Space to the desktop otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub recording: State,
    pub voice: bool,
    pub dismiss: bool,
    pub dismiss_all: bool,
    pub hide: bool,
}

impl Scope {
    pub fn accepts(self, shortcut: Shortcut) -> bool {
        match shortcut {
            Shortcut::Wake
            | Shortcut::Attach
            | Shortcut::Focus
            | Shortcut::ForceStop
            | Shortcut::Quote
            | Shortcut::Snip => true,
            Shortcut::Dismiss => self.dismiss,
            Shortcut::DismissAll => self.dismiss_all,
            Shortcut::HideAll => self.hide,
            Shortcut::ToggleInput | Shortcut::VoiceOnce => {
                self.voice || self.recording != State::Off
            }
            Shortcut::Pause => self.recording == State::Listening,
            Shortcut::Resume => self.recording == State::Paused,
            Shortcut::Retake => self.recording != State::Off,
        }
    }
}

/// Every chord belongs to at most one command, even if a gesture has
/// several steps. A press for another command breaks the previous sequence.
#[derive(Default)]
pub struct Shortcuts {
    pub scope: Option<Scope>,
    pub unavailable: Vec<Shortcut>,
    matched: Option<Shortcut>,
    sequence: Sequence,
}

impl Shortcuts {
    /// Bind only on a state transition. The native registration is atomic
    /// so a failed addition never removes the previous wake gesture.
    pub fn sync(
        &mut self,
        app: &crate::controls::AppSettings,
        scope: Scope,
        mut bind: impl FnMut(&[Chord]) -> Result<()>,
    ) {
        if self.scope == Some(scope) {
            return;
        }
        self.scope = Some(scope);
        self.matched = None;
        self.unavailable.clear();
        let active = || {
            Shortcut::ALL
                .into_iter()
                .filter(|&kind| scope.accepts(kind))
                .filter_map(|kind| app.shortcut(kind).map(|w| (kind, &w.keys)))
        };
        let mut keys: Vec<_> = active()
            .flat_map(|(_, keys)| keys.iter().copied())
            .collect();
        if bind(&keys).is_ok() {
            return;
        }
        // Test complete gestures rather than individual chords. No part of
        // an unavailable sequence should consume another program's shortcut.
        keys.clear();
        for (kind, chords) in active() {
            let before = keys.len();
            keys.extend_from_slice(chords);
            if bind(&keys).is_err() {
                keys.truncate(before);
                self.unavailable.push(kind);
            }
        }
        if keys.is_empty() {
            let _ = bind(&[]);
        }
    }

    pub fn press(
        &mut self,
        app: &crate::controls::AppSettings,
        scope: Scope,
        key: Chord,
        time: u32,
    ) -> Option<Shortcut> {
        let hit = Shortcut::ALL.into_iter().find(|&kind| {
            scope.accepts(kind)
                && !self.unavailable.contains(&kind)
                && app.shortcut(kind).is_some_and(|w| w.keys.contains(&key))
        });
        if hit != self.matched {
            self.sequence = Sequence::default();
            self.matched = hit;
        }
        let kind = hit?;
        self.sequence
            .press(app.shortcut(kind)?, key, time)
            .then_some(kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: u8,
    // ASCII uppercase, digits, space and the contiguous F1..F24 VK range.
    pub key: u8,
}

impl FromStr for Chord {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let mut parts = s.split('+').map(|v| v.trim().to_ascii_lowercase());
        let name = parts.next_back().unwrap();
        let mut modifiers = 0;
        for part in parts {
            let bit = match part.as_str() {
                "ctrl" | "control" => CTRL,
                "alt" | "option" => ALT,
                "shift" => SHIFT,
                "super" | "win" | "cmd" | "command" => SUPER,
                _ => bail!("unknown wake modifier"),
            };
            ensure!(modifiers & bit == 0, "duplicate wake modifier");
            modifiers |= bit;
        }
        let key = match name.as_bytes() {
            [key] if key.is_ascii_alphanumeric() => key.to_ascii_uppercase(),
            b"space" => b' ',
            [b'f', ..] => {
                let f = name[1..].parse::<u8>()?;
                ensure!((1..=24).contains(&f), "expected F1 to F24");
                0x6f + f
            }
            _ => bail!("expected a letter, digit, space or function key"),
        };
        // A global grab of a printable key would steal ordinary typing
        // from every other application, even between two sequence steps.
        ensure!(
            key >= 0x70 || modifiers & (CTRL | ALT | SUPER) != 0,
            "a printable wake key requires Ctrl, Alt or Super"
        );
        Ok(Self { modifiers, key })
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (bit, name) in [
            (CTRL, "Ctrl"),
            (ALT, "Alt"),
            (SHIFT, "Shift"),
            (SUPER, "Super"),
        ] {
            if self.modifiers & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            b' ' => f.write_str("Space"),
            n if n >= 0x70 => write!(f, "F{}", n - 0x6f),
            key => write!(f, "{}", key as char),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wake {
    pub keys: Vec<Chord>,
    pub interval_ms: u32,
}

impl Default for Wake {
    fn default() -> Self {
        Self {
            keys: vec![Chord {
                modifiers: ALT,
                key: b'X',
            }],
            interval_ms: 400,
        }
    }
}

impl Wake {
    // A press belongs to just one gesture. Ambiguous prefixes could
    // expose a file selection while the user meant only to open the app.
    pub fn bindings(wake: Option<&Self>, attach: Option<&Self>) -> Result<Vec<Chord>> {
        let mut keys = Vec::new();
        if let Some(wake) = wake {
            wake.validate()?;
            keys.extend_from_slice(&wake.keys);
        }
        if let Some(attach) = attach {
            attach.validate()?;
            ensure!(
                !attach.keys.iter().any(|k| keys.contains(k)),
                "wake and attach must use distinct shortcuts"
            );
            keys.extend_from_slice(&attach.keys);
        }
        Ok(keys)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=32).contains(&self.keys.len()),
            "wake.keys requires 1 to 32 shortcuts"
        );
        ensure!(self.interval_ms > 0, "wake.interval_ms must be positive");
        Ok(())
    }

    pub fn label(&self) -> String {
        self.keys
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("  →  ")
    }
}

#[derive(Default)]
pub struct Sequence {
    matched: usize,
    last: u32,
}

impl Sequence {
    // Both OS event timestamps wrap. Match on original press times so a
    // slow render cannot turn two distant presses into a quick double tap.
    pub fn press(&mut self, wake: &Wake, key: Chord, time: u32) -> bool {
        if time.wrapping_sub(self.last) > wake.interval_ms {
            self.matched = 0;
        }
        self.last = time;
        let keys = &wake.keys;
        // Preserve overlapping prefixes, e.g. X X X Y contains X X Y.
        let hit = (0..=self.matched)
            .rev()
            .find(|&n| keys[n] == key && keys[..n] == keys[self.matched - n..self.matched]);
        self.matched = hit.map_or(0, |n| n + 1);
        if self.matched == keys.len() {
            self.matched = 0;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_is_state_driven_and_one_busy_key_cannot_block_stop_or_wake() {
        let app = crate::controls::AppSettings::default();
        let mut state = Shortcuts::default();
        let mut active = vec![];
        let busy = Shortcut::Pause.preset().keys[0];
        let listening = Scope {
            recording: State::Listening,
            voice: true,
            dismiss: true,
            dismiss_all: true,
            hide: true,
        };
        state.sync(&app, listening, |keys| {
            ensure!(!keys.contains(&busy), "busy");
            active = keys.to_vec();
            Ok(())
        });
        assert_eq!(state.unavailable, [Shortcut::Pause]);
        for key in [
            Shortcut::Wake,
            Shortcut::ForceStop,
            Shortcut::Retake,
            Shortcut::Focus,
            Shortcut::Dismiss,
            Shortcut::DismissAll,
            Shortcut::HideAll,
        ] {
            let chord = key.preset().keys[0];
            assert!(active.contains(&chord));
            assert_eq!(state.press(&app, listening, chord, 50), Some(key));
        }
        state.sync(&app, listening, |_| panic!("idle re-registration"));
        let hidden = Scope {
            recording: State::Off,
            voice: false,
            dismiss: false,
            dismiss_all: false,
            hide: false,
        };
        state.sync(&app, hidden, |keys| {
            active = keys.to_vec();
            Ok(())
        });
        assert!(!active.contains(&Shortcut::Retake.preset().keys[0]));
        assert!(!active.contains(&Shortcut::ToggleInput.preset().keys[0]));
        assert!(!active.contains(&Shortcut::Dismiss.preset().keys[0]));
        assert!(!active.contains(&Shortcut::DismissAll.preset().keys[0]));
        assert!(!active.contains(&Shortcut::HideAll.preset().keys[0]));
        assert!(active.contains(&Shortcut::Focus.preset().keys[0]));
        assert!(state.unavailable.is_empty());
    }

    #[test]
    fn attach_is_independent_from_every_part_of_the_wake_sequence() {
        let wake = Wake::default();
        let mut attach = Shortcut::Attach.preset();
        assert_eq!(attach.label(), "Alt+Shift+X");
        assert_eq!(Wake::bindings(Some(&wake), Some(&attach)).unwrap().len(), 2);
        attach.keys.push(wake.keys[0]);
        assert!(Wake::bindings(Some(&wake), Some(&attach)).is_err());
        assert!(Wake::bindings(None, Some(&attach)).is_ok());
    }

    #[test]
    fn wake_chords_preserve_typing_and_have_unambiguous_labels() {
        assert_eq!(Wake::default().label(), "Alt+X");
        assert_eq!(Shortcut::Dismiss.preset().label(), "Alt+D");
        assert_eq!(Shortcut::DismissAll.preset().label(), "Alt+Shift+D");
        for text in [
            "alt+x",
            "Ctrl + SHIFT + Space",
            "F8",
            "super+1",
            "alt+f",
            "win+F24",
        ] {
            let key = text.parse::<Chord>().unwrap();
            assert_eq!(key.to_string().parse::<Chord>().unwrap(), key);
        }
        for text in [
            "",
            "alt",
            "alt++x",
            "x",
            "Shift+x",
            "ctrl+ctrl+1",
            "F25",
            "F0",
            "ctrl+ab",
        ] {
            assert!(text.parse::<Chord>().is_err(), "{text}");
        }
    }

    #[test]
    fn wake_counts_adjacent_registered_presses_and_handles_clock_wrap() {
        let mut s = Sequence::default();
        let x = Wake::default().keys[0];
        let y = "Ctrl+Y".parse().unwrap();
        let mut w = Wake {
            keys: vec![x, x],
            interval_ms: 400,
        };
        assert!(!s.press(&w, x, 10));
        assert!(!s.press(&w, x, 411));
        assert!(s.press(&w, x, 811));
        assert!(!s.press(&w, x, u32::MAX - 199));
        assert!(s.press(&w, x, 200));
        w.keys.push(y);
        for k in [x, y, x, x, x] {
            assert!(!s.press(&w, k, 300));
        }
        assert!(s.press(&w, y, 600));
    }
}
