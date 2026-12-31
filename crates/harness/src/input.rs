//! One editable line. IME preedit participates in shaping but never changes
//! committed text until the system sends a commit event.
use crate::{
    placement::{
        CARD_SIDE, CARD_STEP, Card, Chip, FONT_SIZE, LINE_HEIGHT, MAX_CARDS, SPEECH_OFFSET,
        TEXT_INSET, TEXT_RISE,
    },
    render::Frame,
};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Cursor, Edit, Editor, Ellipsize, EllipsizeHeightLimit, Family,
    FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use std::{collections::VecDeque, ops::Range, path::PathBuf, rc::Rc, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;
use winit::{
    event::{Ime, KeyEvent},
    keyboard::{Key, ModifiersState, NamedKey},
};

mod ink;

// A control byte has a grapheme boundary on both sides, even next to
// a combining mark. Text entry never accepts controls. A one-byte space
// takes its place during shaping so IME and hit offsets stay byte-exact.
const OBJECT: &str = "\u{1a}";
pub const MAX_FILES: usize = 64;
const MAX_TEXT: usize = 16384;
// The editable line reserves this inset for a caret at either end.
// Static choices beside an editable answer share its first glyph origin.
const CARET_MARGIN: f32 = 4.;

// Extensions select artwork and the audio attachment hint. Native model
// input is checked independently against the protocol and deployment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Kind {
    Document,
    Photo,
    Audio,
    Video,
    Reference,
}

// A display name is never a path. Clips and quoted messages cannot
// accidentally read a file with the same name as their label.
#[derive(Clone)]
pub(super) enum Source {
    File(PathBuf),
    Clipboard(Arc<[u8]>),
    Message(Arc<crate::messages::Reference>),
}

impl Source {
    fn path(&self) -> Option<&PathBuf> {
        match self {
            Self::File(path) => Some(path),
            _ => None,
        }
    }

    fn retained_bytes(&self) -> usize {
        match self {
            Self::File(_) => 0,
            Self::Clipboard(image) => image.len(),
            Self::Message(quote) => quote.text.len() + quote.png.as_ref().map_or(0, |p| p.len()),
        }
    }
}

pub struct Attachment {
    pub id: u64,
    pub(super) source: Source,
    pub kind: Kind,
    label: String,
}

impl Attachment {
    fn new(id: u64, path: PathBuf) -> Option<Self> {
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let kind = match extension.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => Kind::Photo,
            "wav" | "mp3" | "m4a" | "aac" | "ogg" | "flac" | "opus" => Kind::Audio,
            "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" => Kind::Video,
            _ => Kind::Document,
        };
        // Keep line breaks and directional overrides from disguising
        // extensions. The display label never replaces the original path.
        let label = path.file_name()?.to_string_lossy().replace(
            |c: char| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            " ",
        );
        Some(Self {
            id,
            source: Source::File(path),
            kind,
            label,
        })
    }
}

/// A stopped task can be continued. The selected conversation survives
/// both completion and cancellation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Task {
    #[default]
    Idle,
    Running,
    // The input leases are closing and the main model can only report
    // progress. The journal is still locked until the worker returns.
    Stopping,
    Stopped,
}

impl Task {
    pub fn active(self) -> bool {
        matches!(self, Self::Running | Self::Stopping)
    }
}

/// These discriminants also select the button artwork in glass.wgsl.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Action {
    #[default]
    Voice = 0,
    Send = 1,
    Steer = 2,
    Stop = 3,
    Start = 4,
    Disabled = 5,
    Transcribe = 6,
}

/// Only a spoken request can use dictation. Audio files stay attachments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Voice {
    #[default]
    Unavailable,
    Native,
    Dictation,
}

/// Only the displayed whole seconds live in the editor. The microphone
/// worker owns the precise sample offset through pause and resume.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Text,
    Dictating,
    DictationPaused,
    Ready,
    // This is still a silent ready strip. Any manual mode change
    // supersedes the invitation to record after the current reply.
    AwaitingReply,
    Speaking(u64),
    Paused(u64),
}

// Dictation returns to the text caret, while native voice owns the
// waveform and remembers whether Alt+V should return to text after Send.
#[derive(Clone, Copy)]
enum RetainedTake {
    Native { seconds: u64, once: bool },
    Dictation,
}

/// Roll back an unaccepted editor submission without retaining the undo
/// history, IME composition or a second copy of a clipboard image. Native
/// speech never owns the parked text, including edits made while loading.
pub(super) struct Unsent {
    text: Option<(String, bool, usize, usize)>,
    files: Vec<Rc<Attachment>>,
    voice: Option<RetainedTake>,
    next_id: u64,
}

impl Unsent {
    // An explicit /unsent may park the current text behind a recovered
    // recording. A late file error has no such permission. In particular,
    // after Alt+V the next Enter must still send the new text the user sees.
    pub fn can_auto_restore(&self, input: &Input) -> bool {
        input.empty()
            && input.native()
                == matches!(self.voice, Some(RetainedTake::Native { once: false, .. }))
            && self.can_restore(input)
    }

    pub fn can_restore(&self, input: &Input) -> bool {
        input.pending.is_empty()
            && !input.hovering_files
            && !input.overflow
            && (input.files.is_empty() || (self.voice.is_some() && self.files.is_empty()))
            && input.device_state() == crate::audio::State::Off
            && input.duplex.is_none()
            && input.command().is_none()
            && match self.voice {
                Some(RetainedTake::Native { .. }) => input.voice == Voice::Native,
                Some(RetainedTake::Dictation) => input.voice == Voice::Dictation,
                None => input.empty(),
            }
    }

    pub fn restore(self, input: &mut Input) {
        debug_assert!(self.can_restore(input));
        input.next_id = input.next_id.max(self.next_id);
        input.undo.clear();
        if let Some(take) = self.voice {
            (input.mode, input.one_shot) = match take {
                RetainedTake::Native { seconds, once } => (Mode::Paused(seconds), once),
                RetainedTake::Dictation => (Mode::DictationPaused, false),
            };
            input.voice_selection = None;
            // Use the current parked text and caret. This take's files
            // were shared with the text editor, in the same visual order.
            // A recording isolated during Continue owns no draft files.
            // The text editor still holds them at their original positions.
            if self.files.is_empty() {
                return;
            }
            input.text.push_str(&OBJECT.repeat(self.files.len()));
        } else if let Some((text, literal, cursor, anchor)) = self.text {
            input.mode = Mode::Text;
            input.text = text;
            input.literal = literal;
            input.cursor = cursor;
            input.anchor = anchor;
        }
        input.files = self.files;
    }
}

/// Each gesture names its intended transition. A release after the
/// controls have changed must never discard an existing take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Segment {
    Begin,
    Pause,
    Resume,
    Retake,
}

/// The shader uses the same discriminants to draw the secondary button
/// and the meter. Native voice states replace the text editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum VoiceUi {
    #[default]
    None = 0,
    Wave = 1,
    Speaking = 2,
    Dictating = 3,
    Ready = 4,
    Paused = 5,
}

impl VoiceUi {
    pub fn reserved(self, available: f32) -> f32 {
        // On a narrow display keep the editing area and both buttons.
        // The decorative meter is the first thing to give up space.
        match self {
            Self::None => 0.,
            Self::Dictating => SPEECH_OFFSET + (available - 150.).clamp(36., 76.),
            _ => SPEECH_OFFSET,
        }
    }
}

// Snapshots share file identities. Undo never holds decoded pictures or
// permits an unfinished thumbnail to identify a different file by index.
struct Snapshot {
    text: String,
    literal: bool,
    files: Vec<Rc<Attachment>>,
    cursor: usize,
    anchor: usize,
}

#[derive(Default)]
pub struct Input {
    pub task: Task,
    // Only a journal hint. Never retry or store the referenced bytes.
    pub(super) reattach: bool,
    pub live_audio: bool,
    pub duplex: Option<(crate::audio::duplex::State, bool)>,
    voice: Voice,
    mode: Mode,
    // A native recording can be parked while editing text. The recorder
    // keeps its PCM in memory with the endpoint closed until voice returns.
    parked_seconds: Option<u64>,
    one_shot: bool,
    voice_selection: Option<u64>,
    text: String,
    // A recalled message is user text, even if it starts with a slash.
    // Clearing or replacing the line restores command interpretation.
    literal: bool,
    cursor: usize,
    anchor: usize,
    pub pending: String,
    pub pending_cursor: usize,
    // A recognizer may revise the entire hypothesis. Keep it outside
    // committed text, attachment offsets, slash commands and undo history.
    interim: String,
    pub hovering_files: bool,
    pub files: Vec<Rc<Attachment>>,
    pub overflow: bool,
    next_id: u64,
    undo: VecDeque<Snapshot>,
}

impl Input {
    /// A new session inherits the preferred input surface, never a
    /// recording, text selection, previous undo stack or auto-send flag.
    /// Continue allocating IDs above any still outstanding thumbnail.
    pub(super) fn blank_session(&self) -> Self {
        Self {
            voice: self.voice,
            mode: if self.ready() {
                Mode::Ready
            } else {
                Mode::Text
            },
            next_id: self.next_id,
            ..Self::default()
        }
    }

    /// Only committed edits can move between a window and the pin cache.
    /// The OS owns the preedit string, and streams belong to the caller.
    pub(super) fn park_session(&mut self) {
        self.discard_recording();
        self.pending.clear();
        self.hovering_files = false;
        self.live_audio = false;
        self.duplex = None;
        self.task = Task::Idle;
        self.reattach = false;
    }

    /// Count shared attachment identities once across the live edit and
    /// its bounded undo stack. A removed clipboard image can be by far the
    /// largest object still retained even if the visible line is tiny.
    pub(super) fn draft_bytes(&self) -> usize {
        let mut seen = std::collections::BTreeSet::new();
        let files = self
            .files
            .iter()
            .chain(self.undo.iter().flat_map(|edit| &edit.files));
        let data = files
            .filter(|file| seen.insert(file.id))
            .map(|file| {
                std::mem::size_of::<Attachment>()
                    + file.label.capacity()
                    + file.source.path().map_or(0, |p| p.capacity())
                    + file.source.retained_bytes()
            })
            .sum::<usize>();
        let history = self
            .undo
            .iter()
            .map(|edit| {
                std::mem::size_of::<Snapshot>()
                    + edit.text.capacity()
                    + edit.files.capacity() * std::mem::size_of::<Rc<Attachment>>()
            })
            .sum::<usize>();
        std::mem::size_of::<Input>() + self.text.capacity() + data + history
    }

