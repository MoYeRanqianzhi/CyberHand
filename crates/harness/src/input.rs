//! One editable line. IME preedit participates in shaping but never changes
//! committed text until the system sends a commit event.
use crate::{
    placement::{
        CARD_SIDE, CARD_STEP, Card, Chip, FONT_SIZE, LINE_HEIGHT, MAX_CARDS, TEXT_INSET, TEXT_RISE,
    },
    render::Frame,
};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Cursor, Edit, Editor, Ellipsize, EllipsizeHeightLimit, Family,
    FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use std::{collections::VecDeque, ops::Range, path::PathBuf, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

// A control byte has a grapheme boundary on both sides, even next to
// a combining mark. Text entry never accepts controls. A one-byte space
// takes its place during shaping so IME and hit offsets stay byte-exact.
const OBJECT: &str = "\u{1a}";
pub const MAX_FILES: usize = 64;
const MAX_TEXT: usize = 16384;

// The shader shares these tags for the small inline icon and the larger
// card. Extensions choose artwork only, never a decoder or a model type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Kind {
    Document,
    Photo,
    Audio,
    Video,
}

pub struct Attachment {
    pub id: u64,
    pub path: PathBuf,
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
            path,
            kind,
            label,
        })
    }
}

/// Stopping retains the current task. Only a fresh prompt from idle starts
/// a different task. The preview simulates these transitions locally.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Task {
    #[default]
    Idle,
    Running,
    Stopped,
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
}

// Snapshots share file identities. Undo never holds decoded pictures or
// permits an unfinished thumbnail to identify a different file by index.
struct Snapshot {
    text: String,
    files: Vec<Rc<Attachment>>,
    cursor: usize,
    anchor: usize,
}

#[derive(Default)]
pub struct Input {
    pub task: Task,
    text: String,
    cursor: usize,
    anchor: usize,
    pub pending: String,
    pub pending_cursor: usize,
    pub hovering_files: bool,
    pub files: Vec<Rc<Attachment>>,
    pub overflow: bool,
    next_id: u64,
    undo: VecDeque<Snapshot>,
}

impl Input {
    // The order of the objects in the string is the order of the paths.
    // Count before editing, including when a drop replaces a mixed range.
    fn file_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.text[..range.start].matches(OBJECT).count();
        start..start + self.text[range.clone()].matches(OBJECT).count()
    }

    pub fn attach(&mut self, path: PathBuf) -> bool {
        self.hovering_files = false;
        let Some(file) = Attachment::new(self.next_id, path) else {
            return false;
        };
        let range = self.file_range(&self.range());
        if self
            .files
            .iter()
            .enumerate()
            .any(|(i, f)| !range.contains(&i) && f.path == file.path)
        {
            return false;
        }
        if self.files.len() - range.len() >= MAX_FILES {
            self.overflow = true;
            return false;
        }
        self.next_id += 1;
        self.edit_range(self.range(), OBJECT, Some(Rc::new(file)));
        true
    }

    // A card identifies the same one-byte object as a Shift+Arrow selection.
    // Never retarget a delayed button release to a newly dropped neighbour.
    pub fn select_file(&mut self, id: u64) {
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
        let (cursor, anchor) = (after(self.cursor), after(self.anchor));
        self.edit_range(offset..offset + 1, "", None);
        self.cursor = cursor;
        self.anchor = anchor;
    }

    pub fn undo(&mut self) {
        if let Some(old) = self.undo.pop_back() {
            self.text = old.text;
            self.files = old.files;
            self.cursor = old.cursor;
            self.anchor = old.anchor;
            self.overflow = false;
        }
    }

    fn edit_range(&mut self, range: Range<usize>, replacement: &str, file: Option<Rc<Attachment>>) {
        self.pending.clear();
        if range.is_empty() && replacement.is_empty() {
            return;
        }
        if self.undo.len() == 32 {
            self.undo.pop_front();
        }
        self.undo.push_back(Snapshot {
            text: self.text.clone(),
            files: self.files.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        let files = self.file_range(&range);
        self.files.splice(files, file);
        self.cursor = range.start + replacement.len();
        self.text.replace_range(range, replacement);
        self.anchor = self.cursor;
    }

    fn has_draft(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Only a leading slash in committed, attachment-free text addresses
    /// the local controls. A double slash leaves an ordinary draft alone.
    pub fn command(&self) -> Option<&str> {
        if !self.pending.is_empty()
            || !self.files.is_empty()
            || self.hovering_files
            || self.overflow
            || self.text.starts_with("//")
        {
            return None;
        }
        self.text.strip_prefix('/')
    }

    // Replacing a command must never consume a draft behind a tray action.
    // Keep the previous selection available through ordinary editor undo.
    pub fn set_command(&mut self, text: &str) {
        if self.command().is_some() || self.empty() {
            self.replace_text(0..self.text.len(), text);
        }
    }

    pub fn action(&self) -> Action {
        let draft = self.has_draft() || !self.pending.is_empty();
        match (self.task, draft) {
            (Task::Idle, false) => Action::Voice,
            (Task::Idle, true) => Action::Send,
            (Task::Running, false) => Action::Stop,
            (Task::Running, true) => Action::Steer,
            (Task::Stopped, _) => Action::Start,
        }
    }

    /// Enter submits a draft only. A repeated Enter or an IME commit must
    /// never stop the task that just started or begin listening.
    pub fn activate(&mut self, enter: bool) -> Option<Action> {
        let action = self.action();
        if self.hovering_files
            || self.overflow
            || !self.pending.is_empty()
            || (enter && !self.has_draft())
        {
            return None;
        }
        let task = match action {
            Action::Voice => return Some(action),
            Action::Send | Action::Steer | Action::Start => Task::Running,
            Action::Stop => Task::Stopped,
        };
        *self = Self {
            task,
            next_id: self.next_id,
            ..Self::default()
        };
        Some(action)
    }

    fn hint(&self, chinese: bool) -> &'static str {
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
            (Task::Stopped, true) => "已停止，可继续执行",
            (Task::Stopped, false) => "Stopped. Ready to resume",
        }
    }

    pub fn empty(&self) -> bool {
        self.text.is_empty() && self.pending.is_empty()
    }

    pub fn selected(&self) -> bool {
        self.cursor != self.anchor && self.pending.is_empty()
    }

    fn range(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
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

pub struct Line {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    fonts: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    scroll: i32,
    labels: Vec<Label>,
    first_card: usize,
    pub chinese: bool,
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
            return FontSystem::new_with_locale_and_db("zh-CN".into(), db);
        }
    }
    FontSystem::new()
}

