//! Only an explicit presentation creates a result window. Its editor,
//! visible content and one-shot answer live independently of the main draft.
use crate::{
    App, audio,
    glass::Backdrop,
    input::{Action, Line, Reply, Voice},
    messages::{Player, Position, Review, View},
    placement::{
        BOTTOM_GAP, BUTTON_RADIUS, GLASS_HEIGHT, HEADER_ACTION_HALF, HEADER_ACTION_X, HistoryBar,
        Pages, SHADOW, monitor_at, usable,
    },
    render::{Canvas, Frame, Graphics},
    show::{ROW_STEP, SUBMIT_X, WIDTH},
    tooltip::Popup,
};
use anyhow::{Context, Result, anyhow};
use cosmic_text::{
    Align, Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, Metrics, Shaping, Wrap,
};
use cyberhand::agent::interaction::{Answer, Card, Presentation, PresentationUpdate, Presented};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(all(test, windows))]
use tokio::sync::oneshot;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, WindowId},
};

mod stack;
pub(crate) use stack::Stack;

type ReplyChannel = cyberhand::agent::interaction::PresentationReply;
type Label = (Buffer, f32, f32);

/// Shape once. Scrolling reuses glyphs and clips the body independently
/// of the title, reply, options and footer.
struct Document {
    // These labels are in window coordinates. Keep them out of the
    // card's file rows, whose final pair always belongs to the last file.
    toolbar: Vec<Label>,
    fixed: Vec<Label>,
    footer: Option<[Label; 2]>,
    body: Vec<Label>,
    // Each file owns one ellipsized label and one copy action. Never
    // attach an executable verb to a path supplied by a model.
    files: Vec<std::path::PathBuf>,
    file_top: f32,
    pinned_files: bool,
    start: f32,
    height: f32,
    limit: f32,
    offset: f32,
    rows: usize,
    first: f32,
    submit: f32,
    total: f32,
}

fn label(line: &mut Line, scale: f32, text: &str, size: f32, width: f32, wrap: bool) -> Buffer {
    let mut buffer = Buffer::new(&mut line.fonts, Metrics::new(size * scale, 24. * scale));
    if wrap {
        buffer.set_wrap(&mut line.fonts, Wrap::WordOrGlyph);
    } else {
        buffer.set_wrap(&mut line.fonts, Wrap::None);
        buffer.set_ellipsize(
            &mut line.fonts,
            Ellipsize::End(EllipsizeHeightLimit::Lines(1)),
        );
    }
    buffer.set_size(&mut line.fonts, Some(width * scale), None);
    buffer.set_text(
        &mut line.fonts,
        text,
        &Attrs::new().family(Family::SansSerif),
        Shaping::Advanced,
        Some(Align::Left),
    );
    buffer.shape_until_scroll(&mut line.fonts, true);
    buffer
}

impl Document {
    fn new(
        line: &mut Line,
        scale: f32,
        card: &Card,
        wait: bool,
        photo: f32,
        available: f32,
    ) -> Self {
        let title = if card.title.trim().is_empty() {
            "CyberHand"
        } else {
            &card.title
        };
        let mut fixed = vec![(label(line, scale, title, 17., 350., false), 30., 26.)];
        let start = if photo > 0. { 74. + photo } else { 59. };
        // Use the available work area before introducing a scrollbar. A
        // question always keeps its choices and submit button in reach.
        let rows = if wait { card.options.len() + 1 } else { 0 };
        let options = (rows.saturating_sub(1) as f32) * ROW_STEP;
        let chrome = start + 22. + if wait { options + 90. } else { 0. };
        let budget = (available - chrome).clamp(87., if wait { 360. } else { 480. });
        let mut body = vec![];
        let mut ends = vec![];
        let mut y = 0.;
        // Wrap table cells independently. The tallest cell sets the next
        // row's origin so long answers never overlap the next record.
        let mut row = |cells: &[String], size: f32| {
            let width = 392. / cells.len() as f32;
            let mut height = 24f32;
            for (i, cell) in cells.iter().enumerate() {
                let buffer = label(line, scale, cell, size, width - 6., true);
                height = height.max(buffer.layout_runs().count() as f32 * 24.);
                body.push((buffer, 31. + i as f32 * width, y));
            }
            let mut end = y + 24.;
            while end <= (y + height).min(budget) {
                ends.push(end);
                end += 24.;
            }
            y += height + 5.;
        };
        if !card.text.trim().is_empty() {
            row(std::slice::from_ref(&card.text), 14.5);
        }
        for cells in &card.table {
            row(cells, 13.);
        }
        // Previous questions are documents. Display every original choice
        // as wrapped text, without an editor, default answer or submit key.
        if !wait {
            for (index, option) in card.options.iter().enumerate() {
                row(&[format!("{}. {option}", index + 1)], 14.);
            }
        }
        // A short file list remains visible even at the end of a long
        // report. Larger lists scroll with the content so the rest of the
        // document never loses its viewport to a stack of attachments.
        let files_height = card.files.len() as f32 * 29.;
        let pinned_files = !card.files.is_empty() && files_height + y.min(87.) <= budget;
        let cap = if pinned_files {
            budget - files_height
        } else {
            budget
        };
        let length = if pinned_files { y } else { y + files_height };
        if !pinned_files {
            ends.extend((1..=card.files.len()).map(|i| y + i as f32 * 29.));
        }
        // At first paint, stop between lines instead of exposing a sliver
        // of the next row. Subsequent wheel/trackpad movement is continuous.
        let height = if length <= cap {
            length
        } else {
            ends.into_iter()
                .rev()
                .find(|&end| end <= cap)
                .unwrap_or(cap)
        };
        let file_top = start + if pinned_files { height } else { y };
        let first = start + height + if pinned_files { files_height } else { 0. } + 22.;
        let submit = first + options + 51.;
        let total = if wait { submit + 39. } else { first };
        if wait {
            for (i, text) in card.options.iter().enumerate() {
                fixed.push((
                    label(line, scale, text, 14., 330., false),
                    60.,
                    first + ROW_STEP * i as f32 - 12.,
                ));
            }
        }
        let (labels, mut top) = if pinned_files {
            (&mut fixed, file_top)
        } else {
            (&mut body, y)
        };
        for file in &card.files {
            let name =
                crate::controls::clean(&file.file_name().unwrap_or_default().to_string_lossy());
            labels.push((label(line, scale, &name, 13.5, 276., false), 31., top));
            let copy = if line.chinese {
                "复制路径"
            } else {
                "Copy path"
            };
            labels.push((label(line, scale, copy, 12., 98., false), 331., top));
            top += 29.;
        }
        Self {
            toolbar: Vec::new(),
            fixed,
            footer: wait.then(|| Hint::Ready.footer(line, scale, submit, false)),
            body,
            files: card.files.clone(),
            file_top,
            pinned_files,
            start,
            height,
            limit: (length - height).max(0.),
            offset: 0.,
            rows,
            first,
            submit,
            total,
        }
    }

    // A history entry can only close. The live stack can also hide.
    // Change only the title when switching captions so a history
    // toolbar, a scrolled document and an in-progress reply survive.
    fn caption(&mut self, line: &mut Line, frame: &Frame) {
        let scale = frame.scale;
        let (left, width) = if let Some(lights) = frame.lights {
            let left = lights.title_start();
            (left, WIDTH - left - 30.)
        } else {
            (30., if frame.pages.count > 0 { 322. } else { 350. })
        };
        self.fixed[0].1 = left;
        let title = &mut self.fixed[0].0;
        title.set_size(&mut line.fonts, Some(width * scale), None);
        title.shape_until_scroll(&mut line.fonts, true);
    }

    fn header(&mut self, line: &mut Line, scale: f32, pages: Pages) {
        self.toolbar.clear();
        if pages.count > 1 {
            let caption = if line.chinese {
                "全部关闭"
            } else {
                "Close all"
            };
            let text = label(
                line,
                scale,
                caption,
                12.,
                2. * HEADER_ACTION_HALF - 12.,
                false,
            );
            let width = text.layout_runs().next().map_or(0., |run| run.line_w);
            self.toolbar.push((
                text,
                HEADER_ACTION_X - width / (2. * scale),
                pages.top() * 0.5 - 12.,
            ));
        }
    }

    fn paint(&self, line: &mut Line, frame: &mut Frame) {
        let scale = frame.scale;
        let width = (WIDTH * scale).round() as u32;
        // All card geometry, including pinned files and the scroll
        // thumb, is body-relative. Offset the rasterized text just once
        // so an extra strip cannot move the text off its hit targets.
        let top = frame.card_top();
        let height = ((self.total + top) * scale).round() as u32;
        line.width = width;
        line.height = height;
        line.mask = line
            .popup_text(
                width,
                height,
                scale,
                frame.info,
                self.fixed
                    .iter()
                    .chain(self.footer.iter().flatten())
                    .map(|(b, x, y)| (b, *x, y + top))
                    .chain(self.toolbar.iter().map(|(b, x, y)| (b, *x, *y))),
            )
            .mask;
        if self.height > 0. {
            let body = line.popup_text(
                width,
                (self.height * scale).round() as u32,
                scale,
                frame.info,
                // Hidden rows must not rasterize every glyph on every
                // scroll. A wrapped cell may start above the visible area.
                self.body
                    .iter()
                    .take_while(|(_, _, y)| *y < self.offset + self.height)
                    .filter(|(b, _, y)| {
                        *y >= self.offset || *y + 24. * b.layout_runs().count() as f32 > self.offset
                    })
                    .map(|(b, x, y)| (b, *x, *y - self.offset)),
            );
            let offset = ((self.start + top) * scale).round() as usize * width as usize;
            line.mask[offset..offset + body.mask.len()].copy_from_slice(&body.mask);
        }
        if self.limit > 0. {
            let thumb = self.thumb();
            frame.gesture[3] = thumb * 0.5;
            frame.exhibit[2] =
                self.start + thumb * 0.5 + (self.height - thumb) * self.offset / self.limit;
        }
    }

    fn thumb(&self) -> f32 {
        (self.height * self.height / (self.limit + self.height)).max(14.)
    }

    fn review_toolbar(&mut self, line: &mut Line, frame: &mut Frame, review: &Review) {
        // The shaper reports physical pixels. Use the measured width in
        // logical units for both the lens and its native input region:
        // font fallback and the optional session ID change that width.
        let playing = review.player.is_some();
        let scale = frame.scale;
        let counter = label(
            line,
            scale,
            &review.at.label(),
            12.,
            HistoryBar::MAX_TEXT,
            false,
        );
        let width = |text: &Buffer| text.layout_runs().next().map_or(0., |r| r.line_w / scale);
        frame.history = Some(HistoryBar::new(width(&counter), review.playable));
        frame.exhibit[0] = if playing { -2. } else { -1. };
        // Unavailable arrows stay in place so the timeline and playback
        // buttons never move when a reader reaches either end.
        frame.exhibit[3] = f32::from(review.at.neighbor(true).is_some())
            + 2. * f32::from(review.at.neighbor(false).is_some());
        let y = HistoryBar::HEIGHT * 0.5 - 12.;
        self.toolbar.clear();
        self.toolbar.push((counter, HistoryBar::COUNTER, y));
        let zh = line.chinese;
        // Center the caption in the remaining space to the right of the
        // symbol. Play, Stop and Retry have different widths, but a
        // second click at the same point must still reach the player.
        let mut button = |x: f32, text: &str| {
            let caption = label(line, scale, text, 13., 46., false);
            let left = x + 9. - width(&caption) * 0.5;
            self.toolbar.push((caption, left, y));
        };
        button(HEADER_ACTION_X, if zh { "引用" } else { "Quote" });
        if review.playable {
            let action = match (zh, review.failed, playing) {
                (true, true, _) => "重试",
                (true, _, true) => "停止",
                (true, _, _) => "播放",
                (false, true, _) => "Retry",
                (false, _, true) => "Stop",
                (false, _, _) => "Play",
            };
            button(HistoryBar::PLAY, action);
        }
    }