    // The order of the objects in the string is the order of the paths.
    // Count before editing, including when a drop replaces a mixed range.
    fn file_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.text[..range.start].matches(OBJECT).count();
        start..start + self.text[range.clone()].matches(OBJECT).count()
    }

    pub fn attach(&mut self, path: PathBuf) -> bool {
        self.attach_files(vec![path])
    }

    /// One native selection or paste is one undoable edit. Check capacity
    /// before replacing the selected text, even when paths repeat.
    pub fn attach_files(&mut self, paths: Vec<PathBuf>) -> bool {
        self.hovering_files = false;
        if self.editing_command() {
            return false;
        }
        let insert = self.attachment_range();
        let replaced = self.file_range(&insert);
        let mut additions: Vec<Rc<Attachment>> = Vec::new();
        for path in paths {
            if self
                .files
                .iter()
                .enumerate()
                .any(|(i, f)| !replaced.contains(&i) && f.source.path() == Some(&path))
                || additions
                    .iter()
                    .any(|file| file.source.path() == Some(&path))
            {
                continue;
            }
            let Some(file) = Attachment::new(self.next_id + additions.len() as u64, path) else {
                return false;
            };
            additions.push(Rc::new(file));
        }
        if self.files.len() - replaced.len() + additions.len() > MAX_FILES {
            self.overflow = true;
            return false;
        }
        if additions.is_empty() {
            return false;
        }
        self.insert_files(insert, additions);
        true
    }

    pub fn paste_image(&mut self, png: Arc<[u8]>) -> bool {
        self.attach_memory(Attachment {
            id: self.next_id,
            label: format!("Clipboard-{}.png", self.next_id + 1),
            source: Source::Clipboard(png),
            kind: Kind::Photo,
        })
    }

    pub(super) fn attach_message(&mut self, quote: crate::messages::Reference) -> bool {
        let replaced = self.file_range(&self.attachment_range());
        if self.files.iter().enumerate().any(|(i, file)| {
            !replaced.contains(&i)
                && matches!(&file.source, Source::Message(previous) if previous.id == quote.id)
        }) {
            return false;
        }
        self.attach_memory(Attachment {
            id: self.next_id,
            label: quote.preview.clone(),
            source: Source::Message(Arc::new(quote)),
            kind: Kind::Reference,
        })
    }

    // Share the memory budget with pasted images. Keep removed data
    // undoable until the next insertion, without retaining a succession
    // of large, unrelated snapshots in the undo stack.
    fn attach_memory(&mut self, file: Attachment) -> bool {
        if self.editing_command() {
            return false;
        }
        let insert = self.attachment_range();
        let replaced = self.file_range(&insert);
        if self.files.len() - replaced.len() >= MAX_FILES {
            self.overflow = true;
            return false;
        }
        let used: usize = self
            .files
            .iter()
            .enumerate()
            .filter(|(i, _)| !replaced.contains(i))
            .map(|(_, f)| f.source.retained_bytes())
            .sum();
        if used + file.source.retained_bytes() > 32 << 20 {
            return false;
        }
        self.undo.retain(|snapshot| {
            snapshot.files.iter().all(|f| {
                f.source.path().is_some() || self.files.iter().any(|current| current.id == f.id)
            })
        });
        self.hovering_files = false;
        self.insert_files(insert, vec![Rc::new(file)]);
        true
    }

    fn attachment_range(&self) -> Range<usize> {
        // The native voice strip shows files independently of the parked
        // text selection. A drop there must never replace hidden text.
        if self.native() {
            self.text.len()..self.text.len()
        } else {
            self.range()
        }
    }

    fn insert_files(&mut self, insert: Range<usize>, files: Vec<Rc<Attachment>>) {
        self.next_id += files.len() as u64;
        let parked = self.native().then_some((self.cursor, self.anchor));
        self.edit_range(insert, &OBJECT.repeat(files.len()), files);
        if let Some(selection) = parked {
            (self.cursor, self.anchor) = selection;
            self.voice_selection = None;
        }
    }

    // A card identifies the same one-byte object as a Shift+Arrow selection.
    // Never retarget a delayed button release to a newly dropped neighbour.
    pub fn select_file(&mut self, id: u64) {
        if self.native() {
            self.voice_selection = Some(id);
            return;
        }
        if !self.pending.is_empty() {
            return;
        }
        if let Some(((offset, _), _)) = self
            .text
            .match_indices(OBJECT)
            .zip(&self.files)
            .find(|(_, f)| f.id == id)
        {
            self.anchor = offset;
            self.cursor = offset + 1;
        }
    }

    pub fn remove_file(&mut self, id: u64) {
        if !self.pending.is_empty() {
            return;
        }
        let Some(((offset, _), _)) = self
            .text
            .match_indices(OBJECT)
            .zip(&self.files)
            .find(|(_, f)| f.id == id)
        else {
            return;
        };
        let after = |pos: usize| pos - usize::from(pos > offset);
        if self.voice_selection == Some(id) {
            self.voice_selection = None;
        }
        let (cursor, anchor) = (after(self.cursor), after(self.anchor));
        self.edit_range(offset..offset + 1, "", None);
        self.cursor = cursor;
        self.anchor = anchor;
    }

    /// The voice strip has no text caret. Delete only a visible attachment,
    /// independent of any selection in the parked editor.
    pub fn delete_voice_file(&mut self) {
        if std::mem::take(&mut self.overflow) {
            return;
        }
        if let Some(id) = self
            .voice_selection
            .or_else(|| self.files.last().map(|f| f.id))
        {
            self.remove_file(id);
        }
    }

    /// Card navigation is independent of the insertion point in the text
    /// parked under a waveform. Reordering moves only attachment identities.
    pub fn file_arrow(&mut self, right: bool, reorder: bool) -> bool {
        if self.files.is_empty() || !self.pending.is_empty() {
            return false;
        }
        let current = self
            .selected_file()
            .and_then(|id| self.files.iter().position(|f| f.id == id));
        let last = self.files.len() - 1;
        let to = match current {
            None if right => 0,
            None => last,
            Some(i) if right => (i + 1).min(last),
            Some(i) => i.saturating_sub(1),
        };
        let id = self.files[to].id;
        if reorder && let Some(from) = current {
            self.reorder(self.files[from].id, id);
        } else {
            self.select_file(id);
        }
        true
    }

    pub fn selected_file(&self) -> Option<u64> {
        if self.native() {
            return self.voice_selection;
        }
        let range = self.range();
        if &self.text[range.clone()] == OBJECT {
            self.files.get(self.file_range(&range).start).map(|f| f.id)
        } else {
            None
        }
    }

    // Tab reaches even offscreen attachments without disturbing the order
    // of text and files. Arrow-based reordering still stops at both ends.
    pub fn cycle_file(&mut self, forward: bool) -> bool {
        let count = self.files.len();
        if count == 0 || !self.pending.is_empty() {
            return false;
        }
        let selected = self
            .selected_file()
            .and_then(|id| self.files.iter().position(|f| f.id == id));
        let next = if forward {
            selected.map_or(0, |i| (i + 1) % count)
        } else {
            (selected.unwrap_or(0) + count - 1) % count
        };
        self.select_file(self.files[next].id);
        true
    }

    /// Only plain text can be cut. Never convert a pasted image marker
    /// to a path, or lose files when the destination rejects a transfer.
    pub fn copy_selection(
        &mut self,
        clipboard: &crate::clipboard::Clipboard,
        window: &winit::window::Window,
        cut: bool,
    ) -> bool {
        if self.native() || !self.selected() || self.overflow {
            return false;
        }
        let value = &self.text[self.range()];
        if value.contains(OBJECT) || clipboard.copy(window, value).is_err() {
            return false;
        }
        if cut {
            self.replace("");
        }
        cut
    }

    pub fn undo(&mut self) {
        if let Some(old) = self.undo.pop_back() {
            self.text = old.text;
            self.literal = old.literal;
            self.files = old.files;
            self.cursor = old.cursor;
            self.anchor = old.anchor;
            self.overflow = false;
        }
    }

    fn edit_range(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        file: impl IntoIterator<Item = Rc<Attachment>>,
    ) {
        self.pending.clear();
        if range.is_empty() && replacement.is_empty() {
            return;
        }
        self.remember();
        if range.start == 0 && range.end == self.text.len() {
            self.literal = false;
        }
        let files = self.file_range(&range);
        self.files.splice(files, file);
        self.cursor = range.start + replacement.len();
        self.text.replace_range(range, replacement);
        self.anchor = self.cursor;
    }

    fn remember(&mut self) {
        if self.undo.len() == 32 {
            self.undo.pop_front();
        }
        self.undo.push_back(Snapshot {
            text: self.text.clone(),
            literal: self.literal,
            files: self.files.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
    }

    // The one-byte objects stay anchored between the same words. Move
    // only their identities, so text, caret and IME offsets remain valid.
    pub fn reorder(&mut self, from: u64, to: u64) -> bool {
        let positions = |id| self.files.iter().position(|file| file.id == id);
        let (Some(a), Some(b)) = (positions(from), positions(to)) else {
            return false;
        };
        if a == b || !self.pending.is_empty() {
            return false;
        }
        self.remember();
        let moved = self.files.remove(a);
        self.files.insert(b, moved);
        self.select_file(from);
        true
    }

    fn has_draft(&self) -> bool {
        !self.text.trim().is_empty()
    }

    // Only the outer editor interprets slash commands and task actions.
    // A question can use the same grapheme editing and undo behavior
    // without submitting its contents to the command picker.
    pub fn edit_key(&mut self, key: &KeyEvent, modifiers: ModifiersState) -> bool {
        let shift = modifiers.shift_key();
        match key.logical_key.as_ref() {
            Key::Character("z" | "Z") if crate::edit_modifier(modifiers) => self.undo(),
            Key::Named(NamedKey::ArrowLeft) => self.step(false, shift),
            Key::Named(NamedKey::ArrowRight) => self.step(true, shift),
            Key::Named(NamedKey::Home) => self.place(0, shift),
            Key::Named(NamedKey::End) => self.place(usize::MAX, shift),
            Key::Named(NamedKey::Backspace) => self.delete(false),
            Key::Named(NamedKey::Delete) => self.delete(true),
            Key::Character("a" | "A") if crate::edit_modifier(modifiers) => {
                self.place(0, false);
                self.place(usize::MAX, true);
            }
            _ if !crate::edit_modifier(modifiers) && !modifiers.super_key() => {
                let Some(text) = &key.text else { return false };
                self.replace(text);
            }
            _ => return false,
        }
        true
    }

    pub fn ime(&mut self, event: Ime) -> bool {
        match event {
            Ime::Preedit(text, cursor) if !text.is_empty() || !self.pending.is_empty() => {
                self.pending_cursor = cursor.map_or(text.len(), |c| c.0);
                self.pending = text;
            }
            Ime::Commit(text) => self.replace(&text),
            Ime::Disabled if !self.pending.is_empty() => self.pending.clear(),
            _ => return false,
        }
        true
    }

    pub fn interim(&mut self, text: String) {
        self.interim = if text.len() <= MAX_TEXT {
            text.replace(
                |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
                " ",
            )
        } else {
            String::new()
        };
    }

    // IME composition always takes visual precedence. When a take is
    // parked, its hypothesis also stays out of the text editor.
    fn composition(&self) -> (&str, usize) {
        if !self.pending.is_empty() {
            (&self.pending, self.pending_cursor)
        } else if self.parked_seconds.is_none() {
            (&self.interim, self.interim.len())
        } else {
            ("", 0)
        }
    }

    pub fn place_displayed(&mut self, byte: usize, extend: bool) {
        let span = self.range();
        let length = self.composition().0.len();
        let position = if length == 0 || byte <= span.start {
            byte
        } else if byte < span.start + length {
            span.start
        } else {
            byte - length + span.len()
        };
        self.place(position, extend);
    }

    // Temporarily replace the selection while composing. Both layouts
    // must use byte positions in the displayed string, never in the hint.
    pub fn display_text(&self) -> (String, usize) {
        let mut line = self.text.clone();
        let (preview, cursor) = self.composition();
        if preview.is_empty() {
            return (line, self.cursor);
        }
        let pending = preview.replace(OBJECT, " ");
        line.replace_range(self.range(), &pending);
        let index = self.range().start + pending.floor_char_boundary(cursor.min(pending.len()));
        (line, index)
    }

    // Scroll the shaped line just enough to keep the editing caret in
    // view. A long selection can extend beyond either end of the texture.
    fn position_text(
        &self,
        buffer: &mut Buffer,
        index: usize,
        scroll: &mut i32,
        frame: &mut Frame,
    ) {
        let width = buffer
            .layout_runs()
            .next()
            .map_or(0, |r| r.line_w.ceil() as i32);
        let mut editor = Editor::new(buffer);
        let mut pos = |offset| {
            editor.set_cursor(Cursor::new(0, offset));
            editor.cursor_position().map_or(0, |(x, _)| x)
        };
        let cursor = pos(index);
        let margin = (CARET_MARGIN * frame.scale).round() as i32;
        let visible_width = frame.text_width as i32;
        let max = (visible_width - margin).max(margin);
        *scroll = (*scroll)
            .clamp(cursor - max, cursor - margin)
            .clamp(-margin, (width - max).max(-margin));
        let visible = |x: i32| (x - *scroll).clamp(0, visible_width) as f32;
        frame.caret = visible(cursor);
        let composition = self.composition().0;
        frame.anchor = if self.selected() && composition.is_empty() && !self.overflow {
            visible(pos(self.anchor))
        } else {
            frame.caret
        };
        frame.composition = if !composition.is_empty() && !self.overflow {
            [self.range().start, self.range().start + composition.len()].map(|i| visible(pos(i)))
        } else {
            [0.; 2]
        };
    }

    /// A parked take keeps the recorder paused, but the visible text field
    /// owns typing again. Only a voice strip or active dictation needs a
    /// separate command line to protect the recording or its transcript.
    pub fn inline_commands(&self) -> bool {
        self.mode == Mode::Text
    }

    // Switching back to an empty editor while filtering a voice command
    // should move the edit, including its selection. Copy just the text
    // state so the main editor keeps its recording, task and undo history.
    // Existing drafts, file queries and IME composition keep their owner.
    pub fn adopt_command(&mut self, line: &Input) -> bool {
        if !self.inline_commands()
            || !self.empty()
            || self.overflow
            || self.hovering_files
            || line.command().is_none()
        {
            return false;
        }
        self.set_command(line.value());
        self.cursor = line.cursor;
        self.anchor = line.anchor;
        true
    }

    /// A pasted absolute file path belongs to the draft. Check only the
    /// first token because command arguments can contain provider/model IDs.
    pub fn command(&self) -> Option<&str> {
        if !self.inline_commands()
            || !self.pending.is_empty()
            || self.hovering_files
            || self.overflow
        {
            return None;
        }
        self.command_text()
    }

    // Drag hover, IME preedit and a hidden window temporarily suppress
    // suggestions. They cannot turn a local /rename or /stop into a model
    // message by adding an attachment. Recalled literal text stays valid.
    pub(super) fn editing_command(&self) -> bool {
        self.command_text().is_some()
    }

    fn command_text(&self) -> Option<&str> {
        if self.literal || !self.files.is_empty() || self.text.starts_with("//") {
            return None;
        }
        let query = self.text.strip_prefix('/')?;
        let name = query.split_whitespace().next().unwrap_or_default();
        (!name.contains('/')).then_some(query)
    }

    // Replacing a command must never consume a draft behind a tray action.
    // Keep the previous selection available through ordinary editor undo.
    pub fn set_command(&mut self, text: &str) {
        if self.command().is_some() || self.empty() {
            self.replace_text(0..self.text.len(), text);
        }
    }

    /// Changing the destination invalidates any in-progress utterance.
    /// Preserve all text and attachments, including unsent edits.
    pub fn set_voice(&mut self, voice: Voice) {
        if self.voice == voice {
            return;
        }
        self.voice = voice;
        self.cancel_voice();
        self.parked_seconds = None;
        if voice != Voice::Native {
            self.mode = Mode::Text;
        }
    }

    pub fn native(&self) -> bool {
        self.ready() || matches!(self.mode, Mode::Speaking(_) | Mode::Paused(_))
    }

    fn ready(&self) -> bool {
        matches!(self.mode, Mode::Ready | Mode::AwaitingReply)
    }

    // Only an admitted native turn can arm the strip. One-shot voice
    // has already returned to text, and a paused take owns its samples.
    pub fn arm_next_take(&mut self) {
        if self.mode == Mode::Ready {
            self.mode = Mode::AwaitingReply;
        }
    }

    pub fn next_take_pending(&self) -> bool {
        self.mode == Mode::AwaitingReply
    }

    pub fn disarm_next_take(&mut self) -> bool {
        if !self.next_take_pending() {
            return false;
        }
        self.mode = Mode::Ready;
        true
    }

    pub fn voice_seconds(&self) -> Option<u64> {
        match self.mode {
            Mode::Speaking(seconds) | Mode::Paused(seconds) => Some(seconds),
            _ => None,
        }
    }

    pub fn recording(&self) -> crate::audio::State {
        match self.mode {
            Mode::Speaking(_) | Mode::Dictating => crate::audio::State::Listening,
            Mode::Paused(_) | Mode::DictationPaused => crate::audio::State::Paused,
            Mode::Text | Mode::Ready | Mode::AwaitingReply => crate::audio::State::Off,
        }
    }

    pub fn device_state(&self) -> crate::audio::State {
        if self.parked_seconds.is_some() {
            crate::audio::State::Paused
        } else {
            self.recording()
        }
    }

    pub fn set_voice_seconds(&mut self, seconds: u64) {
        if let Mode::Speaking(value) | Mode::Paused(value) = &mut self.mode {
            *value = seconds;
        }
    }

    // Device loss and the recording limit apply even during a file drag.
    // Keep captured audio available for sending or an explicit resume.
    pub fn pause_recording(&mut self) {
        self.mode = match self.mode {
            Mode::Speaking(seconds) => Mode::Paused(seconds),
            Mode::Dictating => Mode::DictationPaused,
            current => current,
        };
    }

    /// Begin is also the global shortcut gesture. A repeated wake cannot
    /// resume a paused take, discard a recording or enable dictation.
    pub fn segment(&mut self, action: Segment) -> bool {
        if self.hovering_files || self.overflow {
            return false;
        }
        self.mode = match (self.mode, action) {
            (Mode::Ready | Mode::AwaitingReply, Segment::Begin)
            | (Mode::Speaking(_) | Mode::Paused(_), Segment::Retake) => Mode::Speaking(0),
            (Mode::Speaking(seconds), Segment::Pause) => Mode::Paused(seconds),
            (Mode::Paused(seconds), Segment::Resume) => Mode::Speaking(seconds),
            (Mode::Dictating, Segment::Pause) => Mode::DictationPaused,
            (Mode::DictationPaused, Segment::Resume)
            | (Mode::Dictating | Mode::DictationPaused, Segment::Retake) => Mode::Dictating,
            _ => return false,
        };
        true
    }

    pub fn cancel_voice(&mut self) -> bool {
        self.interim.clear();
        self.voice_selection = None;
        self.mode = match self.mode {
            Mode::Speaking(_) | Mode::Paused(_) if !self.one_shot => Mode::Ready,
            Mode::Speaking(_) | Mode::Paused(_) | Mode::Dictating | Mode::DictationPaused => {
                Mode::Text
            }
            _ => return false,
        };
        self.one_shot = false;
        true
    }

    /// Even two destinations with the same audio capability must not
    /// share a take. The text editor can hide a suspended voice draft.
    pub fn discard_recording(&mut self) {
        self.disarm_next_take();
        self.cancel_voice();
        self.parked_seconds = None;
    }

    pub fn toggle_voice(&mut self) -> bool {
        if self.mode != Mode::Text {
            self.parked_seconds = match self.mode {
                Mode::Dictating | Mode::DictationPaused => Some(0),
                _ => self.voice_seconds(),
            };
            self.voice_selection = None;
            self.one_shot = false;
            self.mode = Mode::Text;
            return true;
        }
        self.command().is_none() && self.begin_speech()
    }

    /// Alt+V borrows the voice surface until this instruction is admitted.
    /// Repeated gestures must not replace audio still awaiting submission.
    pub fn voice_once(&mut self) -> bool {
        if !self.begin_speech() {
            return false;
        }
        self.one_shot = self.native();
        true
    }

    /// A keyword may interrupt a command picker or a typed draft. Park
    /// the entire line, including its selection. An existing recording or
    /// unfinished IME composition always retains ownership of the editor.
    pub fn begin_speech(&mut self) -> bool {
        if !(self.ready() || self.mode == Mode::Text)
            || !self.pending.is_empty()
            || self.hovering_files
            || self.overflow
        {
            return false;
        }
        self.mode = match self.voice {
            Voice::Unavailable => return false,
            Voice::Native => self
                .parked_seconds
                .take()
                .map_or(Mode::Speaking(0), Mode::Paused),
            // Native speech has its own surface. Dictation instead inserts
            // into the visible text, so it cannot borrow a local command
            // and turn the entire line into a literal model instruction.
            Voice::Dictation if self.editing_command() => return false,
            Voice::Dictation if self.parked_seconds.take().is_some() => Mode::DictationPaused,
            Voice::Dictation => Mode::Dictating,
        };
        true
    }

    pub fn voice_ui(&self) -> VoiceUi {
        match self.mode {
            Mode::Ready | Mode::AwaitingReply => VoiceUi::Ready,
            Mode::Speaking(_) => VoiceUi::Speaking,
            Mode::Paused(_) => VoiceUi::Paused,
            Mode::Dictating | Mode::DictationPaused => VoiceUi::Dictating,
            Mode::Text
                if self.voice == Voice::Unavailable
                    || self.action() == Action::Voice
                    || self.command().is_some()
                    || self.overflow =>
            {
                VoiceUi::None
            }
            Mode::Text => VoiceUi::Wave,
        }
    }

    pub fn unsupported_audio(&self) -> bool {
        self.voice != Voice::Native && self.files.iter().any(|f| f.kind == Kind::Audio)
    }

    pub fn action(&self) -> Action {
        let draft = match self.mode {
            Mode::Dictating | Mode::DictationPaused => return Action::Transcribe,
            Mode::Speaking(_) | Mode::Paused(_) => true,
            Mode::Ready | Mode::AwaitingReply => false,
            Mode::Text => self.has_draft() || !self.pending.is_empty(),
        };
        match (self.task, draft) {
            (Task::Idle, false) if self.voice == Voice::Unavailable => Action::Disabled,
            (Task::Idle, false) => Action::Voice,
            (Task::Idle, true) => Action::Send,
            (Task::Running, false) => Action::Stop,
            (Task::Running, true) => Action::Steer,
            (Task::Stopping, _) => Action::Disabled,
            (Task::Stopped, _) => Action::Start,
        }
    }

    // A new text turn or an explicit Continue can be admitted with the
    // editor still showing a paused take, or with that take behind text.
    // Save just the audio. Shared files either went with the text or are
    // still in the editor. Never duplicate them when recovering the take.
    pub(super) fn retained_take(&self) -> Option<Unsent> {
        if self.device_state() == crate::audio::State::Off {
            return None;
        }
        let voice = match self.voice {
            Voice::Native => RetainedTake::Native {
                seconds: self.voice_seconds().or(self.parked_seconds)?,
                once: self.one_shot,
            },
            Voice::Dictation => RetainedTake::Dictation,
            Voice::Unavailable => return None,
        };
        Some(Unsent {
            text: None,
            files: Vec::new(),
            voice: Some(voice),
            next_id: self.next_id,
        })
    }

    pub(super) fn unsent(&self) -> Unsent {
        Unsent {
            text: (!self.native())
                .then(|| (self.text.clone(), self.literal, self.cursor, self.anchor)),
            files: self.files.clone(),
            voice: self.voice_seconds().map(|seconds| RetainedTake::Native {
                seconds,
                once: self.one_shot,
            }),
            next_id: self.next_id,
        }
    }

    pub(super) fn attached_bytes(&self) -> usize {
        self.files
            .iter()
            .map(|file| file.source.retained_bytes())
            .sum()
    }

    /// A reference is one editing unit. Its text and picture expand at
    /// that exact position for preflight, including in a spoken turn.
    /// Parked text is never part of a voice instruction.
    pub fn fragments(&self) -> Vec<crate::runtime::Fragment> {
        use crate::runtime::Fragment;
        let mut parts = Vec::new();
        let mut chunks = self.text.split(OBJECT);
        for file in &self.files {
            let text = chunks.next().unwrap();
            if !self.native() && !text.trim().is_empty() {
                parts.push(Fragment::Text(text.to_owned()));
            }
            match &file.source {
                Source::File(path) => parts.push(Fragment::File(path.clone())),
                Source::Clipboard(bytes) => parts.push(Fragment::Image(bytes.clone())),
                Source::Message(quote) => {
                    parts.push(Fragment::Document(quote.text.clone()));
                    if let Some(png) = &quote.png {
                        parts.push(Fragment::Image(png.clone()));
                    }
                }
            }
        }
        let last = chunks.next().unwrap();
        if !self.native() && !last.trim().is_empty() {
            parts.push(Fragment::Text(last.to_owned()));
        }
        parts
    }

    /// Enter submits a draft only. A repeated Enter or an IME commit must
    /// never stop the task that just started or begin listening.
    pub fn intent(&self, enter: bool) -> Option<Action> {
        let action = self.action();
        if self.hovering_files
            || self.overflow
            || !self.pending.is_empty()
            || (enter && (self.ready() || (self.mode == Mode::Text && !self.has_draft())))
        {
            return None;
        }
        Some(action)
    }

    // Consume the submitted snapshot only after the worker accepts it.
    pub fn activate(&mut self, enter: bool) -> Option<Action> {
        let action = self.intent(enter)?;
        if self.ready() {
            // Stopping or resuming the task is independent of the next
            // voice turn. Keep its files and the parked editor intact.
            match self.task {
                Task::Running => self.task = Task::Stopped,
                Task::Stopping => return None,
                Task::Stopped => self.task = Task::Running,
                Task::Idle => return self.segment(Segment::Begin).then_some(action),
            }
            return Some(action);
        }
        let task = match action {
            Action::Disabled => return None,
            Action::Voice => return self.toggle_voice().then_some(action),
            Action::Transcribe => {
                // Return to the existing editor. Insertion is an ordinary
                // undoable text edit and does not advance the task.
                self.cancel_voice();
                return Some(action);
            }
            Action::Send | Action::Steer | Action::Start => {
                if self.unsupported_audio() {
                    return None;
                }
                Task::Running
            }
            Action::Stop => Task::Stopped,
        };
        // A spoken turn consumes the shared attachments but leaves any
        // unspoken text ready for a later turn. Do not resurrect sent
        // attachments through the undo stack.
        let (text, cursor, anchor) = if self.native() {
            let remaining = |pos| pos - self.text[..pos].matches(OBJECT).count();
            (
                self.text.replace(OBJECT, ""),
                remaining(self.cursor),
                remaining(self.anchor),
            )
        } else {
            (String::new(), 0, 0)
        };
        *self = Self {
            task,
            voice: self.voice,
            parked_seconds: self.parked_seconds,
            literal: self.native() && self.literal,
            mode: if self.native() && !self.one_shot {
                Mode::Ready
            } else {
                Mode::Text
            },
            cursor,
            anchor,
            text,
            next_id: self.next_id,
            ..Self::default()
        };
        Some(action)
    }

    fn hint(&self, chinese: bool) -> &'static str {
        if let Some((phase, screen)) = self.duplex {
            return phase.label(screen, chinese);
        }
        if self.hovering_files {
            return if chinese {
                "松开以添加附件"
            } else {
                "Drop to attach"
            };
        }
        match (self.task, chinese) {
            (Task::Idle, true) => "想让我做什么？",
            (Task::Idle, false) => "What can I help you with?",
            (Task::Running, true) => "正在执行，可补充指令…",
            (Task::Running, false) => "Working… Add guidance",
            (Task::Stopping, true) => "正在停止，等待任务收尾…",
            (Task::Stopping, false) => "Stopping… Waiting for the final report",
            (Task::Stopped, true) if self.reattach => "附件送达未确认，继续前可重新添加",
            (Task::Stopped, false) if self.reattach => {
                "Delivery unconfirmed. Reattach files if needed"
            }
            (Task::Stopped, true) => "已停止，可继续执行",
            (Task::Stopped, false) => "Stopped. Ready to resume",
        }
    }

    pub fn empty(&self) -> bool {
        self.text.is_empty() && self.pending.is_empty()
    }

    pub fn value(&self) -> &str {
        &self.text
    }

    // In the middle of an address '@' is literal. After whitespace,
    // punctuation or a non-Latin word it can start a file selection.
    pub fn can_pick_file(&self) -> bool {
        self.pending.is_empty()
            && !self.overflow
            && (self.native()
                || self.selected()
                || self.text[..self.cursor]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_ascii_alphanumeric()))
    }

    pub fn fill_text(&mut self, text: &str) {
        if !self.native() && self.files.is_empty() && self.pending.is_empty() {
            self.replace_text(0..self.text.len(), text);
            self.literal = !self.text.is_empty();
        }
    }

    pub(super) fn insert_transcript(&mut self, value: &str) -> bool {
        // Check again when the provider answers. Text may have become a
        // command since recording began. Speech that itself starts with
        // '/' remains literal, so it cannot execute a local command either.
        !self.editing_command() && self.insert_literal(value)
    }

    pub fn insert_literal(&mut self, value: &str) -> bool {
        if self.insert_plain(value) {
            self.literal = true;
            return true;
        }
        false
    }

    pub fn selected(&self) -> bool {
        self.cursor != self.anchor && self.pending.is_empty()
    }

    pub(super) fn range(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn insert_plain(&mut self, value: &str) -> bool {
        let text = value.replace(
            |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
            " ",
        );
        if !self.pending.is_empty()
            || self.overflow
            || self.native()
            || text.trim().is_empty()
            || self.text.len() - self.range().len() + text.len() > MAX_TEXT
        {
            return false;
        }
        self.replace(&text);
        true
    }

    pub fn replace(&mut self, s: &str) {
        self.pending.clear();
        self.replace_text(self.range(), s);
    }

    // Command completions include names from the local model catalog.
    // They obey the same size and character limits as typed input.
    fn replace_text(&mut self, range: Range<usize>, s: &str) {
        // A full length text draft can still accept all its attachments.
        // No input method can inject a marker with an untracked path.
        let retained_files = self.files.len() - self.file_range(&range).len();
        if self.overflow
            || self.text.len() - range.len() - retained_files + s.len() > MAX_TEXT
            || s.chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return;
        }
        self.edit_range(range, s, None);
    }

    pub fn place(&mut self, offset: usize, extend: bool) {
        self.cursor = self.text.floor_char_boundary(offset.min(self.text.len()));
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn step(&mut self, right: bool, extend: bool) {
        let next = if self.selected() && !extend {
            if right {
                self.range().end
            } else {
                self.range().start
            }
        } else {
            self.neighbor(right)
        };
        self.place(next, extend);
    }

    fn neighbor(&self, right: bool) -> usize {
        if right {
            self.cursor
                + self.text[self.cursor..]
                    .graphemes(true)
                    .next()
                    .map_or(0, str::len)
        } else {
            self.cursor
                - self.text[..self.cursor]
                    .graphemes(true)
                    .next_back()
                    .map_or(0, str::len)
        }
    }

    pub fn delete(&mut self, right: bool) {
        if std::mem::take(&mut self.overflow) {
            return;
        }
        // Computing the interval without modifying the selection also
        // restores the exact insertion point when this edit is undone.
        let range = if self.selected() {
            self.range()
        } else {
            let other = self.neighbor(right);
            other.min(self.cursor)..other.max(self.cursor)
        };
        self.edit_range(range, "", None);
    }
}

