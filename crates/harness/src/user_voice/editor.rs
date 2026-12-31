//! A separate window keeps speech examples away from the draft, even
//! when a voice command opened the picker over a parked text message.
use super::{Change, Status, change, status};
use crate::{
    App, Preview,
    audio::{Recorder, State},
    input::{Line, VoiceUi},
    placement::usable,
    render::Frame,
    tooltip::{Contents, Popup},
};
use anyhow::{Context, Result};
use cosmic_text::{Align, Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use std::{
    thread::JoinHandle,
    time::{Duration, Instant},
};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, WindowId},
};
use zeroize::Zeroizing;

const WIDTH: f32 = 488.;
const HEIGHT: f32 = 286.;
// The left close light frees the right-hand cell. Move the title and
// both adjacent actions together so long status text retains its space.
fn title_shift(lights: bool) -> f32 {
    if lights { 26. } else { 0. }
}
// Each translation has its own line breaks. Keeping the line count fixed
// lets a different sample sentence replace the old one without moving a
// single recording control or re-centering the pointer.
const LINES: [[&str; 2]; 8] = [
    [
        "推开窗，风里有一点青草的香气。\n沿着河边走一段，正好能赶上日出。",
        "I opened the window to the scent of fresh grass.\nA short walk by the river got me there by sunrise.",
    ],
    [
        "雨刚刚停，街角的小店已经亮灯了。\n我收起雨伞，进去挑了一本喜欢的书。",
        "The rain stopped as the bookshop lights came on.\nI folded my umbrella and went inside to browse.",
    ],
    [
        "傍晚的云变成了浅粉色，路灯一盏盏亮起。\n今天不着急，我想慢慢走回家。",
        "The clouds turned pink as the streetlights came on.\nI had time to take the long way home.",
    ],
    [
        "厨房里飘来面包的香味，水壶也响了。\n我给自己泡了一杯茶，坐在窗边吃早饭。",
        "I could smell warm bread as the kettle began to sing.\nI made some tea and had breakfast by the window.",
    ],
    [
        "山谷里传来一声清脆的鸟鸣。\n我们停下脚步，听见远处还有一条小溪。",
        "A bird called out somewhere in the valley.\nWe stopped to listen and heard a stream nearby.",
    ],
    [
        "今天的海面很平静，远处有一艘白色的小船。\n我在沙滩上捡到了两枚漂亮的贝壳。",
        "The sea was calm, with a white boat in the distance.\nI found two lovely shells along the shore.",
    ],
    [
        "书桌上放着一张明信片，背面画了一只猫。\n我翻过来一看，原来是老朋友寄来的。",
        "A postcard on my desk had a cat drawn on the back.\nI turned it over and recognized an old friend's writing.",
    ],
    [
        "早班车穿过了隧道，眼前突然亮了起来。\n远处是连绵的山，近处是一片金色的田野。",
        "My morning train came out of a tunnel into sunlight.\nGolden fields stretched all the way to the hills.",
    ],
];