    fn hit(&self, [x, y]: [f32; 2], voice: bool) -> Hit {
        let visible = (self.start..self.start + self.height).contains(&y);
        if visible && self.limit > 0. && (x - 436.).abs() <= 9. {
            return Hit::Scroll;
        }
        if (visible || self.pinned_files) && (28. ..426.).contains(&x) {
            let offset = if self.pinned_files { 0. } else { self.offset };
            let row = ((y + offset - self.file_top) / 29.).floor();
            if row >= 0. && row < self.files.len() as f32 {
                return Hit::File(row as usize);
            }
        }
        if self.rows > 0 {
            if voice && (x - 282.).hypot(y - self.submit) <= 18. {
                return Hit::Mic;
            }
            if (x - SUBMIT_X).abs() <= 50. && (y - self.submit).abs() <= 18. {
                return Hit::Submit;
            }
            let i = ((y - self.first + 21.) / ROW_STEP).floor();
            if i >= 0. && i < self.rows as f32 && (20. ..WIDTH - 20.).contains(&x) {
                return Hit::Row(i as usize);
            }
        }
        Hit::None
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    #[default]
    None,
    Row(usize),
    File(usize),
    Scroll,
    Close,
    Hide,
    CloseAll,
    Page(usize),
    Submit,
    Mic,
    Timeline,
    Older,
    Newer,
    Attach,
    Replay,
}

// Match the native rounded region even on a compositor that delivers
// pointer events for transparent corners of the enclosing rectangle.
fn header_button(dx: f32, dy: f32, radius: f32) -> bool {
    (dx.abs() - (HEADER_ACTION_HALF - radius)).max(0.).hypot(dy) <= radius
}

impl Pages {
    // Body coordinates already exclude the stack or history toolbar.
    // Hiding the stack preserves unread cards and any unfinished answer.
    // Only a live stack owns that action, even when it has a single page.
    fn caption_hit(
        self,
        x: f32,
        y: f32,
        lights: Option<crate::render::traffic::Lights>,
    ) -> Option<Hit> {
        if let Some(lights) = lights {
            use crate::render::traffic::Light;
            match lights.hit([x, y]) {
                Some(Light::Close) => Some(Hit::Close),
                Some(Light::Minimize) => Some(Hit::Hide),
                _ => None,
            }
        } else if self.count > 0 && (x - 378.).hypot(y - 38.) <= 16. {
            Some(Hit::Hide)
        } else if (x - 416.).hypot(y - 38.) <= 16. {
            Some(Hit::Close)
        } else {
            None
        }
    }

    fn toolbar_hit(self, x: f32, y: f32) -> Hit {
        if self.count > 1 && header_button(x - HEADER_ACTION_X, y - self.top() * 0.5, Self::RADIUS)
        {
            Hit::CloseAll
        } else {
            self.hit(x - WIDTH * 0.5, y).map_or(Hit::None, Hit::Page)
        }
    }
}

impl Review {
    fn hit(&self, x: f32, y: f32) -> Hit {
        // The action lenses have rounded ends. Inside the shared
        // navigation lens each icon owns its full cell so the reader
        // can click the space between thin strokes. The counter is
        // informational and must never advance a page.
        let dy = y - HistoryBar::HEIGHT * 0.5;
        let button = |center: f32| header_button(x - center, dy, BUTTON_RADIUS);
        let dx = x - HistoryBar::TIMELINE;
        let left_cap = (dx + HistoryBar::STEP).min(0.);
        if button(HEADER_ACTION_X) {
            Hit::Attach
        } else if self.playable && button(HistoryBar::PLAY) {
            Hit::Replay
        } else if left_cap.hypot(dy) > BUTTON_RADIUS || dx > HistoryBar::STEP + BUTTON_RADIUS {
            Hit::None
        } else if dx.abs() <= BUTTON_RADIUS {
            Hit::Timeline
        } else if dx < 0. && self.at.neighbor(true).is_some() {
            Hit::Older
        } else if dx > 0. && self.at.neighbor(false).is_some() {
            Hit::Newer
        } else {
            Hit::None
        }
    }
}

enum Decision {
    Stay,
    Close,
    Hide,
    CloseAll,
    Page(usize),
    Submit,
    Microphone,
    CancelVoice,
    Browse(View),
    Replay,
}

// Only the question owns these notices. Opening the main editor for an
// audio error would move focus and give the user a different draft.
#[derive(Clone, Copy)]
enum Hint {
    Ready,
    ConfirmSkip,
    Listening,
    Live,
    Paused,
    Full,
    NoSamples,
    Microphone,
    Retained,
    Parked,
    Transcribing,
    TranscriptionFailed,
    CannotInsert,
    PasteFailed,
    WakePaused,
    WakeRetry,
}

impl Hint {
    fn footer(self, line: &mut Line, scale: f32, submit: f32, insert: bool) -> [Label; 2] {
        let (zh, en) = match self {
            Self::Ready => ("Esc  取消", "Esc  Cancel"),
            Self::ConfirmSkip => (
                "需要回答，再按一次跳过",
                "Reply needed. Press again to skip",
            ),
            Self::Listening => ("正在录音，Esc 取消录音", "Recording… Esc to cancel"),
            Self::Live => ("正在实时传音，Esc 取消", "Live audio… Esc to cancel"),
            Self::Paused => ("已暂停，Enter 提交", "Paused. Enter to submit"),
            Self::Full => (
                "已达录音上限，Esc 取消录音",
                "Recording full. Esc to cancel",
            ),
            Self::NoSamples => ("未收到声音，请重新录音", "No audio. Record again"),
            Self::Microphone => (
                "麦克风不可用，请检查设备和权限",
                "Check microphone and permissions",
            ),
            Self::Retained => ("麦克风已断开，录音已保留", "Mic lost. Audio kept"),
            Self::Parked => (
                "已保留录音，可切回语音",
                "Recording kept. Switch back anytime",
            ),
            Self::Transcribing => ("正在转写，Esc 取消转写", "Transcribing… Esc to cancel"),
            Self::TranscriptionFailed => (
                "转写失败，回车重试或切换到文字",
                "Press Enter to retry or switch to text",
            ),
            Self::PasteFailed => ("粘贴未完成，未提交回答", "Paste failed. Reply not sent"),
            Self::CannotInsert => (
                "无法插入转写，请检查光标和长度",
                "Check selection and text length",
            ),
            Self::WakePaused => (
                "语音唤醒已暂停，可手动回答",
                "Voice wake paused. Reply here",
            ),
            Self::WakeRetry => ("未能完成录音，请再说唤醒词", "Try the wake word again"),
        };
        let text = if line.chinese { zh } else { en };
        // Finishing dictation only inserts text at the caret. Reserve the
        // submit label for a gesture that actually sends an answer.
        let button = match (line.chinese, insert) {
            (true, true) => "转写",
            (true, false) => "提交",
            (false, true) => "Insert",
            (false, false) => "Submit",
        };
        let x = match (line.chinese, insert) {
            (true, _) => 361.,
            (_, true) => 356.,
            (_, false) => 351.,
        };
        [
            (
                label(line, scale, text, 12., 224., false),
                32.,
                submit - 12.,
            ),
            (label(line, scale, button, 14., 70., false), x, submit - 12.),
        ]
    }
}

// The desktop surface is disposable. A hidden question retains its draft,
// reply channel and decoded illustration without a native window or frame
// clock. In particular, Wayland cannot hide a mapped window via set_visible.
struct Surface {
    window: Arc<winit::window::Window>,
    canvas: Canvas,
}

// Image paths are read once at delivery. Repainting another page uses
// the very same bounded pixels that went into the session journal.
#[derive(Default)]
struct Contents {
    appearance: crate::render::Appearance,
    photo: Option<Arc<image::RgbaImage>>,
    review: Option<Review>,
    pages: Pages,
    offset: f32,
}

pub struct Window {
    previous: Option<crate::focus::Previous>,
    surface: Option<Surface>,
    gpu: Option<Graphics>,
    photo: Option<Arc<image::RgbaImage>>,
    bottom: f32,
    review: Option<Review>,
    // A skip confirmation belongs to one question. Keep its ordinary
    // recording or dictation hint underneath the temporary warning.
    hint: Hint,
    skip_until: Option<Instant>,
    frame: Frame,
    line: Line,
    page: Document,
    editor: Reply,
    // Scoped to the question window, independent of any editor draft
    // or other card. Hiding or replacing this window cancels delivery.
    paste: Option<crate::clipboard::Pending<()>>,
    selected: usize,
    hovered: Hit,
    pressed: Hit,
    x: f32,
    y: f32,
    grab: f32,
    modifiers: ModifiersState,
    reply: Option<ReplyChannel>,
    // The ID is tied to this one presentation, independent of the
    // pinned conversation and the index of a selected row.
    question: Option<(String, Card)>,
    voice: Voice,
    recorder: audio::Recorder,
    recording: audio::State,
    // A paused voice answer can be set aside while editing text. Only
    // the selected medium goes to the question's single reply channel.
    parked_voice: bool,
    manual_reply: bool,
    pub transcription: Option<u64>,
    blink: Instant,
    copied: Option<(usize, Instant)>,
}

impl Window {
    pub fn waiting(&self) -> bool {
        self.reply.is_some()
    }

    pub fn has_take(&self) -> bool {
        self.recording != audio::State::Off
    }

    fn using_voice(&self) -> bool {
        self.has_take() && !self.parked_voice
    }

    pub(super) fn pause_reply(&mut self) {
        if self.recording == audio::State::Listening
            && self.recorder.set(audio::State::Paused).is_ok()
        {
            self.recording = audio::State::Paused;
            self.editor.input.live_audio = false;
            self.hint(Hint::Paused);
        }
    }

    pub(super) fn select_microphone(&mut self, device: Option<&str>) {
        self.recorder.select(device);
        if self.recording == audio::State::Listening && self.recorder.set(self.recording).is_err() {
            self.microphone_failed();
        }
    }

    fn microphone_failed(&mut self) {
        if self.recording_ready() {
            self.pause_reply();
            self.hint(Hint::Retained);
        } else {
            self.end_recording();
            self.hint(Hint::Microphone);
        }
    }

    fn toggle_answer(&mut self) {
        self.manual_reply();
        self.pause_reply();
        self.parked_voice = !self.parked_voice;
        if self.parked_voice {
            // Default to the editable row so an empty Enter cannot
            // accidentally submit the first choice instead of the take.
            self.selected = self.page.rows.saturating_sub(1);
            self.hint(Hint::Parked);
        } else {
            self.hint(Hint::Paused);
        }
    }

    pub fn recording(&self) -> audio::State {
        self.recording
    }

    pub(super) fn recording_ready(&self) -> bool {
        self.recorder.snapshot().ready
    }

    pub fn supports_voice(&self) -> bool {
        self.voice != Voice::Unavailable && self.transcription.is_none()
    }

    /// A keyword without a turn service and an explicit microphone click
    /// both leave the final submit gesture to the person answering.
    pub fn start_recording(&mut self, controls: &crate::Controls, defer: bool) {
        self.manual_reply();
        // Taking the microphone leaves the default option. An empty,
        // cancelled or failed take is never consent to that option.
        self.selected = self.page.rows.saturating_sub(1);
        self.parked_voice = false;
        self.recorder.configure(controls, false);
        self.recorder.defer |= defer;
        self.editor.input.live_audio = false;
        if self.recorder.set(audio::State::Listening).is_ok() {
            self.recording = audio::State::Listening;
            self.hint(Hint::Listening);
        } else {
            self.microphone_failed();
        }
    }

    /// Keep the answer bound to this window, including when a spoken
    /// question has only just become visible. A timeout leaves it eligible
    /// for the next keyword until the user actually chooses an answer.
    pub fn start_automatic(&mut self, controls: &crate::Controls, take: audio::WakeTake) {
        self.selected = self.page.rows.saturating_sub(1);
        self.parked_voice = false;
        self.recorder = audio::Recorder::from_wake(take, controls.app.microphone.as_deref());
        self.recorder.configure(controls, false);
        self.recording = audio::State::Listening;
        self.hint(Hint::Listening);
    }

    pub fn automatic(&self) -> bool {
        self.recorder.automatic()
    }

    pub fn live_audio(&self) -> bool {
        self.recorder.live_audio()
    }

    pub fn end_automatic(&mut self) {
        if self.automatic() {
            self.end_recording();
            self.hint(Hint::Ready);
        }
    }