struct Label {
    id: u64,
    buffer: Buffer,
    width: f32,
}

/// A filter can move the same hint or command to a different row. Keep
/// its shaped run, independent of position, within this one picker. At
/// most two viewports of short names and hints plus a few headers stay
/// resident. Long user instructions and multi-line text bypass the cache.
#[derive(Default)]
pub(super) struct MenuLabels(VecDeque<Rc<Buffer>>);

impl MenuLabels {
    const LIMIT: usize = 48;

    fn get(
        &mut self,
        text: &str,
        metrics: Metrics,
        width: f32,
        align: Align,
    ) -> Option<Rc<Buffer>> {
        let i = self.0.iter().position(|b| {
            b.metrics() == metrics
                && b.size().0 == Some(width)
                && b.lines[0].align() == Some(align)
                && b.lines[0].text() == text
        })?;
        let run = self.0.remove(i)?;
        self.0.push_front(run.clone());
        Some(run)
    }

    fn remember(&mut self, run: &Rc<Buffer>) {
        if run.lines.len() == 1 && run.lines[0].text().len() <= 512 {
            self.0.truncate(Self::LIMIT - 1);
            self.0.push_front(run.clone());
        }
    }
}

// The editor already owns the shaped buffer and attachment labels.
// These are the remaining inputs needed to reuse their rasterization.
// Keep the displayed string, including IME replacement and attachment
// markers, because identical spaces in the shaper can have different
// advances. This cache dies with the visible editor.
struct PaintedLine {
    text: String,
    scale: f32,
    shift: i32,
    visible_width: i32,
}

