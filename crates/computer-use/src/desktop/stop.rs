//! A stop gesture belongs to one operation or a connected cursor. Keep just
//! the matched prefix and down bitmap, never a history of unrelated input.
use super::{State, Takeover};
use crate::config::Stop;
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::Notify;

/// Host-controlled cancellation, independent of the user's physical
/// stop shortcut. A clone can interrupt a pending operation from another
/// thread. Cancellation is permanent. Create a fresh value for new work.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<Signal>);

#[derive(Default)]
struct Signal {
    cancelled: AtomicBool,
    wake: Notify,
}

impl Cancellation {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.wake.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Wait for a cancellation request, including one sent before
    /// subscribing. Multiple operations can observe the same signal.
    pub async fn cancelled(&self) {
        // Subscribe before checking. A cancellation between these two
        // steps must wake the future even if no waker was installed yet.
        let wake = self.0.wake.notified();
        if !self.is_cancelled() {
            wake.await;
        }
    }
}

/// A read-only view of a task's stop request. Workers can check it even
/// while the async executor is busy inside a synchronous operation.
#[derive(Clone, Default)]
pub struct StopToken(Arc<AtomicBool>, Option<Cancellation>);

impl StopToken {
    pub(crate) fn with_host(host: &Cancellation) -> Self {
        Self(Arc::default(), Some(host.clone()))
    }

    pub(crate) fn user_stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn trigger(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Return a typed interruption before starting another side effect.
    /// Releasing previously acquired input must always remain possible.
    pub fn check(&self) -> Result<()> {
        if self.user_stopped() || self.1.as_ref().is_some_and(Cancellation::is_cancelled) {
            return Err(Takeover.into());
        }
        Ok(())
    }
}

/// A cached device can listen more than once. Never clear a published bit.
/// A detached worker may still own the token from a previous operation.
#[derive(Default)]
pub(crate) struct StopSource(RefCell<StopToken>);

impl StopSource {
    pub fn shared(token: StopToken) -> Self {
        Self(RefCell::new(token))
    }

    pub fn token(&self) -> StopToken {
        self.0.borrow().clone()
    }

    pub fn arm(&self) {
        let stopped = self.0.borrow().user_stopped();
        if stopped {
            self.0.replace(StopToken::default());
        }
    }

    pub fn check(&self) -> Result<()> {
        self.0.borrow().check()
    }
}

pub(super) struct Sequence {
    keys: Vec<u8>,
    interval: u32,
    held: State,
    #[cfg(any(windows, target_os = "macos"))]
    initial: State,
    matched: usize,
    last: u32,
}

impl Sequence {
    #[cfg(target_os = "linux")]
    pub fn rebind(&mut self, policy: &Stop, resolve: impl Fn(&str) -> Result<u8>) -> Result<()> {
        // A group change can move a logical key. Keep the physical down
        // bitmap to reject repeats, but never combine two different bindings.
        let updated = Self::new(policy, resolve, self.held)?;
        if updated.keys != self.keys {
            *self = updated;
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn mark_held(&mut self, code: u8) {
        self.held.set_key(code, true);
        self.initial.set_key(code, true);
    }

    // A tagged release can retire a tap caught halfway through the initial
    // snapshot. It must never erase a later, independently observed press.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn release_snapshot(&mut self, code: u8) {
        if self.initial.has_key(code) {
            self.initial.set_key(code, false);
            self.held.set_key(code, false);
        }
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
            #[cfg(any(windows, target_os = "macos"))]
            initial: held,
            matched: 0,
            last: 0,
        })
    }

    /// Both platforms timestamp input in wrapping 32-bit milliseconds.
    /// Match on the last down so release of the final key cannot delay stop.
    pub fn event(&mut self, code: u8, down: bool, time: u32) -> bool {
        #[cfg(any(windows, target_os = "macos"))]
        self.initial.set_key(code, false);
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

    #[tokio::test]
    async fn cancelling_an_active_wait_wakes_every_clone_and_remains_set() {
        let host = Cancellation::default();
        let other = host.clone();
        let wake = async {
            tokio::task::yield_now().await;
            other.cancel();
        };
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            tokio::join!(host.cancelled(), other.cancelled(), wake);
            host.cancelled().await;
        })
        .await
        .unwrap();
    }

    #[test]
    fn arming_the_keyboard_cannot_clear_a_concurrent_host_cancellation() {
        let cancel = Cancellation::default();
        let source = StopSource::shared(StopToken::with_host(&cancel));
        cancel.cancel();
        source.arm();
        assert!(source.check().is_err());
        assert!(!source.token().user_stopped());
        source.token().trigger();
        assert!(source.token().user_stopped());
    }

    #[test]
    fn rearming_never_revives_a_cancelled_worker() {
        let source = StopSource::default();
        let old = source.token();
        old.trigger();
        source.arm();
        assert!(source.check().is_ok());
        assert!(old.check().unwrap_err().is::<Takeover>());
    }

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
