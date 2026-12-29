//! Logical-pixel geometry is shared by focus, pointer targeting and paint.
//! Controls are premultiplied color. Letters and line icons are only
//! coverage, so a single stroke crossing two windows can change from dark
//! to light without an opaque panel or another render on the UI thread.
use crate::input::Line;
use cosmic_text::{
    Align, Attrs, Buffer, Color, Cursor, Edit, Editor, Ellipsize, EllipsizeHeightLimit, Family,
    Metrics, Shaping, SwashCache, Weight, Wrap,
};
use tiny_skia::{
    BlendMode, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, PathBuilder,
    Pixmap, PixmapMut, Point, SpreadMode, Stroke, Transform,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
pub fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}
impl Rect {
    pub fn hit(self, [x, y]: [f32; 2]) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn inset(self, d: f32) -> Self {
        r(self.x + d, self.y + d, self.w - 2. * d, self.h - 2. * d)
    }
    pub fn clip(self, [top, bottom]: [f32; 2]) -> Self {
        let y = self.y.max(top);
        r(self.x, y, self.w, (self.y + self.h).min(bottom) - y)
    }
}

/// Opacity is independent of the final color. Even a secondary label
/// needs enough coverage to survive the transition through mid-gray.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Ink {
    Strong = 255,
    Body = 225,
    Hint = 193,
}

/// The desktop supplies the color of clear glass. Add tint sparingly to
/// distinguish state, never to set a light or dark window background.
#[derive(Clone, Copy)]
pub enum Lens {
    Clear,
    Sidebar,
    Field,
    Hover,
    Selected,
    Primary,
    Positive,
    Caution,
    Danger,
    Popover,
    Gem(u32, u32),
}

impl Lens {
    fn tint(self) -> (u32, u32, u8) {
        match self {
            Self::Clear => (0xf3faff, 0xb1c9fc, 24),
            Self::Sidebar => (0xc5e8ff, 0xcabfff, 22),
            Self::Field => (0x364f88, 0x7796d2, 21),
            Self::Hover => (0xb3eeff, 0xbbadff, 59),
            Self::Selected => (0x44deff, 0x9779ff, 76),
            Self::Primary => (0x28cafa, 0x8266ff, 120),
            Self::Positive => (0x32eab9, 0x3bc4df, 104),
            Self::Caution => (0xff9683, 0xf74d80, 49),
            Self::Danger => (0xff9683, 0xf74d80, 122),
            Self::Popover => (0xe7f6ff, 0xc4caff, 52),
            Self::Gem(a, b) => (a, b, 134),
        }
    }
}

pub struct Fonts {
    pub line: Line,
    cache: SwashCache,
    // Retain only the active field's shaped glyphs. Hit testing uses the
    // very same advances and horizontal scroll as its rendered selection.
    active: Option<(Buffer, f32)>,
    pub caret: [f32; 2],
}

impl Fonts {
    pub fn new(line: Line) -> Self {
        Self {
            line,
            cache: SwashCache::new(),
            active: None,
            caret: [0.; 2],
        }
    }
    pub fn position(&self, x: f32, scale: f32) -> Option<usize> {
        let (buf, left) = self.active.as_ref()?;
        buf.hit(x * scale - left, 10. * scale).map(|c| c.index)
    }
}

pub struct Painter<'a> {
    pub maximized: bool,
    pub pix: &'a mut Pixmap,
    pub fonts: &'a mut Fonts,
    pub scale: f32,
    pub clip: [f32; 2],
}

fn color(c: u32, a: u8) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, a)
}

fn rounded(b: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let mut path = PathBuilder::new();
    let d = radius.min(b.w * 0.5).min(b.h * 0.5);
    let (x, y, right, bottom) = (b.x, b.y, b.x + b.w, b.y + b.h);
    // Cubic quarter circles give very small badges the same curve as
    // the larger cards. A single quadratic noticeably squares their ends.
    let c = d * 0.448;
    path.move_to(x + d, y);
    path.line_to(right - d, y);
    path.cubic_to(right - c, y, right, y + c, right, y + d);
    path.line_to(right, bottom - d);
    path.cubic_to(right, bottom - c, right - c, bottom, right - d, bottom);
    path.line_to(x + d, bottom);
    path.cubic_to(x + c, bottom, x, bottom - c, x, bottom - d);
    path.line_to(x, y + d);
    path.cubic_to(x, y + c, x + c, y, x + d, y);
    path.close();
    path.finish()
}