pub struct Line {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    pub(crate) fonts: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    scroll: i32,
    labels: Vec<Label>,
    painted: Option<PaintedLine>,
    first_card: usize,
    pub chinese: bool,
}

/// A question has its own cursor, undo stack and shaping buffer, but uses
/// the editor's font database and glyph cache. Upload only this small
/// rectangle while typing, leaving the image and static labels untouched.
pub struct Reply {
    pub input: Input,
    buffer: Buffer,
    scroll: i32,
    pub origin: [u32; 2],
}

impl Reply {
    pub fn new(line: &mut Line, scale: f32) -> Self {
        use crate::show::{REPLY_X, REPLY_Y};
        let mut buffer = Buffer::new(&mut line.fonts, Metrics::new(14. * scale, 26. * scale));
        buffer.set_wrap(&mut line.fonts, Wrap::None);
        Self {
            input: Input::default(),
            buffer,
            scroll: 0,
            origin: [REPLY_X, REPLY_Y - 13.].map(|v| (v * scale).round() as u32),
        }
    }

    pub fn answer(&self) -> Option<&str> {
        (self.input.has_draft() && self.input.pending.is_empty()).then(|| self.input.text.trim())
    }

    pub fn place(&mut self, x: f32, extend: bool) {
        if !self.input.pending.is_empty() {
            return;
        }
        let offset = x - self.origin[0] as f32 + self.scroll as f32;
        let byte = self.buffer.hit(offset, 0.).map_or(0, |c| c.index);
        self.input.place_displayed(byte, extend);
    }

    pub fn layout(&mut self, line: &mut Line, frame: &mut Frame) -> crate::tooltip::Contents {
        use crate::show::{REPLY_X, WIDTH};
        let scale = frame.scale;
        let (mut text, index) = self.input.display_text();
        frame.filled = !text.is_empty();
        if !frame.filled {
            text.push_str(if line.chinese {
                "输入其他想法"
            } else {
                "Type another answer"
            });
        }
        self.buffer.set_text(
            &mut line.fonts,
            &text,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            Some(Align::Left),
        );
        self.buffer.shape_until_scroll(&mut line.fonts, true);
        frame.text_width = ((WIDTH - REPLY_X * 2.) * scale).round().max(1.);
        self.input
            .position_text(&mut self.buffer, index, &mut self.scroll, frame);
        // The shader and IME both address the complete popup in pixels.
        let left = self.origin[0] as f32;
        frame.caret += left;
        frame.anchor += left;
        frame.composition = frame.composition.map(|x| x + left);
        // The empty hint sits just beyond the insertion point.
        let indent = if frame.filled { 0. } else { 1. };
        let mut ink = line.popup_text(
            frame.text_width as u32,
            (26. * scale).round().max(1.) as u32,
            scale,
            [0.; 2],
            [(&self.buffer, indent - self.scroll as f32 / scale, 0.)],
        );
        if !frame.filled {
            for alpha in &mut ink.mask {
                *alpha = (u16::from(*alpha) * 3 / 4) as u8;
            }
        }
        ink
    }
}

fn fonts() -> FontSystem {
    #[cfg(windows)]
    {
        // Avoid scanning the entire system font collection on cold start.
        let mut db = cosmic_text::fontdb::Database::new();
        let root = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("Fonts");
        for face in ["segoeui.ttf", "msyh.ttc", "seguiemj.ttf"] {
            let _ = db.load_font_file(root.join(face));
        }
        if !db.is_empty() {
            db.set_sans_serif_family("Segoe UI");
            let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".into());
            return FontSystem::new_with_locale_and_db(locale, db);
        }
    }
    FontSystem::new()
}

// Accept both language tags and POSIX locales. A CJK font alone says
// nothing about the language the user selected for the desktop.
fn prefers_chinese(locale: &str) -> bool {
    locale
        .split(['-', '_', '.', '@'])
        .next()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("zh"))
}

impl Line {
    fn dimensions(width: u32, scale: f32) -> (u32, u32) {
        let width = width
            .saturating_sub(2 * (TEXT_INSET * scale).round() as u32)
            .max(1);
        (width, (LINE_HEIGHT * scale).round().max(1.) as u32)
    }

    pub fn new(width: u32, scale: f32) -> Self {
        Self::with_fonts(width, scale, fonts())
    }

    // Keep the font database across dismissals. Glyph bitmaps, layout
    // buffers and file labels have a shorter, per-window lifetime.
    pub fn into_fonts(self) -> FontSystem {
        self.fonts
    }

    pub fn with_fonts(width: u32, scale: f32, mut fonts: FontSystem) -> Self {
        let chinese = prefers_chinese(fonts.locale())
            && fonts.db().faces().any(|f| {
                f.families.iter().any(|(name, _)| {
                    name.contains("YaHei") || name.contains("CJK") || name.contains("Sans SC")
                })
            });
        let mut buffer = Buffer::new(
            &mut fonts,
            Metrics::new(FONT_SIZE * scale, LINE_HEIGHT * scale),
        );
        buffer.set_wrap(&mut fonts, Wrap::None);
        let (width, height) = Self::dimensions(width, scale);
        Self {
            width,
            height,
            mask: vec![0; (width * height) as usize],
            fonts,
            cache: SwashCache::new(),
            buffer,
            scroll: 0,
            labels: Vec::new(),
            painted: None,
            first_card: 0,
            chinese,
        }
    }

    pub fn resize(&mut self, width: u32, scale: f32) {
        // Rasterize glyphs at the new native resolution without scanning
        // system fonts again or retaining bitmaps from previous monitors.
        let old_height = self.height;
        (self.width, self.height) = Self::dimensions(width, scale);
        self.mask.resize((self.width * self.height) as usize, 0);
        self.scroll = 0;
        self.labels.clear();
        self.painted = None;
        // Switching modes changes the width only. Retain the rasterized
        // glyphs for the parked draft at the same display scale.
        if old_height != self.height {
            self.cache = SwashCache::new();
        }
        self.buffer.set_metrics(
            &mut self.fonts,
            Metrics::new(FONT_SIZE * scale, LINE_HEIGHT * scale),
        );
    }

    pub fn hit(&self, x: f32) -> usize {
        self.buffer
            .hit(x + self.scroll as f32, self.height as f32 * 0.5)
            .map_or(0, |c| c.index)
    }

    // The same glyph mask drives the native contrast brush and the
    // captured-backdrop renderer. Names are clipped to their own slots.
    fn paint(&mut self, label: Option<usize>, shift: i32, rise: i32, clip: Range<i32>) {
        label
            .map_or(&self.buffer, |i| &self.labels[i].buffer)
            .render(
                &mut ink::Ink {
                    fonts: &mut self.fonts,
                    cache: &mut self.cache,
                    mask: &mut self.mask,
                    width: self.width as usize,
                    origin: [shift, -rise],
                    clip,
                },
                Color::rgb(255, 255, 255),
            );
    }

    fn label(&mut self, file: &Attachment, scale: f32) -> Label {
        let mut label = Buffer::new(
            &mut self.fonts,
            Metrics::new(13. * scale, self.height as f32),
        );
        label.set_wrap(&mut self.fonts, Wrap::None);
        label.set_ellipsize(
            &mut self.fonts,
            Ellipsize::Middle(EllipsizeHeightLimit::Lines(1)),
        );
        let limit = (self.width as f32 * 0.48 - 36. * scale).max(1.);
        label.set_size(&mut self.fonts, Some(limit), None);
        label.set_text(
            &mut self.fonts,
            &file.label,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            Some(Align::Left),
        );
        label.shape_until_scroll(&mut self.fonts, true);
        let width = label
            .layout_runs()
            .next()
            .map_or(0., |run| run.line_w.min(limit));
        Label {
            id: file.id,
            buffer: label,
            width: width.ceil() + 32. * scale,
        }
    }

    // Each blank has the measured advance of a whole attachment plus
    // the natural word space. It has the same byte length as OBJECT.
    // The shaper therefore supplies cursor, hit and selection positions
    // for the entire draft in a single coordinate system.
    fn shape(&mut self, text: &str, files: &[&Attachment], scale: f32) {
        let mut previous = std::mem::take(&mut self.labels);
        self.labels = files
            .iter()
            .map(|file| {
                if let Some(i) = previous.iter().position(|label| {
                    label.id == file.id && label.buffer.lines[0].text() == file.label
                }) {
                    previous.swap_remove(i)
                } else {
                    self.label(file, scale)
                }
            })
            .collect();
        let attrs = Attrs::new().family(Family::SansSerif);
        if files.is_empty() {
            self.buffer
                .set_text(&mut self.fonts, text, &attrs, Shaping::Advanced, None);
        } else {
            let mut spans = Vec::with_capacity(files.len() * 2 + 1);
            for (i, part) in text.split(OBJECT).enumerate() {
                if i > 0 {
                    let gap = self.labels[i - 1].width / (FONT_SIZE * scale);
                    spans.push((" ", attrs.clone().metadata(i).letter_spacing(gap)));
                }
                if !part.is_empty() {
                    spans.push((part, attrs.clone()));
                }
            }
            self.buffer
                .set_rich_text(&mut self.fonts, spans, &attrs, Shaping::Advanced, None);
        }
        self.buffer.shape_until_scroll(&mut self.fonts, true);
    }

    // Reuse the editing font system at the current monitor scale. The
    // tooltip has room for the original name, including a suffix hidden
    // by the inline ellipsis. Its metadata is a separate, quieter line.
    pub fn details(
        &mut self,
        file: &Attachment,
        info: &crate::thumbnail::Info,
        scale: f32,
    ) -> crate::tooltip::Contents {
        let mut fields = Vec::new();
        if let Source::Message(quote) = &file.source {
            let kind = match (self.chinese, quote.speech) {
                (true, true) => "播报原文",
                (true, false) => "历史展示",
                (false, true) => "Speech transcript",
                (false, false) => "Past card",
            };
            fields.push(format!("{kind}    {}", &quote.id[..8]));
        } else if let Some((_, ext)) = file.label.rsplit_once('.')
            && !ext.is_empty()
            && ext.len() <= 12
        {
            fields.push(ext.to_ascii_uppercase());
        }
        if let Some((w, h)) = info.dimensions {
            fields.push(format!("{w} × {h}"));
        }
        if let Some(bytes) = info.bytes {
            fields.push(if bytes < 1024 {
                format!("{bytes} B")
            } else if bytes < 1024 * 1024 {
                format!("{:.1} KiB", bytes as f64 / 1024.)
            } else {
                format!("{:.1} MiB", bytes as f64 / 1048576.)
            });
        }
        if file.kind == Kind::Photo && info.picture.is_none() {
            fields.push(
                if self.chinese {
                    "无预览"
                } else {
                    "Preview unavailable"
                }
                .into(),
            );
        }
        if fields.is_empty() {
            fields.push(if self.chinese { "文件" } else { "File" }.into());
        }
        let summary = fields.join("    ");
        let mut shape = |text: &str, font: f32, height: f32| {
            let mut b = Buffer::new(&mut self.fonts, Metrics::new(font * scale, height * scale));
            b.set_wrap(&mut self.fonts, Wrap::WordOrGlyph);
            b.set_size(&mut self.fonts, Some(240. * scale), None);
            b.set_text(
                &mut self.fonts,
                text,
                &Attrs::new().family(Family::SansSerif),
                Shaping::Advanced,
                Some(Align::Center),
            );
            b.shape_until_scroll(&mut self.fonts, true);
            b
        };
        let title = shape(&file.label, 13., 19.);
        let caption = shape(&summary, 11.5, 17.);
        let picture_height = info.picture.as_ref().map_or(0., |p| {
            (228. * p.height() as f32 / p.width() as f32).clamp(56., 128.)
        });
        let start = 18.
            + if picture_height > 0. {
                picture_height + 8.
            } else {
                0.
            };
        let second = start + title.layout_runs().count() as f32 * 19. + 2.;
        let height = second + caption.layout_runs().count() as f32 * 17. + 18.;
        let width = (284. * scale).round() as u32;
        let height = (height * scale).round() as u32;
        self.popup_text(
            width,
            height,
            scale,
            [second, picture_height],
            [(title, 22., start), (caption, 22., second)],
        )
    }

