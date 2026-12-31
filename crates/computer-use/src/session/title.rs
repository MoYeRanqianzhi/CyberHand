//! Display text is not a prompt. A title can be visible over an unrelated
//! application, so take a short subject, never the body of a pasted document,
//! a command line, an attachment path or a recording's transcript.
use super::{Session, Summary, private_file, read_private_file, valid};
use anyhow::{Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::LazyLock,
};

/// A single short line shared by session pickers and desktop badges. This
/// limit also bounds work before the renderer applies its pixel-width limit.
pub fn display_line(text: &str, limit: usize) -> String {
    let mut line = String::new();
    let mut space = false;
    let mut len = 0;
    for ch in text.chars().take(512) {
        if ch.is_whitespace() {
            space = !line.is_empty();
        } else if !ch.is_control()
            && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            if len + usize::from(space) >= limit {
                break;
            }
            if space {
                line.push(' ');
                len += 1;
                space = false;
            }
            line.push(ch);
            len += 1;
        }
    }
    line
}

// A short number can be a PIN even when its explanation follows a
// sentence break. Check the bounded opening before extracting a subject.
// Keep ordinary dates and verbs such as "pin this chat" usable.
fn reveals_code(text: &str) -> bool {
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)验证码|校验码|动态码|密码|口令|安全码|(?:^|[^a-z])(?:pin|otp|totp)(?:$|[^a-z])|(?:one[ -]?time|verification|security|access|login|authentication)[ -]?(?:code|password)|password|passcode").unwrap()
    });
    text.chars().any(char::is_numeric) && CODE.is_match(text)
}

// Apply this to model suggestions as well as local subjects. Suppress the
// whole suggestion when it resembles a private value. Truncating a token or
// removing just the word "password" can still reveal its useful half.
fn safe(text: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)密码|口令|密钥|验证码|令牌|password|passwd|passcode|secret|token\b|api[ _-]?key|authorization|bearer\b|sk-|gh[pousr]_|npm_|[a-z0-9_-]{24}|[0-9]{6}|[@\\/=$<>{}]|://|[^\s]+\.(?:txt|pdf|png|jpg|jpeg|json|md|xlsx?|docx?|wav|mp3|mp4)\b").unwrap()
    });
    text.chars().any(char::is_alphabetic) && !PRIVATE.is_match(text) && !reveals_code(text)
}

/// A model-proposed label is optional metadata. Invalid labels are ignored
/// without rejecting the accompanying operation or changing its arguments.
pub fn suggested_title(text: &str) -> Option<String> {
    if text.len() > 256 || text.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let line = display_line(text, 64);
    (line.chars().count() <= 48 && safe(&line)).then_some(line)
}

/// Give a new or older journal a useful subject immediately, even offline.
/// The first request stays pinned across compaction. Later follow-ups such
/// as "continue" must not silently rename the original conversation.
pub fn local_title(request: &str) -> Option<String> {
    static COURTESY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:你好|麻烦你?|请你?|帮我|能否|可以帮我|我想让你|我想要|请帮忙|能不能)[ ，,]*|(?:please|could you|can you|would you|help me)\s+)+").unwrap()
    });
    let opening = &request[..request.floor_char_boundary(2048)];
    if reveals_code(opening) {
        return None;
    }
    let line = opening
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty() && !(s.starts_with('[') && s.ends_with(" attachment]")))?;
    if line.starts_with(['[', '{', '>', '$', '#', '~', '-'])
        || line.starts_with("Attached file ")
        || line.contains("://")
        || line.contains(":\\")
    {
        return None;
    }
    let subject = line
        .split(['。', '！', '？', '?', '!', '；', ';', '：', ':', '`'])
        .next()?;
    let subject = display_line(subject, 256);
    let subject = COURTESY.replace(&subject, "");
    let subject = subject.trim_matches([' ', ',', '，', '.', '。']);
    if !safe(subject) {
        return None;
    }
    let mut title = String::new();
    let mut width = 0;
    for c in subject.chars() {
        width += if c.is_ascii() { 1 } else { 2 };
        if width > 48 {
            // Prefer ending at a word boundary for languages using spaces.
            if let Some((words, _)) = title.rsplit_once(' ')
                && words.len() >= 24
            {
                title.truncate(words.len());
            }
            title.push('…');
            break;
        }
        title.push(c);
    }
    Some(title)
}