fn random_line(previous: Option<usize>) -> usize {
    let random = uuid::Uuid::new_v4().as_bytes()[0] as usize;
    match previous {
        Some(i) => (i + 1 + random % (LINES.len() - 1)) % LINES.len(),
        None => random % LINES.len(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Record,
    Retake,
    Save,
    Shuffle,
    Toggle,
    Clear,
    Close,
}

const ORDER: [Button; 7] = [
    Button::Record,
    Button::Retake,
    Button::Save,
    Button::Shuffle,
    Button::Toggle,
    Button::Clear,
    Button::Close,
];

impl Button {
    // Center and half width in logical pixels drive glyph placement,
    // focus illumination and mouse targeting at every monitor scale.
    fn rect(self, started: bool, lights: bool) -> [f32; 3] {
        match self {
            Self::Record if !started => [244., 215., 96.],
            Self::Record => [99., 215., 69.],
            Self::Retake => [234., 215., 54.],
            Self::Save => [379., 215., 79.],
            Self::Shuffle => [411., 75., 47.],
            Self::Toggle => [307. + title_shift(lights), 37., 39.],
            Self::Clear => [391. + title_shift(lights), 37., 39.],
            Self::Close if lights => {
                crate::render::traffic::VOICE.cell(crate::render::traffic::Light::Close)
            }
            Self::Close => [450., 37., 15.],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Normal,
    Confirm,
    Device,
    Storage,
    Full,
    Saved,
}

struct Card {
    chinese: bool,
    lights: bool,
    supported: bool,
    sentence: usize,
    saved: Status,
    busy: bool,
    notice: Notice,
    state: State,
    ready: bool,
    seconds: u64,
    selected: Button,
}

fn clock(seconds: u64) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

impl Card {
    fn new(chinese: bool, supported: bool) -> Self {
        Self {
            chinese,
            lights: false,
            supported,
            sentence: random_line(None),
            saved: Status::default(),
            busy: true,
            notice: Notice::Normal,
            state: State::Off,
            ready: false,
            seconds: 0,
            selected: if supported {
                Button::Record
            } else {
                Button::Close
            },
        }
    }

    fn enabled(&self, key: Button) -> bool {
        if key == Button::Close {
            return true;
        }
        if self.busy {
            return false;
        }
        match key {
            Button::Toggle => {
                self.state == State::Off
                    && self.saved.present
                    && (self.saved.enabled || self.supported)
            }
            Button::Clear => self.state == State::Off && self.saved.present,
            Button::Retake => self.state != State::Off,
            Button::Save => self.ready,
            Button::Shuffle | Button::Record => self.supported,
            Button::Close => true,
        }
    }

    fn step(&mut self, forward: bool) {
        let mut i = ORDER.iter().position(|b| *b == self.selected).unwrap();
        loop {
            i = (i + if forward { 1 } else { ORDER.len() - 1 }) % ORDER.len();
            if self.enabled(ORDER[i]) {
                self.selected = ORDER[i];
                break;
            }
        }
    }

    fn hit(&self, point: [f32; 2]) -> Option<Button> {
        ORDER.into_iter().find(|&b| {
            if self.lights && b == Button::Close {
                return crate::render::traffic::VOICE.hit(point).is_some();
            }
            let [x, y, half] = b.rect(self.state != State::Off, self.lights);
            self.enabled(b)
                && (point[0] - x).abs() <= half
                && (point[1] - y).abs() <= if y > 200. { 18. } else { 14. }
        })
    }

    fn ink(&self, line: &mut Line, scale: f32) -> Contents {
        let tr = |zh: &'static str, en: &'static str| if self.chinese { zh } else { en };
        let mut labels = Vec::new();
        let mut add = |text: &str, x: f32, y: f32, size: f32, width: f32, align: Align| {
            let mut b = Buffer::new(&mut line.fonts, Metrics::new(size * scale, 24. * scale));
            b.set_wrap(&mut line.fonts, Wrap::None);
            b.set_size(&mut line.fonts, Some(width * scale), None);
            b.set_text(
                &mut line.fonts,
                text,
                &Attrs::new().family(Family::SansSerif),
                Shaping::Advanced,
                Some(align),
            );
            b.shape_until_scroll(&mut line.fonts, true);
            labels.push((b, x, y - 12.));
        };
        add(
            tr("认主", "User voice"),
            32. + title_shift(self.lights),
            37.,
            18.,
            128.,
            Align::Left,
        );
        let state = if self.busy {
            tr("处理中", "Working").to_owned()
        } else if self.saved.present {
            let mode = if self.saved.enabled {
                tr("已启用", "On")
            } else {
                tr("已关闭", "Off")
            };
            let duration = if self.saved.duration_ms < 1000 {
                tr("不足 1 秒", "<1 s").to_owned()
            } else {
                clock(self.saved.duration_ms / 1000)
            };
            format!("{mode}  {duration}")
        } else {
            tr("未录制", "No sample").into()
        };
        add(
            &state,
            title_shift(self.lights) + if self.chinese { 91. } else { 162. },
            37.,
            12.,
            104.,
            Align::Left,
        );
        if self.supported {
            add(
                tr(
                    "内容不限，建议录制 5–30 秒",
                    "Say anything you like. Aim for 5–30 seconds.",
                ),
                32.,
                75.,
                13.,
                328.,
                Align::Left,
            );
            let sentence = LINES[self.sentence][usize::from(!self.chinese)];
            add(sentence, 26., 107., 15., WIDTH - 52., Align::Center);
            let timer = if self.ready && self.seconds == 0 && self.state == State::Paused {
                tr("不足 1 秒", "<1 s").to_owned()
            } else {
                clock(self.seconds)
            };
            add(&timer, 301., 169., 14., 82., Align::Center);
        } else {
            add(
                tr("当前模型不支持原声音频", "This model cannot hear audio"),
                22.,
                116.,
                17.,
                WIDTH - 44.,
                Align::Center,
            );
            add(
                tr(
                    "请用 /model 选择支持音频输入的主模型",
                    "Choose a main model with audio input in /model.",
                ),
                22.,
                204.,
                13.,
                WIDTH - 44.,
                Align::Center,
            );
        }
        let note = match self.notice {
            Notice::Device => tr(
                "无法录音，请在 /mic 检查麦克风",
                "Check your microphone in /mic and try again.",
            ),
            Notice::Storage => tr(
                "声样读写失败，请关闭后重新打开",
                "Could not access the sample. Reopen to try again.",
            ),
            Notice::Full => tr(
                "录音已停止，已达设备或文件容量上限",
                "Capture stopped at the device or file capacity.",
            ),
            Notice::Confirm => tr(
                "再点一次清除，将移除本机保存的声样",
                "Select Clear again to remove the saved voice.",
            ),
            Notice::Saved => tr(
                "已保存并启用，下次请求生效",
                "Saved and enabled for the next request.",
            ),
            Notice::Normal if !self.supported => tr(
                "声样不会发送给当前模型",
                "No sample will be sent to this model.",
            ),
            Notice::Normal => tr(
                "启用后，声样会随请求发送给支持音频的主模型",
                "When enabled, the sample goes to your audio-capable main model.",
            ),
        };
        add(note, 20., 254., 12., WIDTH - 40., Align::Center);
        for key in ORDER {
            if !self.enabled(key) && !(key == Button::Record && self.supported) {
                continue;
            }
            let label = match key {
                Button::Record => match self.state {
                    State::Off => {
                        add(
                            tr("开始录音", "Record"),
                            165.,
                            215.,
                            14.,
                            88.,
                            Align::Center,
                        );
                        add(tr("空格", "Space"), 257., 215., 11.5, 57., Align::Center);
                        continue;
                    }
                    State::Listening => tr("暂停", "Pause"),
                    State::Paused => tr("继续", "Resume"),
                },
                Button::Retake => tr("重录", "Retake"),
                Button::Save => tr("保存并启用", "Save & enable"),
                Button::Toggle if self.saved.enabled => tr("停用", "Disable"),
                Button::Toggle => tr("启用", "Enable"),
                Button::Clear => tr("清除", "Clear"),
                Button::Shuffle => tr("换一句", "Shuffle"),
                Button::Close if self.lights => continue,
                Button::Close => "×",
            };
            let [x, y, half] = key.rect(self.state != State::Off, self.lights);
            let font = if key == Button::Close {
                21.
            } else if y > 200. {
                14.
            } else {
                13.
            };
            add(label, x - half, y, font, 2. * half, Align::Center);
        }
        line.popup_text(
            (WIDTH * scale).round() as u32,
            (HEIGHT * scale).round() as u32,
            scale,
            [18., 0.],
            labels,
        )
    }
}

pub struct Editor {
    popup: Popup,
    card: Card,
    recorder: Recorder,
    job: Option<JoinHandle<Result<Status>>>,
    pointer: Option<[f32; 2]>,
    hover: Option<Button>,
    pressed: Option<Button>,
    modifiers: ModifiersState,
    dirty: bool,
    next: Instant,
}

impl Editor {
    fn open(
        events: &ActiveEventLoop,
        view: &mut Preview,
        device: Option<String>,
        supported: bool,
    ) -> Result<Self> {
        let monitor = view
            .window
            .current_monitor()
            .context("no monitor for voice recorder")?;
        let [left, top, right, bottom] = usable(&monitor);
        let dpi = view.frame.scale;
        let scale = dpi
            .min((right - left) as f32 / WIDTH)
            .min((bottom - top) as f32 / HEIGHT);
        let mut card = Card::new(view.line.chinese, supported);
        card.lights = view.frame.appearance.traffic_lights;
        let ink = card.ink(&mut view.line, scale);
        let size = PhysicalSize::new(ink.width, ink.height);
        let origin = if crate::wayland() {
            PhysicalPosition::default()
        } else {
            view.window.inner_position()?
        };
        let x = origin.x + (view.window.inner_size().width as i32 - size.width as i32) / 2;
        let above = origin.y + (crate::tooltip::ABOVE * dpi).round() as i32 - size.height as i32;
        let below = origin.y + (crate::tooltip::BELOW * dpi).round() as i32;
        let y = if above >= top { above } else { below };
        let at = PhysicalPosition::new(
            x.clamp(left, right - size.width as i32),
            y.clamp(top, bottom - size.height as i32),
        );
        let window = Popup::window(events, at, size, true, false)?;
        window.set_title("CyberHand User Voice");
        let mut frame = Frame {
            scale,
            info: ink.info,
            wave: [0., 158.],
            voice: VoiceUi::Ready,
            appearance: view.frame.appearance,
            lights: card.lights.then_some(crate::render::traffic::VOICE),
            gesture: [0., 0., 0., -1.],
            ..Frame::default()
        };
        let canvas = view
            .canvas
            .detail(window.clone(), &ink.mask, None, &mut frame)?;
        let popup = Popup::present(window, canvas, frame)?;
        let job = std::thread::Builder::new()
            .name("voice-reference".into())
            .spawn(|| status(&cyberhand_config::home()?))?;
        let editor = Self {
            popup,
            card,
            recorder: Recorder::reference(device),
            job: Some(job),
            pointer: None,
            hover: None,
            pressed: None,
            modifiers: ModifiersState::empty(),
            dirty: false,
            next: Instant::now(),
        };
        editor.focus()?;
        Ok(editor)
    }

    pub fn appearance(&mut self, style: crate::render::Appearance) {
        self.popup.appearance(style);
        if self.card.lights != style.traffic_lights {
            self.card.lights = style.traffic_lights;
            self.popup.frame.lights = self.card.lights.then_some(crate::render::traffic::VOICE);
            self.pressed = None;
            self.hover = self.pointer.and_then(|point| self.card.hit(point));
            // Re-shape the title on the next draw without interrupting
            // a take or changing the selected button.
            self.dirty = true;
        }
    }

    pub fn focus(&self) -> Result<()> {
        Popup::focus(&self.popup.window)
    }

    pub fn id(&self) -> WindowId {
        self.popup.window.id()
    }

    pub fn recording(&self) -> (State, bool, bool) {
        (self.card.state, self.card.ready, false)
    }

    fn refresh(&mut self) {
        self.dirty = true;
        self.popup.window.request_redraw();
    }

    fn pause(&mut self) -> Result<()> {
        self.recorder.set(State::Paused)?;
        self.card.state = State::Paused;
        self.card.ready = self.recorder.snapshot().ready;
        Ok(())
    }

    fn record(&mut self) {
        if self.recorder.set(State::Listening).is_ok() {
            self.card.state = State::Listening;
        } else {
            self.card.notice = Notice::Device;
        }
    }

    fn activate(&mut self, key: Button) -> Result<bool> {
        if !self.card.enabled(key) {
            return Ok(false);
        }
        let confirmed = self.card.notice == Notice::Confirm;
        self.card.notice = Notice::Normal;
        self.hover = None;
        self.card.selected = key;
        match key {
            Button::Close => return Ok(true),
            Button::Shuffle => self.card.sentence = random_line(Some(self.card.sentence)),
            Button::Record if self.card.state == State::Listening => self.pause()?,
            Button::Record => self.record(),
            Button::Retake => {
                self.recorder.discard();
                self.card.state = State::Off;
                self.card.seconds = 0;
                self.card.ready = false;
                self.card.selected = Button::Record;
                self.record();
            }
            Button::Clear if !confirmed => self.card.notice = Notice::Confirm,
            Button::Toggle | Button::Clear | Button::Save => {
                // Stop at a device packet boundary. WAV export, encoding,
                // the writer lock and disk sync all run off the UI thread.
                let mut export = None;
                if key == Button::Save {
                    self.pause()?;
                    export = Some(self.recorder.export()?);
                }
                let old = self.card.saved;
                let job = std::thread::Builder::new()
                    .name("voice-reference".into())
                    .spawn(move || {
                        let edit = match export {
                            Some(rx) => Change::Set(Zeroizing::new(rx.blocking_recv()?)),
                            None if key == Button::Toggle => Change::Enable(!old.enabled),
                            None => Change::Clear,
                        };
                        change(&cyberhand_config::home()?, edit, Some(old))
                    });
                match job {
                    Ok(job) => {
                        self.job = Some(job);
                        self.card.busy = true;
                    }
                    Err(_) => self.card.notice = Notice::Storage,
                }
            }
        }
        self.refresh();
        Ok(false)
    }

    fn poll(&mut self) {
        if let Some(job) = self.job.take_if(|job| job.is_finished()) {
            self.card.busy = false;
            match job.join() {
                Ok(Ok(info)) => {
                    if self.card.state != State::Off {
                        self.card.notice = Notice::Saved;
                        self.recorder.discard();
                        self.card.state = State::Off;
                        self.card.seconds = 0;
                        self.card.ready = false;
                    }
                    self.card.saved = info;
                    self.card.selected = if self.card.supported {
                        Button::Record
                    } else {
                        Button::Close
                    };
                }
                _ => self.card.notice = Notice::Storage,
            }
            self.dirty = true;
        }
        if self.card.state == State::Listening {
            let snapshot = self.recorder.snapshot();
            self.popup.frame.bars = snapshot.bars;
            if snapshot.seconds != self.card.seconds || self.card.ready != snapshot.ready {
                self.card.seconds = snapshot.seconds;
                self.card.ready = snapshot.ready;
                self.dirty = true;
            }
            if snapshot.failed || snapshot.full {
                let _ = self.recorder.set(State::Paused);
                self.card.state = if snapshot.ready {
                    State::Paused
                } else {
                    State::Off
                };
                self.card.notice = if snapshot.failed {
                    Notice::Device
                } else {
                    Notice::Full
                };
                self.dirty = true;
            }
        }
    }

    fn draw(&mut self, line: &mut Line) -> Result<()> {
        self.poll();
        let frame = &mut self.popup.frame;
        if std::mem::take(&mut self.dirty) {
            let ink = self.card.ink(line, frame.scale);
            self.popup
                .canvas
                .renderer
                .update_ink([0, 0], ink.width, ink.height, &ink.mask);
        }
        frame.voice = match self.card.state {
            State::Off => VoiceUi::Ready,
            State::Listening => VoiceUi::Speaking,
            State::Paused => VoiceUi::Paused,
        };
        let button = self.hover.unwrap_or(self.card.selected);
        let [x, y, half] = button.rect(self.card.state != State::Off, self.card.lights);
        frame.gesture = [x, y, if self.card.enabled(button) { half } else { 0. }, -1.];
        if let Some(lights) = &mut frame.lights {
            use crate::render::traffic::Light;
            lights.hover = (self.hover == Some(Button::Close)).then_some(Light::Close);
            lights.pressed = (self.pressed == Some(Button::Close)).then_some(Light::Close);
            lights.focus = (self.hover.is_none() && self.card.selected == Button::Close)
                .then_some(Light::Close);
            // The light supplies its own focus ring. A regular capsule
            // highlight here would cover the clear gap around the lens.
            if button == Button::Close {
                frame.gesture[2] = 0.;
            }
        }
        frame.exhibit[1] = f32::from(self.card.ready && !self.card.busy);
        frame.exhibit[2] = f32::from(self.card.supported);
        self.popup.redraw()?;
        self.next = Instant::now() + Duration::from_millis(33);
        Ok(())
    }

    // Idle and paused dialogs need no timer. While listening, the waveform
    // samples the same capture clock as the duration glyphs.
    pub fn tick(&self, now: Instant) -> Option<Instant> {
        if self.job.is_none() && self.card.state != State::Listening {
            return None;
        }
        if now >= self.next {
            self.popup.window.request_redraw();
        }
        Some(self.next)
    }

    pub fn shortcut(&mut self, key: crate::Shortcut) -> Result<()> {
        match key {
            crate::Shortcut::Pause if self.card.state == State::Listening => {
                self.activate(Button::Record)?;
            }
            crate::Shortcut::Resume if self.card.state == State::Paused => {
                self.activate(Button::Record)?;
            }
            crate::Shortcut::Retake => {
                self.activate(Button::Retake)?;
            }
            _ => self.focus()?,
        }
        Ok(())
    }

    pub fn event(&mut self, event: WindowEvent, line: &mut Line) -> Result<bool> {
        match event {
            WindowEvent::CloseRequested => return Ok(true),
            WindowEvent::RedrawRequested => self.draw(line)?,
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.popup.frame.scale;
                let point = [position.x as f32 / scale, position.y as f32 / scale];
                self.pointer = Some(point);
                let hover = self.card.hit(point);
                if self.hover != hover {
                    self.hover = hover;
                    self.popup.window.set_cursor(if hover.is_some() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                    self.popup.window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.pressed = None;
                self.pointer = None;
                self.hover = None;
                self.modifiers = ModifiersState::empty();
                self.popup.window.request_redraw();
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                // An activation clears hover to restore keyboard focus.
                // A second click without motion must still hit the current
                // button, including the explicit second Clear confirmation.
                let hit = self.pointer.and_then(|p| self.card.hit(p));
                if state == ElementState::Pressed {
                    self.pressed = hit;
                    if self.card.lights && hit == Some(Button::Close) {
                        self.popup.window.request_redraw();
                    }
                } else if let Some(key) = self.pressed.take()
                    && hit == Some(key)
                {
                    return self.activate(key);
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed()
                && !event.repeat
                && (self.modifiers - ModifiersState::SHIFT).is_empty() =>
            {
                self.hover = None;
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => return Ok(true),
                    Key::Named(NamedKey::Space) | Key::Character(" ") => {
                        return self.activate(Button::Record);
                    }
                    Key::Named(NamedKey::Enter) => return self.activate(self.card.selected),
                    Key::Named(NamedKey::Tab) => self.card.step(!self.modifiers.shift_key()),
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => self.card.step(false),
                    Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => self.card.step(true),
                    Key::Character("n" | "N") => return self.activate(Button::Shuffle),
                    Key::Character("r" | "R") => return self.activate(Button::Retake),
                    Key::Character("s" | "S") => return self.activate(Button::Save),
                    _ => return Ok(false),
                }
                if self.card.notice == Notice::Confirm {
                    self.card.notice = Notice::Normal;
                    self.dirty = true;
                }
                self.popup.window.request_redraw();
            }
            _ => {}
        }
        Ok(false)
    }
}

impl App {
    pub fn user_voice_busy(&self) -> bool {
        self.engine.run.is_some()
            || self.engine.preparing
            || self.engine.dictation.is_some()
            || self.input().device_state() != State::Off
            || self.pending_question()
            || self.replaying()
            || self.snip.is_some()
            || self.insertion_pending()
            || self.pasting.is_some()
    }

    pub fn open_user_voice(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if let Some(editor) = &self.user_voice {
            return editor.focus();
        }
        if self.user_voice_busy() {
            if let Some(v) = self.preview.as_mut() {
                v.notice(
                    "请先结束当前录音或任务",
                    "Finish the current recording or task first",
                );
            }
            return Ok(());
        }
        self.show(events)?;
        self.clear_listener();
        let view = self.preview.as_mut().unwrap();
        view.panel = crate::Panel::default();
        view.showcase = None;
        view.tooltip.aim(None);
        view.refresh = false;
        self.user_voice = Some(Editor::open(
            events,
            view,
            self.controls.app.microphone.clone(),
            self.controls.user_voice_destination().is_some(),
        )?);
        view.window.set_ime_allowed(false);
        Ok(())
    }

    pub fn close_user_voice(&mut self) {
        self.user_voice = None;
        if let Some(view) = &self.preview {
            view.window.set_ime_allowed(!view.input.native());
            view.focus();
        }
    }
}
