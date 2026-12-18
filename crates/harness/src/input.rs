//! One editable line. IME preedit participates in shaping but never changes
//! committed text until the system sends a commit event.
use crate::{
    placement::{FONT_SIZE, LINE_HEIGHT, TEXT_INSET},
    render::Frame,
};
use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Edit, Editor, Ellipsize, EllipsizeHeightLimit, Family,
    FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use std::{ops::Range, path::PathBuf};
use unicode_segmentation::UnicodeSegmentation;

// A native drop is a stream of paths with no declared upper bound. Keep
// at most one CLI message's worth of file entries in the visual preview.
const MAX_FILES: usize = 64;

/// Stopping retains the current task. Only a fresh prompt from idle starts
/// a different task. The preview simulates these transitions locally.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Task {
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

#[derive(Default)]
pub struct Input {
    task: Task,
    text: String,
    cursor: usize,
    anchor: usize,
    pub pending: String,
    pub pending_cursor: usize,
    pub hovering_files: bool,
    files: Vec<PathBuf>,
    overflow: bool,
}

impl Input {
    // A native drop supplies one path per event. Retain the exact path
    // without opening it, resolving links or reading network shares.
    pub fn attach(&mut self, path: PathBuf) -> bool {
        self.hovering_files = false;
        if path.file_name().is_none() || self.files.contains(&path) {
            return false;
        }
        if self.files.len() == MAX_FILES {
            self.overflow = true;
            return false;
        }
        self.files.push(path);
        true
    }

    pub fn detach(&mut self) {
        // Closing the overflow notice only acknowledges the partial drop.
        // The next removal acts on the file whose name is visible again.
        if !std::mem::take(&mut self.overflow) {
            self.files.pop();
        }
    }

    fn file_label(&self, chinese: bool) -> Option<String> {
        if self.overflow {
            return Some(if chinese {
                format!("仅保留前 {MAX_FILES} 个文件")
            } else {
                format!("Kept first {MAX_FILES} files")
            });
        }
        let name = self.files.last()?.file_name()?.to_string_lossy();
        // Keep line breaks and directional overrides from disguising
        // extensions. The display label never replaces the original path.
        let mut label = name.replace(
            |c: char| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            " ",
        );
        if self.files.len() > 1 {
            label.push_str(&format!("  +{}", self.files.len() - 1));
        }
        Some(label)
    }

