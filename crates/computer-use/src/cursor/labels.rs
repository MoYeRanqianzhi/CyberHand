//! Event-driven captions for a single logical pointer. The renderer reads
//! only the latest value. Publishing text cannot acquire an input lease,
//! create a native window, move a hotspot or reveal a hidden capture.
use super::{View, Wake};
use crate::session::title::display_line;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

#[derive(Default, PartialEq)]
struct Text {
    name: Option<String>,
    title: Option<String>,
    summary: Option<String>,
}

#[derive(Default)]
struct State {
    text: Text,
    listeners: Vec<Weak<Wake>>,
}

/// Language of the built-in gestures and fallback task subjects.
/// Custom names, summaries and explicit session titles are never translated.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Language {
    /// Preserve the original captions for unlabeled direct control.
    #[default]
    Chinese,
    English,
}

impl Language {
    pub(crate) fn text<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Chinese => zh,
            Self::English => en,
        }
    }
}

#[derive(Default)]
struct Shared {
    language: Language,
    revision: AtomicU64,
    state: Mutex<State>,
}

/// A cloneable, thread-safe handle to the text displayed alongside a
/// pointer. Use a different handle for each independent pointer. Empty
/// fields fall back to the configured name, local title or native gesture.
/// A handle never overrides visibility or the user's chosen detail level.
#[derive(Clone, Default)]
pub struct Labels(Arc<Shared>);

fn field(value: Option<&str>, limit: usize) -> Option<String> {
    value
        .map(|s| display_line(s, limit))
        .filter(|s| !s.is_empty())
}

impl Labels {
    /// Bind fallback wording to this pointer, independently of other hosts.
    pub fn new(language: Language) -> Self {
        Self(Arc::new(Shared {
            language,
            ..Default::default()
        }))
    }

    pub(super) fn language(&self) -> Language {
        self.0.language
    }

    /// Replace all three fields together to avoid intermediate frames.
    pub fn set(&self, name: Option<&str>, title: Option<&str>, summary: Option<&str>) {
        let text = Text {
            name: field(name, 32),
            title: field(title, 80),
            summary: field(summary, 64),
        };
        self.change(move |previous| {
            if *previous == text {
                return false;
            }
            *previous = text;
            true
        });
    }

    /// Change just the task title while a gesture or model call is pending.
    pub fn set_title(&self, value: Option<&str>) {
        let title = field(value, 80);
        self.change(move |t| std::mem::replace(&mut t.title, title) != t.title)
    }

    /// Pass None to show the built-in per-gesture description again.
    pub fn set_summary(&self, value: Option<&str>) {
        let summary = field(value, 64);
        self.change(move |t| std::mem::replace(&mut t.summary, summary) != t.summary)
    }

    /// A name is presentation only. It never selects or retargets a task.
    pub fn set_name(&self, value: Option<&str>) {
        let name = field(value, 32);
        self.change(move |t| std::mem::replace(&mut t.name, name) != t.name)
    }

    fn change(&self, edit: impl FnOnce(&mut Text) -> bool) {
        let mut state = self.0.state.lock().unwrap();
        if !edit(&mut state.text) {
            return;
        }
        // An idle native worker may be blocked in an OS event wait.
        // Publish before signalling it. Weak wake handles keep a long
        // session from retaining old windows, threads or input resources.
        self.0.revision.fetch_add(1, Ordering::Release);
        state.listeners.retain(|listener| {
            let Some(wake) = listener.upgrade() else {
                return false;
            };
            wake.notify();
            true
        });
    }

    pub(super) fn subscribe(
        &self,
        view: &View,
        summary: bool,
        wake: Option<&Arc<Wake>>,
    ) -> Subscription {
        if let Some(wake) = wake {
            let mut state = self.0.state.lock().unwrap();
            state.listeners.retain(|w| w.strong_count() != 0);
            let weak = Arc::downgrade(wake);
            if !state.listeners.iter().any(|w| w.ptr_eq(&weak)) {
                state.listeners.push(weak);
            }
        }
        Subscription {
            labels: self.clone(),
            defaults: Arc::new(Defaults {
                name: view.name.clone(),
                title: view.title.clone(),
                summary,
            }),
            // First paint must resolve even the initial empty state.
            seen: u64::MAX,
            gesture: String::new(),
        }
    }
}

struct Defaults {
    name: String,
    title: String,
    summary: bool,
}

#[derive(Clone)]
pub(super) struct Subscription {
    labels: Labels,
    defaults: Arc<Defaults>,
    seen: u64,
    gesture: String,
}

impl View {
    /// Only the renderer mutates its copy of the fields. Retain the raw
    /// gesture separately so ending an override restores the current step,
    /// even if no more input arrives. Ordinary frames only read an atomic.
    pub(super) fn refresh_labels(&mut self, new_view: bool) -> bool {
        let Some(sub) = &mut self.live else {
            return false;
        };
        let shared = &sub.labels.0;
        let revision = shared.revision.load(Ordering::Acquire);
        if new_view {
            sub.gesture.clone_from(&self.summary);
        } else if sub.seen == revision {
            return false;
        }
        sub.seen = revision;
        let state = shared.state.lock().unwrap();
        let defaults = &sub.defaults;
        let text = &state.text;
        if !defaults.name.is_empty() {
            self.name
                .clone_from(text.name.as_ref().unwrap_or(&defaults.name));
        }
        if !defaults.title.is_empty() {
            self.title
                .clone_from(text.title.as_ref().unwrap_or(&defaults.title));
        }
        if defaults.summary {
            self.summary
                .clone_from(text.summary.as_ref().unwrap_or(&sub.gesture));
        }
        true
    }

    pub(super) fn labels(&self) -> Option<Labels> {
        self.live.as_ref().map(|sub| sub.labels.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_updates_preserve_position_capture_and_detail_including_gesture_restore() {
        let labels = Labels::default();
        for detail in 0..4 {
            let mut v = View {
                name: if detail >= 1 {
                    "Default".into()
                } else {
                    String::new()
                },
                title: if detail >= 2 {
                    "Task".into()
                } else {
                    String::new()
                },
                summary: if detail == 3 {
                    "Click".into()
                } else {
                    String::new()
                },
                at: Some([500, 400]),
                hide: true,
                ..Default::default()
            };
            v.live = Some(labels.subscribe(&v, detail == 3, None));
            labels.set(Some("Review"), Some("Annual budget"), Some("Check totals"));
            assert!(v.refresh_labels(true));
            assert!(!v.refresh_labels(false));
            assert_eq!(v.name, if detail >= 1 { "Review" } else { "" });
            assert_eq!(v.title, if detail >= 2 { "Annual budget" } else { "" });
            assert_eq!(v.summary, if detail == 3 { "Check totals" } else { "" });
            labels.set_title(Some("New title"));
            labels.set_summary(None);
            assert!(v.refresh_labels(false));
            assert_eq!(v.summary, if detail == 3 { "Click" } else { "" });
            assert_eq!(v.title, if detail >= 2 { "New title" } else { "" });
            assert_eq!(v.at, Some([500, 400]));
            assert!(v.hide && !v.pulse);
        }
    }
}