// The name belongs to the human's session picker, not the replayed model
// transcript. A separate, append-only index lets /rename work while the
// agent owns the session writer and keeps every prompt byte and event ID
// intact. Each store (main, children, desktop) has its own namespace.
const INDEX: &str = "session_index.jsonl";
const MAX_RECORD: u64 = 1024;

#[derive(Serialize, Deserialize)]
struct Name {
    id: String,
    title: String,
    manual: bool,
}

pub fn manual_title(text: &str) -> Result<String> {
    let text = text.trim();
    ensure!(
        !text.is_empty() && text.chars().count() <= 80 && !text.contains(['\n', '\r']),
        "Use a single title of 1 to 80 characters."
    );
    let title = display_line(text, 80);
    ensure!(!title.is_empty(), "Use a visible session title.");
    Ok(title)
}

fn visit(home: &Path, mut receive: impl FnMut(Name)) -> Result<()> {
    let file = match read_private_file(&home.join(INDEX)) {
        Ok(file) => file,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let size = file.metadata()?.len();
    let mut reader = BufReader::new(file.take(size));
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take(MAX_RECORD)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if !line.ends_with(b"\n") {
            // Ignore incomplete appends and skip overlong lines in place.
            // A stray or damaged entry must not hide the rest of the list.
            reader.skip_until(b'\n')?;
            continue;
        }
        if let Ok(mut entry) = serde_json::from_slice::<Name>(&line)
            && valid(&entry.id)
            // Suppress unsafe automatic names already in the index too.
            // Manual names are explicit choices and use the longer limit.
            && (entry.manual || suggested_title(&entry.title).is_some())
            && let Ok(label) = manual_title(&entry.title)
        {
            entry.title = label;
            receive(entry);
        }
    }
}

pub fn lookup(home: &Path, id: &str) -> Result<Option<String>> {
    ensure!(valid(id), "invalid CyberHand session ID");
    let mut title = None;
    visit(home, |entry| {
        if entry.id == id {
            title = Some(entry.title);
        }
    })?;
    Ok(title)
}

pub(super) fn apply(home: &Path, items: &mut [Summary]) {
    let mut selected: HashMap<_, _> = items
        .iter_mut()
        .map(|item| (item.id.as_str(), &mut item.title))
        .collect();
    // An unreadable optional index does not prevent opening a conversation.
    let _ = visit(home, |entry| {
        if let Some(title) = selected.get_mut(entry.id.as_str()) {
            **title = Some(entry.title);
        }
    });
}

/// A saved name is authoritative even if a late model response arrives
/// between the user's confirmation and the next frame of the editor.
pub fn rename(home: &Path, id: &str, title: &str) -> Result<String> {
    save(home, id, manual_title(title)?, true, || true)
}

/// Only the first automatic result can name a session. Return the winning
/// name to the caller so its cursor never displays a stale suggestion.
pub fn name_if_missing(home: &Path, id: &str, suggestion: &str) -> Result<String> {
    name_if_current(home, id, suggestion, || true)
}

/// A background worker may be waiting for disk or another writer while
/// its caller cancels. Check again under the lock, immediately before the
/// append. The predicate must not perform I/O or acquire the index lock.
pub fn name_if_current(
    home: &Path,
    id: &str,
    suggestion: &str,
    current: impl FnOnce() -> bool,
) -> Result<String> {
    let title =
        suggested_title(suggestion).ok_or_else(|| anyhow::anyhow!("invalid session title"))?;
    save(home, id, title, false, current)
}

