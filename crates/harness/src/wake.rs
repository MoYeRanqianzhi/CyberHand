//! A wake gesture is a sequence of registered desktop shortcuts. No raw
//! keyboard stream, draft or timer is needed while the editor sleeps.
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
}

impl Shortcut {
    pub fn field(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Attach => "attach",
        }
    }

    pub fn preset(self) -> Wake {
        let mut wake = Wake::default();
        if self == Self::Attach {
            wake.keys[0].modifiers |= SHIFT;
        }
        wake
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
                "alt" => ALT,
                "shift" => SHIFT,
                "super" | "win" => SUPER,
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