impl Line {
    fn dimensions(width: u32, scale: f32) -> (u32, u32) {
        let width = width
            .saturating_sub(2 * (TEXT_INSET * scale).round() as u32)
            .max(1);
        (width, (LINE_HEIGHT * scale).round().max(1.) as u32)
    }

    pub fn new(width: u32, scale: f32) -> Self {
        let mut fonts = fonts();
        let chinese = fonts.db().faces().any(|f| {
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
            first_card: 0,
            chinese,
        }
    }

    pub fn resize(&mut self, width: u32, scale: f32) {
        // Rasterize glyphs at the new native resolution without scanning
        // system fonts again or retaining bitmaps from previous monitors.
        (self.width, self.height) = Self::dimensions(width, scale);
        self.mask.resize((self.width * self.height) as usize, 0);
        self.scroll = 0;
        self.labels.clear();
        self.cache = SwashCache::new();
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
        let (w, h) = (self.width as i32, self.height as i32);
        label.map_or(&self.buffer, |i| &self.labels[i].buffer).draw(
            &mut self.fonts,
            &mut self.cache,
            Color::rgb(255, 255, 255),
            |x, y, dx, dy, c| {
                let y = y - rise;
                for j in y.max(0)..(y + dy as i32).min(h) {
                    for i in (x + shift).max(clip.start).max(0)
                        ..(x + shift + dx as i32).min(clip.end).min(w)
                    {
                        let v = &mut self.mask[(j * w + i) as usize];
                        *v = (*v).max(c.a());
                    }
                }
            },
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
        if let Some((_, ext)) = file.label.rsplit_once('.')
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
        let summary = fields.join("   ·   ");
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

    pub fn command_list(
        &mut self,
        scale: f32,
        width: f32,
        title: &str,
        rows: &[crate::controls::Item],
        selected: Option<usize>,
    ) -> crate::tooltip::Contents {
        use crate::palette::{ROW, TOP};
        let mut lines = Vec::new();
        let mut add = |text: &str, x: f32, y: f32, size: f32, max: f32, align: Align| {
            let mut b = Buffer::new(&mut self.fonts, Metrics::new(size * scale, ROW * scale));
            b.set_wrap(&mut self.fonts, Wrap::None);
            b.set_ellipsize(
                &mut self.fonts,
                Ellipsize::End(EllipsizeHeightLimit::Lines(1)),
            );
            b.set_size(&mut self.fonts, Some((max * scale).max(1.)), None);
            b.set_text(
                &mut self.fonts,
                text,
                &Attrs::new().family(Family::SansSerif),
                Shaping::Advanced,
                Some(align),
            );
            b.shape_until_scroll(&mut self.fonts, true);
            lines.push((b, x, y));
        };
        add(title, 24., 10., 12.5, width - 48., Align::Left);
        for (i, item) in rows.iter().enumerate() {
            let y = TOP + i as f32 * ROW;
            let right = if item.hint == "›" {
                22.
            } else if item.hint.is_empty() {
                0.
            } else {
                width * 0.34
            };
            let left = if item.checked.is_some() { 44. } else { 24. };
            if item.checked == Some(true) {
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
        let height = if rows.is_empty() {
            ROW + 20.
        } else {
            TOP + rows.len() as f32 * ROW + 14.
        };
        self.popup_text(
            (width * scale).round() as u32,
            (height * scale).round() as u32,
            scale,
            [TOP, -selected.map_or(0., |v| TOP + ROW * (v as f32 + 0.5))],
            lines,
        )
    }

    fn popup_text(
        &mut self,
        width: u32,
        height: u32,
        scale: f32,
        info: [f32; 2],
        lines: impl IntoIterator<Item = (Buffer, f32, f32)>,
    ) -> crate::tooltip::Contents {
        let mut mask = vec![0; (width * height) as usize];
        for (b, x, y) in lines {
            let left = (x * scale).round() as i32;
            let top = (y * scale).round() as i32;
            b.draw(
                &mut self.fonts,
                &mut self.cache,
                Color::rgb(255, 255, 255),
                |x, y, dx, dy, c| {
                    for j in (top + y).max(0)..(top + y + dy as i32).min(height as i32) {
                        for i in (left + x).max(0)..(left + x + dx as i32).min(width as i32) {
                            let v = &mut mask[(j * width as i32 + i) as usize];
                            *v = (*v).max(c.a());
                        }
                    }
                },
            );
        }
        crate::tooltip::Contents {
            width,
            height,
            mask,
            info,
        }
    }

    pub fn layout(&mut self, input: &Input, frame: &mut Frame) {
        let scale = frame.scale;
        self.mask.fill(0);
        let mut line = input.text.clone();
        let mut index = input.cursor;
        let mut files: Vec<_> = input.files.iter().map(Rc::as_ref).collect();
        let preedit = !input.pending.is_empty() && !input.overflow;
        if input.overflow {
            line = if self.chinese {
                "最多 64 个附件，点击此处关闭提示"
            } else {
                "64 files retained. Click to dismiss"
            }
            .into();
            files.clear();
            index = 0;
        } else if input.empty() {
            line.push_str(input.hint(self.chinese));
        } else if preedit {
            files.drain(input.file_range(&input.range()));
            let pending = input.pending.replace(OBJECT, " ");
            line.replace_range(input.range(), &pending);
            index = input.range().start
                + pending.floor_char_boundary(input.pending_cursor.min(pending.len()));
        }
        self.shape(&line, &files, scale);
        let width = self
            .buffer
            .layout_runs()
            .next()
            .map_or(0, |r| r.line_w.ceil() as i32);
        let mut editor = Editor::new(&mut self.buffer);
        let mut pos = |offset| {
            editor.set_cursor(Cursor::new(0, offset));
            editor.cursor_position().map_or(0, |(x, _)| x)
        };
        let cursor = pos(index);
        let margin = (4. * scale).round() as i32;
        let max = (self.width as i32 - margin).max(margin);
        // Pull the start back into view after deleting from a scrolled draft.
        self.scroll = self
            .scroll
            .clamp(cursor - max, cursor - margin)
            .clamp(-margin, (width - max).max(-margin));
        frame.filled = !input.empty();
        frame.action = input.action();
        let origin = -self.scroll;
        let visible = |x: i32| (x + origin).max(0) as f32;
        frame.caret = visible(cursor);
        frame.anchor = if input.selected() && !input.overflow {
            visible(pos(input.anchor))
        } else {
            frame.caret
        };
        frame.composition = if preedit {
            [
                input.range().start,
                input.range().start + input.pending.len(),
            ]
            .map(|i| visible(pos(i)))
        } else {
            [0.; 2]
        };
        frame.rise = if files.is_empty() { 0. } else { TEXT_RISE };
        let rise = (frame.rise * scale).round() as i32;
        self.paint(
            None,
            origin + if input.empty() { margin } else { 0 },
            rise,
            0..self.width as i32,
        );
        frame.chips.clear();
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
            if left + width <= 0. || left >= self.width as f32 {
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
        for (i, start, end) in names {
            self.paint(Some(i), start, rise, start..end);
        }
        // Small screens show a moving slice of the file sequence. The
        // card nearest the caret remains reachable by keyboard at either
        // end of a long draft, independently of text scrolling.
        let count = (((self.width as f32 / scale - CARD_SIDE - 4.) / CARD_STEP).floor() as usize
            + 1)
        .min(MAX_CARDS);
        let offsets: Vec<_> = line.match_indices(OBJECT).map(|(i, _)| i).collect();
        let focus = files
            .iter()
            .position(|f| Some(f.id) == frame.hovered)
            .unwrap_or_else(|| {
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
            let selected = input.selected() && input.range().contains(&offsets[i]);
            let mut card = Card::new(i, i - self.first_card, file.id, file.kind, selected);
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
    fn the_same_button_steers_stops_and_restarts_one_task() {
        let mut input = Input::default();
        assert_eq!(input.activate(false), Some(Action::Voice));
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
        assert_eq!(input.files[0].path, PathBuf::from("a/湖畔.jpg"));
        input.remove_file(input.files[0].id);
        assert_eq!(input.text, "把做成明信片");
        input.replace(OBJECT);
        assert_eq!(input.text, "把做成明信片");
        input.undo();
        assert_eq!(input.activate(true), Some(Action::Send));
        input.undo();
        assert!(input.empty());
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