    pub fn accepts_voice(&self) -> bool {
        self.visible()
            && self.waiting()
            && !self.manual_reply
            && (!self.has_take() || self.automatic())
            && self.transcription.is_none()
            && self.editor.input.empty()
    }

    // Once the user starts interacting with the answer, keep that choice
    // even if they erase their text or move back to the first option.
    pub fn manual_reply(&mut self) {
        self.clear_skip();
        self.manual_reply = true;
    }

    pub fn answer_voice(&mut self, answer: Answer) {
        self.restore_focus();
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Ok(answer));
        }
    }

    pub fn visible(&self) -> bool {
        self.surface.is_some()
    }

    pub fn confirming_skip(&self) -> bool {
        self.skip_until.is_some_and(|until| Instant::now() < until)
    }

    // Keep the reply channel, selected row and editor intact. Dropping
    // this window would send a cancellation to the model.
    pub fn hide(&mut self) -> Result<()> {
        if !self.visible() {
            return Ok(());
        }
        self.clear_skip();
        self.stop_replay();
        if self.recording == audio::State::Listening {
            self.recorder.set(audio::State::Paused)?;
            self.recording = audio::State::Paused;
            self.hint(Hint::Paused);
        }
        self.unmount();
        Ok(())
    }

    fn unmount(&mut self) {
        self.paste = None;
        self.restore_focus();
        if let Some(surface) = self.surface.take() {
            surface.window.set_visible(false);
            self.gpu = Some(surface.canvas.renderer.gpu.clone());
        }
        self.pressed = Hit::None;
        self.hovered = Hit::None;
        self.x = -1.;
        self.update_lights();
        self.frame.exhibit[1] = 0.;
        self.modifiers = ModifiersState::empty();
        self.editor.input.pending.clear();
    }

    fn update_pages(&mut self, pages: Pages) {
        if self.frame.pages == pages {
            return;
        }
        self.frame.pages = pages;
        self.update_lights();
        let scale = self.frame.scale;
        self.page.header(&mut self.line, scale, pages);
        let last_row = self.page.first + (self.page.rows - 1) as f32 * ROW_STEP;
        self.editor.origin[1] = ((pages.top() + last_row - 13.) * scale).round() as u32;
        self.page.paint(&mut self.line, &mut self.frame);
    }

    /// Another notice can arrive between a pointer press and release.
    /// Never commit a press to a different page or dismiss a notice
    /// that was not yet visible when the user pressed the button.
    fn update_strip(&mut self, pages: Pages) {
        if pages == self.frame.pages {
            return;
        }
        self.frame.pages = pages;
        if matches!(self.pressed, Hit::Page(_) | Hit::CloseAll) {
            self.pressed = Hit::None;
        }
        if self.x >= 0. && self.y < 0. {
            self.set_hover(pages.toolbar_hit(self.x / self.frame.scale, self.y + pages.top()));
        }
        self.surface.as_ref().unwrap().window.request_redraw();
    }

    fn update_lights(&mut self) {
        if !self.frame.appearance.traffic_lights {
            self.frame.lights = None;
            return;
        }
        use crate::render::traffic::{Light, card};
        let light = |hit| match hit {
            Hit::Close => Some(Light::Close),
            Hit::Hide => Some(Light::Minimize),
            _ => None,
        };
        let mut lights = card(self.frame.pages.count > 0);
        lights.hover = light(self.hovered);
        lights.pressed = light(self.pressed);
        self.frame.lights = Some(lights);
    }

    // An incoming page can change the local slot of a hovered notice even
    // if its stack index and the pointer position have both stayed fixed.
    fn set_hover(&mut self, hit: Hit) {
        self.hovered = hit;
        self.frame.exhibit[1] = match hit {
            Hit::Row(i) => 10. + i as f32,
            Hit::Page(i) => self.frame.pages.hover(i),
            Hit::Hide => 2.,
            Hit::CloseAll => 3.,
            Hit::Close => 4.,
            Hit::Mic => 7.,
            Hit::Timeline => 8.,
            Hit::Older => 10.,
            Hit::Newer => 11.,
            Hit::Attach => 12.,
            Hit::Replay => 9.,
            Hit::Submit => 6.,
            _ => 0.,
        };
        self.surface.as_ref().unwrap().window.set_cursor(match hit {
            Hit::Row(i) if i + 1 == self.page.rows => CursorIcon::Text,
            Hit::None => CursorIcon::Default,
            _ => CursorIcon::Pointer,
        });
    }

    fn focus(&mut self) -> Result<()> {
        // A passive notice has no previous window until the user
        // explicitly brings it forward for keyboard navigation.
        if !self.focused() && self.previous.is_none() {
            self.previous = crate::focus::Previous::capture();
        }
        Popup::focus(&self.surface.as_ref().unwrap().window)
    }

    pub fn focused(&self) -> bool {
        self.surface.as_ref().is_some_and(|s| s.window.has_focus())
    }

    fn restore_focus(&mut self) {
        if let (Some(previous), Some(surface)) = (self.previous.take(), &self.surface) {
            previous.restore(&surface.window);
        }
    }

    pub fn can_paste(&self) -> bool {
        self.visible()
            && crate::edit_modifier(self.modifiers)
            && !self.using_voice()
            && self.editor.input.pending.is_empty()
            && self.page.rows > 0
    }

    pub fn begin_paste(&mut self) {
        self.manual_reply();
        self.paste = Some(crate::clipboard::Pending::new(()));
    }

    fn defer_submit(&mut self) -> bool {
        if let Some(pending) = &mut self.paste {
            pending.defer();
            return true;
        }
        false
    }

    /// Insert into Other before resolving the intent. Never release the
    /// originally selected option on failure or after a manual edit.
    fn paste(&mut self, text: Option<&str>) -> bool {
        use crate::clipboard::AfterPaste;
        let Some(pending) = self.paste.take() else {
            return false;
        };
        let after = pending.finish(());
        if self.page.rows == 0 || !self.visible() || !self.waiting() || self.using_voice() {
            return false;
        }
        if after != AfterPaste::Discard
            && text.is_some_and(|text| self.editor.input.insert_plain(text))
        {
            self.selected = self.page.rows - 1;
            self.hint(Hint::Ready);
            self.layout();
            return after == AfterPaste::Submit && self.editor.answer().is_some();
        }
        self.hint(Hint::PasteFailed);
        false
    }

    pub fn id(&self) -> Option<WindowId> {
        self.surface.as_ref().map(|s| s.window.id())
    }

    pub(super) fn review(
        events: &ActiveEventLoop,
        card: &Card,
        photo: Option<image::RgbaImage>,
        review: Review,
        gpu: &Graphics,
        appearance: crate::render::Appearance,
    ) -> Result<Self> {
        let mut view = Self::prepare(
            events,
            card,
            false,
            Voice::Unavailable,
            Some(gpu),
            true,
            Contents {
                review: Some(review),
                appearance,
                photo: photo.map(Arc::new),
                ..Default::default()
            },
        )?;
        view.mount(events, true)?;
        Ok(view)
    }

    fn prepare(
        events: &ActiveEventLoop,
        card: &Card,
        wait: bool,
        voice: Voice,
        gpu: Option<&Graphics>,
        editor_visible: bool,
        contents: Contents,
    ) -> Result<Self> {
        let point = crate::placement::pointer();
        let monitor = monitor_at(events, point).context("missing result display")?;
        let [l, t, r, b] = usable(&monitor);
        let Contents {
            appearance,
            review,
            photo,
            pages,
            offset,
        } = contents;
        let photo_height = photo.as_ref().map_or(0., |p| {
            (398. * p.height() as f32 / p.width() as f32).min(190.)
        });
        let mut scale = (monitor.scale_factor() as f32).min((r - l) as f32 / WIDTH);
        let mut line = Line::new((scale * WIDTH) as u32, scale);
        // A question owns reply gestures, but a retained editor still
        // occupies its normal strip. Keep it out of the glass behind the
        // answer controls. Notices also need room for a later follow-up.
        let bottom = BOTTOM_GAP
            + if editor_visible || !wait {
                GLASS_HEIGHT + SHADOW
            } else {
                0.
            };
        // Size the document with the strip already reserved. Adding the
        // strip after wrapping could put the first row above the monitor
        // on a small display. History has no answer row or submit footer.
        let extra = if review.is_some() {
            HistoryBar::HEIGHT
        } else {
            pages.top()
        };
        let available = (b - t) as f32 / scale - bottom - extra;
        let mut page = Document::new(&mut line, scale, card, wait, photo_height, available);
        if (page.total + extra + bottom) * scale > (b - t) as f32 {
            scale = (b - t) as f32 / (page.total + extra + bottom + 1.);
            page = Document::new(&mut line, scale, card, wait, photo_height, available);
        }
        if review.is_none() {
            page.header(&mut line, scale, pages);
        }
        page.offset = offset.min(page.limit);
        let mut frame = Frame {
            scale,
            pages,
            appearance,
            lights: appearance
                .traffic_lights
                .then(|| crate::render::traffic::card(pages.count > 0)),
            info: [page.first, photo_height],
            exhibit: [-1., 0., 0., 0.],
            gesture: [
                page.rows as f32,
                page.submit,
                f32::from(voice != Voice::Unavailable),
                0.,
            ],
            ..Default::default()
        };
        page.caption(&mut line, &frame);
        if let Some(review) = &review {
            page.review_toolbar(&mut line, &mut frame, review);
        }
        page.paint(&mut line, &mut frame);
        let mut editor = Reply::new(&mut line, scale);
        let last_row = page.first + (page.rows.saturating_sub(1) as f32) * ROW_STEP;
        editor.origin[1] = ((frame.card_top() + last_row - 13.) * scale).round() as u32;
        Ok(Self {
            previous: None,
            surface: None,
            gpu: gpu.cloned(),
            photo,
            bottom,
            review,
            hint: Hint::Ready,
            skip_until: None,
            frame,
            line,
            page,
            editor,
            paste: None,
            selected: 0,
            hovered: Hit::None,
            pressed: Hit::None,
            x: -1.,
            y: 0.,
            grab: 0.,
            modifiers: ModifiersState::empty(),
            reply: None,
            question: None,
            voice,
            recorder: audio::Recorder::default(),
            recording: audio::State::Off,
            parked_voice: false,
            manual_reply: false,
            transcription: None,
            blink: Instant::now(),
            copied: None,
        })
    }

    fn mount(&mut self, events: &ActiveEventLoop, active: bool) -> Result<()> {
        let monitor =
            monitor_at(events, crate::placement::pointer()).context("missing result display")?;
        let [l, t, r, b] = usable(&monitor);
        let wait = self.page.rows > 0;
        let size = PhysicalSize::new(self.line.width, self.line.height);
        let origin = PhysicalPosition::new(
            l + ((r - l - size.width as i32) / 2).max(0),
            (b - size.height as i32 - (self.bottom * self.frame.scale).round() as i32).max(t),
        );
        let window = Popup::window(events, origin, size, active, false)?;
        window.set_title("CyberHand show");
        let bg = Backdrop::behind(&window, self.frame.scale);
        self.frame.blend = Default::default();
        let mut canvas = pollster::block_on(Canvas::new(
            window.clone(),
            &self.line,
            &bg,
            &mut self.frame,
            self.gpu.as_ref(),
        ))?;
        if let Some(photo) = &self.photo {
            canvas.renderer = canvas
                .renderer
                .detail(size, &self.line.mask, Some(photo), None);
        }
        self.gpu = None;
        self.previous = active.then(crate::focus::Previous::capture).flatten();
        self.surface = Some(Surface {
            window: window.clone(),
            canvas,
        });
        if wait {
            self.layout();
        }
        let surface = self.surface.as_mut().unwrap();
        if let Err(error) = surface.canvas.draw(&self.frame) {
            self.surface = None;
            return Err(error);
        }
        window.set_ime_allowed(wait);
        Ok(())
    }

    fn other(&self) -> bool {
        self.selected + 1 == self.page.rows
    }

    pub(super) fn reviewing(&self) -> bool {
        self.review.is_some()
    }

    // Only use at the gesture or page transition, not during rendering.
    // X11 grabs can temporarily clear winit's cached focus flag while
    // Alt+D is still held. A new card must inherit the actual focus owner.
    fn owns_shortcut(&self) -> bool {
        self.visible()
            && self
                .surface
                .as_ref()
                .is_some_and(|s| crate::focus::owns_shortcut(&s.window))
    }

    pub(super) fn focused_position(&self) -> Option<&Position> {
        self.position().filter(|_| self.owns_shortcut())
    }

    pub(super) fn position(&self) -> Option<&Position> {
        self.review.as_ref().map(|review| &review.at)
    }

    fn navigate(&self, older: bool) -> Decision {
        if !self.reviewing() {
            return self
                .frame
                .pages
                .neighbor(older)
                .map_or(Decision::Stay, Decision::Page);
        }
        self.position()
            .and_then(|at| at.neighbor(older))
            .map_or(Decision::Stay, |at| Decision::Browse(View::At(at)))
    }

    pub(super) fn playing(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.player.is_some())
    }

    fn refresh_replay(&mut self) {
        if let Some(review) = &self.review {
            // Reuse the surface and scroll position through playback
            // changes. Remapping glass here would also recapture the
            // desktop and disturb keyboard focus on every toggle.
            self.page
                .review_toolbar(&mut self.line, &mut self.frame, review);
            self.repaint_body();
        }
    }

    pub(super) fn stop_replay(&mut self) {
        if self.playing() {
            self.review.as_mut().unwrap().player = None;
            self.refresh_replay();
        }
    }

    fn layout(&mut self) {
        if let Some(pending) = &mut self.paste {
            pending.edited();
        }
        let Some(surface) = &mut self.surface else {
            return;
        };
        let ink = self.editor.layout(&mut self.line, &mut self.frame);
        surface
            .canvas
            .renderer
            .update_ink(self.editor.origin, ink.width, ink.height, &ink.mask);
        surface.window.set_ime_cursor_area(
            PhysicalPosition::new(
                self.frame.caret.round() as i32,
                self.editor.origin[1] as i32,
            ),
            PhysicalSize::new(1, ink.height),
        );
        surface.window.request_redraw();
        self.frame.hover = (self.selected + 1) as f32;
        self.frame.action = if self.transcription.is_none()
            && (self.using_voice() || !self.other() || self.editor.answer().is_some())
        {
            Action::Send
        } else {
            Action::Disabled
        };
        self.frame.gesture[2] = if self.using_voice() || self.transcription.is_some() {
            2.
        } else {
            f32::from(self.voice != Voice::Unavailable)
        };
        self.blink = Instant::now();
        self.frame.blink = f32::from(self.other());
    }

    fn hint(&mut self, hint: Hint) {
        self.hint = hint;
        self.skip_until = None;
        self.footer(hint);
    }

    fn clear_skip(&mut self) {
        if self.skip_until.take().is_some() {
            self.footer(self.hint);
        }
    }

    fn footer(&mut self, hint: Hint) {
        let insert = self.using_voice() && self.voice == Voice::Dictation;
        self.page.footer =
            Some(hint.footer(&mut self.line, self.frame.scale, self.page.submit, insert));
        self.repaint_body();
    }

    pub fn wake_problem(&mut self, paused: bool) {
        self.hint(if paused {
            Hint::WakePaused
        } else {
            Hint::WakeRetry
        });
    }

    pub fn dictating(&mut self, id: u64) {
        self.transcription = Some(id);
        self.hint(Hint::Transcribing);
    }

    fn end_recording(&mut self) {
        self.recording = audio::State::Off;
        self.parked_voice = false;
        self.editor.input.live_audio = false;
        self.editor.input.interim(String::new());
        self.recorder.discard();
    }

    // A hidden editor has no frame clock. Only a focused free-text answer
    // needs a short periodic wakeup to blink its caret.
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.visible() {
            return None;
        }
        if self.skip_until.is_some_and(|expiry| now >= expiry) {
            self.clear_skip();
        }
        if let Some((i, deadline)) = self.copied
            && deadline <= now
        {
            self.copied = None;
            self.copy_label(i, None);
        }
        let reset = self
            .copied
            .map(|(_, deadline)| deadline)
            .into_iter()
            .chain(self.skip_until)
            .min();
        if self.recording == audio::State::Listening {
            let live = self.recorder.live_audio();
            if self.editor.input.live_audio != live {
                self.editor.input.live_audio = live;
                self.hint(if live { Hint::Live } else { Hint::Listening });
            }
            if let Some(text) = self.recorder.live.as_mut().and_then(|s| s.partial()) {
                self.editor.input.interim(text);
                self.selected = self.page.rows - 1;
                self.layout();
            }
            let status = self.recorder.snapshot();
            if status.failed {
                self.microphone_failed();
            } else if status.full {
                self.recording = audio::State::Paused;
                self.recorder.set(self.recording).ok();
                self.hint(Hint::Full);
            } else {
                return Some(now + Duration::from_millis(100));
            }
        }
        if self.page.rows == 0 || !self.other() || !self.focused() {
            return reset;
        }
        if now >= self.blink {
            self.frame.blink = 1. - self.frame.blink;
            self.surface.as_ref().unwrap().window.request_redraw();
            self.blink = now + Duration::from_millis(530);
        }
        Some(reset.map_or(self.blink, |d| d.min(self.blink)))
    }

    fn copy_label(&mut self, index: usize, success: Option<bool>) {
        let text = match (self.line.chinese, success) {
            (true, None) => "复制路径",
            (false, None) => "Copy path",
            (true, Some(true)) => "已复制",
            (false, Some(true)) => "Copied",
            (true, Some(false)) => "复制失败",
            (false, Some(false)) => "Copy failed",
        };
        let labels = if self.page.pinned_files {
            &mut self.page.fixed
        } else {
            &mut self.page.body
        };
        // Both layouts end in (file name, action) pairs. Counting back
        // avoids depending on how many text or table rows preceded them.
        // Toolbar captions live separately so feedback stays on this file.
        let action = labels.len() - 2 * (self.page.files.len() - index) + 1;
        labels[action].0 = label(&mut self.line, self.frame.scale, text, 12., 98., false);
        self.repaint_body();
    }

    fn copy_file(&mut self, index: usize, clipboard: &crate::clipboard::Clipboard) {
        if let Some((prev, _)) = self.copied.take() {
            self.copy_label(prev, None);
        }
        let ok = self.page.files[index].to_str().is_some_and(|text| {
            clipboard
                .copy(&self.surface.as_ref().unwrap().window, text)
                .is_ok()
        });
        self.copy_label(index, Some(ok));
        self.copied = Some((index, Instant::now() + Duration::from_secs(2)));
    }

    fn drag_scrollbar(&mut self) {
        let thumb = self.page.thumb();
        let y = self.y - self.grab - self.page.start - thumb * 0.5;
        let pos = self.page.limit * y / (self.page.height - thumb);
        self.scroll(pos - self.page.offset);
    }

    fn scroll(&mut self, delta: f32) {
        let next = (self.page.offset + delta).clamp(0., self.page.limit);
        if self.page.offset == next {
            return;
        }
        self.page.offset = next;
        // Scrolling can move another path under a stationary pointer.
        // Require a new hit test before accepting any file click.
        if self.pressed != Hit::Scroll {
            self.pressed = Hit::None;
        }
        if !self.page.pinned_files && matches!(self.hovered, Hit::File(_)) {
            self.hovered = Hit::None;
        }
        self.repaint_body();
    }

    fn repaint_body(&mut self) {
        self.page.paint(&mut self.line, &mut self.frame);
        let Some(surface) = &mut self.surface else {
            return;
        };
        surface.canvas.renderer.update_text(&self.line);
        surface.window.request_redraw();
        if self.page.rows > 0 {
            self.layout();
        }
    }

    fn event(
        &mut self,
        event: WindowEvent,
        clipboard: &crate::clipboard::Clipboard,
    ) -> Result<Decision> {
        if matches!(event, WindowEvent::RedrawRequested) {
            self.update_lights();
        }
        let Some(surface) = &self.surface else {
            return Ok(Decision::Stay);
        };
        match event {
            WindowEvent::RedrawRequested => {
                self.surface.as_mut().unwrap().canvas.draw(&self.frame)?
            }
            WindowEvent::CloseRequested => return Ok(Decision::Close),
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                self.pressed = Hit::None;
                self.frame.blink = 0.;
                surface.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.x = position.x as f32;
                let pages = self.frame.pages;
                let y = position.y as f32 / self.frame.scale;
                // Preserve the window position for the floating strip.
                // A negative body y still matters during a scrollbar drag
                // that leaves the card and crosses the gap above it.
                self.y = y - self.frame.card_top();
                if self.pressed == Hit::Scroll {
                    self.drag_scrollbar();
                    return Ok(Decision::Stay);
                }
                let x = self.x / self.frame.scale;
                let hit = if self.y < 0. {
                    match &self.review {
                        Some(review) => review.hit(x, y),
                        None => pages.toolbar_hit(x, y),
                    }
                } else if let Some(button) = pages.caption_hit(x, self.y, self.frame.lights) {
                    button
                } else {
                    self.page.hit([x, self.y], self.voice != Voice::Unavailable)
                };
                if self.hovered != hit {
                    surface.window.request_redraw();
                    self.set_hover(hit);
                }
                if self.pressed == Hit::Row(self.selected) && self.other() {
                    self.editor.place(self.x, true);
                    self.layout();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                // A negative body y still refers to the floating toolbar.
                // Invalidate x instead so remote style or page changes
                // cannot resurrect a hover after leaving the window.
                self.x = -1.;
                self.hovered = Hit::None;
                self.pressed = Hit::None;
                self.frame.exhibit[1] = 0.;
                surface.window.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => self.scroll(match delta {
                MouseScrollDelta::LineDelta(_, dy) => -dy * 36.,
                MouseScrollDelta::PixelDelta(p) => -p.y as f32 / self.frame.scale,
            }),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state.is_pressed() {
                    // Notifications arrive without taking focus. Clicking
                    // the document lets the reader page with the keyboard.
                    if self.frame.lights.is_some() && matches!(self.hovered, Hit::Close | Hit::Hide)
                    {
                        surface.window.request_redraw();
                    }
                    if self.frame.pages.count > 0 && !self.waiting() && self.hovered == Hit::None {
                        self.focus()?;
                    }
                    self.pressed = self.hovered;
                    if self.pressed == Hit::Scroll {
                        // Grab the thumb at the original contact, or jump
                        // directly to a point on the track.
                        self.grab = self.y - self.frame.exhibit[2];
                        if self.grab.abs() > self.frame.gesture[3] {
                            self.grab = 0.;
                            self.drag_scrollbar();
                        }
                    }
                    if matches!(self.hovered, Hit::Row(_) | Hit::Close)
                        || (matches!(self.hovered, Hit::Mic | Hit::Submit) && !self.automatic())
                    {
                        self.manual_reply();
                    }
                    if let Hit::Row(i) = self.hovered
                        && !self.using_voice()
                    {
                        self.selected = i;
                        if self.other() {
                            self.editor.place(self.x, self.modifiers.shift_key());
                        }
                        self.layout();
                    }
                } else if std::mem::take(&mut self.pressed) == self.hovered {
                    match self.hovered {
                        Hit::Submit
                            if self.frame.action == Action::Send || self.paste.is_some() =>
                        {
                            return Ok(Decision::Submit);
                        }
                        Hit::File(i) => self.copy_file(i, clipboard),
                        Hit::Mic if self.transcription.is_some() => {
                            return Ok(Decision::CancelVoice);
                        }
                        Hit::Mic => return Ok(Decision::Microphone),
                        Hit::Close => return Ok(Decision::Close),
                        Hit::Hide => return Ok(Decision::Hide),
                        Hit::CloseAll => return Ok(Decision::CloseAll),
                        Hit::Page(index) => return Ok(Decision::Page(index)),
                        Hit::Replay => return Ok(Decision::Replay),
                        Hit::Timeline => {
                            return Ok(Decision::Browse(self.position().unwrap().timeline()));
                        }
                        Hit::Attach => {
                            return Ok(Decision::Browse(self.position().unwrap().attachment()));
                        }
                        Hit::Older => return Ok(self.navigate(true)),
                        Hit::Newer => return Ok(self.navigate(false)),
                        _ => {}
                    }
                }
            }
            WindowEvent::Ime(event) if self.page.rows > 0 && !self.using_voice() => {
                if self.editor.input.ime(event) {
                    self.manual_reply();
                    self.selected = self.page.rows - 1;
                    self.layout();
                }
            }
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state.is_pressed() && self.editor.input.pending.is_empty() => {
                match key.logical_key.as_ref() {
                    // Plain arrows remain caret movement in a nonempty
                    // reply. Alt+arrows can still consult the other pages.
                    Key::Named(n @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
                        if (self.modifiers.is_empty() && self.reviewing())
                            || (self.frame.pages.count > 1
                                && (self.modifiers == ModifiersState::ALT
                                    || (self.modifiers.is_empty()
                                        && (!self.other() || self.editor.input.empty())))) =>
                    {
                        return Ok(self.navigate(n == NamedKey::ArrowLeft));
                    }
                    Key::Named(NamedKey::Escape | NamedKey::Backspace | NamedKey::ArrowUp)
                    | Key::Character("t" | "T")
                        if !key.repeat && self.modifiers.is_empty() && self.reviewing() =>
                    {
                        return Ok(Decision::Browse(self.position().unwrap().timeline()));
                    }
                    Key::Named(NamedKey::Space | NamedKey::Enter)
                        if !key.repeat && self.review.as_ref().is_some_and(|r| r.playable) =>
                    {
                        return Ok(Decision::Replay);
                    }
                    Key::Named(NamedKey::Escape) if !key.repeat => {
                        return Ok(if self.has_take() || self.transcription.is_some() {
                            Decision::CancelVoice
                        } else {
                            Decision::Close
                        });
                    }
                    Key::Named(NamedKey::PageDown) => self.scroll(self.page.height),
                    Key::Named(NamedKey::PageUp) => self.scroll(-self.page.height),
                    // First press copies the first path. Subsequent presses
                    // within the feedback interval cycle through the files.
                    Key::Character("c" | "C")
                        if crate::edit_modifier(self.modifiers)
                            && self.modifiers.shift_key()
                            && !key.repeat
                            && !self.page.files.is_empty() =>
                    {
                        let index = self
                            .copied
                            .map_or(0, |(i, _)| (i + 1) % self.page.files.len());
                        self.copy_file(index, clipboard);
                    }
                    _ if self.page.rows == 0 => {}
                    Key::Named(NamedKey::Enter)
                        if !key.repeat
                            && (self.frame.action == Action::Send || self.paste.is_some()) =>
                    {
                        return Ok(Decision::Submit);
                    }
                    Key::Named(NamedKey::Enter | NamedKey::Escape) => {}
                    _ if self.using_voice() => {}
                    Key::Character("c" | "C" | "x" | "X")
                        if crate::edit_modifier(self.modifiers) =>
                    {
                        let cut = matches!(key.logical_key.as_ref(), Key::Character("x" | "X"));
                        if !key.repeat
                            && self.other()
                            && self
                                .editor
                                .input
                                .copy_selection(clipboard, &surface.window, cut)
                        {
                            self.manual_reply();
                            self.layout();
                        }
                    }
                    Key::Named(n @ (NamedKey::ArrowUp | NamedKey::ArrowDown | NamedKey::Tab)) => {
                        self.manual_reply();
                        let back = n == NamedKey::ArrowUp
                            || (n == NamedKey::Tab && self.modifiers.shift_key());
                        self.selected = (self.selected + if back { self.page.rows - 1 } else { 1 })
                            % self.page.rows;
                        self.layout();
                    }
                    _ if self.editor.input.edit_key(&key, self.modifiers) => {
                        self.manual_reply();
                        self.selected = self.page.rows - 1;
                        self.layout();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(Decision::Stay)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.restore_focus();
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Ok(Answer::Cancelled));
        }
    }
}

impl Window {
    pub fn transcript(&mut self, id: u64, result: Result<String>) -> bool {
        if self.transcription != Some(id) {
            return false;
        }
        self.transcription = None;
        self.editor.input.interim(String::new());
        let hint = match result {
            Ok(text) if self.editor.input.insert_plain(&text) => {
                self.end_recording();
                self.selected = self.page.rows - 1;
                Hint::Ready
            }
            Ok(_) => Hint::CannotInsert,
            Err(_) => Hint::TranscriptionFailed,
        };
        self.hint(hint);
        true
    }
}

impl App {
    pub(super) fn style_deliveries(&mut self, style: crate::render::Appearance) {
        // Both can exist while a question is behind an older notice.
        // Rebuild the hidden title mask too, before the next mount.
        for view in [self.delivery.as_mut(), self.shows.window.as_deref_mut()]
            .into_iter()
            .flatten()
        {
            let moved = view.frame.appearance.traffic_lights != style.traffic_lights;
            view.frame.appearance = style;
            if moved {
                if matches!(view.pressed, Hit::Close | Hit::Hide) {
                    view.pressed = Hit::None;
                }
                if view.surface.is_some() && view.x >= 0. && view.y >= 0. {
                    let x = view.x / view.frame.scale;
                    let lights = style
                        .traffic_lights
                        .then(|| crate::render::traffic::card(view.frame.pages.count > 0));
                    let hit = view
                        .frame
                        .pages
                        .caption_hit(x, view.y, lights)
                        .unwrap_or_else(|| {
                            view.page.hit([x, view.y], view.voice != Voice::Unavailable)
                        });
                    view.set_hover(hit);
                }
                view.update_lights();
                view.page.caption(&mut view.line, &view.frame);
                view.repaint_body();
            } else if let Some(surface) = &view.surface {
                surface.window.request_redraw();
            }
        }
    }

    // A keyboard can deliver its first chord as soon as the window maps,
    // before the next event-loop sleep. Register contextual shortcuts
    // after drawing the hidden surface but before it can receive text.
    fn map_delivery(&mut self, activate: bool) -> Result<()> {
        self.sync_shortcuts();
        let view = self.result_window_mut().unwrap();
        crate::focus::present(&view.surface.as_ref().unwrap().window)?;
        if activate {
            view.focus()?;
        }
        Ok(())
    }

    pub(super) fn install_delivery(&mut self, view: Window, activate: bool) -> Result<()> {
        self.delivery = Some(view);
        if let Err(error) = self.map_delivery(activate) {
            self.delivery = None;
            self.sync_shortcuts();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn focus_delivery(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if self.delivery.as_ref().is_some_and(Window::waiting) {
            return self.open_page(events, self.show_pages().count - 1, true);
        }
        let view = self.delivery.as_mut().unwrap();
        if view.visible() {
            return view.focus();
        }
        view.mount(events, true)?;
        self.map_delivery(true)
    }

    pub(super) fn replaying(&self) -> bool {
        self.delivery.as_ref().is_some_and(Window::playing)
    }

    pub(super) fn toggle_replay(&mut self) -> Result<()> {
        let busy = self.input().device_state() != audio::State::Off
            || self.engine.duplex().is_some()
            || self.engine.dictation.is_some()
            || self.engine.playback.is_some();
        let Some(view) = &mut self.delivery else {
            return Ok(());
        };
        let Some(review) = &mut view.review else {
            return Ok(());
        };
        if review.player.take().is_none() {
            anyhow::ensure!(!busy && review.playable, "playback unavailable");
            let proxy = self.engine.proxy.clone().context("missing event loop")?;
            self.listener = None;
            review.player = Some(Player::start(proxy, &review.at)?);
        }
        review.failed = false;
        view.refresh_replay();
        Ok(())
    }

    pub(super) fn replayed(&mut self, token: Arc<std::sync::atomic::AtomicBool>, success: bool) {
        if let Some(view) = &mut self.delivery
            && let Some(review) = &mut view.review
            && review
                .player
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(&p.0, &token))
        {
            // Completion of a superseded player must not stop the next clip.
            review.player = None;
            review.failed = !success;
            view.refresh_replay();
        }
    }

    /// Closing a notice acknowledges it immediately. Only two deliberate
    /// gestures on the same visible question can discard a pending answer.
    pub(super) fn dismiss(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if self.shows.window.is_some() {
            return self.close_notice(events);
        }
        if self.delivery.as_ref().is_some_and(|v| v.automatic()) {
            self.cancel_spoken_turn();
        }
        if let Some(view) = self.delivery.as_mut().filter(|v| v.visible()) {
            if view.waiting() && !view.confirming_skip() {
                view.focus()?;
                view.manual_reply();
                view.skip_until = Some(Instant::now() + Duration::from_secs(3));
                view.footer(Hint::ConfirmSkip);
                return Ok(());
            }
            return self.delivery_decision(Decision::Close);
        }
        if let Some(preview) = &mut self.preview
            && preview.showcase.take().is_some()
        {
            preview.focus();
            preview.ime_location();
            preview.window.request_redraw();
        }
        Ok(())
    }

    pub(super) fn pending_question(&self) -> bool {
        self.delivery.as_ref().is_some_and(Window::waiting)
            || self
                .engine
                .playback
                .as_ref()
                .is_some_and(|job| job.question.is_some())
    }

    /// Only an explicit query returns presentation text. Paths and draft
    /// answers stay local, including while dictation is in progress.
    pub(super) fn question_details(&self) -> Option<serde_json::Value> {
        if let Some((id, card)) = self.delivery.as_ref().and_then(|v| v.question.as_ref()) {
            return Some(serde_json::json!({
                "status":"ok", "id":id, "title":card.title, "text":card.text,
                "options":card.options, "table":card.table,
                "files":card.files.len(), "image":card.image.is_some()
            }));
        }
        let job = self.engine.playback.as_ref()?;
        let (text, _) = job.question.as_ref()?;
        Some(serde_json::json!({"status":"ok", "id":job.question_id, "text":text, "options":[]}))
    }

    pub(super) fn respond_to_question(
        &mut self,
        id: &str,
        text: Option<String>,
        choice: Option<usize>,
        cancel: bool,
    ) -> Result<(), &'static str> {
        let answer = match (text, choice, cancel) {
            (Some(text), None, false) if !text.trim().is_empty() && text.len() <= 16384 => {
                Answer::Text(text)
            }
            (None, Some(n), false) if n > 0 => Answer::Choice(n - 1),
            (None, None, true) => Answer::Cancelled,
            _ => return Err("invalid_answer"),
        };
        if let Some(view) = self.delivery.as_mut().filter(|v| v.waiting()) {
            let Some((current, card)) = view.question.as_ref() else {
                return Err("no_question");
            };
            if current != id {
                return Err("stale_question");
            }
            if matches!(answer, Answer::Choice(i) if i >= card.options.len()) {
                return Err("invalid_answer");
            }
            if view.has_take()
                || view.transcription.is_some()
                || view.paste.is_some()
                || !view.editor.input.empty()
            {
                return Err("busy");
            }
            view.restore_focus();
            let channel = view.reply.take().ok_or("no_question")?;
            self.engine.playback = None;
            self.delivery_decision(Decision::Close)
                .map_err(|_| "window_unavailable")?;
            channel.send(Ok(answer)).map_err(|_| "stale_question")
        } else {
            let job = self
                .engine
                .playback
                .as_mut()
                .filter(|j| j.question.is_some())
                .ok_or("no_question")?;
            if id != job.question_id {
                return Err("stale_question");
            }
            if matches!(answer, Answer::Choice(_)) {
                return Err("invalid_answer");
            }
            let (_, channel) = job.question.take().ok_or("no_question")?;
            self.engine.playback = None;
            channel.send(Ok(answer)).map_err(|_| "stale_question")
        }
    }

    /// An interrupted script can lose a question or narration while the
    /// main request continues. Check the reply channel so a delayed event
    /// never dismisses a new question or an already delivered notice.
    pub(super) fn cancel_presentation(&mut self) -> Result<()> {
        if self
            .delivery
            .as_ref()
            .and_then(|v| v.reply.as_ref())
            .is_some_and(|r| r.is_closed())
        {
            return self.delivery_decision(Decision::Close);
        }
        if self.engine.playback.as_ref().is_some_and(|job| {
            job.question.as_ref().is_some_and(|(_, r)| r.is_closed())
                || job.receipt.as_ref().is_some_and(|(r, _)| r.is_closed())
        }) {
            self.engine.playback = None;
            self.sync_tray();
        }
        Ok(())
    }

    fn pause_editor_for_answer(&mut self) {
        self.editor_was_recording = false;
        if let Some(editor) = &mut self.preview
            && editor.input.recording() == audio::State::Listening
        {
            // Converting an automatic wake take to a paused manual one
            // transfers its PCM before retiring the detector. No late
            // endpoint decision may submit the answer as guidance.
            editor.input.pause_recording();
            editor.refresh_state();
            self.cancel_spoken_turn();
        }
    }

    pub fn present(&mut self, events: &ActiveEventLoop, presentation: Presentation) -> Result<()> {
        self.present_with_id(events, presentation, None)
    }

    pub(super) fn present_with_id(
        &mut self,
        events: &ActiveEventLoop,
        presentation: Presentation,
        question_id: Option<String>,
    ) -> Result<()> {
        let Presentation {
            mut card,
            preview,
            speech,
            wait_for_reply,
            reply,
            history,
        } = presentation;
        let shown = card.is_some();
        let narrated = speech.is_some();
        // Audio-only questions return as soon as playback is armed.
        // Pause first, before output can be captured by the editor.
        if wait_for_reply && question_id.is_none() {
            self.pause_editor_for_answer();
        }
        self.engine.playback = None;
        // The recording may have started after the model issued speak.
        // Check before starting synthesis, not just on the next UI tick.
        // A paired card can still be displayed and archived on its own.
        let suppress = narrated && self.capturing_speech();
        if suppress && card.is_none() && !wait_for_reply {
            let _ = reply.send(Err(anyhow!(
                "Recording in progress. Use show to display the message."
            )));
            return Ok(());
        }
        if suppress && wait_for_reply && card.is_none() {
            card = Some(Card {
                text: speech.clone().unwrap(),
                ..Default::default()
            });
        }
        if let Some(text) = speech.filter(|_| !suppress) {
            let started = self
                .engine
                .speak(&self.controls, text.clone(), history.clone());
            if card.is_none() {
                if let Some(job) = &mut self.engine.playback {
                    if wait_for_reply {
                        job.question = Some((text, reply));
                    } else {
                        job.receipt = Some((reply, false));
                    }
                    self.sync_tray();
                    return Ok(());
                }
                if !wait_for_reply {
                    let _ = reply.send(Err(anyhow!(
                        "Speech could not start. Use show to display the message."
                    )));
                    return Ok(());
                }
                // A failed device or thread startup must leave the user
                // with the same question and the original reply channel.
                card = Some(Card {
                    text,
                    ..Default::default()
                });
            }
            if started.is_err() {
                eprintln!("Narration unavailable, displaying the card");
            }
        }
        let Some(card) = card else {
            let _ = reply.send(Err(anyhow!("empty presentation")));
            return Ok(());
        };
        // Narration alone has no surface. Do not dismiss an unfinished
        // selection or history document just to play a sound.
        if wait_for_reply {
            self.end_snip(false, None);
            if self.delivery.as_ref().is_some_and(Window::reviewing) {
                self.delivery = None;
            }
        }
        // The request worker already decoded the exact authorized file.
        // Moving these bounded pixels onto the GPU must not consult the
        // filesystem, even when a cloud mount has stopped responding.
        let photo = card
            .image
            .as_ref()
            .map(|_| {
                preview
                    .and_then(|p| image::RgbaImage::from_raw(p.width, p.height, p.rgba))
                    .map(Arc::new)
                    .context("Image preview unavailable. Retry or attach it in files.")
            })
            .transpose();
        match photo.and_then(|photo| {
            self.add_show(events, &card, photo.clone(), wait_for_reply)?;
            Ok(photo)
        }) {
            Ok(photo) => {
                // Persist the exact bounded preview on the card. Reopening
                // history never follows a file path which may have changed.
                if shown && let Some(history) = history {
                    let mut archived = card.clone();
                    let text = std::mem::take(&mut archived.text);
                    let mut details = serde_json::json!({"kind":"show","card":archived});
                    let mut payload = Vec::new();
                    if let Some(photo) = &photo {
                        details["rgba"] = serde_json::json!(photo.dimensions());
                        payload.clone_from(photo.as_raw());
                    }
                    let _ = history.try_send(PresentationUpdate::Ready(Presented {
                        text,
                        details,
                        payload,
                    }));
                }
                if wait_for_reply {
                    let view = self.delivery.as_mut().unwrap();
                    view.reply = Some(reply);
                    view.question = Some((
                        question_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        card,
                    ));
                } else if let Some(job) = &mut self.engine.playback {
                    job.receipt = Some((reply, true));
                } else if narrated {
                    // Speech can fail to start before a playback job
                    // exists. The visible card still counts as delivered.
                    let _ = reply.send(Ok(Answer::ShownWithoutSpeech));
                } else {
                    let _ = reply.send(Ok(Answer::Delivered));
                }
                self.sync_tray();
            }
            Err(error) => {
                self.engine.playback = None;
                let _ = reply.send(Err(error));
                self.sync_tray();
            }
        }
        Ok(())
    }

    pub fn paste_reply(&mut self, text: Option<&str>) -> Result<()> {
        if self.delivery.as_mut().is_some_and(|view| view.paste(text)) {
            self.delivery_decision(Decision::Submit)?;
        }
        Ok(())
    }

    pub fn delivery_event(&mut self, events: &ActiveEventLoop, event: WindowEvent) -> Result<()> {
        let view = self
            .shows
            .window
            .as_deref_mut()
            .or(self.delivery.as_mut())
            .unwrap();
        match view.event(event, &self.clipboard)? {
            Decision::Browse(target) => {
                view.stop_replay();
                self.browse(events, target, false, None);
                Ok(())
            }
            Decision::Hide => self.hide_shows(),
            Decision::CloseAll => self.dismiss_all(events),
            Decision::Page(index) => self.open_page(events, index, true),
            Decision::Close if self.shows.window.is_some() => self.close_notice(events),
            Decision::Stay => Ok(()),
            decision => self.delivery_decision(decision),
        }
    }

    // A focused editor and an answer can coexist. The caller has already
    // checked which take is active before routing a gesture to the card.
    pub fn answer_shortcut(
        &mut self,
        events: &ActiveEventLoop,
        key: crate::Shortcut,
    ) -> Result<()> {
        use crate::Shortcut;
        use audio::State;
        if matches!(key, Shortcut::Retake | Shortcut::Resume)
            && self
                .delivery
                .as_ref()
                .is_some_and(|v| v.waiting() && v.has_take() && !v.visible())
        {
            self.focus_delivery(events)?;
        }
        if matches!(key, Shortcut::Resume | Shortcut::Retake) {
            self.pause_editor_for_answer();
        }
        let voice = self.input().native();
        let Some(view) = self.delivery.as_mut().filter(|v| v.waiting()) else {
            return Ok(());
        };
        if key == Shortcut::Wake && view.defer_submit() {
            return Ok(());
        }
        if !view.visible() || !view.supports_voice() {
            return self.focus_delivery(events);
        }
        match key {
            Shortcut::Wake if view.using_voice() => self.delivery_decision(Decision::Submit),
            Shortcut::Wake if view.parked_voice => view.focus(),
            Shortcut::Wake if !voice => view.focus(),
            Shortcut::ToggleInput if view.has_take() => {
                view.toggle_answer();
                Ok(())
            }
            Shortcut::VoiceOnce | Shortcut::ToggleInput | Shortcut::Wake if !view.has_take() => {
                view.focus()?;
                self.delivery_decision(Decision::Microphone)
            }
            Shortcut::Pause if view.recording == State::Listening => {
                view.manual_reply();
                view.pause_reply();
                Ok(())
            }
            Shortcut::Resume if view.recording == State::Paused => {
                view.start_recording(&self.controls, self.engine.sharing_desktop());
                Ok(())
            }
            Shortcut::Retake if view.has_take() => {
                view.end_recording();
                view.start_recording(&self.controls, self.engine.sharing_desktop());
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn delivery_decision(&mut self, decision: Decision) -> Result<()> {
        if matches!(decision, Decision::Microphone) {
            self.pause_editor_for_answer();
        }
        let view = self.delivery.as_mut().unwrap();
        match decision {
            Decision::Browse(_) | Decision::Page(_) | Decision::Hide | Decision::CloseAll => {
                unreachable!("handled by the result window")
            }
            Decision::Replay => {
                if self.toggle_replay().is_err()
                    && let Some(view) = &mut self.delivery
                    && let Some(review) = &mut view.review
                {
                    review.failed = true;
                    view.refresh_replay();
                }
                return Ok(());
            }
            Decision::Stay => return Ok(()),
            Decision::CancelVoice => {
                if view.transcription.take().is_some() {
                    self.engine.dictation = None;
                }
                view.end_recording();
                view.hint(Hint::Ready);
                return Ok(());
            }
            Decision::Close => {
                if view.waiting() {
                    self.engine.playback = None;
                }
                if view.transcription.is_some() {
                    self.engine.dictation = None;
                }
            }
            Decision::Microphone if view.parked_voice => {
                view.toggle_answer();
                return Ok(());
            }
            Decision::Microphone if !view.has_take() => {
                if self.engine.dictation.is_none() {
                    self.engine.playback = None;
                    view.start_recording(&self.controls, self.engine.sharing_desktop());
                }
                return Ok(());
            }
            Decision::Microphone | Decision::Submit if view.using_voice() => {
                if view.transcription.is_some() {
                    return Ok(());
                }
                view.manual_reply();
                if view.voice == Voice::Dictation {
                    let Ok(take) = view.recorder.export() else {
                        view.hint(Hint::NoSamples);
                        return Ok(());
                    };
                    view.recording = audio::State::Paused;
                    if let Ok(id) =
                        self.engine
                            .transcribe(&self.controls, take, view.recorder.live.take())
                    {
                        view.dictating(id);
                    } else {
                        view.hint(Hint::TranscriptionFailed);
                    }
                    return Ok(());
                }
                let Ok(take) = view.recorder.submit() else {
                    view.hint(Hint::NoSamples);
                    return Ok(());
                };
                view.end_recording();
                view.restore_focus();
                if let Some(reply) = view.reply.take() {
                    let reply = reply.submitted();
                    // Recorder::drop joins the device worker. Give the
                    // answer worker that responsibility so the next key
                    // press never waits for WAV export or device shutdown.
                    let recorder = std::mem::take(&mut view.recorder);
                    std::thread::Builder::new()
                        .name("spoken-answer".into())
                        .spawn(move || {
                            let _ = reply.send(take.answer());
                            drop(recorder);
                        })?;
                }
            }
            Decision::Submit if view.defer_submit() => return Ok(()),
            Decision::Submit => {
                self.engine.playback = None;
                let answer = if view.other() {
                    let Some(text) = view.editor.answer() else {
                        return Ok(());
                    };
                    Answer::Text(text.to_owned())
                } else {
                    Answer::Choice(view.selected)
                };
                // Restore before unblocking the model. Its next action can
                // immediately depend on the application's keyboard focus.
                view.restore_focus();
                if let Some(reply) = view.reply.take() {
                    let _ = reply.send(Ok(answer));
                }
            }
            Decision::Microphone => return Ok(()),
        }
        #[cfg(target_os = "linux")]
        if !crate::wayland() && view.focused() {
            // The next question can also be submitted with Enter. Let
            // the event loop finish processing this window's focus loss.
            view.restore_focus();
            let surface = view.surface.as_ref().unwrap();
            surface.window.set_visible(false);
            self.unmapping = Some(surface.window.clone());
        }
        self.delivery = None;
        self.sync_tray();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(rows: usize, files: usize) -> Card {
        Card {
            title: "Inventory".into(),
            text: "Stock count".into(),
            table: (0..rows)
                .map(|i| vec!["Store".into(), i.to_string()])
                .collect(),
            files: (0..files)
                .map(|i| format!("result-{i}.txt").into())
                .collect(),
            ..Default::default()
        }
    }

    // The UI state machine can be exercised on a private desktop without
    // accessing the real clipboard, network, microphone or global hotkeys.
    // Deliver clipboard data late to reproduce the race deterministically.
    #[cfg(windows)]
    #[test]
    #[ignore = "opens a native editor and question card on a test desktop"]
    fn native_paste_cannot_submit_the_default_option_or_a_changed_draft() -> Result<()> {
        use crate::{
            clipboard::{Clip, Pending},
            tray::Event,
        };
        use winit::{
            application::ApplicationHandler, event_loop::EventLoop,
            platform::windows::EventLoopBuilderExtWindows,
        };

        fn check(events: &ActiveEventLoop) -> Result<()> {
            let mut app = App::default();
            app.show(events)?;
            let (reply, mut rx) = oneshot::channel();
            let card = Card {
                options: vec!["First".into(), "Second".into()],
                wait_for_reply: true,
                ..report(0, 0)
            };
            app.present(
                events,
                Presentation {
                    card: Some(card),
                    preview: None,
                    speech: None,
                    wait_for_reply: true,
                    reply: reply.into(),
                    history: None,
                },
            )?;
            // Returning just the composer after hiding a question used
            // to leave /status saying only "running". One Enter on the
            // first row must restore the original reply, never submit it.
            app.hide_shows()?;
            assert!(app.shows_hidden());
            app.execute(events, crate::Command::Status)?;
            let preview = app.preview.as_mut().unwrap();
            assert_eq!(preview.panel.accept(), Some(crate::Command::Show));
            assert!(preview.panel.expires.is_none());
            preview.activate(true);
            let restore = preview.request.take().unwrap();
            app.execute(events, restore)?;
            assert!(app.delivery.as_ref().unwrap().visible());
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            // Set only logical states, then *pause* through the actual key
            // dispatcher. No recorder is ever started on this desktop. The
            // old answer and its reply channel must both survive the press.
            use crate::{Shortcut, audio::State};
            let question = app.delivery.as_mut().unwrap();
            question.voice = Voice::Native;
            question.recording = State::Paused;
            app.check_recovery_during_question();
            assert_eq!(app.delivery.as_ref().unwrap().recording(), State::Paused);
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            app.input_mut().set_voice(Voice::Native);
            assert!(app.input_mut().begin_speech());
            app.input_mut().set_voice_seconds(7);
            assert!(app.shortcut_scope().accepts(Shortcut::Pause));
            app.shortcut(events, Shortcut::Pause)?;
            assert!(app.editor_owns_recording());
            assert!(app.shortcut_scope().accepts(Shortcut::Resume));
            assert_eq!(app.input().recording(), State::Paused);
            assert_eq!(app.input().voice_seconds(), Some(7));
            assert_eq!(app.delivery.as_ref().unwrap().recording(), State::Paused);
            app.pause_editor_for_answer();
            assert!(!app.editor_owns_recording());
            app.delivery.as_mut().unwrap().end_recording();
            app.input_mut().discard_recording();
            app.input_mut().set_voice(Voice::Unavailable);
            assert!(!app.shortcut_scope().accepts(Shortcut::Retake));

            // Reproduce an accepted voice reply followed by an ASR error.
            // The same PCM must remain available for retry. Cancelling it
            // and pressing Enter cannot accept the preselected first row.
            let question = app.delivery.as_mut().unwrap();
            question.voice = Voice::Dictation;
            let take = audio::WakeTake::new();
            assert!(take.append(&[91; audio::PACKET]));
            let expected = take.accepted(audio::PACKET).unwrap();
            question.start_automatic(&app.controls, take);
            question.pause_reply();
            question.end_automatic();
            question.dictating(44);
            assert!(question.transcript(44, Err(anyhow!("offline"))));
            assert!(question.other() && question.recording_ready());
            assert_eq!(question.recorder.export()?.blocking_recv()?, expected);
            app.delivery_decision(Decision::CancelVoice)?;
            app.delivery_decision(Decision::Submit)?;
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            app.delivery.as_mut().unwrap().selected = 0;
            app.delivery.as_mut().unwrap().begin_paste();
            app.delivery_decision(Decision::Submit)?;
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            app.paste_reply(None)?;
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            app.delivery.as_mut().unwrap().begin_paste();
            app.answer_shortcut(events, crate::Shortcut::Wake)?;
            app.delivery_decision(Decision::Submit)?;
            app.paste_reply(Some("A different answer"))?;
            assert!(matches!(rx.try_recv()??, Answer::Text(s) if s == "A different answer"));

            let target = app.draft_target();
            let editor = app.preview.as_mut().unwrap();
            editor.input.insert_plain("First ");
            editor.update();
            let id = editor.window.id();
            editor.insertion = Some(Pending::new(target));
            app.pasting = Some((
                id,
                crate::clipboard::PasteInto::Editor(
                    editor.insertion.as_ref().unwrap().ticket,
                    editor.changed,
                ),
            ));
            editor.activate(true);
            assert!(editor.request.is_none());
            app.controls.selected = "other/model".into();
            app.finish_paste(events, id, Ok(Clip::Text("part".into())))?;
            assert_eq!(app.input().value(), "First part");
            assert!(app.engine.run.is_none());

            let target = app.draft_target();
            let editor = app.preview.as_mut().unwrap();
            editor.insertion = Some(Pending::new(target));
            app.pasting = Some((
                id,
                crate::clipboard::PasteInto::Editor(
                    editor.insertion.as_ref().unwrap().ticket,
                    editor.changed,
                ),
            ));
            editor.activate(false);
            editor.input.insert_plain(" edited");
            editor.update();
            app.finish_paste(events, id, Ok(Clip::Text("omitted".into())))?;
            assert_eq!(app.input().value(), "First part edited");
            assert!(app.engine.run.is_none());

            // Explorer selection uses the same destination and deferred
            // send gate. A stalled file manager must release that gate
            // without sending the caption alone or touching the desktop.
            let start = std::time::Instant::now();
            let old = Pending::new(app.draft_target());
            app.pasting = Some((
                id,
                crate::clipboard::PasteInto::Editor(
                    old.ticket,
                    app.preview.as_ref().unwrap().changed,
                ),
            ));
            app.reserve_selection(start);
            app.shortcut(events, crate::Shortcut::Wake)?;
            assert!(app.insertion_pending());
            // A clipboard owner from a previous visit to this very editor
            // completes between Send and the new file selection's timeout.
            app.finish_paste(events, id, Ok(Clip::Text("wrong pin".into())))?;
            assert!(app.preview.as_ref().unwrap().insertion.is_some());
            assert_eq!(app.input().value(), "First part edited");
            assert!(app.engine.run.is_none());
            assert_eq!(
                app.selection_deadline(start),
                Some(start + std::time::Duration::from_secs(2))
            );
            assert_eq!(
                app.selection_deadline(start + std::time::Duration::from_secs(3)),
                None
            );
            assert!(!app.insertion_pending());
            assert_eq!(app.input().value(), "First part edited");
            assert!(app.engine.run.is_none());

            // A tray or IPC profile change must invalidate both the
            // standalone effort menu and the command over a live draft.
            // Don't need an endpoint or touch the user's preferences.
            use crate::{Command, Setting, palette::Panel};
            let home = tempfile::tempdir()?;
            std::fs::write(
                home.path().join("models.json"),
                serde_json::json!({
                    "providers":{"live":{"api":"qwen-realtime","base_url":"ws://127.0.0.1:9/live",
                    "models":[{"id":"realtime","input":["text","live_audio","live_video"]}]},
                    "local":{"base_url":"http://127.0.0.1:9/v1","models":[
                        {"id":"a","efforts":["high"]},{"id":"b","efforts":["low"]},
                        {"id":"empty"},
                        {"id":"voice-a","input":["text","audio"]},
                        {"id":"voice-b","input":["text","audio"]}
                    ]}}
                })
                .to_string(),
            )?;
            app.controls.load(home.path())?;
            let select = |id: &str| Command::Apply(Setting::Model(format!("local/{id}")), false);
            app.change_profile(select("a"))?;
            app.panel(events, Panel::efforts(&app.controls))?;
            app.change_profile(select("empty"))?;
            assert!(app.preview.as_ref().unwrap().panel.accept().is_none());
            app.change_profile(select("b"))?;
            let low = Command::Apply(Setting::Effort("local/b".into(), Some("low".into())), true);
            let v = app.preview.as_mut().unwrap();
            v.panel.step(true);
            assert_eq!(v.panel.accept(), Some(low.clone()));
            v.start_picker("/effort low");
            v.refresh_picker(&app.controls);
            assert_eq!(v.panel.accept(), Some(low.clone()));
            app.change_profile(select("a"))?;
            assert!(app.preview.as_ref().unwrap().panel.accept().is_none());
            assert_eq!(app.input().value(), "First part edited");
            app.controls.available = true;
            app.execute(events, Command::Key(crate::Shortcut::HideAll))?;
            assert!(app.preview.is_none());
            assert_eq!(app.query_line().unwrap().value(), "/effort low");
            assert!(matches!(
                app.submit_message(None, vec![], true, None, false, &mut None),
                Err("draft_unavailable")
            ));
            app.change_profile(select("b"))?;
            app.show(events)?;
            assert_eq!(app.input().value(), "First part edited");
            let v = app.preview.as_mut().unwrap();
            assert_eq!(v.panel.accept(), Some(low.clone()));
            v.end_picker();
            v.input.place(0, false);
            v.input.place(v.input.value().len(), true);
            v.input.replace("/effort low");
            v.refresh_picker(&app.controls);
            assert_eq!(v.panel.accept(), Some(low));
            app.change_profile(select("a"))?;
            assert_eq!(app.input().value(), "/effort low");
            assert!(app.preview.as_ref().unwrap().panel.accept().is_none());

            // Neither the tray nor a delayed completion may redirect a
            // press intended for a row to the ordinary draft underneath.
            let v = app.preview.as_mut().unwrap();
            v.input.place(0, false);
            v.input.place(v.input.value().len(), true);
            v.input.replace("private draft");
            let original = Command::Pin("visible choice".into());
            app.panel(
                events,
                Panel::choices(
                    "Resume",
                    vec![crate::Item::new("Selected", original.clone())],
                ),
            )?;
            app.execute(events, select("b"))?;
            app.request_problem(anyhow::anyhow!("late completion"));
            let v = app.preview.as_mut().unwrap();
            v.sync_picker(&app.controls, false);
            v.activate(true);
            assert_eq!(v.request.take(), Some(original));
            assert_eq!(v.input.value(), "private draft");
            v.dismiss_panel();
            app.flush_problem();
            assert!(app.preview.as_ref().unwrap().panel.expires.is_some());
            // Reproduce a delayed ASR packet in the very same batch as
            // Enter. The model action stays selected and the inserted
            // words remain an unsent, editable part of the original text.
            app.panel(events, Panel::models(&app.controls))?;
            let v = app.preview.as_mut().unwrap();
            v.panel.step(true);
            let expected = v.panel.accept().unwrap();
            assert!(matches!(expected, Command::Apply(Setting::Model(_), _)));
            app.engine.dictation = Some(crate::runtime::Dictation::pending_for_test(91));
            app.transcript(91, Ok(" with dictation".into()));
            let v = app.preview.as_mut().unwrap();
            v.sync_picker(&app.controls, false);
            v.activate(true);
            assert_eq!(v.request.take(), Some(expected));
            assert_eq!(v.input.value(), "private draft with dictation");
            v.dismiss_panel();
            app.change_profile(select("a"))?;

            // Retrying a failed local edit must not send the ordinary
            // message underneath it. Exercise the actual picker twice.
            let v = app.preview.as_mut().unwrap();
            v.input.place(0, false);
            v.input.place(v.input.value().len(), true);
            v.input.replace("unsent message");
            v.panel = Panel::choices(
                "Help",
                vec![crate::Item::new("/rename", Command::Rename(String::new()))],
            );
            v.activate(true);
            v.sync_picker(&app.controls, false);
            v.activate(true);
            assert!(v.request.is_none());
            assert_eq!(v.picker.line.as_ref().unwrap().value(), "/rename ");
            assert_eq!(v.input.value(), "unsent message");
            v.end_picker();
            let query = "/resume 00000000-0000-4000-8000-000000000001";
            v.start_picker(query);
            v.refresh_picker(&app.controls);
            for _ in 0..2 {
                let v = app.preview.as_mut().unwrap();
                v.activate(true);
                let cmd = v.request.take().expect("retryable command");
                assert!(matches!(cmd, Command::Pin(_)));
                app.execute_from(events, cmd, true)?;
                assert_eq!(app.query_line().unwrap().value(), query);
                assert_eq!(app.input().value(), "unsent message");
                assert!(app.engine.run.is_none());
            }
            app.preview.as_mut().unwrap().end_picker();

            // An unavailable worker must leave the sharing confirmation
            // in place. Repeated Enter cannot submit the draft or lose its
            // position. A matching receipt may arrive after Alt+H.
            app.change_profile(Command::Apply(
                Setting::Model("live/realtime".into()),
                false,
            ))?;
            let v = app.preview.as_mut().unwrap();
            v.start_picker("/live check");
            v.refresh_picker(&app.controls);
            for _ in 0..2 {
                let v = app.preview.as_mut().unwrap();
                v.activate(true);
                let command = v.request.take().unwrap();
                assert_eq!(command, Command::Live("check".into()));
                app.execute(events, command)?;
                assert!(app.engine.run.is_none());
                assert_eq!(app.query_line().unwrap().value(), "/live check");
                assert_eq!(app.input().value(), "unsent message");
            }
            app.execute(events, Command::Hide)?;
            app.consume_live_query("live old");
            assert!(app.query_line().is_some());
            app.consume_live_query("live check");
            assert!(app.query_line().is_none());
            assert_eq!(app.input().value(), "unsent message");
            app.show(events)?;

            // Restore a suspended take on its own profile without sending
            // it through a later typed request or duplicating its caption.
            app.change_profile(select("voice-a"))?;
            let v = app.preview.as_mut().unwrap();
            v.input.place(0, false);
            v.input.place(v.input.value().len(), true);
            v.input.replace("typed turn");
            assert!(v.input.begin_speech());
            v.input.set_voice_seconds(13);
            assert!(v.input.toggle_voice());
            app.change_profile(select("voice-b"))?;
            let next = app.controls.chosen_input();
            let take = app.suspended_voice_for(&next)?.expect("suspended take");
            app.shelve_recording(take, next);
            assert_eq!(app.input().value(), "typed turn");
            assert_eq!(app.input().device_state(), State::Off);
            assert_eq!(app.restore_unsent(), Err("recording_model_changed"));
            app.input_mut().activate(false);
            app.input_mut().task = crate::input::Task::Idle;
            app.release_profile();
            app.change_profile(select("voice-a"))?;
            app.preview.as_mut().unwrap().panel = Panel::default();
            app.restore_unsent().unwrap();
            assert_eq!(app.input().value(), "");
            assert_eq!(app.input().voice_seconds(), Some(13));
            assert_eq!(app.input().device_state(), State::Paused);
            // A list opened with /resume has already consumed the slash
            // line. After a refused switch, two more presses still select
            // the same UUID, without turning into a voice submission.
            let other = Command::Pin("00000000-0000-4000-8000-000000000002".into());
            app.panel(
                events,
                Panel::choices(
                    "Sessions",
                    vec![
                        crate::Item::new("Earlier", Command::Pin("unselected".into())),
                        crate::Item::new("Selected", other.clone()),
                    ],
                ),
            )?;
            app.preview.as_mut().unwrap().panel.step(true);
            for _ in 0..3 {
                let v = app.preview.as_mut().unwrap();
                v.activate(true);
                let cmd = v.request.take().expect("retain the picker");
                assert_eq!(cmd, other);
                v.sync_picker(&app.controls, false);
                let editing = v.panel.owns_choice(&cmd);
                assert!(editing);
                app.execute_from(events, cmd, editing)?;
                assert_eq!(
                    app.preview.as_ref().unwrap().panel.accept(),
                    Some(other.clone())
                );
                assert_eq!(app.input().voice_seconds(), Some(13));
                assert_eq!(app.input().device_state(), State::Paused);
                assert!(app.engine.run.is_none());
            }
            app.preview.as_mut().unwrap().dismiss_panel();
            app.input_mut().discard_recording();
            // A Continue from the tray can bypass the editor. Simulate
            // Alt+V then Pause on a live model, and parked dictation on
            // a text model. Neither old service may receive a Show answer
            // after the new model admits the task. No device is opened.
            std::fs::write(
                home.path().join("app.json"),
                r#"{"transcription":{"url":"ws://127.0.0.1:9/asr","api_key_env":"TEST_ASR"}}"#,
            )?;
            app.controls.load(home.path())?;
            for (model, native) in [("live/realtime", true), ("local/a", false)] {
                let original = Command::Apply(Setting::Model(model.into()), false);
                app.change_profile(original.clone())?;
                app.input_mut().task = crate::input::Task::Stopped;
                assert!(app.input_mut().voice_once());
                if native {
                    app.input_mut().set_voice_seconds(7);
                    app.input_mut().pause_recording();
                    assert!(app.controls.live_audio().is_some());
                } else {
                    assert!(app.input_mut().toggle_voice());
                    assert!(app.controls.streaming_asr().is_some());
                }
                app.change_profile(select("voice-b"))?;
                let next = app.controls.chosen_input();
                let take = app.suspended_voice_for(&next)?.expect("old recording");
                app.shelve_recording(take, next);
                assert_eq!(app.controls.voice(), Voice::Native);
                assert!(app.controls.live_audio().is_none());
                assert!(app.controls.streaming_asr().is_none());
                assert_eq!(app.input().device_state(), State::Off);
                assert_eq!(app.restore_unsent(), Err("recording_model_changed"));
                app.release_profile();
                app.change_profile(original)?;
                app.preview.as_mut().unwrap().dismiss_panel();
                assert!(app.input_mut().attach_files(vec!["notes.txt".into()]));
                app.restore_unsent().unwrap();
                assert_eq!(app.input().device_state(), State::Paused);
                assert_eq!(app.input().voice_seconds(), native.then_some(7));
                assert_eq!(app.input().fragments().len(), 1);
                if !native {
                    assert_eq!(app.input().action(), crate::input::Action::Transcribe);
                }
                app.input_mut().discard_recording();
                assert!(!app.input().native());
                app.input_mut().activate(false);
            }
            app.change_profile(select("voice-b"))?;
            app.input_mut().task = crate::input::Task::Idle;
            assert!(app.input_mut().insert_plain("private draft"));
            assert!(app.input_mut().attach_files(vec!["unsent.png".into()]));
            crate::voice::check_keyword_admission(&mut app, events)?;
            assert!(app.input_mut().toggle_voice());
            assert_eq!(app.input().fragments().len(), 2);
            app.input_mut().activate(false);
            app.change_profile(select("a"))?;
            crate::messages::open_test_history(&mut app, events, &home.path().join("agent"))?;
            app.execute(events, Command::Key(Shortcut::HideAll))?;
            assert!(!app.show_visible());
            assert!(!app.shows_hidden());
            app.show(events)?;
            app.input_mut().set_voice(Voice::Native);
            assert!(app.input_mut().begin_speech());
            for paired in [false, true] {
                let (reply, mut rx) = oneshot::channel();
                app.present(
                    events,
                    Presentation {
                        card: paired.then(|| report(0, 0)),
                        preview: None,
                        speech: Some("Result".into()),
                        wait_for_reply: false,
                        reply: reply.into(),
                        history: None,
                    },
                )?;
                if paired {
                    assert!(matches!(rx.try_recv()??, Answer::ShownWithoutSpeech));
                    assert!(app.notice_visible());
                } else {
                    assert!(rx.try_recv()?.is_err());
                }
                assert!(app.engine.playback.is_none());
                assert_eq!(app.input().recording(), State::Listening);
            }
            Ok(())
        }

        struct Check(Option<Result<()>>);
        impl ApplicationHandler<Event> for Check {
            fn resumed(&mut self, events: &ActiveEventLoop) {
                self.0 = Some(check(events));
                events.exit();
            }
            fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
        }
        let events = EventLoop::<Event>::with_user_event()
            .with_any_thread(true)
            .build()?;
        let mut app = Check(None);
        events.run_app(&mut app)?;
        app.0.context("test desktop did not resume")?
    }

    #[test]
    fn card_lights_follow_the_body_below_the_toolbar() {
        for count in [0, 1, 2, 40] {
            let pages = Pages { index: 0, count };
            let lights = Some(crate::render::traffic::card(count > 0));
            assert_eq!(pages.caption_hit(36., 38., lights), Some(Hit::Close));
            assert_eq!(
                pages.caption_hit(58., 38., lights),
                (count > 0).then_some(Hit::Hide)
            );
            assert_eq!(pages.caption_hit(80., 38., lights), None);
            assert_eq!(pages.caption_hit(416., 38., lights), None);
            assert_eq!(pages.caption_hit(36., 10. - pages.top(), lights), None);
            assert_eq!(pages.caption_hit(36., 38., None), None);
            assert_eq!(pages.caption_hit(416., 38., None), Some(Hit::Close));
        }
    }

    #[test]
    fn close_all_occupies_only_the_stack_header() {
        let mut line = Line::new(684, 1.5);
        let mut card = report(0, 0);
        card.title = "Long title with the same available space on every page".into();
        let mut page = Document::new(&mut line, 1.5, &card, true, 0., 648.);
        let mut frame = Frame {
            scale: 1.5,
            pages: Pages { index: 0, count: 1 },
            ..Default::default()
        };
        page.header(&mut line, frame.scale, frame.pages);
        page.paint(&mut line, &mut frame);
        let original = line.mask.clone();
        // A question can outlive all notices. Adding and removing the
        // strip must leave every glyph in the document at its old offset.
        for count in [2, 40, 1] {
            frame.pages.count = count;
            let pages = frame.pages;
            page.header(&mut line, frame.scale, pages);
            page.paint(&mut line, &mut frame);
            let top = (pages.top() * frame.scale) as usize * line.width as usize;
            assert!(line.mask[top..] == original);
            assert_eq!(line.mask[..top].iter().any(|v| *v > 0), count > 1);
            let expected = if count > 1 { Hit::CloseAll } else { Hit::None };
            assert_eq!(pages.toolbar_hit(394., 15.), expected);
            assert_eq!(pages.toolbar_hit(355., 4.), Hit::None);
            assert_eq!(pages.toolbar_hit(343., 15.), Hit::None);
        }
    }

    #[test]
    fn reports_use_the_work_area_and_keep_short_file_lists_in_reach() {
        let mut line = Line::new(570, 1.25);
        let short = Document::new(&mut line, 1.25, &report(11, 1), false, 0., 648.);
        assert_eq!(short.limit, 0.);
        assert_eq!(short.hit([340., short.file_top + 12.], false), Hit::File(0));

        let mut page = Document::new(&mut line, 1.25, &report(64, 2), false, 0., 480.);
        assert!(page.limit > 0. && page.total <= 480.);
        let mut frame = Frame {
            scale: 1.25,
            ..Default::default()
        };
        for offset in [0., page.limit / 2., page.limit] {
            page.offset = offset;
            page.paint(&mut line, &mut frame);
            let thumb = frame.exhibit[2];
            assert_eq!(page.hit([436., thumb], false), Hit::Scroll);
            assert_eq!(page.hit([340., page.file_top + 38.], false), Hit::File(1));
            let top = (page.file_top * frame.scale).round() as usize * line.width as usize;
            assert!(line.mask[top..].iter().any(|&v| v > 0));
        }
    }

    #[test]
    fn large_file_lists_scroll_above_the_question_controls() {
        let mut line = Line::new(456, 1.);
        let mut card = report(40, 16);
        card.options = vec!["Yes".into(), "No".into()];
        let mut page = Document::new(&mut line, 1., &card, true, 110., 584.);
        assert!(page.total <= 584. && !page.pinned_files);
        let bottom = page.start + page.height;
        assert_eq!(page.hit([335., bottom - 10.], true), Hit::None);
        page.offset = page.limit;
        assert_eq!(page.hit([335., bottom - 10.], true), Hit::File(15));
        assert_eq!(page.hit([335., page.first], true), Hit::Row(0));
        assert_eq!(page.hit([282., page.submit], true), Hit::Mic);
        assert_eq!(page.hit([SUBMIT_X, page.submit], true), Hit::Submit);
    }
}