#[derive(Clone, Copy)]
pub enum Icon {
    Minimize,
    Maximize,
    Restore,
    Plus,
    Search,
    Down,
    Right,
    Back,
    Check,
    Alert,
    Edit,
    Copy,
    Reload,
    Box,
    Close,
    Key,
    Link,
    Layers,
    Trash,
}

impl Painter<'_> {
    fn slice(&mut self) -> Option<(PixmapMut<'_>, Transform)> {
        let s = self.scale;
        let h = self.pix.height();
        let w = self.pix.width();
        let y0 = ((self.clip[0] * s).round() as u32).min(h);
        let y1 = ((self.clip[1] * s).round() as u32).min(h);
        if y1 <= y0 {
            return None;
        }
        // Clip by borrowing just the affected rows. A scrolling list
        // needs no full-window mask allocation per row or per frame.
        let buf = &mut self.pix.data_mut()[(y0 * w * 4) as usize..(y1 * w * 4) as usize];
        Some((
            PixmapMut::from_bytes(buf, w, y1 - y0)?,
            Transform::from_row(s, 0., 0., s, 0., -(y0 as f32)),
        ))
    }
    /// Reuse the full-size ink and color planes for successive layouts.
    /// Clearing both matters after scrolling, filtering or closing a menu.
    pub fn clear(&mut self) {
        self.pix.data_mut().fill(0);
        let line = &mut self.fonts.line;
        line.width = self.pix.width();
        line.height = self.pix.height();
        line.mask.resize((line.width * line.height) as usize, 0);
        line.mask.fill(0);
        self.fonts.active = None;
    }

    pub fn wash(&mut self, b: Rect, d: f32, c: u32, alpha: u8) {
        self.shade(b, d, c, c, alpha);
    }

    pub fn rule(&mut self, b: Rect) {
        // A pale return under the hairline keeps the separator visible
        // against dark backgrounds without dividing the form into boxes.
        self.wash(b, 0., 0x253455, 39);
        self.wash(r(b.x, b.y + b.h, b.w, 1. / self.scale), 0., 0xffffff, 68);
    }

    pub fn lens(&mut self, b: Rect, radius: f32, material: Lens) {
        if b.clip(self.clip).h <= 0. {
            return;
        }
        let (start, end, alpha) = material.tint();
        self.shade(b, radius, start, end, alpha);
        // The thin dark return follows the outside of the lens. An
        // opposing pearl highlight and a softer, colored inner edge
        // give the rim thickness without filling the middle with white.
        let raised = matches!(material, Lens::Primary | Lens::Gem(..) | Lens::Popover);
        let d = if raised { 2.4 } else { 1.6 };
        self.edge(
            b.inset(-0.5),
            radius + 0.5,
            1.25,
            &[(0., 0x122a55, 30), (1., 0x13244a, 73)],
        );
        self.edge(
            b,
            radius,
            d,
            &[
                (0., 0xeefbff, 55),
                (0.37, 0xbeedff, 17),
                (0.75, 0x9fcfff, 34),
                (1., 0xe2c1ff, 82),
            ],
        );
        self.edge(
            b,
            radius,
            1.05,
            &[
                (0., 0xffffff, 210),
                (0.28, 0xe6faff, 98),
                (0.58, 0xf2f0ff, 38),
                (1., 0xffffff, 152),
            ],
        );
    }

    pub fn focus(&mut self, b: Rect, radius: f32) {
        self.edge(b, radius, 1.8, &[(0., 0x1eafff, 245), (1., 0x896eff, 244)]);
    }

    pub fn shade(&mut self, b: Rect, d: f32, c: u32, end: u32, a: u8) {
        if b.w <= 0. || b.h <= 0. || b.clip(self.clip).h <= 0. {
            return;
        }
        let mut paint = Paint::default();
        if c == end {
            paint.set_color(color(c, a));
        } else if let Some(shader) = LinearGradient::new(
            Point::from_xy(b.x, b.y),
            Point::from_xy(b.x + b.w, b.y + b.h),
            vec![
                GradientStop::new(0., color(c, a)),
                GradientStop::new(1., color(end, a)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = shader;
        }
        if let Some((mut pix, tr)) = self.slice() {
            if d == 0. {
                if let Some(rect) = tiny_skia::Rect::from_xywh(b.x, b.y, b.w, b.h) {
                    pix.fill_rect(rect, &paint, tr, None);
                }
            } else if let Some(path) = rounded(b, d) {
                pix.fill_path(&path, &paint, FillRule::Winding, tr, None);
            }
        }
    }
    fn edge(&mut self, b: Rect, d: f32, width: f32, stops: &[(f32, u32, u8)]) {
        if b.clip(self.clip).h <= 0. {
            return;
        }
        if let Some(path) = rounded(b.inset(width * 0.5), d - width * 0.5)
            && let Some(shader) = LinearGradient::new(
                Point::from_xy(b.x, b.y),
                Point::from_xy(b.x + b.w * 0.28, b.y + b.h),
                stops
                    .iter()
                    .map(|&(at, rgb, a)| GradientStop::new(at, color(rgb, a)))
                    .collect(),
                SpreadMode::Pad,
                Transform::identity(),
            )
            && let Some((mut pix, tr)) = self.slice()
        {
            let paint = Paint {
                shader,
                ..Default::default()
            };
            pix.stroke_path(
                &path,
                &paint,
                &Stroke {
                    width,
                    ..Default::default()
                },
                tr,
                None,
            );
        }
    }

    /// Menus and confirmations transmit the desktop, never the form
    /// underneath. Punch out both layers using the same rounded edge.
    /// Otherwise an old field label remains in the compositor's separate
    /// ink mask even when its color plane has already been covered.
    pub fn popover(&mut self, b: Rect, radius: f32) {
        let scale = self.scale;
        let Some(path) = rounded(b, radius) else {
            return;
        };
        if let Some((mut pix, tr)) = self.slice() {
            let paint = Paint {
                blend_mode: BlendMode::Clear,
                ..Default::default()
            };
            pix.fill_path(&path, &paint, FillRule::Winding, tr, None);
        }
        self.stamp(b, &path, Transform::from_scale(scale, scale), None);
        self.edge(
            b.inset(-3.),
            radius + 3.,
            5.,
            &[(0., 0x0e2150, 14), (1., 0x0a173e, 37)],
        );
        self.lens(b, radius, Lens::Popover);
    }

    /// Clip coverage to the same physical rows as the vector plane.
    /// Only rasterize the bounding tile of an icon or an open popover.
    fn stamp(&mut self, b: Rect, path: &tiny_skia::Path, tr: Transform, ink: Option<Ink>) {
        let line = &mut self.fonts.line;
        let s = self.scale;
        let left = ((b.x * s).floor() as u32).min(line.width);
        let top = ((b.y * s).floor().max((self.clip[0] * s).round()) as u32).min(line.height);
        let end = (((b.x + b.w) * s).ceil() as u32).min(line.width);
        let bottom =
            (((b.y + b.h) * s).ceil().min((self.clip[1] * s).round()) as u32).min(line.height);
        let Some(mut stamp) = Mask::new(end.saturating_sub(left), bottom.saturating_sub(top))
        else {
            return;
        };
        stamp.fill_path(
            path,
            FillRule::Winding,
            true,
            tr.post_translate(-(left as f32), -(top as f32)),
        );
        for (row, src) in stamp
            .data()
            .chunks_exact(stamp.width() as usize)
            .enumerate()
        {
            let i = (top as usize + row) * line.width as usize + left as usize;
            for (dst, &a) in line.mask[i..i + src.len()].iter_mut().zip(src) {
                let v = ink.map_or(0, |tone| tone as u8);
                *dst = ((u16::from(a) * u16::from(v) + u16::from(255 - a) * u16::from(*dst) + 127)
                    / 255) as u8;
            }
        }
    }

    pub fn icon(&mut self, icon: Icon, x: f32, y: f32, size: f32, ink: Ink) {
        if y + size * 0.5 <= self.clip[0] || y - size * 0.5 >= self.clip[1] {
            return;
        }
        let mut p = PathBuilder::new();
        let segments: &[&[(f32, f32)]] = match icon {
            Icon::Minimize => &[&[(3., 10.), (17., 10.)]],
            Icon::Maximize => &[&[(4., 4.), (16., 4.), (16., 16.), (4., 16.), (4., 4.)]],
            Icon::Restore => &[
                &[(3., 7.), (13., 7.), (13., 17.), (3., 17.), (3., 7.)],
                &[(7., 4.), (7., 3.), (17., 3.), (17., 13.), (16., 13.)],
            ],
            Icon::Plus => &[&[(4., 10.), (16., 10.)], &[(10., 4.), (10., 16.)]],
            Icon::Down => &[&[(5., 8.), (10., 13.), (15., 8.)]],
            Icon::Right => &[&[(8., 5.), (13., 10.), (8., 15.)]],
            Icon::Back => &[&[(9., 4.), (3., 10.), (9., 16.)], &[(3., 10.), (17., 10.)]],
            Icon::Check => &[&[(3., 10.), (8., 15.), (17., 5.)]],
            Icon::Alert => &[&[(10., 3.), (10., 11.)], &[(10., 15.), (10., 16.)]],
            Icon::Close => &[&[(5., 5.), (15., 15.)], &[(15., 5.), (5., 15.)]],
            Icon::Search => {
                p.push_circle(8.4, 8.4, 5.7);
                &[&[(12.5, 12.5), (17., 17.)]]
            }
            Icon::Key => {
                p.push_circle(6.5, 7., 4.);
                &[
                    &[(9.5, 10.), (16.5, 17.), (18., 15.5)],
                    &[(14., 14.), (16., 12.)],
                ]
            }
            Icon::Link => {
                p.push_circle(10., 10., 7.5);
                p.move_to(10., 2.5);
                p.cubic_to(5., 6., 5., 14., 10., 17.5);
                p.cubic_to(15., 14., 15., 6., 10., 2.5);
                &[&[(3., 10.), (17., 10.)]]
            }
            Icon::Edit => &[
                &[
                    (3., 17.),
                    (4., 12.8),
                    (14., 2.8),
                    (17.2, 6.),
                    (7.2, 16.),
                    (3., 17.),
                ],
                &[(12., 5.), (15., 8.)],
            ],
            Icon::Copy => &[
                &[(6., 6.), (17., 6.), (17., 17.), (6., 17.), (6., 6.)],
                &[(3., 13.), (3., 3.), (13., 3.)],
            ],
            Icon::Box => &[
                &[
                    (10., 2.),
                    (17., 6.),
                    (17., 14.),
                    (10., 18.),
                    (3., 14.),
                    (3., 6.),
                    (10., 2.),
                ],
                &[(3., 6.), (10., 10.), (17., 6.)],
                &[(10., 10.), (10., 18.)],
            ],
            Icon::Layers => &[
                &[(2., 7.), (10., 3.), (18., 7.), (10., 11.), (2., 7.)],
                &[(2., 11.), (10., 15.), (18., 11.)],
                &[(2., 14.5), (10., 18.5), (18., 14.5)],
            ],
            Icon::Trash => &[
                &[(3., 5.), (17., 5.)],
                &[(5., 5.), (6., 17.), (14., 17.), (15., 5.)],
                &[(8., 2.5), (12., 2.5)],
                &[(8.5, 8.), (8.5, 14.)],
                &[(11.5, 8.), (11.5, 14.)],
            ],
            Icon::Reload => {
                p.move_to(16.5, 7.);
                p.cubic_to(12., -1., 2., 3., 3., 11.);
                p.cubic_to(4., 19., 15., 19., 17., 12.);
                &[&[(12., 7.), (16.5, 7.), (16.5, 2.5)]]
            }
        };
        for line in segments {
            p.move_to(line[0].0, line[0].1);
            for (x, y) in &line[1..] {
                p.line_to(*x, *y);
            }
        }
        let stroke = Stroke {
            width: 1.7,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let s = self.scale;
        if let Some(p) = p.finish().and_then(|p| p.stroke(&stroke, s)) {
            let b = r(x - size * 0.5, y - size * 0.5, size, size);
            let tr = Transform::from_scale(s, s)
                .pre_translate(b.x, b.y)
                .pre_scale(size / 20., size / 20.);
            self.stamp(b.inset(-1.), &p, tr, Some(ink));
        }
    }
    pub fn text(&mut self, b: Rect, text: &str, size: f32, c: Ink) {
        self.label(b, text, size, c, Align::Left, false);
    }
    pub fn center(&mut self, b: Rect, text: &str, size: f32, c: Ink) {
        self.label(b, text, size, c, Align::Center, true);
    }
    pub fn title(&mut self, b: Rect, text: &str, size: f32, c: Ink) {
        self.label(b, text, size, c, Align::Left, true);
    }
    fn buffer(
        &mut self,
        text: &str,
        size: f32,
        bold: bool,
        layout: Option<(f32, Align)>,
    ) -> Buffer {
        let font = size * self.scale;
        let db = &mut self.fonts.line.fonts;
        let mut buf = Buffer::new(db, Metrics::new(font, font * 1.55));
        buf.set_wrap(db, Wrap::None);
        if let Some((width, _)) = layout {
            buf.set_ellipsize(db, Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
            buf.set_size(db, Some((width * self.scale).max(1.)), None);
        }
        let attr = Attrs::new().family(Family::SansSerif).weight(if bold {
            Weight::SEMIBOLD
        } else {
            Weight::NORMAL
        });
        buf.set_text(db, text, &attr, Shaping::Advanced, layout.map(|(_, a)| a));
        buf.shape_until_scroll(db, true);
        buf
    }
    pub fn width(&mut self, text: &str, size: f32) -> f32 {
        self.buffer(text, size, true, None)
            .layout_runs()
            .next()
            .map_or(0., |r| r.line_w / self.scale)
    }
    // Wrap a diagnostic once with the same font and scale used for
    // painting. Long configuration IDs must also break without spaces.
    pub fn lines(&mut self, text: &str, width: f32, size: f32) -> Vec<String> {
        let mut buf = self.buffer(text, size, false, None);
        let db = &mut self.fonts.line.fonts;
        buf.set_wrap(db, Wrap::WordOrGlyph);
        buf.set_size(db, Some(width * self.scale), None);
        buf.shape_until_scroll(db, true);
        buf.layout_runs()
            .filter_map(|run| {
                let start = run.glyphs.iter().map(|g| g.start).min()?;
                let end = run.glyphs.iter().map(|g| g.end).max()?;
                Some(run.text[start..end].to_owned())
            })
            .collect()
    }
    fn label(&mut self, b: Rect, text: &str, size: f32, c: Ink, align: Align, bold: bool) {
        if b.w <= 0. || text.is_empty() || b.clip(self.clip).h <= 0. {
            return;
        }
        let buf = self.buffer(text, size, bold, Some((b.w, align)));
        self.glyphs(b, &buf, c, 0.);
    }
    pub fn field_text(&mut self, b: Rect, input: &crate::input::Input) {
        let (text, index) = input.display_text();
        let mut buf = self.buffer(&text, 14., false, None);
        let mut e = Editor::new(&mut buf);
        let mut x = |i| {
            e.set_cursor(Cursor::new(0, i));
            e.cursor_position().map_or(0, |p| p.0) as f32 / self.scale
        };
        let caret = x(index);
        let range = input.range();
        let shift = (caret - b.w + 3.).max(0.);
        if input.selected() {
            let (a, z) = (x(range.start) - shift, x(range.end) - shift);
            let start = a.min(z).clamp(0., b.w);
            let width = (a.max(z).clamp(0., b.w) - start).max(0.);
            self.wash(
                r(b.x + start, b.y + (b.h - 21.) / 2., width, 21.),
                3.,
                0x629eff,
                112,
            );
        }
        self.glyphs(b, &buf, Ink::Strong, shift);
        let left = b.x + caret - shift;
        self.wash(r(left, b.y + (b.h - 18.) / 2., 1.4, 18.), 0., 0x3c89ff, 255);
        self.fonts.caret = [left, b.y + b.h - 4.];
        self.fonts.active = Some((buf, (b.x - shift) * self.scale));
    }
    fn glyphs(&mut self, b: Rect, buf: &Buffer, c: Ink, shift: f32) {
        let s = self.scale;
        let y0 = ((b.y + b.h * 0.5) * s - buf.metrics().line_height * 0.5).round() as i32;
        let x0 = ((b.x - shift) * s).round() as i32;
        let (w, h) = (self.pix.width() as i32, self.pix.height() as i32);
        let clip = b.clip(self.clip);
        let left = ((b.x * s).round() as i32).max(0);
        let right = (((b.x + b.w) * s).round() as i32).min(w);
        let top = ((clip.y * s).round() as i32).max(0);
        let bottom = (((clip.y + clip.h) * s).round() as i32).min(h);
        let target = &mut self.fonts.line.mask;
        buf.draw(
            &mut self.fonts.line.fonts,
            &mut self.fonts.cache,
            Color::rgb(255, 255, 255),
            |x, y, dx, dy, ink| {
                for row in (y0 + y).max(top)..(y0 + y + dy as i32).min(bottom) {
                    for col in (x0 + x).max(left)..(x0 + x + dx as i32).min(right) {
                        let i = (row * w + col) as usize;
                        let a = (u16::from(ink.a()) * u16::from(c as u8) + 127) / 255;
                        target[i] = target[i].max(a as u8);
                    }
                }
            },
        );
    }
}