fn save(
    home: &Path,
    id: &str,
    title: String,
    manual: bool,
    current: impl FnOnce() -> bool,
) -> Result<String> {
    Session::preview(home, id)?;
    // The session writer does not serialize different sessions. Keep this
    // short lock separate so readers on Windows can still open the index.
    let guard = private_file(&home.join("session_index.lock"), false)?;
    // A foreground rename can coincide with a suggestion's final write.
    // Give that short critical section a chance to finish, without hanging
    // the window indefinitely if another process holds the lock.
    let started = std::time::Instant::now();
    let limit = std::time::Duration::from_millis(if manual { 100 } else { 20 });
    loop {
        match guard.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(err) => return Err(err.into()),
        }
    }
    if !manual && let Some(stored) = lookup(home, id)? {
        return Ok(stored);
    }
    let mut file = private_file(&home.join(INDEX), false)?;
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::End(0))? > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            // Do not accidentally commit a previously torn final object.
            bytes.extend_from_slice(b"!\n");
        }
    }
    let record = Name {
        id: id.to_owned(),
        title,
        manual,
    };
    serde_json::to_writer(&mut bytes, &record)?;
    bytes.push(b'\n');
    ensure!(current(), "title request cancelled");
    file.write_all(&bytes)?;
    Ok(record.title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use serde_json::json;

    #[test]
    fn subjects_are_short_and_reject_sensitive_or_multiline_suggestions() {
        assert_eq!(
            local_title("你好，请帮我整理季度预算。然后发给我").as_deref(),
            Some("整理季度预算")
        );
        assert_eq!(
            local_title("[Image attachment]\nCould you please sort the invoices?").as_deref(),
            Some("sort the invoices")
        );
        assert_eq!(
            suggested_title("  春季\u{202e}  预算   ").as_deref(),
            Some("春季 预算")
        );
        for raw in [
            "sk-private",
            "token=abc",
            "输入密码 abc",
            "me@example.com",
            "C:\\private",
            "[Spoken user instruction]",
        ] {
            assert!(local_title(raw).is_none(), "{raw}");
        }
        assert!(suggested_title("Science\nHidden").is_none());
        assert!(suggested_title("https://example.org/").is_none());
        assert!(suggested_title(&"长".repeat(49)).is_none());
    }

    #[test]
    fn short_codes_do_not_escape_by_preceding_the_description() {
        for request in [
            "5831。上面是验证码，请代填。",
            "输入 PIN 5831",
            "Type 7204! This is my one-time code",
            "验证码是１２３４",
            "OTP 4301",
            "PIN5831",
            "otp_5831",
            "Login-TOTP4401",
            "12-34",
        ] {
            assert!(local_title(request).is_none(), "{request}");
            assert!(suggested_title(request).is_none(), "{request}");
        }
        assert!(local_title("处理 2026 年度账单").is_some());
        assert!(local_title("Pin this chat").is_some());
        assert!(local_title("Shopping in 2026").is_some());
        assert_eq!(manual_title("2026").unwrap(), "2026");
    }

    #[test]
    fn the_picker_checks_context_beyond_the_raw_request_preview() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        log.record(
            "user",
            &format!("输入 5831。{}这是验证码", "说明".repeat(80)),
        )?;
        let row = Session::summary(home.path(), &log.id)?;
        assert_eq!(row.first_request.unwrap().chars().count(), 140);
        assert!(row.title.is_none());
        assert!(Session::recent(home.path(), 1)?[0].title.is_none());
        rename(home.path(), &log.id, "2026")?;
        assert_eq!(
            Session::summary(home.path(), &log.id)?.title.as_deref(),
            Some("2026")
        );
        Ok(())
    }

    #[test]
    fn rename_wins_without_mutating_a_busy_compacted_journal() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut log = Session::open(home.path(), None, false, String::new(), String::new())?;
        let id = log.id.clone();
        let data = vec![22; 128 * 1024];
        log.record_with_payload(
            "user",
            "[Spoken user instruction]",
            json!({"speech":{"bytes":data.len()}}),
            &data,
        )?;
        log.record_event(
            "compaction",
            "Checkpoint",
            json!({"first_kept_id":log.next_id()}),
        )?;
        let original = std::fs::read(log.log_path())?;
        assert!(name_if_current(home.path(), &id, "Cancelled", || false).is_err());
        assert_eq!(lookup(home.path(), &id)?, None);
        name_if_missing(home.path(), &id, "Budget review")?;
        assert_eq!(
            Session::summary(home.path(), &id)?.title.as_deref(),
            Some("Budget review")
        );
        let named = rename(home.path(), &id, "第二季度预算")?;
        assert_eq!(name_if_missing(home.path(), &id, "Late answer")?, named);
        assert_eq!(
            Session::recent(home.path(), 1)?[0].title.as_ref(),
            Some(&named)
        );
        assert_eq!(std::fs::read(log.log_path())?, original);
        assert!(rename(home.path(), "../a", "bad").is_err());
        assert!(rename(home.path(), &id, " \n ").is_err());
        assert!(rename(home.path(), &id, &"长".repeat(81)).is_err());
        Ok(())
    }
}