    fn has_draft(&self) -> bool {
        !self.files.is_empty() || !self.text.trim().is_empty()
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
        if !self.files.is_empty() {
            return if chinese {
                "补充说明…"
            } else {
                "Add a message…"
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
        let range = self.range();
        // Bound shaping work even for a very large commit. The floating
        // control only accepts one line, regardless of the input method.
        if self.text.len() - range.len() + s.len() > 16384 || s.chars().any(char::is_control) {
            return;
        }
        self.cursor = range.start + s.len();
        self.text.replace_range(range, s);
        self.anchor = self.cursor;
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
        } else if right {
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
        };
        self.place(next, extend);
    }

    pub fn delete(&mut self, right: bool) {
        if !right && self.cursor == 0 && !self.selected() {
            self.detach();
            return;
        }
        if !self.selected() {
            self.step(right, true);
        }
        self.replace("");
    }
}

pub struct Line {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<u8>,
    fonts: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    scroll: i32,
    start: i32,
    badge_label: Option<String>,
    chinese: bool,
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
            start: 0,
            badge_label: None,
            chinese,
        }
    }

    pub fn resize(&mut self, width: u32, scale: f32) {
        // Rasterize glyphs at the new native resolution without scanning
        // system fonts again or retaining bitmaps from previous monitors.
        (self.width, self.height) = Self::dimensions(width, scale);
        self.mask.resize((self.width * self.height) as usize, 0);
        self.scroll = 0;
        self.start = 0;
        self.badge_label = None;
        self.cache = SwashCache::new();
        self.buffer.set_metrics(
            &mut self.fonts,
            Metrics::new(FONT_SIZE * scale, LINE_HEIGHT * scale),
        );
    }

    pub fn hit(&self, x: f32) -> usize {
        self.buffer
            .hit(
                x + (self.scroll - self.start) as f32,
                self.height as f32 * 0.5,
            )
            .map_or(0, |c| c.index)
    }

    // The attachment and editable text share the same alpha texture.
    // Clip each run to its own interval so a scrolled draft can never
    // cover the name or the remove button.
    fn paint(&mut self, badge: Option<&Buffer>, shift: i32, clip: Range<i32>) {
        let (w, h) = (self.width as i32, self.height as i32);
        badge.unwrap_or(&self.buffer).draw(
            &mut self.fonts,
            &mut self.cache,
            Color::rgb(255, 255, 255),
            |x, y, dx, dy, c| {
                for j in y.max(0)..(y + dy as i32).min(h) {
                    for i in (x + shift).max(clip.start)..(x + shift + dx as i32).min(clip.end) {
                        let v = &mut self.mask[(j * w + i) as usize];
                        *v = (*v).max(c.a());
                    }
                }
            },
        );
    }

    fn badge(&mut self, name: &str, scale: f32) -> i32 {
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
            name,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            None,
        );
        label.shape_until_scroll(&mut self.fonts, true);
        let width = label
            .layout_runs()
            .next()
            .map_or(0., |run| run.line_w.min(limit));
        let left = (10. * scale).round() as i32;
        let right = (left + width.ceil() as i32).min(self.width as i32);
        self.paint(Some(&label), left, left..right);
        right + (26. * scale).round() as i32
    }

    pub fn layout(&mut self, input: &Input, frame: &mut Frame) {
        let scale = frame.scale;
        let gap = (6. * scale).round() as i32;
        let label = input.file_label(self.chinese);
        // File names change much less often than the selection or IME.
        // Keep their shaped pixels in the left part of the existing mask.
        if self.badge_label != label {
            self.mask.fill(0);
            self.start = label.as_deref().map_or(0, |s| self.badge(s, scale) + gap);
            self.badge_label = label;
        } else if self.start == 0 {
            self.mask.fill(0);
        } else {
            for row in self.mask.chunks_exact_mut(self.width as usize) {
                row[self.start as usize..].fill(0);
            }
        }
        let start = self.start;
        frame.badge_width = (start - gap).max(0) as f32;
        let mut line = input.text.clone();
        let mut index = input.cursor;
        if input.empty() {
            line.push_str(input.hint(self.chinese));
        } else if !input.pending.is_empty() {
            line.replace_range(input.range(), &input.pending);
            index = input.range().start + input.pending.floor_char_boundary(input.pending_cursor);
        }
        self.buffer.set_text(
            &mut self.fonts,
            &line,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            None,
        );
        self.buffer.shape_until_scroll(&mut self.fonts, true);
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
        let max = (self.width as i32 - start - margin).max(margin);
        // Pull the start of the line back into view after deleting text
        // from a scrolled draft, even if the caret is still visible.
        self.scroll = self
            .scroll
            .clamp(cursor - max, cursor - margin)
            .clamp(-margin, (width - max).max(-margin));
        frame.filled = !input.empty();
        frame.action = input.action();
        // The beginning of a selection or an IME preedit may have
        // scrolled off the left edge. Keep its highlight off the badge.
        let origin = start - self.scroll;
        let visible = |x: i32| (x + origin).max(start) as f32;
        frame.caret = visible(cursor);
        frame.anchor = if input.selected() {
            visible(pos(input.anchor))
        } else {
            frame.caret
        };
        frame.composition = if input.pending.is_empty() {
            [0.; 2]
        } else {
            [
                input.range().start,
                input.range().start + input.pending.len(),
            ]
            .map(|i| visible(pos(i)))
        };
        // Keep the empty hint a few pixels away from the blinking caret.
        let shift = origin + if input.empty() { margin } else { 0 };
        self.paint(None, shift, start..self.width as i32);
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
    fn hovering_never_submits_and_backspace_removes_only_the_last_file() {
        let mut input = Input::default();
        input.replace("keep this draft");
        input.hovering_files = true;
        assert_eq!(input.activate(true), None);
        input.hovering_files = false;
        assert_eq!(input.text, "keep this draft");
        input.attach("photos/海面.png".into());
        input.attach("photos/海面.png".into());
        input.attach("notes/notes.md".into());
        assert_eq!(input.file_label(false).as_deref(), Some("notes.md  +1"));
        input.place(0, false);
        input.delete(false);
        assert_eq!(input.file_label(false).as_deref(), Some("海面.png"));
        assert_eq!(input.text, "keep this draft");
        assert_eq!(input.activate(true), Some(Action::Send));
        assert!(input.files.is_empty());
        input.attach("one.mp3".into());
        assert_eq!(input.action(), Action::Steer);
        assert_eq!(input.activate(true), Some(Action::Steer));
        assert_eq!(input.activate(true), None);
        assert_eq!(input.action(), Action::Stop);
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
        assert!(input.file_label(true).unwrap().contains("仅保留"));
        assert_eq!(input.activate(false), None);
        assert_eq!(input.activate(true), None);
        input.detach();
        assert_eq!(input.files.len(), MAX_FILES);
        assert_eq!(input.text, "保留草稿");
        assert_eq!(input.activate(true), Some(Action::Send));
    }

    #[test]
    fn attachment_and_scrolled_text_have_separate_hit_and_ink_regions() {
        let mut input = Input::default();
        input.attach(format!("{}.png", "海边的日落".repeat(10)).into());
        let mut line = Line::new(780, 1.25);
        let mut frame = Frame {
            scale: 1.25,
            ..Default::default()
        };
        for (width, scale) in [(780, 1.25), (936, 1.5), (360, 1.)] {
            frame.scale = scale;
            line.resize(width, scale);
            input.replace(&"abcd ".repeat(50));
            line.layout(&input, &mut frame);
            assert!(frame.badge_width > 0. && frame.badge_width < line.width as f32 * 0.5);
            assert!(frame.caret > frame.badge_width && frame.caret < line.width as f32);
            assert_eq!(line.hit(frame.caret), input.cursor);
            let end = input.cursor;
            input.place(0, false);
            input.place(end, true);
            line.layout(&input, &mut frame);
            assert_eq!(frame.anchor, line.start as f32);
            input.place(end, false);
            let badge_pixels = |line: &Line| {
                line.mask
                    .chunks_exact(line.width as usize)
                    .flat_map(|row| row[..line.start as usize].iter().copied())
                    .collect::<Vec<_>>()
            };
            let name = badge_pixels(&line);
            assert!(name.iter().any(|&v| v != 0));
            input.place(0, true);
            input.replace("abc");
            line.layout(&input, &mut frame);
            assert_eq!(badge_pixels(&line), name);
            assert_eq!(line.hit(frame.caret), input.cursor);
        }
    }

    #[test]
    fn shrinking_a_scrolled_draft_reveals_the_start() {
        let mut line = Line::new(780, 1.25);
        assert_eq!((line.width, line.height), (550, 35));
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
        assert_eq!((line.width, line.height), (660, 42));
        assert_eq!(line.scroll, -6);
        assert_eq!(line.hit(frame.caret), input.cursor);
    }
}
