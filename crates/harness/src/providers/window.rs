//! The settings window owns its form and surface independently from the
//! floating draft. No redraw timer runs once a scroll has settled.
use super::{
    Language,
    draw::{Fonts, Painter},
    form::Tier,
    layout,
    page::{Action, Effect, Geometry, Page},
    store::Catalog,
};
use crate::{
    clipboard::Clipboard,
    input::{Line, Task},
    placement,
    render::{Appearance, Graphics, sheet::Sheet},
};
use anyhow::{Context, Result, ensure};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, Icon, ResizeDirection, Window, WindowId},
};

pub(crate) struct Editor {
    window: Arc<Window>,
    sheet: Sheet,
    appearance: Appearance,
    pixels: tiny_skia::Pixmap,
    fonts: Fonts,
    geo: Geometry,
    // Winit can deliver another click or Tab before the redraw for a
    // just-closed picker. Keep the last painted map for hover, but never
    // route a new gesture through a previous menu or confirmation.
    layout_pending: bool,
    pub(super) page: Page,
    pub changed: Instant,
    cursor: CursorIcon,
    last_title_press: Option<(Instant, [f32; 2])>,
    scale: f32,
    mouse: [f32; 2],
    modifiers: ModifiersState,
    pressed: Option<Action>,
    drag: Option<(usize, f32)>,
    last_click: Option<(Instant, Action)>,
    scrolling: Option<Instant>,
    visible: bool,
}

// Resize only inside the visible lip. The transparent margin is already
// excluded by the native glass region. A wider diagonal grip keeps the
// curved corners usable without covering the scrollbar or the caption.
fn resize_direction([x, y]: [f32; 2], [w, h]: [f32; 2]) -> Option<ResizeDirection> {
    use ResizeDirection::*;
    let x_edge = x.min(w - x);
    let y_edge = y.min(h - y);
    let lip = placement::POPUP_INSET + 6.;
    let corner = placement::POPUP_INSET + 19.;
    if x_edge < corner && y_edge < corner && x_edge + y_edge < 36. {
        return Some(match (x < w * 0.5, y < h * 0.5) {
            (true, true) => NorthWest,
            (true, false) => SouthWest,
            (false, true) => NorthEast,
            (false, false) => SouthEast,
        });
    }
    if x_edge < lip {
        Some(if x < w * 0.5 { West } else { East })
    } else if y_edge < lip {
        Some(if y < h * 0.5 { North } else { South })
    } else {
        None
    }
}

#[test]
fn resize_grips_leave_the_caption_and_scrollbar_reachable() {
    use ResizeDirection::*;
    let grip = |x, y| resize_direction([x, y], [1040., 718.]);
    assert_eq!(grip(15., 16.), Some(NorthWest));
    assert_eq!(grip(1024., 702.), Some(SouthEast));
    assert_eq!(grip(530., 708.), Some(South));
    assert_eq!(grip(1030., 270.), Some(East));
    assert_eq!(grip(1019., 270.), None);
    assert_eq!(grip(1014., 25.), None);
    assert_eq!(grip(998., 41.), None);
}