    // Keep the artwork, metadata, question and choices on a shared
    // logical grid. The same glyph mask works over live and sampled glass.
    pub fn show_text(&mut self, scale: f32) -> crate::tooltip::Contents {
        use crate::show::{FIRST_ROW, HEIGHT, REPLY_X, ROW_STEP, SUBMIT_X, SUBMIT_Y, WIDTH};
        let (title, labels) = if self.chinese {
            ("你更喜欢哪种色调？", ["暖霞", "蓝调"])
        } else {
            ("Which palette do you prefer?", ["Sunset", "Blue hour"])
        };
        let mut lines = Vec::new();
        let mut add = |text: &str, x: f32, y: f32, size: f32, width: f32, align: Align| {
            let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size * scale, 26. * scale));
            buffer.set_wrap(&mut self.fonts, Wrap::None);
            buffer.set_size(&mut self.fonts, Some(width * scale), None);
            // A larger size supplies the hierarchy even on desktops
            // where requesting a heavier weight changes the typeface.
            let attrs = Attrs::new().family(Family::SansSerif);
            buffer.set_text(
                &mut self.fonts,
                text,
                &attrs,
                Shaping::Advanced,
                Some(align),
            );
            buffer.shape_until_scroll(&mut self.fonts, true);
            lines.push((buffer, x, y - 13.));
        };
        // The image caption and key hints each have two independent
        // columns so a wider translation never changes their alignment.
        add("afterglow.webp", 31., 193., 12., 260., Align::Left);
        add("1200 × 450", WIDTH - 151., 193., 12., 120., Align::Right);
        add(title, 30., 226., 18., WIDTH - 60., Align::Left);
        for (i, label) in labels.into_iter().enumerate() {
            add(
                label,
                REPLY_X + CARET_MARGIN,
                FIRST_ROW + ROW_STEP * i as f32,
                14.,
                WIDTH - 2. * (REPLY_X + CARET_MARGIN),
                Align::Left,
            );
        }
        add(
            if self.chinese {
                "↑↓  切换选项"
            } else {
                "↑↓  Select"
            },
            31.,
            SUBMIT_Y,
            12.,
            88.,
            Align::Left,
        );
        add(
            if self.chinese {
                "Esc  取消"
            } else {
                "Esc  Cancel"
            },
            if self.chinese { 124. } else { 110. },
            SUBMIT_Y,
            12.,
            145.,
            Align::Left,
        );
        // Center the label and return symbol together inside the button.
        add(
            if self.chinese { "提交" } else { "Submit" },
            SUBMIT_X - 41.,
            SUBMIT_Y,
            14.,
            60.,
            Align::Center,
        );
        self.popup_text(
            (WIDTH * scale).round() as u32,
            (HEIGHT * scale).round() as u32,
            scale,
            [FIRST_ROW, ROW_STEP],
            lines,
        )
    }

    pub fn command_list(
        &mut self,
        scale: f32,
        [width, height]: [f32; 2],
        title: &str,
        rows: &[crate::controls::Item],
        caption: crate::palette::Caption,
        mut labels: Option<&mut MenuLabels>,
    ) -> crate::tooltip::Contents {
        use crate::palette::{BACK_END, Caption, ROW, TOP};
        let height = (height * scale).round() as u32;
        // Snap the footer from the physical bottom edge. Rounding the
        // changing list height first avoids a one-pixel bob at fractional DPI.
        let title_y = match caption {
            Caption::Heading | Caption::Submenu | Caption::Timeline { .. } => 10.,
            Caption::Input => (height as f32 - (TOP * scale).round()) / scale,
        };
        let mut lines = Vec::new();
        let mut add = |text: &str, x: f32, y: f32, size: f32, max: f32, align: Align| {
            let metrics = Metrics::new(size * scale, ROW * scale);
            let limit = (max * scale).max(1.);
            if let Some(cache) = labels.as_deref_mut()
                && let Some(run) = cache.get(text, metrics, limit, align)
            {
                lines.push((run, x, y));
                return;
            }
            let mut b = Buffer::new(&mut self.fonts, metrics);
            b.set_wrap(&mut self.fonts, Wrap::None);
            b.set_ellipsize(
                &mut self.fonts,
                Ellipsize::End(EllipsizeHeightLimit::Lines(1)),
            );
            b.set_size(&mut self.fonts, Some(limit), None);
            b.set_text(
                &mut self.fonts,
                text,
                &Attrs::new().family(Family::SansSerif),
                Shaping::Advanced,
                Some(align),
            );
            b.shape_until_scroll(&mut self.fonts, true);
            let b = Rc::new(b);
            if let Some(cache) = labels.as_deref_mut() {
                cache.remember(&b);
            }
            lines.push((b, x, y));
        };
        if let Caption::Submenu = caption {
            let back = if self.chinese {
                "← 返回"
            } else {
                "← Back"
            };
            add(back, 24., title_y, 12.5, BACK_END - 24., Align::Left);
            add(
                title,
                BACK_END + 8.,
                title_y,
                12.5,
                width - BACK_END - 32.,
                Align::Left,
            );
        } else if let Caption::Timeline { all } = caption {
            let scope = match (self.chinese, all) {
                (true, false) => "当前会话    Tab",
                (true, true) => "全部会话    Tab",
                (false, false) => "Current chat    Tab",
                (false, true) => "All chats    Tab",
            };
            add(title, 24., title_y, 12.5, width - 198., Align::Left);
            add(scope, width - 161., title_y, 12.5, 130., Align::Center);
        } else {
            add(title, 24., title_y, 12.5, width - 48., Align::Left);
        }
        for (i, item) in rows.iter().enumerate() {
            let y = caption.top() + i as f32 * ROW;
            let right = if item.hint == "›" {
                22.
            } else if item.hint.is_empty() {
                0.
            } else {
                width * 0.34
            };
            let left = if item.checked.is_some() { 44. } else { 24. };
            if item.checked == Some(true) && !matches!(caption, Caption::Timeline { .. }) {
                add("✓", 22., y, 14., 20., Align::Left);
            }
            add(
                &item.label,
                left,
                y,
                14.,
                width - left - 24. - right,
                Align::Left,
            );
            if right > 0. {
                add(
                    &item.hint,
                    width - right - 20.,
                    y,
                    12.,
                    right - 4.,
                    Align::Right,
                );
            }
        }
        self.popup_text(
            (width * scale).round() as u32,
            height,
            scale,
            [caption.top(), 0.],
            lines,
        )
    }

    pub(crate) fn popup_text<B: std::borrow::Borrow<Buffer>>(
        &mut self,
        width: u32,
        height: u32,
        scale: f32,
        info: [f32; 2],
        lines: impl IntoIterator<Item = (B, f32, f32)>,
    ) -> crate::tooltip::Contents {
        let mut mask = vec![0; (width * height) as usize];
        for (b, x, y) in lines {
            let left = (x * scale).round() as i32;
            let top = (y * scale).round() as i32;
            b.borrow().render(
                &mut ink::Ink {
                    fonts: &mut self.fonts,
                    cache: &mut self.cache,
                    mask: &mut mask,
                    width: width as usize,
                    origin: [left, top],
                    clip: 0..width as i32,
                },
                Color::rgb(255, 255, 255),
            );
        }
        crate::tooltip::Contents {
            width,
            height,
            mask,
            info,
        }
    }

    // The hidden editor lends its text atlas to a temporary picker.
    // Use a separate buffer so the draft's font metrics never change.
    pub fn snip_caption(&mut self, scale: f32) {
        self.painted = None;
        let caption = if self.chinese {
            "拖选或方向键定位    Enter 选角    Tab 换屏    Esc 取消"
        } else {
            "Drag or use arrows    Enter mark    Tab display    Esc cancel"
        };
        let size = (self.width as f32 / caption.len() as f32 * 1.7).min(13. * scale);
        let mut label = Buffer::new(&mut self.fonts, Metrics::new(size, self.height as f32));
        label.set_size(
            &mut self.fonts,
            Some(self.width as f32),
            Some(self.height as f32),
        );
        label.set_wrap(&mut self.fonts, Wrap::None);
        label.set_text(
            &mut self.fonts,
            caption,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            Some(cosmic_text::Align::Center),
        );
        label.shape_until_scroll(&mut self.fonts, true);
        self.mask = self
            .popup_text(self.width, self.height, scale, [0.; 2], [(label, 0., 0.)])
            .mask;
    }

    // A narrow screen or a wide fallback typeface can require a smaller
    // font. Measure the shaped glyphs before fitting them to the slot.
    fn shape_spoken(&mut self, text: &str, size: f32, scale: f32, limit: f32) -> f32 {
        let mut measure = |size| {
            self.buffer
                .set_metrics(&mut self.fonts, Metrics::new(size, LINE_HEIGHT * scale));
            self.shape(text, &[], scale);
            self.buffer.layout_runs().next().map_or(0., |r| r.line_w)
        };
        let width = measure(size * scale);
        if width > limit {
            measure(size * scale * limit / width)
        } else {
            width
        }
    }

    // Voice has no text caret, inline placeholders or hidden selection.
    // Its short timer occupies the space opposite the keyboard button so
    // the wave stays on the window center even as the digits change.
    pub fn voice_label(&mut self, input: &Input, frame: &mut Frame) {
        self.painted = None;
        let scale = frame.scale;
        let width = self.width as f32 / scale;
        frame.voice_seconds = input.voice_seconds();
        let label = if input.overflow {
            if self.chinese {
                "最多 64 个附件"
            } else {
                "64 file limit"
            }
            .into()
        } else if input.hovering_files {
            input.hint(self.chinese).into()
        } else if let Some(seconds) = frame.voice_seconds {
            let label = if input.live_audio && frame.voice == VoiceUi::Speaking {
                if self.chinese { "实时 " } else { "Live " }
            } else {
                ""
            };
            format!("{label}{:02}:{:02}", seconds / 60, seconds % 60)
        } else if input.next_take_pending() {
            if self.chinese {
                "回复后自动录音"
            } else {
                "Mic on after reply"
            }
            .into()
        } else if self.chinese {
            "点击说话".into()
        } else {
            "Click to speak".into()
        };
        let timing = frame.voice_seconds.is_some() && !input.hovering_files && !input.overflow;
        // Keep a full tap target on each side of the midpoint even
        // when the number of minutes grows beyond two digits.
        let measured = if timing {
            self.shape_spoken(&label, 13., scale, (width * 0.5 - 48.).max(40.) * scale)
        } else {
            self.shape_spoken(&label, 14., scale, (width - SPEECH_OFFSET) * scale)
        };
        // Keep the timer stable as digits change. Reserve the actual
        // width of the invitation before placing the dots on either side.
        let half = if timing {
            (20. * scale).max(measured * 0.5)
        } else {
            measured * 0.5
        };
        let center = if timing {
            half
        } else {
            self.width as f32 * 0.5
        };
        // Leave the same clearance on both sides of the wave, even
        // when the minutes gain a third digit in a wide typeface.
        let paused = timing && frame.voice == VoiceUi::Paused;
        let inset = if paused {
            2. * half / scale + 2.
        } else if timing {
            2. * half / scale + 10.
        } else {
            36.
        };
        frame.wave = if input.overflow || input.hovering_files {
            [0.; 2]
        } else {
            [inset, width - inset]
        };
        // Without an editor the collapsed caret carries the half width
        // of the label in physical pixels, including the timer padding.
        frame.caret = half;
        frame.anchor = frame.caret;
        frame.text_width = self.width as f32;
        self.mask.fill(0);
        let rise = (frame.rise * scale).round() as i32;
        self.paint(
            None,
            (center - measured * 0.5).round() as i32,
            rise,
            0..self.width as i32,
        );
        if paused {
            self.pause_controls(frame.wave, scale, rise);
        }
    }

    // Both controls use the same two halves as pointer hit testing.
    // Fit the shaped width, since English labels and fallback fonts
    // can require more space than a pair of Chinese characters.
    fn pause_controls(&mut self, [left, right]: [f32; 2], scale: f32, rise: i32) {
        let slot = (right - left) * 0.5;
        let labels = if self.chinese {
            ["继续", "重录"]
        } else if slot < 62. {
            ["Resume", "Retake"]
        } else {
            ["Resume", "Re-record"]
        };
        let available = (slot - 9.) * scale;
        let size = if self.chinese { 14. } else { 13. };
        for (index, label) in labels.into_iter().enumerate() {
            let measured = self.shape_spoken(label, size, scale, available);
            let center = (left + (index as f32 + 0.5) * slot) * scale;
            let start = (center - measured * 0.5).round() as i32;
            self.paint(None, start, rise, 0..self.width as i32);
        }
    }

    /// Update caret, hit geometry and selection synchronously. Return
    /// whether the next paint needs to check for changed coverage.
    pub fn layout(&mut self, input: &Input, frame: &mut Frame) -> bool {
        let scale = frame.scale;
        frame.voice = input.voice_ui();
        frame.action = input.action();
        frame.chips.clear();
        if input.native() {
            frame.composition = [0.; 2];
            frame.filled = true;
            frame.rise = if input.files.is_empty() {
                0.
            } else {
                TEXT_RISE
            };
            self.voice_label(input, frame);
            let files: Vec<_> = input.files.iter().map(Rc::as_ref).collect();
            self.cards(input, frame, &files, &[], 0);
            return true;
        }
        frame.voice_seconds = None;
        let (mut line, mut index) = input.display_text();
        let mut files: Vec<_> = input.files.iter().map(Rc::as_ref).collect();
        if input.overflow {
            line = if self.chinese {
                "最多 64 个附件，点击此处关闭提示"
            } else {
                "64 files retained. Click to dismiss"
            }
            .into();
            files.clear();
            index = 0;
        } else if input.empty() && input.voice_ui() != VoiceUi::Dictating {
            line.push_str(input.hint(self.chinese));
        } else if !input.composition().0.is_empty() {
            files.drain(input.file_range(&input.range()));
        }
        let reuse = self.painted.as_ref().is_some_and(|old| {
            old.scale == scale
                && old.text == line
                && self.labels.len() == files.len()
                && self.labels.iter().zip(&files).all(|(label, file)| {
                    label.id == file.id && label.buffer.lines[0].text() == file.label
                })
        });
        if !reuse {
            self.buffer.set_metrics(
                &mut self.fonts,
                Metrics::new(FONT_SIZE * scale, LINE_HEIGHT * scale),
            );
            self.shape(&line, &files, scale);
        }
        let margin = (4. * scale).round() as i32;
        let reserved = frame.voice.reserved(self.width as f32 / scale);
        let visible_width = (self.width as i32 - (reserved * scale).round() as i32).max(1);
        frame.text_width = visible_width as f32;
        input.position_text(&mut self.buffer, index, &mut self.scroll, frame);
        frame.filled = !input.empty();
        let origin = -self.scroll;
        // Dictation never replaces the draft or overlays the caret. On a
        // narrow display the meter shrinks before the editable line does.
        let end = self.width as f32 / scale - SPEECH_OFFSET;
        frame.wave = if frame.voice == VoiceUi::Dictating {
            [visible_width as f32 / scale + 12., end]
        } else {
            [0.; 2]
        };
        frame.rise = if files.is_empty() { 0. } else { TEXT_RISE };
        let rise = (frame.rise * scale).round() as i32;
        let shift = origin + if !frame.filled { margin } else { 0 };
        let repaint = !reuse
            || self
                .painted
                .as_ref()
                .is_none_or(|old| old.shift != shift || old.visible_width != visible_width);
        let offsets = if files.is_empty() {
            Vec::new()
        } else {
            line.match_indices(OBJECT).map(|(i, _)| i).collect()
        };
        if repaint {
            self.mask.fill(0);
            self.paint(None, shift, rise, 0..visible_width);
            self.painted = Some(PaintedLine {
                text: line,
                scale,
                shift,
                visible_width,
            });
        }
        // Ordinary drafts have no chip geometry. In particular a parked
        // draft must not walk thousands of glyphs per slash keystroke.
        if files.is_empty() {
            frame.cards.clear();
            self.first_card = 0;
            return repaint;
        }
        // Derive the icon, name, and glass rect from the actual glyph,
        // including any fractional spacing chosen by the desktop font.
        let mut names = Vec::new();
        for glyph in self.buffer.layout_runs().flat_map(|r| r.glyphs) {
            if glyph.metadata == 0 {
                continue;
            }
            let i = glyph.metadata - 1;
            let width = self.labels[i].width;
            let left = glyph.x + origin as f32 + 0.5 * (glyph.w - width);
            if left + width <= 0. || left >= visible_width as f32 {
                continue;
            }
            let file = files[i];
            frame.chips.push(Chip {
                id: file.id,
                kind: file.kind,
                left: left / scale,
                width: width / scale,
            });
            names.push((
                i,
                (left + 24. * scale).round() as i32,
                (left + width - 5. * scale).round() as i32,
            ));
        }
        if repaint {
            for (i, start, end) in names {
                self.paint(Some(i), start, rise, start..end.min(visible_width));
            }
        }
        self.cards(input, frame, &files, &offsets, index);
        repaint
    }

    fn cards(
        &mut self,
        input: &Input,
        frame: &mut Frame,
        files: &[&Attachment],
        offsets: &[usize],
        index: usize,
    ) {
        // Small screens show a moving slice of the file sequence. The
        // card nearest the caret remains reachable by keyboard at either
        // end of a long draft, independently of text scrolling.
        let width = frame.text_width / frame.scale;
        let count = (((width - CARD_SIDE - 4.) / CARD_STEP).floor() as usize + 1)
            .min(MAX_CARDS)
            .min(files.len());
        let focus = files
            .iter()
            .position(|f| Some(f.id) == frame.hovered.or(input.voice_selection))
            .unwrap_or_else(|| {
                if input.native() {
                    return files.len().saturating_sub(1);
                }
                let before = offsets.partition_point(|&i| i < index);
                if input.selected()
                    && input.cursor < input.anchor
                    && offsets.get(before) == Some(&index)
                {
                    before
                } else {
                    before.saturating_sub(1)
                }
            });
        self.first_card = self
            .first_card
            .min(focus)
            .max((focus + 1).saturating_sub(count))
            .min(files.len().saturating_sub(count));
        let old = std::mem::take(&mut frame.cards);
        for (i, file) in files.iter().enumerate().skip(self.first_card).take(count) {
            let selected = if input.native() {
                input.voice_selection == Some(file.id)
            } else {
                input.selected() && input.range().contains(&offsets[i])
            };
            let mut card = Card::new(i, i - self.first_card, file.id, file.kind, selected);
            // Cards are the only attachment representation in the voice
            // strip. Center the group independently of the parked caret.
            if input.native() {
                card.x = TEXT_INSET
                    + width * 0.5
                    + (i as f32 - self.first_card as f32 - (count - 1) as f32 * 0.5) * CARD_STEP;
            }
            if let Some(previous) = old.iter().find(|c| c.id == file.id) {
                card.lift = previous.lift;
            }
            frame.cards.push(card);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipped_bitmap_rows_match_pixel_coverage_including_marks_and_emoji() {
        for scale in [1., 1.25, 1.5] {
            let mut line = Line::new(624, scale);
            line.shape("👋 e\u{301}  مرحبا  你好  À   /new", &[], scale);
            for (shift, rise) in [(-12, -5), (7, 6), (line.width as i32 - 36, 0)] {
                let clip = 3..line.width as i32 - 5;
                let mut reference = vec![0_u8; line.mask.len()];
                line.buffer.draw(
                    &mut line.fonts,
                    &mut line.cache,
                    Color::rgb(255, 255, 255),
                    |x, y, w, h, c| {
                        assert_eq!((w, h), (1, 1));
                        let (x, y) = (x + shift, y - rise);
                        if clip.contains(&x) && (0..line.height as i32).contains(&y) {
                            let pixel = &mut reference[(y as u32 * line.width + x as u32) as usize];
                            *pixel = (*pixel).max(c.a());
                        }
                    },
                );
                line.mask.fill(0);
                line.paint(None, shift, rise, clip);
                assert!(
                    line.mask == reference,
                    "scale={scale}, shift={shift}, rise={rise}"
                );
            }
        }
    }

    #[test]
    fn command_cache_is_bounded_and_never_keeps_long_query_arguments() {
        let mut line = Line::new(624, 1.);
        let mut labels = MenuLabels::default();
        for i in 0..MenuLabels::LIMIT + 3 {
            line.command_list(
                1.,
                [400., 54.],
                &format!("command {i}"),
                &[],
                crate::palette::Caption::Heading,
                Some(&mut labels),
            );
        }
        assert_eq!(labels.0.len(), MenuLabels::LIMIT);
        let latest = labels.0.front().unwrap().clone();
        for title in [latest.lines[0].text(), &"x".repeat(4096)] {
            line.command_list(
                1.,
                [400., 54.],
                title,
                &[],
                crate::palette::Caption::Heading,
                Some(&mut labels),
            );
            assert!(Rc::ptr_eq(&latest, labels.0.front().unwrap()));
        }
    }

    #[test]
    fn caret_and_selection_keep_ink_until_text_or_viewport_changes() {
        let mut input = Input::default();
        let mut line = Line::new(624, 1.);
        let mut frame = Frame {
            scale: 1.,
            ..Frame::default()
        };
        input.replace("/new");
        assert!(line.layout(&input, &mut frame));
        let mask = line.mask.clone();
        let end = frame.caret;
        input.place(1, true);
        assert!(!line.layout(&input, &mut frame));
        assert!(frame.caret < end && frame.anchor == end);
        assert_eq!(mask, line.mask);
        assert!(input.ime(Ime::Preedit("ne".into(), Some((1, 1)))));
        assert!(line.layout(&input, &mut frame));
        assert_ne!(frame.composition[0], frame.composition[1]);
        assert!(input.ime(Ime::Preedit("ne".into(), Some((2, 2)))));
        assert!(!line.layout(&input, &mut frame));
        assert!(input.ime(Ime::Commit("new".into())));
        assert!(line.layout(&input, &mut frame));
        assert_eq!(frame.composition, [0.; 2]);
        assert_eq!(mask, line.mask);
        input.replace(&"scroll ".repeat(90));
        assert!(line.layout(&input, &mut frame));
        assert!(line.scroll > 0);
        input.place(0, false);
        assert!(line.layout(&input, &mut frame));
        assert!(line.scroll <= 0);
        assert!(!line.layout(&input, &mut frame));
        line.resize(780, 1.25);
        frame.scale = 1.25;
        assert!(line.layout(&input, &mut frame));
    }

    #[test]
    fn desktop_language_is_independent_of_installed_fonts() {
        for locale in ["zh", "zh-Hans-CN", "zh_CN.UTF-8", "ZH-TW"] {
            assert!(prefers_chinese(locale));
        }
        for locale in ["en-US", "en_CN.UTF-8", "ja-JP", "C", ""] {
            assert!(!prefers_chinese(locale));
        }
    }

    #[test]
    fn dictation_and_local_commands_never_turn_into_one_another() {
        let mut input = Input::default();
        input.set_voice(Voice::Dictation);
        input.replace("/rename private");
        assert!(!input.voice_once());
        assert!(!input.begin_speech());
        assert!(!input.insert_transcript("new words"));
        assert_eq!(input.command(), Some("rename private"));
        input.set_command("");
        assert!(input.insert_transcript("/quit"));
        assert!(!input.editing_command());
        assert_eq!(input.value(), "/quit");
    }

    #[test]
    fn attachments_cannot_turn_local_commands_into_model_messages() {
        let mut input = Input::default();
        input.replace("/rename private title");
        input.hovering_files = true;
        assert!(input.command().is_none());
        assert!(input.editing_command());
        assert!(!input.attach("notes.txt".into()));
        input.pending = "字".into();
        assert!(!input.paste_image(Arc::from(&b"image"[..])));
        input.pending.clear();
        assert_eq!(input.command(), Some("rename private title"));
        assert!(input.files.is_empty());

        // A recalled user message and an ordinary absolute path are
        // explicit content. They can still be sent alongside files.
        input.fill_text("/rename literal");
        assert!(input.attach("notes.txt".into()));
        let mut path = Input::default();
        path.replace("/tmp/data");
        assert!(path.attach("notes.txt".into()));
    }

    #[test]
    fn keyboard_attachment_navigation_wraps_without_reordering_or_exposing_paths() {
        let mut input = Input::default();
        assert!(!input.cycle_file(true));
        input.replace("before");
        input.attach_files(vec!["one.png".into(), "two.pdf".into()]);
        input.replace("after");
        let start = input.value().to_owned();
        let first = input.files[0].id;
        let last = input.files[1].id;
        assert!(input.cycle_file(false));
        assert_eq!(input.selected_file(), Some(last));
        assert!(input.cycle_file(true));
        assert_eq!(input.selected_file(), Some(first));
        assert!(input.cycle_file(false));
        assert_eq!(input.selected_file(), Some(last));
        assert_eq!(input.value(), start);
        assert_eq!(input.files[0].id, first);
    }

    #[test]
    fn selection_and_composition_respect_graphemes() {
        let mut input = Input::default();
        input.replace("画一个🧑‍💻");
        input.delete(false);
        assert_eq!(input.text, "画一个");
        input.step(false, true);
        input.pending = "zhi".into();
        assert_eq!(input.text, "画一个");
        input.replace("只");
        assert_eq!(input.text, "画一只");
        input.place(0, false);
        input.delete(true);
        assert_eq!(input.text, "一只");
    }

    #[test]
    fn inline_reply_isolated_from_commands_and_parked_text_at_every_scale() {
        let mut draft = Input::default();
        draft.replace("parked draft");
        draft.step(false, true);
        let mut line = Line::new(624, 1.);
        let mut original = Frame {
            scale: 1.,
            ..Default::default()
        };
        line.layout(&draft, &mut original);
        let original_ink = line.mask.clone();
        for scale in [0.8, 1., 1.25, 1.5, 2.] {
            let mut reply = Reply::new(&mut line, scale);
            let mut frame = Frame {
                scale,
                ..Default::default()
            };
            let blank = reply.layout(&mut line, &mut frame);
            assert!(blank.mask.iter().any(|&a| a != 0));
            assert_eq!(reply.answer(), None);
            reply.input.replace("/quit");
            reply.layout(&mut line, &mut frame);
            assert_eq!(reply.answer(), Some("/quit"));
            let end = frame.caret;
            reply.place(0., false);
            reply.place(end + 1., true);
            reply.layout(&mut line, &mut frame);
            assert!(frame.caret > frame.anchor);
            assert_eq!(&reply.input.text[reply.input.range()], "/quit");
            assert!(reply.input.ime(Ime::Preedit("lan".into(), Some((2, 2)))));
            reply.layout(&mut line, &mut frame);
            assert_eq!(reply.answer(), None);
            assert!(frame.composition[0] < frame.caret && frame.caret < frame.composition[1]);
            assert!(reply.input.ime(Ime::Commit("蓝".into())));
            assert_eq!(reply.answer(), Some("蓝"));
            reply.input.undo();
            assert_eq!(reply.answer(), Some("/quit"));
            reply.input.replace(&"preview text ".repeat(50));
            reply.layout(&mut line, &mut frame);
            assert!(reply.scroll > 0);
            assert!(frame.caret < reply.origin[0] as f32 + frame.text_width);
            reply.input.place(0, false);
            reply.layout(&mut line, &mut frame);
            assert!(reply.scroll <= 0);
        }
        assert_eq!(&draft.text[draft.range()], "t");
        assert_eq!(draft.task, Task::Idle);
        assert_eq!(line.mask, original_ink);
    }

    #[test]
    fn the_same_button_steers_stops_and_restarts_one_task() {
        let mut input = Input::default();
        assert_eq!(input.activate(false), None);
        assert!(!input.toggle_voice());
        input.set_voice(Voice::Native);
        assert_eq!(input.activate(false), Some(Action::Voice));
        assert!(input.cancel_voice());
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert!(input.toggle_voice());
        input.replace("画一幅画");
        assert_eq!(input.activate(true), Some(Action::Send));
        assert_eq!(input.action(), Action::Stop);
        assert_eq!(input.activate(true), None);
        input.pending = "lan".into();
        assert_eq!(input.action(), Action::Steer);
        assert_eq!(input.activate(false), None);
        input.replace("用蓝色");
        assert_eq!(input.activate(false), Some(Action::Steer));
        assert!(input.empty());
        assert_eq!(input.activate(false), Some(Action::Stop));
        assert_eq!(input.action(), Action::Start);
        assert_eq!(input.activate(true), None);
        assert_eq!(input.activate(false), Some(Action::Start));
        input.replace("  ");
        assert_eq!(input.activate(true), None);
        assert_eq!(input.activate(false), Some(Action::Stop));
        input.replace("从上一笔继续");
        assert_eq!(input.activate(true), Some(Action::Start));
        assert_eq!(input.action(), Action::Stop);
    }

    #[test]
    fn closing_a_request_preserves_follow_up_edits_and_disables_resumption() {
        let mut input = Input {
            task: Task::Stopping,
            ..Input::default()
        };
        assert_eq!(input.activate(false), None);
        input.replace("Follow up");
        input.attach("first.jpg".into());
        assert_eq!(input.activate(true), None);
        input.set_voice(Voice::Native);
        assert!(input.toggle_voice());
        assert_eq!(input.activate(false), None);
        assert!(input.cancel_voice());
        assert_eq!(input.activate(false), None);
        assert!(input.toggle_voice());
        assert_eq!(input.files.len(), 1);
        assert!(input.text.starts_with("Follow up"));
        input.task = Task::Stopped;
        assert_eq!(input.activate(true), Some(Action::Start));
    }

    #[test]
    fn revisions_never_enter_undo_history_or_replace_ime_or_attachments() {
        let mut input = Input::default();
        input.set_voice(Voice::Dictation);
        input.replace("前后");
        input.place("前".len(), false);
        assert!(input.attach("湖畔.jpg".into()));
        input.step(false, true);
        assert!(input.toggle_voice());
        input.interim("初稿".into());
        assert_eq!(input.display_text().0, "前初稿后");
        input.interim("改正的文字".into());
        assert_eq!(
            input.display_text(),
            ("前改正的文字后".into(), "前改正的文字".len())
        );
        input.pending = "pin".into();
        assert_eq!(input.display_text().0, "前pin后");
        input.pending.clear();
        assert!(input.cancel_voice());
        assert_eq!(input.files.len(), 1);
        assert_eq!(input.display_text().0, format!("前{OBJECT}后"));
        assert!(input.insert_literal("结果"));
        assert_eq!(input.display_text().0, "前结果后");
        input.undo();
        assert_eq!(input.files.len(), 1);
        assert_eq!(input.display_text().0, format!("前{OBJECT}后"));
        let mut plain = Input::default();
        assert!(plain.insert_literal("/quit"));
        assert!(plain.command().is_none());
    }

    #[test]
    fn dictation_is_one_edit_and_never_advances_the_task() {
        for task in [Task::Idle, Task::Running, Task::Stopping, Task::Stopped] {
            let mut input = Input {
                task,
                ..Input::default()
            };
            input.set_voice(Voice::Dictation);
            input.replace("把它放这里");
            input.attach("湖畔.jpg".into());
            input.place("把".len(), false);
            input.step(true, true);
            assert_eq!(input.voice_ui(), VoiceUi::Wave);
            assert!(input.toggle_voice());
            assert_eq!(input.voice_ui(), VoiceUi::Dictating);
            assert!(!input.native());
            assert_eq!(input.activate(false), Some(Action::Transcribe));
            input.replace("这张图");
            assert_eq!(input.text, "把这张图放这里\u{1a}");
            assert_eq!(input.cursor, "把这张图".len());
            assert_eq!(input.files.len(), 1);
            assert_eq!(input.task, task);
            input.undo();
            assert_eq!(&input.text[input.range()], "它");
            assert!(input.toggle_voice());
            assert!(input.cancel_voice());
            assert_eq!(input.text, "把它放这里\u{1a}");
            input.replace("照片");
            assert_eq!(input.text, "把照片放这里\u{1a}");
            let expected = match task {
                Task::Idle => Action::Send,
                Task::Running => Action::Steer,
                Task::Stopping => {
                    assert_eq!(input.activate(true), None);
                    assert!(!input.empty());
                    continue;
                }
                Task::Stopped => Action::Start,
            };
            assert_eq!(input.activate(true), Some(expected));
            assert!(input.empty());
        }
    }

    #[test]
    fn spoken_turns_share_files_but_leave_parked_text_at_its_caret() {
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.attach("song.mp3".into());
        input.replace("我的草稿");
        input.step(false, true);
        assert!(input.toggle_voice());
        assert!(input.native());
        assert_eq!(input.voice_ui(), VoiceUi::Speaking);
        assert!(input.attach("notes.txt".into()));
        assert!(input.attach("image.jpg".into()));
        input.select_file(input.files[1].id);
        input.delete_voice_file();
        assert_eq!(input.files.len(), 2);
        assert_eq!(input.files[0].kind, Kind::Audio);
        assert_eq!(input.files[1].kind, Kind::Photo);
        assert!(input.toggle_voice());
        assert_eq!(&input.text[input.range()], "稿");
        assert!(input.toggle_voice());
        assert_eq!(input.activate(true), Some(Action::Send));
        input.undo();
        assert!(input.files.is_empty());
        assert_eq!(input.text, "我的草稿");
        assert_eq!(&input.text[input.range()], "稿");
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert_eq!(input.activate(true), None);
        assert!(input.toggle_voice());
        assert_eq!(input.activate(true), Some(Action::Steer));
        assert_eq!(input.action(), Action::Stop);
        assert!(input.toggle_voice());
        assert_eq!(input.activate(false), Some(Action::Steer));
        assert_eq!(input.activate(false), Some(Action::Stop));
        assert!(input.segment(Segment::Begin));
        assert_eq!(input.activate(true), Some(Action::Start));
        assert_eq!(input.task, Task::Running);
    }

    #[test]
    fn a_spoken_turn_waits_for_an_explicit_begin_by_default() {
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        assert!(!input.segment(Segment::Begin));
        assert!(input.toggle_voice());
        assert_eq!(input.activate(false), Some(Action::Send));
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert_eq!(input.voice_seconds(), None);
        assert_eq!(input.activate(true), None);
        input.hovering_files = true;
        assert!(!input.segment(Segment::Begin));
        assert!(input.attach("next.jpg".into()));
        assert_eq!(input.activate(false), Some(Action::Stop));
        assert_eq!(input.activate(false), Some(Action::Start));
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert_eq!(input.files.len(), 1);
        assert!(input.segment(Segment::Begin));
        assert!(!input.segment(Segment::Begin));
        assert!(input.voice_seconds().is_some());
        assert!(input.cancel_voice());
        assert!(!input.cancel_voice());
        input.set_voice(Voice::Native);
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert_eq!(input.files.len(), 1);
        assert!(input.segment(Segment::Begin));
        assert_eq!(input.activate(true), Some(Action::Steer));
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert!(input.files.is_empty());
    }

    #[test]
    fn a_pending_follow_up_is_silent_and_cannot_replace_a_manual_take() {
        use crate::audio::State;
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.replace("draft");
        assert!(input.voice_once());
        input.activate(true);
        input.arm_next_take();
        assert!(!input.disarm_next_take());
        assert_eq!(input.value(), "draft");
        assert!(input.toggle_voice());
        input.activate(true);
        input.arm_next_take();
        assert!(input.next_take_pending());
        assert_eq!(input.device_state(), State::Off);
        assert_eq!(input.intent(true), None);
        assert_eq!(input.action(), Action::Stop);
        assert!(input.disarm_next_take());
        assert!(!input.next_take_pending());

        input.arm_next_take();
        assert!(input.segment(Segment::Begin));
        input.set_voice_seconds(7);
        input.pause_recording();
        assert!(!input.disarm_next_take());
        assert_eq!(input.voice_seconds(), Some(7));
        assert!(input.cancel_voice());
        assert!(!input.disarm_next_take());
        input.arm_next_take();
        assert!(input.toggle_voice());
        assert!(!input.disarm_next_take());
        assert_eq!(input.value(), "draft");
    }

    #[test]
    fn keyword_switches_text_and_ready_editors_without_consuming_the_draft() {
        use crate::{Activation, audio::WakeTake};
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.replace("keep this text");
        input.step(false, true);
        let keyword = Activation::Keyword(Some(WakeTake::new()));
        assert!(keyword.begin(&mut input));
        assert_eq!(input.voice_ui(), VoiceUi::Speaking);
        assert!(!keyword.begin(&mut input));
        assert!(input.cancel_voice());
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert!(keyword.begin(&mut input));
        assert!(input.toggle_voice());
        assert_eq!(input.text, "keep this text");
        assert_eq!(&input.text[input.range()], "t");
        input.replace_text(0..input.text.len(), "/settings");
        assert!(input.command().is_some());
        assert!(keyword.begin(&mut input));
        assert!(input.command().is_none());
        assert!(input.toggle_voice());
        assert_eq!(input.command(), Some("settings"));
    }

    #[test]
    fn shortcut_never_starts_text_dictation_or_overwrites_a_take() {
        use crate::audio::State;
        for capability in [Voice::Unavailable, Voice::Dictation, Voice::Native] {
            let mut input = Input::default();
            input.set_voice(capability);
            assert!(!input.segment(Segment::Begin));
            assert_eq!(input.recording(), State::Off);
        }
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.replace("draft");
        assert!(input.toggle_voice());
        assert!(input.cancel_voice());
        input.set_voice(Voice::Native);
        assert!(input.segment(Segment::Begin));
        assert_eq!(input.recording(), State::Listening);
        input.set_voice_seconds(600);
        assert!(!input.segment(Segment::Begin));
        input.hovering_files = true;
        input.pause_recording();
        input.hovering_files = false;
        assert!(!input.segment(Segment::Begin));
        assert_eq!(input.recording(), State::Paused);
        assert_eq!(input.voice_seconds(), Some(600));
        assert!(input.cancel_voice());
        assert_eq!(input.recording(), State::Off);
        assert_eq!(input.text, "draft");
    }

    #[test]
    fn a_single_voice_turn_parks_drafts_and_only_returns_to_text_on_admission_or_cancel() {
        use crate::audio::State;
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.replace("keep");
        input.step(false, true);
        assert!(input.voice_once());
        assert!(!input.voice_once());
        input.set_voice_seconds(9);
        input.pause_recording();
        assert_eq!(input.activate(true), Some(Action::Send));
        assert!(!input.native());
        assert_eq!(&input.text[input.range()], "p");
        assert!(input.voice_once());
        assert!(input.cancel_voice());
        assert!(!input.native());
        assert!(input.toggle_voice());
        input.set_voice_seconds(7);
        assert!(input.toggle_voice());
        assert_eq!(input.device_state(), State::Paused);
        assert_eq!(input.recording(), State::Off);
        assert!(input.toggle_voice());
        assert_eq!(input.voice_seconds(), Some(7));
        assert_eq!(input.recording(), State::Paused);
        assert!(input.segment(Segment::Resume));
        assert_eq!(input.recording(), State::Listening);
        assert!(input.cancel_voice());
        assert_eq!(input.device_state(), State::Off);
    }

    #[test]
    fn a_parked_recording_must_not_follow_a_change_of_session() {
        for voice in [Voice::Native, Voice::Dictation] {
            let mut input = Input::default();
            input.set_voice(voice);
            input.replace("typed");
            assert!(input.toggle_voice());
            assert!(input.toggle_voice());
            input.discard_recording();
            assert_eq!(input.device_state(), crate::audio::State::Off);
            assert!(input.toggle_voice());
            assert_eq!(input.recording(), crate::audio::State::Listening);
            assert_eq!(input.value(), "typed");
        }
    }

    #[test]
    fn pausing_preserves_duration_and_retake_only_resets_the_audio() {
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.replace("parked draft");
        input.step(false, true);
        assert!(input.toggle_voice());
        input.set_voice_seconds(5);
        assert!(input.segment(Segment::Retake));
        assert_eq!(input.voice_seconds(), Some(0));
        input.set_voice_seconds(5);
        assert!(input.segment(Segment::Pause));
        let Mode::Paused(duration) = input.mode else {
            unreachable!()
        };
        assert_eq!(input.voice_seconds(), Some(5));
        assert!(input.attach("recording.mp3".into()));
        assert!(!input.segment(Segment::Begin));
        input.hovering_files = true;
        assert!(!input.segment(Segment::Retake));
        input.hovering_files = false;
        input.overflow = true;
        assert!(!input.segment(Segment::Resume));
        assert_eq!(input.activate(true), None);
        input.overflow = false;
        assert_eq!(input.mode, Mode::Paused(duration));
        assert!(input.segment(Segment::Resume));
        assert!(input.segment(Segment::Pause));
        assert_eq!(input.mode, Mode::Paused(duration));
        assert!(input.segment(Segment::Retake));
        assert_eq!(input.mode, Mode::Speaking(0));
        assert_eq!(input.files.len(), 1);
        assert_eq!(&input.text[input.range()], "t");
        assert!(input.segment(Segment::Pause));
        assert_eq!(input.activate(false), Some(Action::Send));
        assert_eq!(input.voice_ui(), VoiceUi::Ready);
        assert_eq!(input.voice_seconds(), None);
        assert!(input.files.is_empty());
        assert_eq!(input.text, "parked draft");
        assert_eq!(&input.text[input.range()], "t");
    }

    #[test]
    fn paused_takes_send_or_cancel_without_starting_another_recording() {
        for task in [Task::Idle, Task::Running, Task::Stopped] {
            let mut input = Input {
                task,
                ..Input::default()
            };
            input.set_voice(Voice::Native);
            assert!(input.toggle_voice());
            let action = input.action();
            assert!(input.segment(Segment::Pause));
            assert_eq!(input.task, task);
            assert_eq!(input.voice_ui(), VoiceUi::Paused);
            assert_eq!(input.activate(true), Some(action));
            assert_eq!(input.task, Task::Running);
            assert_eq!(input.activate(true), None);
            assert!(input.segment(Segment::Begin));
            assert!(input.segment(Segment::Pause));
            assert!(input.cancel_voice());
            assert_eq!(input.voice_ui(), VoiceUi::Ready);
            assert!(!input.segment(Segment::Resume));
            assert!(input.segment(Segment::Begin));
            assert!(input.segment(Segment::Pause));
            input.set_voice(Voice::Dictation);
            assert!(input.toggle_voice());
            assert!(input.segment(Segment::Pause));
            assert_eq!(input.recording(), crate::audio::State::Paused);
            assert!(input.segment(Segment::Resume));
            assert!(input.segment(Segment::Retake));
            assert_eq!(input.action(), Action::Transcribe);
        }
    }

    #[test]
    fn model_changes_cancel_speech_and_never_turn_files_into_dictation() {
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.pending = "pinyin".into();
        assert!(!input.toggle_voice());
        input.replace("听一下");
        assert!(input.toggle_voice());
        assert!(input.attach("sample.WAV".into()));
        input.set_voice(Voice::Dictation);
        assert!(!input.native());
        assert_eq!(input.voice_ui(), VoiceUi::Wave);
        assert!(input.unsupported_audio());
        for task in [Task::Idle, Task::Running, Task::Stopped] {
            input.task = task;
            assert_eq!(input.activate(true), None);
            assert_eq!(input.activate(false), None);
            assert_eq!(input.task, task);
        }
        assert!(input.toggle_voice());
        input.set_voice(Voice::Unavailable);
        assert_eq!(input.voice_ui(), VoiceUi::None);
        assert_eq!(input.activate(true), None);
        assert_eq!(input.text, "听一下\u{1a}");
        assert_eq!(input.files.len(), 1);
        input.set_voice(Voice::Native);
        assert_eq!(input.activate(true), Some(Action::Start));
    }

    #[test]
    fn paused_english_labels_fit_their_tap_targets_with_a_long_timer() {
        let mut input = Input::default();
        input.set_voice(Voice::Native);
        input.mode = Mode::Paused(123 * 60 + 45);
        let mut line = Line::new(360, 1.);
        line.chinese = false;
        for scale in [1., 1.25, 1.5, 2.] {
            for width in [360., 416.] {
                line.resize((width * scale) as u32, scale);
                let mut frame = Frame {
                    scale,
                    ..Default::default()
                };
                line.layout(&input, &mut frame);
                let [left, right] = frame.wave.map(|x| (x * scale).round() as usize);
                let mid = line.width as usize / 2;
                let gap = (4. * scale).round() as usize;
                let ink = |span: Range<usize>| {
                    line.mask
                        .chunks_exact(line.width as usize)
                        .any(|row| row[span.clone()].iter().any(|&alpha| alpha > 32))
                };
                assert!(ink(0..left) && ink(left..mid - gap) && ink(mid + gap..right));
                assert!(!ink(left..left + 1));
                assert!(!ink(mid - gap..mid + gap));
                assert!(!ink(right..line.width as usize));
                input.hovering_files = true;
                line.layout(&input, &mut frame);
                assert_eq!(frame.wave, [0.; 2]);
                assert_eq!(line.buffer.lines[0].text(), "Drop to attach");
                input.hovering_files = false;
            }
        }
    }

    #[test]
    fn speech_controls_keep_text_and_files_out_of_the_meter() {
        let mut line = Line::new(360, 1.);
        let mut input = Input::default();
        input.replace(&"草稿".repeat(100));
        input.attach("photo.png".into());
        for (width, scale) in [(360, 1.), (780, 1.25), (936, 1.5)] {
            line.resize(width, scale);
            let mut frame = Frame {
                scale,
                ..Default::default()
            };
            for voice in [Voice::Native, Voice::Dictation] {
                input.set_voice(voice);
                assert!(input.toggle_voice());
                line.layout(&input, &mut frame);
                assert_eq!(frame.cards.len(), 1);
                assert!(frame.caret <= frame.text_width);
                let [left, right] = frame.wave;
                assert!(right - left >= 23.);
                if voice == Voice::Native {
                    assert!(frame.chips.is_empty());
                    assert!((left + right - line.width as f32 / scale).abs() < 0.01);
                    assert!((frame.cards[0].x - width as f32 / scale * 0.5).abs() < 1.);
                    assert_eq!(frame.caret, frame.anchor);
                    assert!(frame.voice_seconds.is_some());
                } else {
                    assert_eq!(frame.chips.len(), 1);
                    assert!(frame.text_width / scale >= 99.);
                    assert!(frame.text_width < left * scale);
                    assert!(line.buffer.lines[0].text().starts_with("草稿"));
                    assert_eq!(line.hit(frame.caret), input.cursor);
                }
                for row in line.mask.chunks_exact(line.width as usize) {
                    assert!(
                        row[(left * scale).ceil() as usize..]
                            .iter()
                            .all(|&a| a == 0)
                    );
                }
                assert!(input.toggle_voice());
                line.layout(&input, &mut frame);
                assert_eq!(line.hit(frame.caret), input.cursor);
            }
        }
    }

    #[test]
    fn dictation_always_displays_the_editor_including_an_empty_line() {
        let mut line = Line::new(624, 1.);
        let mut input = Input::default();
        let mut frame = Frame {
            scale: 1.,
            ..Default::default()
        };
        input.set_voice(Voice::Dictation);
        assert!(input.toggle_voice());
        line.layout(&input, &mut frame);
        assert!(line.mask.iter().all(|&a| a == 0));
        input.replace("前后");
        input.step(false, false);
        line.layout(&input, &mut frame);
        assert_eq!(line.buffer.lines[0].text(), "前后");
        assert_eq!(line.hit(frame.caret), "前".len());
        assert!(frame.wave[0] > line.width as f32 * 0.7);
        assert_eq!(input.activate(true), Some(Action::Transcribe));
        input.replace("中");
        assert_eq!(input.text, "前中后");
        assert_eq!(input.task, Task::Idle);
    }

    #[test]
    fn references_are_single_editable_objects_even_with_an_image_or_parked_text() {
        use crate::runtime::Fragment;
        let quote = |id: &str| crate::messages::Reference {
            id: id.into(),
            speech: false,
            preview: "image.png".into(),
            text: "quoted card".into(),
            png: Some(b"snapshot".as_slice().into()),
        };
        let mut input = Input::default();
        input.replace("a中b");
        input.place(1, false);
        input.step(true, true);
        assert!(input.attach_message(quote("00000000:1")));
        let id = input.files[0].id;
        assert_eq!(input.text, format!("a{OBJECT}b"));
        assert!(!input.attach_message(quote("00000000:1")));
        assert!(matches!(&input.fragments()[..],
            [Fragment::Text(a), Fragment::Document(text), Fragment::Image(bytes), Fragment::Text(b)]
            if a == "a" && text.as_ref() == "quoted card" && bytes.as_ref() == b"snapshot" && b == "b"
        ));
        // Same label, distinct origins. Reordering keeps both parts of
        // the card together and deleting it leaves the real file alone.
        assert!(input.attach("image.png".into()));
        assert!(input.reorder(id, input.files[1].id));
        assert!(matches!(
            &input.fragments()[..],
            [
                Fragment::Text(_),
                Fragment::File(_),
                Fragment::Document(_),
                Fragment::Image(_),
                Fragment::Text(_)
            ]
        ));
        input.remove_file(id);
        assert_eq!(input.files.len(), 1);
        for _ in 0..4 {
            input.undo();
        }
        assert_eq!(input.text, "a中b");
        assert_eq!(&input.text[input.range()], "中");
        input.set_voice(Voice::Native);
        assert!(input.toggle_voice());
        assert!(input.attach_message(quote("00000000:2")));
        assert!(matches!(
            &input.fragments()[..],
            [Fragment::Document(_), Fragment::Image(_)]
        ));
        assert_eq!(input.activate(true), Some(Action::Send));
        assert_eq!(input.text, "a中b");
        assert!(input.files.is_empty());
    }

    #[test]
    fn file_selection_preserves_order_deduplicates_and_undoes_atomically() {
        let mut input = Input::default();
        input.replace("leftABCright");
        input.place(4, false);
        input.place(7, true);
        let paths = ["a/b 1.png", "b/中.jpg", "a/b 1.png", "b/b 1.png"].map(PathBuf::from);
        assert!(input.attach_files(paths.to_vec()));
        assert_eq!(
            input
                .files
                .iter()
                .filter_map(|f| f.source.path())
                .collect::<Vec<_>>(),
            [&paths[0], &paths[1], &paths[3]]
        );
        assert_eq!(input.text, format!("left{}right", OBJECT.repeat(3)));
        assert!(!input.attach_files(paths.to_vec()));
        input.undo();
        assert_eq!(input.text, "leftABCright");
        assert_eq!(input.range(), 4..7);
        assert!(input.files.is_empty());
        assert!(!input.attach_files((0..=MAX_FILES).map(|i| format!("{i}.png").into()).collect()));
        assert!(input.overflow && input.files.is_empty());
        assert_eq!(input.text, "leftABCright");
    }

    #[test]
    fn mixed_ranges_have_one_undoable_slot_per_path() {
        let mut input = Input::default();
        input.replace("把做成明信片");
        input.hovering_files = true;
        assert_eq!(input.activate(true), None);
        input.place("把".len(), false);
        assert!(input.attach("a/湖畔.jpg".into()));
        assert!(!input.attach("a/湖畔.jpg".into()));
        assert!(input.attach("b/湖畔.jpg".into()));
        input.step(false, false);
        assert!(input.attach("花影.jpg".into()));
        assert_eq!(input.files[1].label, "花影.jpg");
        assert_eq!(input.text, "把\u{1a}\u{1a}\u{1a}做成明信片");
        input.delete(true);
        input.delete(false);
        assert_eq!(input.files.len(), 1);
        assert_eq!(input.text, "把\u{1a}做成明信片");
        input.place(0, false);
        input.delete(false);
        assert_eq!(input.files.len(), 1);
        input.step(true, true);
        input.step(true, true);
        input.replace("改");
        assert!(input.files.is_empty());
        assert_eq!(input.text, "改做成明信片");
        input.undo();
        assert_eq!(
            input.files[0].source.path(),
            Some(&PathBuf::from("a/湖畔.jpg"))
        );
        input.remove_file(input.files[0].id);
        assert_eq!(input.text, "把做成明信片");
        input.replace(OBJECT);
        assert_eq!(input.text, "把做成明信片");
        input.undo();
        assert_eq!(input.activate(true), Some(Action::Send));
        input.undo();
        assert!(input.empty());
        input.set_voice(Voice::Native);
        input.attach("one.mp3".into());
        assert!(!input.empty());
        assert_eq!(input.action(), Action::Steer);
        assert_eq!(input.activate(true), Some(Action::Steer));
    }

    #[test]
    fn an_oversized_drop_must_be_acknowledged_before_submitting() {
        let mut input = Input::default();
        input.replace("保留草稿");
        for i in 0..MAX_FILES {
            assert!(input.attach(format!("{i}/photo.png").into()));
        }
        assert!(!input.attach("0/photo.png".into()));
        assert!(!input.overflow);
        assert!(!input.attach("extra.png".into()));
        assert!(input.overflow);
        assert_eq!(input.activate(false), None);
        assert_eq!(input.activate(true), None);
        input.delete(false);
        assert_eq!(input.files.len(), MAX_FILES);
        assert_eq!(input.text.trim_end_matches(OBJECT), "保留草稿");
        assert_eq!(input.activate(true), Some(Action::Send));
    }

    #[test]
    fn chips_share_hit_positions_scroll_and_preedit_with_surrounding_text() {
        let mut line = Line::new(780, 1.25);
        for (width, scale) in [(780, 1.25), (936, 1.5), (360, 1.)] {
            let mut frame = Frame {
                scale,
                ..Default::default()
            };
            line.resize(width, scale);
            let mut input = Input::default();
            let full = format!("{}.png", "海边的日落".repeat(10));
            input.attach(full.clone().into());
            line.layout(&input, &mut frame);
            assert_eq!(line.buffer.lines[0].text(), " ");
            assert_eq!(frame.chips.len(), 1);
            assert_eq!(input.files[0].label, full);
            let chip = &frame.chips[0];
            assert!(chip.width > 32. && chip.width * scale < line.width as f32 * 0.5);
            assert_eq!(line.hit((chip.left + 4.) * scale), 0);
            assert_eq!(line.hit((chip.left + chip.width - 4.) * scale), 1);
            assert_eq!(line.hit(frame.caret), 1);
            input.place(0, false);
            input.replace("按");
            input.step(true, false);
            input.attach("photo.jpg".into());
            input.replace("做");
            line.layout(&input, &mut frame);
            assert_eq!(frame.cards.len(), 2);
            assert!(frame.cards[0].angle < 0. && frame.cards[1].angle > 0.);
            assert!((frame.cards[0].y - 32.).abs() <= 1.);
            let id = input.files[0].id;
            input.select_file(id);
            line.layout(&input, &mut frame);
            assert!(frame.cards[0].selected);
            assert_eq!(line.hit(frame.caret), "按".len() + 1);
            input.pending = "hua".into();
            input.pending_cursor = 2;
            line.layout(&input, &mut frame);
            assert_eq!(frame.cards.len(), 1);
            assert_eq!(frame.cards[0].id, input.files[1].id);
            assert!(frame.composition[0] < frame.caret && frame.caret < frame.composition[1]);
            input.pending.clear();
            input.place(usize::MAX, false);
            input.replace(&"abcd ".repeat(50));
            line.layout(&input, &mut frame);
            assert!(frame.chips.is_empty());
            assert_eq!(line.hit(frame.caret), input.cursor);
            input.place(0, true);
            line.layout(&input, &mut frame);
            assert_eq!(frame.cards.len(), 2);
            assert_eq!(frame.chips[0].id, id);
        }
    }

    #[test]
    fn a_narrow_stack_follows_the_keyboard_without_losing_files() {
        let mut input = Input::default();
        let mut line = Line::new(360, 1.);
        let mut frame = Frame {
            scale: 1.,
            ..Default::default()
        };
        for i in 0..20 {
            input.attach(format!("{i}.md").into());
        }
        line.layout(&input, &mut frame);
        assert_eq!(frame.cards.last().unwrap().id, 19);
        assert!(frame.cards.len() <= 4);
        input.place(0, false);
        line.layout(&input, &mut frame);
        assert_eq!(frame.cards[0].id, 0);
        assert_eq!(input.files.len(), 20);
        frame.hovered = Some(7);
        line.layout(&input, &mut frame);
        assert!(frame.cards.iter().any(|c| c.id == 7));
        input.delete(true);
        input.undo();
        assert!(!input.selected());
        assert_eq!(input.cursor, 0);
        assert!(frame.chips[0].left + frame.chips[0].width <= frame.chips[1].left);
    }

    #[test]
    fn shrinking_a_scrolled_draft_reveals_the_start() {
        let mut line = Line::new(780, 1.25);
        assert_eq!((line.width, line.height), (550, 40));
        let mut input = Input::default();
        let mut frame = Frame {
            scale: 1.25,
            ..Frame::default()
        };
        input.replace(&"abcd ".repeat(50));
        line.layout(&input, &mut frame);
        assert!(line.scroll > 0);
        input.place(3, true);
        input.delete(false);
        line.layout(&input, &mut frame);
        assert_eq!(line.scroll, -5);
        assert_eq!(line.hit(5.), 0);
        frame.scale = 1.5;
        line.resize(936, frame.scale);
        line.layout(&input, &mut frame);
        assert_eq!((line.width, line.height), (660, 48));
        assert_eq!(line.scroll, -6);
        assert_eq!(line.hit(frame.caret), input.cursor);
    }
}
