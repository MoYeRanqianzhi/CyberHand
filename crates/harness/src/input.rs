//! One editable line. IME preedit participates in shaping but never changes
//! committed text until the system sends a commit event.
use crate::{
    placement::{FONT_SIZE, LINE_HEIGHT, TEXT_INSET},
    render::Frame,
};
use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Edit, Editor, Family, FontSystem, Metrics, Shaping, SwashCache,
    Wrap,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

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
}

impl Input {
    pub fn action(&self) -> Action {
        let draft = !self.text.trim().is_empty() || !self.pending.is_empty();
        match (self.task, draft) {
            (Task::Idle, false) => Action::Voice,
            (Task::Idle, true) => Action::Send,
            (Task::Running, false) => Action::Stop,
            (Task::Running, true) => Action::Steer,
            (Task::Stopped, _) => Action::Start,
        }
    }

    /// Enter submits text only. A repeated Enter or an IME commit must
    /// never stop the task that just started or begin listening.
    pub fn activate(&mut self, enter: bool) -> Option<Action> {
        let action = self.action();
        if !self.pending.is_empty() || (enter && self.text.trim().is_empty()) {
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
            chinese,
        }
    }

    pub fn resize(&mut self, width: u32, scale: f32) {
        // Rasterize glyphs at the new native resolution without scanning
        // system fonts again or retaining bitmaps from previous monitors.
        (self.width, self.height) = Self::dimensions(width, scale);
        self.mask.resize((self.width * self.height) as usize, 0);
        self.scroll = 0;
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

    pub fn layout(&mut self, input: &Input, frame: &mut Frame) {
        let scale = frame.scale;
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
        let max = (self.width as i32 - margin).max(margin);
        // Pull the start of the line back into view after deleting text
        // from a scrolled draft, even if the caret is still visible.
        self.scroll = self
            .scroll
            .clamp(cursor - max, cursor - margin)
            .clamp(-margin, (width - max).max(-margin));
        frame.filled = !input.empty();
        frame.action = input.action();
        frame.caret = (cursor - self.scroll) as f32;
        frame.anchor = if input.selected() {
            (pos(input.anchor) - self.scroll) as f32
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
            .map(|i| (pos(i) - self.scroll) as f32)
        };
        // Keep the empty hint a few pixels away from the blinking caret.
        let shift = if input.empty() { margin } else { 0 } - self.scroll;
        let (w, h) = (self.width as i32, self.height as i32);
        self.mask.fill(0);
        self.buffer.draw(
            &mut self.fonts,
            &mut self.cache,
            Color::rgb(255, 255, 255),
            |x, y, dx, dy, c| {
                for j in y.max(0)..(y + dy as i32).min(h) {
                    for i in (x + shift).max(0)..(x + shift + dx as i32).min(w) {
                        let v = &mut self.mask[(j * w + i) as usize];
                        *v = (*v).max(c.a());
                    }
                }
            },
        );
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
