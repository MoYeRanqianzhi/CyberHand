//! A stop gesture is local to one operation. Keep just the matched prefix
//! and the current down bitmap, never a history of unrelated user input.
use super::State;
use crate::config::Stop;
use anyhow::{Context, Result};

pub(super) struct Sequence {
    keys: Vec<u8>,
    interval: u32,
    held: State,
    matched: usize,
    last: u32,
}

impl Sequence {
    #[cfg(windows)]
    pub fn mark_held(&mut self, code: u8) {
        self.held.set_key(code, true);
    }

    pub fn new(policy: &Stop, resolve: impl Fn(&str) -> Result<u8>, held: State) -> Result<Self> {
        policy.validate()?;
        let keys = policy
            .keys
            .iter()
            .map(|name| {
                resolve(&name.trim().to_ascii_lowercase())
                    .with_context(|| format!("unknown stop key {name:?}"))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            keys,
            interval: policy.interval_ms,
            held,
            matched: 0,
            last: 0,
        })
    }

    /// Both platforms timestamp input in wrapping 32-bit milliseconds.
    /// Match on the last down so release of the final key cannot delay stop.
    pub fn event(&mut self, code: u8, down: bool, time: u32) -> bool {
        if !down {
            self.held.set_key(code, false);
            return false;
        }
        if self.held.has_key(code) {
            return false;
        }
        let overlap = self.held.keys != [0; 32];
        self.held.set_key(code, true);
        if overlap {
            self.matched = 0;
            return false;
        }
        if time.wrapping_sub(self.last) > self.interval {
            self.matched = 0;
        }
        self.last = time;
        // A mismatch can still complete a shorter prefix. For A A B, the
        // third A in A A A B must preserve the two most recent presses.
        while self.matched != 0 && self.keys[self.matched] != code {
            self.matched = (1..self.matched)
                .rev()
                .find(|&n| self.keys[..n] == self.keys[self.matched - n..self.matched])
                .unwrap_or(0);
        }
        if self.keys[self.matched] == code {
            self.matched += 1;
        }
        if self.matched == self.keys.len() {
            self.matched = 0;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence(keys: &[&str]) -> Sequence {
        let policy = Stop {
            keys: keys.iter().map(|s| s.to_string()).collect(),
            ..Stop::default()
        };
        Sequence::new(&policy, |key| Ok(key.as_bytes()[0]), State::default()).unwrap()
    }

    fn tap(s: &mut Sequence, key: u8, time: u32) -> bool {
        let matched = s.event(key, true, time);
        assert!(!s.event(key, false, time.wrapping_add(1)));
        matched
    }

    #[test]
    fn double_press_requires_release_and_uses_the_original_down_time() {
        let mut s = sequence(&["Esc", "esc"]);
        assert!(!s.event(b'e', true, 10));
        assert!(!s.event(b'e', true, 200));
        assert!(!s.event(b'e', true, 400));
        assert!(!s.event(b'e', false, 409));
        assert!(!tap(&mut s, b'e', 411));
        assert!(tap(&mut s, b'e', 811));
        assert!(!tap(&mut s, b'e', u32::MAX - 200));
        assert!(tap(&mut s, b'e', 199));
    }

    #[test]
    fn chords_wrong_order_and_intervening_keys_are_not_sequences() {
        let mut s = sequence(&["a", "b", "c"]);
        assert!(!s.event(b'a', true, 1));
        assert!(!s.event(b'b', true, 2));
        assert!(!s.event(b'b', false, 3));
        assert!(!s.event(b'a', false, 4));
        for (i, &key) in b"cacbabxcabc".iter().enumerate() {
            assert_eq!(tap(&mut s, key, 10 + i as u32 * 300), i == 10);
        }
        let mut s = sequence(&["a", "a", "b"]);
        for (i, &key) in b"aaab".iter().enumerate() {
            assert_eq!(tap(&mut s, key, 10 * i as u32), i == 3);
        }
        assert!(tap(&mut sequence(&["x"]), b'x', 300));
    }
}
