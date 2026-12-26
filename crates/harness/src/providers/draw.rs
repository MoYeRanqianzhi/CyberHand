//! Logical-pixel geometry is shared by focus, pointer targeting and paint.
//! A form has dense text and credentials, so it uses an opaque system-theme
//! surface. Soft gradients are local artwork, never desktop captures.
use cosmic_text::{
    Align, Attrs, Buffer, Color, Cursor, Edit, Editor, Ellipsize, EllipsizeHeightLimit, Family,
    FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    PixmapMut, Point, SpreadMode, Stroke, Transform,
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

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: u32,
    pub card: u32,
    pub text: u32,
    pub sub: u32,
    pub muted: u32,
    pub line: u32,
    pub accent: u32,
    pub selected: u32,
    pub hover: u32,
    pub green: u32,
    pub good: u32,
    pub danger: u32,
}

impl Theme {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                bg: 0x161922,
                card: 0x212632,
                text: 0xf1f4fc,
                sub: 0xb5bed2,
                muted: 0x959fb6,
                line: 0x363e50,
                accent: 0xa2bcff,
                selected: 0x2c3a60,
                hover: 0x2b3244,
                green: 0x71ddc0,
                good: 0x193f3c,
                danger: 0xff989d,
            }
        } else {
            Self {
                dark,
                bg: 0xf7f9fd,
                card: 0xffffff,
                text: 0x182438,
                sub: 0x4c5a74,
                muted: 0x64728b,
                line: 0xdde4f0,
                accent: 0x335fc8,
                selected: 0xe3ecff,
                hover: 0xeef3fc,
                green: 0x147b66,
                good: 0xe2f7f0,
                danger: 0xbb3d48,
            }
        }
    }
}

pub struct Fonts {
    pub db: FontSystem,
    cache: SwashCache,
    // Retain only the active field's shaped glyphs. Hit testing uses the
    // very same advances and horizontal scroll as its rendered selection.
    active: Option<(Buffer, f32)>,
    pub caret: [f32; 2],
}

impl Fonts {
    pub fn new(db: FontSystem) -> Self {
        Self {
            db,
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
    pub theme: Theme,
    pub pix: &'a mut Pixmap,
    pub fonts: &'a mut Fonts,
    pub scale: f32,
    pub clip: [f32; 2],
}

pub(super) fn color(c: u32, a: u8) -> tiny_skia::Color {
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
    Plus,
    Search,
    Down,
    Right,
    Back,
    Check,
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
    pub fn fill(&mut self, b: Rect, d: f32, c: u32) {
        self.shade(b, d, c, c, 255);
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
    pub fn outline(&mut self, b: Rect, d: f32, c: u32, width: f32) {
        if b.clip(self.clip).h <= 0. {
            return;
        }
        if let Some(path) = rounded(b.inset(width * 0.5), d - width * 0.5)
            && let Some((mut pix, tr)) = self.slice()
        {
            let mut paint = Paint::default();
            paint.set_color(color(c, 255));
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
    pub fn icon(&mut self, icon: Icon, x: f32, y: f32, size: f32, c: u32) {
        let mut p = PathBuilder::new();
        let segments: &[&[(f32, f32)]] = match icon {
            Icon::Plus => &[&[(4., 10.), (16., 10.)], &[(10., 4.), (10., 16.)]],
            Icon::Down => &[&[(5., 8.), (10., 13.), (15., 8.)]],
            Icon::Right => &[&[(8., 5.), (13., 10.), (8., 15.)]],
            Icon::Back => &[&[(9., 4.), (3., 10.), (9., 16.)], &[(3., 10.), (17., 10.)]],
            Icon::Check => &[&[(3., 10.), (8., 15.), (17., 5.)]],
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
        if let Some(path) = p.finish()
            && let Some((mut pix, tr)) = self.slice()
        {
            let mut paint = Paint::default();
            paint.set_color(color(c, 255));
            let stroke = Stroke {
                width: 1.7,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            pix.stroke_path(
                &path,
                &paint,
                &stroke,
                tr.pre_translate(x - size / 2., y - size / 2.)
                    .pre_scale(size / 20., size / 20.),
                None,
            );
        }
    }
    pub fn text(&mut self, b: Rect, text: &str, size: f32, c: u32) {
        self.label(b, text, size, c, Align::Left, false);
    }
    pub fn center(&mut self, b: Rect, text: &str, size: f32, c: u32) {
        self.label(b, text, size, c, Align::Center, true);
    }
    pub fn title(&mut self, b: Rect, text: &str, size: f32, c: u32) {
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
        let db = &mut self.fonts.db;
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
        let db = &mut self.fonts.db;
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
    fn label(&mut self, b: Rect, text: &str, size: f32, c: u32, align: Align, bold: bool) {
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
            self.fill(
                r(b.x + start, b.y + (b.h - 21.) / 2., width, 21.),
                2.,
                if self.theme.dark { 0x435986 } else { 0xc9ddff },
            );
        }
        self.glyphs(b, &buf, self.theme.text, shift);
        let left = b.x + caret - shift;
        self.fill(
            r(left, b.y + (b.h - 18.) / 2., 1.4, 18.),
            0.,
            self.theme.accent,
        );
        self.fonts.caret = [left, b.y + b.h - 4.];
        self.fonts.active = Some((buf, (b.x - shift) * self.scale));
    }
    fn glyphs(&mut self, b: Rect, buf: &Buffer, c: u32, shift: f32) {
        let s = self.scale;
        let y0 = ((b.y + b.h * 0.5) * s - buf.metrics().line_height * 0.5).round() as i32;
        let x0 = ((b.x - shift) * s).round() as i32;
        let (w, h) = (self.pix.width() as i32, self.pix.height() as i32);
        let clip = b.clip(self.clip);
        let left = ((b.x * s).round() as i32).max(0);
        let right = (((b.x + b.w) * s).round() as i32).min(w);
        let top = ((clip.y * s).round() as i32).max(0);
        let bottom = (((clip.y + clip.h) * s).round() as i32).min(h);
        let target = self.pix.data_mut();
        buf.draw(
            &mut self.fonts.db,
            &mut self.fonts.cache,
            Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8),
            |x, y, dx, dy, ink| {
                for row in (y0 + y).max(top)..(y0 + y + dy as i32).min(bottom) {
                    for col in (x0 + x).max(left)..(x0 + x + dx as i32).min(right) {
                        let i = ((row * w + col) * 4) as usize;
                        let a = ink.a() as u16;
                        for (p, src) in target[i..i + 3].iter_mut().zip([ink.r(), ink.g(), ink.b()])
                        {
                            *p = ((u16::from(*p) * (255 - a) + u16::from(src) * a + 127) / 255)
                                as u8;
                        }
                    }
                }
            },
        );
    }
}