impl Editor {
    pub(super) fn open(
        events: &ActiveEventLoop,
        gpu: Option<&Graphics>,
        current: &str,
        appearance: Appearance,
    ) -> Result<Self> {
        let catalog = Catalog::open(&cyberhand_config::home()?)?;
        let monitor = placement::monitor_at(events, placement::pointer())
            .context("no monitor for model settings")?;
        let [left, top, right, bottom] = placement::usable(&monitor);
        let dpi = monitor.scale_factor();
        let w = (1040. * dpi).round().min((right - left - 40).max(1) as f64) as u32;
        let h = (718. * dpi).round().min((bottom - top - 80).max(1) as f64) as u32;
        let at = PhysicalPosition::new(
            left + (right - left - w as i32) / 2,
            top + (bottom - top - h as i32) / 2,
        );
        let mut line = Line::new(w, dpi as f32);
        let lang = Language(line.chinese);
        #[cfg(windows)]
        {
            let dir = std::path::PathBuf::from(
                std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()),
            )
            .join("Fonts");
            for face in ["seguisb.ttf", "msyhbd.ttc"] {
                let _ = line.fonts.db_mut().load_font_file(dir.join(face));
            }
        }
        let icon = Icon::from_rgba(
            crate::tray::pixels(Task::Idle, false)
                .into_iter()
                .flatten()
                .collect(),
            32,
            32,
        )
        .ok();
        let attrs = Window::default_attributes()
            .with_visible(false)
            .with_title(lang.tr("CyberHand   模型配置", "CyberHand   Model settings"))
            .with_window_icon(icon)
            .with_decorations(false)
            .with_transparent(true)
            .with_position(at)
            .with_inner_size(PhysicalSize::new(w, h))
            // A system minimum larger than the work area would push the
            // caption or save controls off a small, high-DPI screen.
            .with_min_inner_size(LogicalSize::new(
                780_f64.min(f64::from(w) / dpi),
                500_f64.min(f64::from(h) / dpi),
            ))
            // The live swap chain stores the ink strip below the visible
            // client. Keep both halves within the 8192-pixel device cap.
            .with_max_inner_size(PhysicalSize::new(
                8192,
                if cfg!(windows) { 4096 } else { 8192 },
            ))
            .with_resizable(true);
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs
                .with_no_redirection_bitmap(true)
                .with_undecorated_shadow(false)
                .with_drag_and_drop(false)
        };
        #[cfg(target_os = "macos")]
        let attrs = {
            // The first click on an inactive window belongs to the light
            // under the pointer. AppKit must not consume it just to focus.
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs.with_accepts_first_mouse(true).with_has_shadow(false)
        };
        let window = Arc::new(events.create_window(attrs)?);
        let size = window.inner_size();
        line.width = size.width;
        line.height = size.height;
        line.mask.resize((line.width * line.height) as usize, 0);
        let sheet = pollster::block_on(Sheet::new(window.clone(), gpu, &line, dpi as f32))?;
        Ok(Self {
            window,
            sheet,
            appearance,
            fonts: Fonts::new(line),
            pixels: tiny_skia::Pixmap::new(1, 1).unwrap(),
            geo: Geometry::default(),
            layout_pending: true,
            page: Page::new(catalog, lang, current),
            changed: Instant::now(),
            cursor: CursorIcon::Default,
            last_title_press: None,
            scale: dpi as f32,
            mouse: [-1.; 2],
            modifiers: ModifiersState::empty(),
            pressed: None,
            drag: None,
            last_click: None,
            scrolling: None,
            visible: false,
        })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn dirty(&self) -> bool {
        self.page.dirty()
    }
    // A tray or IPC selection changes only the indicator, never the
    // currently edited provider, the search query or an unsaved draft.
    pub fn selection(&mut self, id: &str) {
        if self.page.current != id {
            self.page.current = id.to_owned();
            self.window.request_redraw();
        }
    }
    pub fn appearance(&mut self, appearance: Appearance) {
        if self.appearance == appearance {
            return;
        }
        if self.appearance.traffic_lights != appearance.traffic_lights {
            // The old hits could otherwise close or save the form in the
            // short interval before winit delivers the next paint. Leave
            // the keyboard focus, edit buffer and scroll position intact.
            self.pressed = None;
            self.drag = None;
            self.last_title_press = None;
            self.last_click = None;
            self.page.hover = None;
            self.geo = Geometry::default();
            self.layout_pending = true;
            self.cursor = CursorIcon::Default;
            self.window.set_cursor(self.cursor);
        }
        self.appearance = appearance;
        self.window.request_redraw();
    }

    pub fn show(&mut self) -> Result<()> {
        if !self.visible {
            // Refresh before remapping. In particular, the first visible
            // frame after Hide All must not show a previous desktop.
            self.sheet.prepare(&self.window);
            self.redraw()?;
            self.window.set_visible(true);
            self.visible = true;
        }
        if self.window.is_minimized() == Some(true) {
            self.window.set_minimized(false);
        }
        crate::focus::activate(&self.window);
        self.window.request_redraw();
        Ok(())
    }

    pub fn confirm_close(&mut self) -> Result<()> {
        self.choose(Action::Close);
        self.show()
    }

    pub fn hide(&mut self) {
        self.window.set_visible(false);
        self.sheet.discard_sample();
        self.visible = false;
        self.mouse = [-1.; 2];
        self.page.hover = None;
        self.scrolling = None;
    }

    pub(super) fn update(&mut self) {
        self.changed = Instant::now();
        // Search changes the visible model cards as the user types.
        // Esc, an outside click and focus loss can dismiss a picker
        // without going through choose().
        self.layout_pending |= self.page.field() == Some("search")
            || self.page.menu.is_some() != self.geo.menu_start.is_some();
        self.window
            .set_ime_allowed(self.page.field().is_some_and(|k| k != "secret"));
        self.window.request_redraw();
    }

    pub fn tick(&self, now: Instant) -> Option<Instant> {
        let last = self.scrolling?;
        let next = last + Duration::from_millis(12);
        if now >= next {
            self.window.request_redraw();
        }
        Some(next)
    }

    fn redraw(&mut self) -> Result<()> {
        let size = self.window.inner_size();
        let (w, h) = (size.width, size.height);
        if w == 0 || h == 0 {
            self.scrolling = None;
            return Ok(());
        }
        ensure!(
            w.max(h) <= 8192,
            "model settings exceeds maximum surface size"
        );
        if w != self.pixels.width() || h != self.pixels.height() {
            self.pixels = tiny_skia::Pixmap::new(w, h).context("settings surface too large")?;
            self.page.menu = None;
        }
        // A small work area or an intermediate DPI-change event can be
        // narrower than the logical minimum. Keep the form reachable.
        let scale = (self.window.scale_factor() as f32)
            .min(w as f32 / 780.)
            .min(h as f32 / 500.);
        self.scale = scale;
        let now = Instant::now();
        if let Some(prev) = self.scrolling.take() {
            let blend = 1. - (-now.duration_since(prev).as_secs_f32() * 23.).exp();
            for i in 0..2 {
                let delta = self.page.target[i] - self.page.scroll[i];
                if delta.abs() < 0.6 {
                    self.page.scroll[i] = self.page.target[i];
                } else {
                    self.page.scroll[i] += delta * blend;
                    self.scrolling = Some(now);
                }
            }
        }
        // An edit, search or resize can reduce the document height.
        // Clamp on the new geometry before presenting a blank viewport.
        let maximized = self.window.is_maximized();
        // An IPC change can move the caption while the pointer is
        // stationary. Resolve it against the new geometry once, before
        // accepting a press, without overriding keyboard navigation.
        let recheck_hover = self.geo.hits.is_empty() && self.mouse[0] >= 0.;
        for _ in 0..2 {
            let mut p = Painter {
                pix: &mut self.pixels,
                fonts: &mut self.fonts,
                scale,
                maximized,
                clip: [0., h as f32 / scale],
            };
            self.geo = layout::paint(
                &mut p,
                &self.page,
                w as f32 / scale,
                h as f32 / scale,
                self.appearance.traffic_lights,
            );
            let mut changed = false;
            for (i, scroll) in self.geo.scroll.iter().enumerate() {
                self.page.target[i] = self.page.target[i].min(scroll.max);
                if self.page.scroll[i] > scroll.max + 0.1 {
                    self.page.scroll[i] = scroll.max;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.layout_pending = false;
        if recheck_hover {
            self.pointer(self.mouse);
        }
        if self.page.field().is_some() {
            let [x, y] = self.fonts.caret.map(|n| (n * scale).round() as i32);
            self.window.set_ime_cursor_area(
                PhysicalPosition::new(x, y),
                PhysicalSize::new(1u32, (scale * 18.) as u32),
            );
        }
        let lights = self.appearance.traffic_lights.then(|| {
            use crate::render::traffic::{Light, SETTINGS};
            let light = |action: &Action| match action {
                Action::Close => Some(Light::Close),
                Action::Minimize => Some(Light::Minimize),
                Action::Maximize => Some(Light::Zoom),
                _ => None,
            };
            let mut lights = SETTINGS;
            // Modal confirmation and dropdowns own all input. A previous
            // hover must not advertise a clickable control behind them.
            if self.page.confirm.is_none() && self.page.menu.is_none() {
                lights.hover = self.page.hover.as_ref().and_then(light);
                lights.pressed = self.pressed.as_ref().and_then(light);
                if self.page.keyboard {
                    lights.focus = self.page.focus.as_ref().and_then(light);
                }
            }
            lights.zoomed = maximized;
            lights
        });
        self.sheet.style(self.appearance, lights);
        self.sheet
            .present(&self.window, &self.fonts.line, self.pixels.data(), scale)
    }

    fn scroll(&mut self, i: usize, delta: f32) {
        self.page.target[i] = (self.page.target[i] + delta).clamp(0., self.geo.scroll[i].max);
        self.scrolling.get_or_insert(Instant::now());
        self.page.hover = None;
        self.window.request_redraw();
    }

    fn traverse(&mut self, forward: bool) {
        let hits = &self.geo.hits[..self.geo.menu_start.unwrap_or(self.geo.hits.len())];
        let n = hits.len();
        if n == 0 {
            return;
        }
        let next = hits
            .iter()
            .position(|h| Some(&h.action) == self.page.focus.as_ref())
            .map_or(if forward { 0 } else { n - 1 }, |i| {
                (i + if forward { 1 } else { n - 1 }) % n
            });
        let hit = &hits[next];
        self.page.focus(Some(hit.action.clone()), true);
        let scroll = self.page.scroll;
        self.page.reveal_focus(&self.geo);
        self.layout_pending |= self.page.scroll != scroll;
    }

    fn choose(&mut self, action: Action) -> Effect {
        // Keep closing in Page so its unsaved-changes check also guards
        // the caption button, Ctrl+W and the system close request.
        match action {
            Action::Minimize => {
                self.window.set_minimized(true);
                return Effect::None;
            }
            Action::Maximize => {
                self.window.set_maximized(!self.window.is_maximized());
                self.window.request_redraw();
                return Effect::None;
            }
            _ => {}
        }
        // A keyboard action can also change the page during a mouse
        // press. A release on the replacement control must not fire it.
        self.pressed = None;
        let effect = self.page.choose(action, &self.geo);
        self.layout_pending = true;
        self.update();
        effect
    }

    fn navigate_menu(&mut self, forward: bool) {
        if let Some(menu) = &mut self.page.menu {
            let n = menu.items.len();
            let first = menu.first;
            menu.highlight((menu.index + if forward { 1 } else { n - 1 }) % n);
            self.layout_pending |= first != menu.first;
            self.page.keyboard = true;
            self.page.hover = None;
        }
    }

    pub fn paste(&mut self, text: &str) {
        if self.page.field() == Some("secret") {
            self.page.secret(text, None);
        } else if self.page.field().is_some() && self.page.edit.insert_plain(text) {
            self.page.typed();
        }
        self.update();
    }

    fn key(&mut self, key: KeyEvent, clipboard: &Clipboard) -> Effect {
        let shift = self.modifiers.shift_key();
        let ctrl = crate::edit_modifier(self.modifiers);
        let k = key.logical_key.as_ref();
        if key.repeat && matches!(k, Key::Named(NamedKey::Enter | NamedKey::Escape)) {
            return Effect::None;
        }
        if let Some(menu) = &self.page.menu {
            match k {
                Key::Character("s" | "S") if ctrl && matches!(menu.key, "efforts" | "speeds") => {
                    self.page.menu = None;
                    return self.choose(Action::Save);
                }
                Key::Named(NamedKey::Escape) => self.page.menu = None,
                Key::Named(NamedKey::Enter | NamedKey::Space) => {
                    return self.choose(Action::Pick(menu.index));
                }
                Key::Named(NamedKey::ArrowUp) => self.navigate_menu(false),
                Key::Named(NamedKey::ArrowDown) => self.navigate_menu(true),
                Key::Named(NamedKey::Tab) => {
                    self.page.menu = None;
                    self.traverse(!shift);
                }
                _ => {}
            }
            self.update();
            return Effect::None;
        }
        if self.page.confirm.is_some() {
            match k {
                Key::Named(NamedKey::Escape) => return self.choose(Action::Cancel),
                Key::Named(NamedKey::Tab | NamedKey::ArrowLeft | NamedKey::ArrowRight) => {
                    self.traverse(!shift)
                }
                Key::Named(NamedKey::Enter | NamedKey::Space) if !key.repeat => {
                    if let Some(a @ (Action::Confirm | Action::Cancel)) = self.page.focus.clone() {
                        return self.choose(a);
                    }
                }
                _ => {}
            }
            self.update();
            return Effect::None;
        }
        if !self.page.edit.pending.is_empty() {
            return Effect::None;
        }
        if ctrl && !key.repeat {
            match k {
                Key::Character("s" | "S") if self.page.form.is_some() => {
                    return self.choose(Action::Save);
                }
                Key::Character("n" | "N") => {
                    return self.choose(if shift {
                        Action::NewProvider
                    } else {
                        Action::NewModel
                    });
                }
                Key::Character("f" | "F") => {
                    self.page.focus(Some(Action::Field("search")), true);
                    self.page.edit.place(0, false);
                    self.page.edit.place(usize::MAX, true);
                    self.update();
                    return Effect::None;
                }
                Key::Character("w" | "W") => return self.choose(Action::Close),
                Key::Character("v" | "V") if self.page.field().is_some() => return Effect::Paste,
                _ => {}
            }
        }
        let field = self.page.field();
        if let Some(tier) = field.and_then(Tier::from_field) {
            match k {
                Key::Named(NamedKey::Escape) => return self.choose(Action::CancelTier(tier)),
                Key::Named(NamedKey::Enter) => return self.choose(Action::AddTier(tier)),
                _ => {}
            }
        }
        match k {
            Key::Named(NamedKey::Escape)
                if field == Some("search") && !self.page.filter.is_empty() =>
            {
                return self.choose(Action::ClearSearch);
            }
            Key::Named(NamedKey::Escape) => {
                return self.choose(if self.page.form.is_some() {
                    Action::Back
                } else {
                    Action::Close
                });
            }
            Key::Named(NamedKey::F5) => return self.choose(Action::Reload),
            Key::Named(NamedKey::Tab) => self.traverse(!shift),
            Key::Named(NamedKey::PageUp | NamedKey::PageDown) => {
                let delta = if k == Key::Named(NamedKey::PageUp) {
                    -1.
                } else {
                    1.
                };
                self.scroll(1, delta * self.geo.scroll[1].view.h * 0.85);
            }
            Key::Named(NamedKey::Enter) if field == Some("search") => {
                if let Some(name) = self.page.first_match() {
                    return self.choose(Action::Provider(name));
                }
            }
            Key::Named(NamedKey::Enter) if field.is_some() => self.traverse(true),
            Key::Named(NamedKey::Space | NamedKey::Enter) if field.is_none() && !key.repeat => {
                if let Some(action) = self.page.focus.clone() {
                    return self.choose(action);
                }
            }
            Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp) => {
                self.traverse(k == Key::Named(NamedKey::ArrowDown));
            }
            _ if field == Some("secret") => match k {
                Key::Named(NamedKey::Backspace | NamedKey::Delete) => self
                    .page
                    .secret("", Some(k == Key::Named(NamedKey::Delete))),
                Key::Named(
                    NamedKey::Home | NamedKey::End | NamedKey::ArrowLeft | NamedKey::ArrowRight,
                )
                | Key::Character("a" | "A")
                    if ctrl || matches!(k, Key::Named(_)) =>
                {
                    self.page.edit.edit_key(&key, self.modifiers);
                }
                _ if !ctrl && !self.modifiers.super_key() => {
                    if let Some(text) = key.text {
                        self.page.secret(&text, None);
                    }
                }
                _ => {}
            },
            _ if field.is_some() => {
                if ctrl && matches!(k, Key::Character("c" | "C" | "x" | "X")) {
                    if self.page.edit.copy_selection(
                        clipboard,
                        &self.window,
                        matches!(k, Key::Character("x" | "X")),
                    ) {
                        self.page.typed();
                    }
                } else if self.page.edit.edit_key(&key, self.modifiers) {
                    self.page.typed();
                }
            }
            _ => {}
        }
        self.update();
        Effect::None
    }

    fn grip(&self) -> Option<ResizeDirection> {
        if self.page.confirm.is_some() || self.page.menu.is_some() || self.window.is_maximized() {
            return None;
        }
        resize_direction(
            self.mouse,
            [
                self.pixels.width() as f32 / self.scale,
                self.pixels.height() as f32 / self.scale,
            ],
        )
    }

    fn mouse_down(&mut self) {
        // The empty layout lasts until the next redraw after a style
        // switch. Treating that gap as a blank title would start a drag.
        if self.geo.hits.is_empty() || self.mouse[0] < 0. {
            return;
        }
        if let Some(direction) = self.grip() {
            let _ = self.window.drag_resize_window(direction);
            return;
        }
        if self.page.confirm.is_none() && self.page.menu.is_none() {
            for (i, s) in self.geo.scroll.iter().enumerate() {
                if s.max > 0. && s.thumb.inset(-3.).hit(self.mouse) {
                    self.drag = Some((i, self.mouse[1] - s.thumb.y));
                    return;
                }
            }
        }
        let hit = self.geo.hit(self.mouse);
        if self.page.menu.is_some() && hit.is_none() {
            self.page.menu = None;
            self.update();
            return;
        }
        if self.page.confirm.is_some() && hit.is_none() {
            return;
        }
        // Let the system perform the move so snap, mixed-DPI monitors
        // and compositor-owned Wayland positions follow native rules.
        if hit.is_none() && self.mouse[1] < 67. {
            if self.last_title_press.take().is_some_and(|(time, at)| {
                time.elapsed() < Duration::from_millis(380)
                    && (at[0] - self.mouse[0]).abs() <= 5.
                    && (at[1] - self.mouse[1]).abs() <= 5.
            }) {
                self.choose(Action::Maximize);
            } else {
                self.last_title_press = Some((Instant::now(), self.mouse));
                let _ = self.window.drag_window();
            }
            return;
        }
        self.last_title_press = None;
        let double = hit.as_ref().is_some_and(|a| {
            self.last_click
                .as_ref()
                .is_some_and(|(t, old)| old == a && t.elapsed() < Duration::from_millis(380))
        });
        let same = hit.is_some() && self.page.focus == hit;
        self.last_click = hit.clone().map(|a| (Instant::now(), a));
        self.page.focus(hit.clone(), false);
        if let Some(Action::Field(_)) = hit {
            if double {
                self.page.edit.place(0, false);
                self.page.edit.place(usize::MAX, true);
            } else {
                // The last frame only cached the previously focused
                // field. Shape a fresh one before placing the first click.
                if !same {
                    let _ = self.redraw();
                }
                if let Some(pos) = self.fonts.position(self.mouse[0], self.scale) {
                    self.page
                        .edit
                        .place_displayed(pos, self.modifiers.shift_key() && same);
                }
            }
        }
        self.pressed = hit;
        self.update();
    }

    fn pointer(&mut self, point: [f32; 2]) {
        self.mouse = point;
        if let Some((i, dy)) = self.drag {
            let s = self.geo.scroll[i];
            let pos = (point[1] - dy - s.view.y) / (s.view.h - s.thumb.h).max(1.);
            self.page.scroll[i] = s.max * pos.clamp(0., 1.);
            self.page.target[i] = self.page.scroll[i];
            self.window.request_redraw();
            return;
        }
        if matches!(self.pressed, Some(Action::Field(_)))
            && self.page.field().is_some()
            && let Some(pos) = self.fonts.position(point[0], self.scale)
        {
            self.page.edit.place_displayed(pos, true);
            self.update();
            return;
        }
        let over = self.geo.hit(point);
        let cursor = match (self.grip(), &over) {
            (Some(direction), _) => direction.into(),
            (_, Some(Action::Field(_))) => CursorIcon::Text,
            (_, Some(_)) => CursorIcon::Pointer,
            _ => CursorIcon::Default,
        };
        if cursor != self.cursor {
            self.window.set_cursor(cursor);
            self.cursor = cursor;
        }
        if self.page.hover != over {
            self.page.hover = over;
            self.window.request_redraw();
        }
    }

    pub(super) fn event(&mut self, event: WindowEvent, clipboard: &Clipboard) -> Result<Effect> {
        // Rebuild lazily only for a gesture that needs current rectangles.
        // Most events arrive after the scheduled paint. Text, hover and
        // arrowing within a menu need no synchronous frame. In particular
        // a rapid click on the next default must not hit the old menu, lose
        // focus and make the following Up/Enter activate the close button.
        if self.visible && self.layout_pending {
            let needs_map = match &event {
                WindowEvent::MouseInput {
                    button: MouseButton::Left,
                    state: ElementState::Pressed,
                    ..
                }
                | WindowEvent::MouseWheel { .. } => true,
                WindowEvent::KeyboardInput {
                    event: key,
                    is_synthetic: false,
                    ..
                } if key.state.is_pressed() => match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Tab) => true,
                    Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) => self.page.menu.is_none(),
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight) => {
                        self.page.confirm.is_some()
                    }
                    Key::Named(NamedKey::Enter | NamedKey::Space) => {
                        self.page.menu.is_none()
                            && matches!(self.page.focus, Some(Action::Select(_)))
                    }
                    _ => false,
                },
                _ => false,
            };
            if needs_map {
                self.redraw()?;
            }
        }
        match event {
            // A late focus or resize notification must not render the
            // parked form. show() paints the new backdrop before mapping.
            WindowEvent::RedrawRequested if self.visible => self.redraw()?,
            // A hidden or minimized surface can stop delivering redraw
            // events. Do not keep an already-due scroll deadline alive.
            WindowEvent::Occluded(true) => {
                self.scrolling = None;
                self.page.target = self.page.scroll;
                #[cfg(target_os = "macos")]
                self.sheet.discard_sample();
            }
            WindowEvent::Occluded(false) => self.window.request_redraw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.layout_pending = true;
                self.window.request_redraw()
            }
            WindowEvent::Moved(_) => self.sheet.moved(&self.window),
            WindowEvent::CloseRequested => return Ok(self.choose(Action::Close)),
            WindowEvent::Destroyed => return Ok(Effect::Close),
            WindowEvent::Focused(false) => {
                self.pressed = None;
                self.drag = None;
                self.modifiers = ModifiersState::empty();
                self.page.edit.pending.clear();
                self.page.menu = None;
                self.update();
            }
            WindowEvent::CursorMoved { position, .. } => self.pointer([
                position.x as f32 / self.scale,
                position.y as f32 / self.scale,
            ]),
            WindowEvent::CursorLeft { .. } => {
                self.page.hover = None;
                self.mouse = [-1.; 2];
                // A release outside a frameless window can arrive with
                // the last in-window position. Do not close a draft on it.
                if matches!(
                    self.pressed,
                    Some(Action::Close | Action::Minimize | Action::Maximize)
                ) {
                    self.pressed = None;
                }
                self.window.request_redraw();
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                if state == ElementState::Pressed {
                    self.mouse_down();
                } else {
                    self.drag = None;
                    if let Some(a) = self.pressed.take()
                        && !matches!(a, Action::Field(_))
                        && self.geo.hit(self.mouse).as_ref() == Some(&a)
                    {
                        return Ok(self.choose(a));
                    }
                    self.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.page.confirm.is_none() => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * 52.,
                    MouseScrollDelta::PixelDelta(p) => -p.y as f32 / self.scale,
                };
                if let Some(menu) = &mut self.page.menu {
                    if d != 0. {
                        menu.scroll(d > 0.);
                        self.layout_pending = true;
                        self.page.hover = None;
                        self.page.keyboard = false;
                        self.window.request_redraw();
                    }
                } else {
                    let side = self.geo.scroll[0].view;
                    let i = usize::from(self.mouse[0] >= side.x + side.w);
                    self.scroll(i, d);
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed() => {
                return Ok(self.key(event, clipboard));
            }
            WindowEvent::Ime(ime) if self.page.field().is_some_and(|k| k != "secret") => {
                if self.page.edit.ime(ime) {
                    self.page.typed();
                    self.update();
                }
            }
            _ => {}
        }
        Ok(Effect::None)
    }
}
