//! Both native windows consume the same small premultiplied bitmap. The tip
//! stays on a physical pixel even when the label switches sides at an edge.
use super::View;
use crate::desktop::Point;
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::{Context, Result};
use memmap2::Mmap;
use std::{
    fs::OpenOptions,
    time::{Duration, Instant},
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PremultipliedColorU8, Transform};

pub struct Renderer {
    pub(super) scale: f32,
    font: Option<FontFile>,
}

/// Paint an embedded application's coordinate pointer on its native overlay
/// thread. The host supplies only artwork. The desktop keeps control of the
/// hotspot, input transparency, labels, capture exclusion and restoration.
/// Avoid blocking or doing I/O here. Moves reuse the last completed frame.
pub type PointerPainter = fn(&mut PointerFrame<'_>);

/// One application-painted frame. The bitmap already includes the label.
/// Draw in physical pixels relative to the real pointer, in a square with
/// a 32 logical pixel radius. Positive x goes right and positive y goes down.
pub struct PointerFrame<'a> {
    /// Physical pixels per logical pixel for the monitor containing the tip.
    pub scale: f32,
    /// Time since the first frame of this presentation.
    pub elapsed: Duration,
    /// Distance from the current tip to a recent press, in physical pixels,
    /// and the time since it completed. The effect ends after 550 ms.
    pub press: Option<(Point, Duration)>,
    radius: i32,
    offset: Point,
    image: &'a mut Pixmap,
}

impl PointerFrame<'_> {
    /// Composite a straight-alpha RGBA pixel over the current frame. The
    /// native surfaces consume premultiplied color on both platforms.
    #[inline]
    pub fn blend(&mut self, [x, y]: Point, [r, g, b, a]: [u8; 4]) {
        let radius = self.radius;
        if a == 0 || !(-radius..radius).contains(&x) || !(-radius..radius).contains(&y) {
            return;
        }
        let x = (x + self.offset[0]) as usize;
        let y = (y + self.offset[1]) as usize;
        let index = y * self.image.width() as usize + x;
        let pixel = &mut self.image.pixels_mut()[index];
        let mix = |src: u8, old: u8| {
            ((src as u16 * a as u16 + old as u16 * (255 - a as u16) + 127) / 255) as u8
        };
        *pixel = PremultipliedColorU8::from_rgba(
            mix(r, pixel.red()),
            mix(g, pixel.green()),
            mix(b, pixel.blue()),
            mix(255, pixel.alpha()),
        )
        .expect("source-over preserves premultiplied alpha");
    }
}

/// The font raster and caption shadows are invariant across an animation.
/// Keep a single clean layer, including the exact physical hotspot, and
/// redraw only the small area around the pointer. No frame queue is needed.
pub(super) struct Animation {
    paint: PointerPainter,
    start: Instant,
    motion: Instant,
    pub(super) next: Option<Instant>,
    press: Option<(Point, Instant)>,
    pub(super) layer: Option<Pixmap>,
}

impl Animation {
    pub fn new(paint: PointerPainter) -> Self {
        let now = Instant::now();
        Self {
            paint,
            start: now,
            motion: now,
            next: None,
            press: None,
            layer: None,
        }
    }

    // Deliver moves immediately, even between animation frames. The first
    // update after a quiet interval restarts the sheen. Let the display
    // sleep once the pointer has settled and the click ring has faded.
    pub fn due(&mut self, at: Point, moved: bool, pressed: bool, now: Instant) -> bool {
        if pressed {
            self.press = Some((at, now));
        }
        if moved || pressed {
            self.motion = now;
        }
        let fresh = self.next.is_none() && moved;
        if !pressed && !fresh && self.next.is_none_or(|deadline| now < deadline) {
            return false;
        }
        if self
            .press
            .is_some_and(|(_, start)| now.duration_since(start) >= Duration::from_millis(550))
        {
            self.press = None;
        }
        let period = if self.press.is_some() { 16 } else { 33 };
        self.next = (now.duration_since(self.motion) < Duration::from_millis(1250))
            .then(|| now + Duration::from_millis(period));
        true
    }

    pub fn frame(&self, placement: &Placement, at: Point, scale: f32, now: Instant) -> Pixmap {
        let mut image = self
            .layer
            .as_ref()
            .expect("paint after label layout")
            .clone();
        let press = self
            .press
            .map(|([x, y], start)| ([x - at[0], y - at[1]], now.duration_since(start)));
        (self.paint)(&mut PointerFrame {
            image: &mut image,
            scale,
            elapsed: now.duration_since(self.start),
            press,
            radius: (32. * scale).floor() as i32,
            offset: placement.offset,
        });
        image
    }
}

// A CJK font collection can exceed 18 MiB. Keep a read-only file view
// during a burst and fault in just the tables and glyphs the label uses.
// A parsed face borrows this mapping only while drawing a new bitmap.
pub(super) struct FontFile {
    bytes: Mmap,
    index: u32,
}

impl FontFile {
    fn open(path: &str, index: u32) -> Option<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
            // Prevent in-place writes while permitting atomic replacement.
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        }
        let file = options.open(path).ok()?;
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
                return None;
            }
        }
        // SAFETY: only system-installed fonts at the fixed paths below are
        // mapped. Windows retains the read-only sharing mode for the view.
        // On Linux we trust the administrator to replace packaged, root-owned
        // fonts by rename, never to truncate a mapped file in place.
        let bytes = unsafe { Mmap::map(&file).ok()? };
        let font = Self { bytes, index };
        // A missing face in a collection must still try the next system font.
        font.face()?;
        Some(font)
    }

    fn face(&self) -> Option<FontRef<'_>> {
        FontRef::try_from_slice_and_index(&self.bytes, self.index).ok()
    }
}

// A window owns the last uploaded pixels. Moving it is enough until a
// caption, pulse, or edge forces a different bitmap. Keep the exact rounded
// hotspot used by the rasterizer, including at fractional DPI scales.
pub struct Placement {
    view: View,
    offset: Point,
    limit: [f32; 2],
    flipped: [bool; 2],
}

impl Placement {
    pub fn origin(&self, at: Point) -> Point {
        [at[0] - self.offset[0], at[1] - self.offset[1]]
    }

    pub fn reuse(&self, view: &View, at: Point) -> Option<Point> {
        let old = &self.view;
        (old.follow == view.follow
            && old.custom == view.custom
            && old.pulse == view.pulse
            && old.name == view.name
            && old.title == view.title
            && old.summary == view.summary
            && old.color == view.color
            && self.flipped == std::array::from_fn(|i| at[i] as f32 > self.limit[i]))
        .then(|| self.origin(at))
    }
}

// A connected pointer with action summaries alternates between the
// action and the waiting caption. Keep only those two native images.
// The placement of the uploaded one stays with the window so moving
// an unchanged pointer never requires another pixel upload.
pub(super) struct Captions<T> {
    uploaded: Option<T>,
    previous: Option<(T, Placement)>,
}

impl<T> Default for Captions<T> {
    fn default() -> Self {
        Self {
            uploaded: None,
            previous: None,
        }
    }
}

impl<T> Captions<T> {
    pub fn take(&mut self, view: &View, at: Point) -> Option<(T, Placement)> {
        // The same appearance and edge checks apply in either position.
        // A miss also evicts the older entry before any new allocation.
        self.previous
            .take()
            .filter(|(_, placement)| placement.reuse(view, at).is_some())
    }

    pub fn record(&mut self, view: &View, image: T, bytes: usize, old: Option<Placement>) {
        // Keep the cap independent of font dimensions and monitor DPI.
        // Other views use only the bitmap already held by the window.
        if view.connected && view.follow && !view.summary.is_empty() && bytes <= 256 << 10 {
            self.previous = self.uploaded.replace(image).zip(old);
        } else {
            *self = Self::default();
        }
    }
}

pub(super) fn font(chinese: bool) -> Option<FontFile> {
    #[cfg(windows)]
    let fonts = {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        [
            (format!("{root}/Fonts/msyh.ttc"), 0),
            (format!("{root}/Fonts/segoeui.ttf"), 0),
        ]
    };
    #[cfg(target_os = "linux")]
    let fonts = [
        (
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".to_string(),
            2,
        ),
        (
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".to_string(),
            0,
        ),
    ];
    // Short name-only invocations avoid loading a large CJK collection.
    let start = usize::from(!chinese);
    fonts
        .iter()
        .cycle()
        .skip(start)
        .take(fonts.len())
        .find_map(|(path, index)| FontFile::open(path, *index))
}

fn rgb(n: u32, a: u8) -> Color {
    Color::from_rgba8((n >> 16) as u8, (n >> 8) as u8, n as u8, a)
}
fn ink(fill: u32) -> u32 {
    let linear = |n: u32| {
        let x = (n & 255) as f32 / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    if linear(fill >> 16) * 0.2126 + linear(fill >> 8) * 0.7152 + linear(fill) * 0.0722 > 0.179 {
        0x08090a
    } else {
        0xffffff
    }
}
fn shape(pix: &mut Pixmap, builder: PathBuilder, color: Color, transform: Transform) {
    let mut paint = Paint::default();
    paint.set_color(color);
    pix.fill_path(
        &builder.finish().unwrap(),
        &paint,
        FillRule::Winding,
        transform,
        None,
    );
}

fn rounded(pix: &mut Pixmap, [x, y, w, h]: [f32; 4], r: f32, color: Color, tr: Transform) {
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.quad_to(x + w, y, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.quad_to(x + w, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.quad_to(x, y + h, x, y + h - r);
    b.line_to(x, y + r);
    b.quad_to(x, y, x + r, y);
    b.close();
    shape(pix, b, color, tr);
}

impl Renderer {
    // One renderer per font selection, never per label or per task.
    pub fn slot(v: &View) -> usize {
        if v.name.is_empty() {
            0
        } else if v.name.is_ascii() && v.title.is_empty() && v.summary.is_empty() {
            1
        } else {
            2
        }
    }
    pub fn new(scale: f32, v: &View) -> Self {
        Self {
            scale,
            font: match Self::slot(v) {
                0 => None,
                slot => font(slot == 2),
            },
        }
    }
}

struct Label<'a> {
    scale: f32,
    font: Option<FontRef<'a>>,
}

impl Label<'_> {
    // Use the same scale for measurement and rasterization. ab_glyph's
    // pixel height includes ascent and descent, unlike the CSS em size.
    fn width(&self, s: &str) -> f32 {
        let Some(font) = &self.font else { return 0.0 };
        let f = font.as_scaled(14. * self.scale);
        s.chars().map(|c| f.h_advance(f.glyph_id(c))).sum::<f32>() / self.scale
    }
    fn draw(&self, pix: &mut Pixmap, s: &str, x: f32, y: f32, color: u32) {
        let Some(font) = &self.font else { return };
        let f = font.as_scaled(14. * self.scale);
        let mut pos = point((x * self.scale).round(), (y * self.scale).round());
        let (w, h) = (pix.width() as i32, pix.height() as i32);
        for c in s.chars() {
            let id = f.glyph_id(c);
            if let Some(g) = font.outline_glyph(id.with_scale_and_position(f.scale(), pos)) {
                let start = g.px_bounds().min;
                g.draw(|dx, dy, alpha| {
                    let (i, j) = (start.x as i32 + dx as i32, start.y as i32 + dy as i32);
                    if i < 0 || j < 0 || i >= w || j >= h {
                        return;
                    }
                    let p = &mut pix.pixels_mut()[(j * w + i) as usize];
                    let blend = |c: u8, v: u32| {
                        (c as f32 * (1. - alpha) + (v & 255) as f32 * alpha).round() as u8
                    };
                    *p = PremultipliedColorU8::from_rgba(
                        blend(p.red(), color >> 16),
                        blend(p.green(), color >> 8),
                        blend(p.blue(), color),
                        255,
                    )
                    .unwrap();
                });
            }
            pos.x += f.h_advance(id);
        }
    }
}

impl FontFile {
    // Size and wrap before allocating a bitmap. Each displayed line has
    // its own baseline. A clipped paragraph must not spill to a different
    // output or make the renderer allocate the width of unwrapped text.
    pub(super) fn card(&self, text: &str, color: u32, size: f32, bounds: Point) -> Result<Pixmap> {
        let scale = size / 14.;
        let label = Label {
            scale,
            font: self.face(),
        };
        let pad = (size * 0.32).ceil();
        let advance = (size * 1.15).ceil();
        let limit = bounds[0] as f32 - 2. * pad;
        let mut lines = Vec::new();
        let mut width = 0f32;
        for paragraph in text.lines() {
            let mut start = 0;
            let mut used = 0.;
            for (index, c) in paragraph.char_indices() {
                let next = label.width(c.encode_utf8(&mut [0; 4])) * scale;
                if used > 0. && used + next > limit {
                    lines.push(&paragraph[start..index]);
                    width = width.max(used);
                    start = index;
                    used = 0.;
                }
                used += next;
            }
            lines.push(&paragraph[start..]);
            width = width.max(used);
        }
        let w = (width + 2. * pad).ceil();
        let h = advance * lines.len() as f32 + 2. * pad;
        anyhow::ensure!(
            w <= bounds[0] as f32 && h <= bounds[1] as f32,
            "text exceeds display"
        );
        let mut pix = Pixmap::new(w as u32, h as u32).context("invalid text dimensions")?;
        let background = if ink(color) == 0xffffff {
            0xffffff
        } else {
            0x111827
        };
        rounded(
            &mut pix,
            [0., 0., w, h],
            pad,
            rgb(background, 250),
            Transform::identity(),
        );
        for (n, line) in lines.iter().enumerate() {
            let baseline = pad + advance * n as f32 + size * 0.86;
            label.draw(&mut pix, line, pad / scale, baseline / scale, color);
        }
        Ok(pix)
    }
}

impl Renderer {
    pub fn render(&self, v: &View, at: Point, screen: Point) -> Result<(Pixmap, Placement)> {
        let s = self.scale;
        let text = Label {
            scale: s,
            font: self.font.as_ref().and_then(FontFile::face),
        };
        let mut name = v.name.clone();
        if text.width(&name) > 105. {
            while !name.is_empty() && text.width(&name) > 94. {
                name.pop();
            }
            name.push('…');
        }
        let nw = text.width(&name);
        let tw = if v.title.is_empty() {
            0.
        } else {
            13. + text.width(&v.title)
        };
        let w = (nw + tw).max(text.width(&v.summary)).ceil() + 16.;
        // A semantic pointer often marks one of several tightly stacked rows.
        // Tuck a single caption beside the arrow, in the gap below the text.
        // A second line needs the full badge and its original vertical offset.
        let (dx, dy, h, baseline) = if !v.summary.is_empty() {
            (17., 17., 35., 14.)
        } else if v.follow {
            (17., 17., 20., 14.)
        } else {
            (19., 6., 17., 12.)
        };
        let dx = if v.custom { 21. } else { dx };
        let label = !name.is_empty() && text.font.is_some();
        let limit = if label {
            [
                screen[0] as f32 - (w + dx + 5.) * s,
                screen[1] as f32 - (h + dy + 5.) * s,
            ]
        } else {
            [f32::INFINITY; 2]
        };
        let flipped = std::array::from_fn(|i| at[i] as f32 > limit[i]);
        let x = if flipped[0] { -w - 6. } else { dx };
        let y = if flipped[1] { -h - 6. } else { dy };
        let (mut ox, mut oy, mut right, mut bottom) = if label {
            (
                (4. - x).max(8.),
                (4. - y).max(8.),
                (x + w + 4.).max(25.),
                (y + h + 5.).max(25.),
            )
        } else {
            (8., 8., 25., 25.)
        };
        if v.custom {
            ox = ox.max(32.);
            oy = oy.max(32.);
            right = right.max(32.);
            bottom = bottom.max(32.);
        }
        let placement = Placement {
            // A raster does not need the connection's wake handle.
            view: View {
                idle: None,
                settle: None,
                ..v.clone()
            },
            offset: [(s * ox).round() as i32, (s * oy).round() as i32],
            limit,
            flipped,
        };
        let mut pix = Pixmap::new(
            ((ox + right) * s).ceil() as u32,
            ((oy + bottom) * s).ceil() as u32,
        )
        .context("invalid cursor size")?;
        let tr = Transform::from_row(s, 0., 0., s, (ox * s).round(), (oy * s).round());
        if label {
            for i in 1..=3 {
                let a = i as f32;
                rounded(
                    &mut pix,
                    [x - a, y - a + 1., w + 2. * a, h + 2. * a],
                    8. + a,
                    rgb(0, 14),
                    tr,
                );
            }
            rounded(&mut pix, [x, y, w, h], 8., rgb(v.color, 255), tr);
            let fg = ink(v.color);
            text.draw(&mut pix, &name, ox + x + 8., oy + y + baseline, fg);
            if !v.title.is_empty() {
                rounded(
                    &mut pix,
                    [x + nw + 14., y + baseline - 8., 0.9, 9.],
                    0.3,
                    rgb(fg, 100),
                    tr,
                );
                text.draw(&mut pix, &v.title, ox + x + nw + 21., oy + y + baseline, fg);
            }
            text.draw(&mut pix, &v.summary, ox + x + 8., oy + y + 28., fg);
        }
        // The application composites each frame on a copy of the clean
        // label. The standard pointer path allocates no animation layer.
        if v.custom {
            return Ok((pix, placement));
        }
        // The glow is the only click feedback; the black system pointer and
        // each accessibility cursor retain their identity during a press.
        let glow = if v.follow { 0x388aff } else { v.color };
        for radius in 8..=14 {
            let mut b = PathBuilder::new();
            b.push_circle(6., 6., radius as f32);
            shape(&mut pix, b, rgb(glow, if v.pulse { 17 } else { 6 }), tr);
        }
        for (scale, offset, drop, fill) in [
            (1.06, -0.45, 1., rgb(0, 54)),
            (1., 0., 0., rgb(0xffffff, 255)),
            (0.79, 1.6, 0., rgb(v.color, 255)),
        ] {
            let mut b = PathBuilder::new();
            b.move_to(0., 2.4);
            b.quad_to(-1.1, -1.1, 2.4, 0.);
            b.line_to(15.3, 4.9);
            b.quad_to(18.8, 6.6, 15.2, 8.3);
            b.line_to(10.9, 9.5);
            b.quad_to(9.8, 9.8, 9.5, 10.9);
            b.line_to(8.3, 15.2);
            b.quad_to(6.6, 18.8, 4.9, 15.3);
            b.close();
            shape(
                &mut pix,
                b,
                fill,
                tr.pre_translate(offset, offset + drop)
                    .pre_scale(scale, scale),
            );
        }
        Ok((pix, placement))
    }
}

// Both native surfaces expect premultiplied BGRA. Once rasterization is
// complete, swap channels in the original allocation before uploading it.
pub fn bgra(pix: Pixmap) -> Vec<u8> {
    let mut bytes = pix.take();
    for p in bytes.as_chunks_mut::<4>().0 {
        p.swap(0, 2)
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_tip_and_press_stay_in_physical_pixels_across_label_flips() -> Result<()> {
        fn paint(frame: &mut PointerFrame<'_>) {
            frame.blend([0, 0], [40, 160, 240, 128]);
            if let Some((point, _)) = frame.press {
                frame.blend(point, [255, 255, 255, 255]);
            }
            // Bounds checking must happen before adding the hotspot.
            frame.blend([i32::MIN, i32::MAX], [255; 4]);
        }
        let mut view = View {
            custom: true,
            follow: true,
            name: "CyberHand".into(),
            ..Default::default()
        };
        for scale in [1., 1.125, 1.25, 1.5, 1.75, 2., 2.375, 3.] {
            let renderer = Renderer::new(scale, &view);
            for at in [[-1900, -200], [-1, 10], [-1, 799], [-1100, 799]] {
                let mut animation = Animation::new(paint);
                let start = animation.start;
                let (layer, placement) = renderer.render(&view, at, [0, 800])?;
                animation.layer = Some(layer);
                let old = [at[0] + 4, at[1] + 3];
                assert!(animation.due(old, true, true, start));
                let now = start + Duration::from_millis(18);
                assert!(animation.due(at, true, false, now));
                let image = animation.frame(&placement, at, scale, now);
                let [l, t] = placement.origin(at);
                let tip = image.pixel((at[0] - l) as u32, (at[1] - t) as u32).unwrap();
                assert_eq!(
                    [tip.red(), tip.green(), tip.blue(), tip.alpha()],
                    [20, 80, 120, 128]
                );
                assert_eq!(
                    image
                        .pixel((old[0] - l) as u32, (old[1] - t) as u32)
                        .unwrap()
                        .alpha(),
                    255
                );
                view.custom = false;
                assert!(placement.reuse(&view, at).is_none());
                view.custom = true;
            }
        }
        Ok(())
    }

    #[test]
    fn animation_has_no_idle_deadline_and_a_press_never_replays() {
        let mut animation = Animation::new(|_| {});
        let point = [12, 34];
        let start = animation.start;
        let mut step = |ms, moved, press| {
            let due = animation.due(point, moved, press, start + Duration::from_millis(ms));
            (due, animation.next.is_some(), animation.press.is_some())
        };
        assert_eq!(step(0, true, false), (true, true, false));
        assert_eq!(step(8, true, false), (false, true, false));
        assert_eq!(step(9, false, true), (true, true, true));
        assert_eq!(step(25, false, false), (true, true, true));
        assert_eq!(step(559, false, false), (true, true, false));
        assert_eq!(step(1300, false, false), (true, false, false));
        assert_eq!(step(9000, false, false), (false, false, false));
        assert_eq!(step(9020, true, false), (true, true, false));
    }

    #[test]
    fn moves_reuse_only_the_matching_side_and_appearance() -> Result<()> {
        let view = View {
            follow: true,
            name: "CyberHand".into(),
            ..Default::default()
        };
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let renderer = Renderer::new(scale, &view);
            let screen = [1280, 800];
            let (_, old) = renderer.render(&view, [300, 300], screen)?;
            let next = [345, 298];
            let (_, fresh) = renderer.render(&view, next, screen)?;
            assert_eq!(old.reuse(&view, next), Some(fresh.origin(next)));
            if renderer.font.is_some() {
                for edge in [[1279, 250], [200, 799], [1279, 799]] {
                    assert!(old.reuse(&view, edge).is_none());
                    let (_, flipped) = renderer.render(&view, edge, screen)?;
                    assert!(flipped.reuse(&view, next).is_none());
                }
            }
            let mut other = view.clone();
            other.pulse = true;
            assert!(old.reuse(&other, next).is_none());
            other.pulse = false;
            other.name.push('!');
            assert!(old.reuse(&other, next).is_none());
        }
        Ok(())
    }
    #[test]
    fn alternating_captions_reuse_only_exact_pixels_within_budget() -> Result<()> {
        let mut active = View {
            name: "CyberHand".into(),
            title: "Action".into(),
            summary: "Working".into(),
            connected: true,
            follow: true,
            color: 0x2563eb,
            ..Default::default()
        };
        let waiting = View {
            summary: "Waiting".into(),
            ..active.clone()
        };
        let renderer = Renderer::new(1.25, &active);
        let screen = [1280, 800];
        let mut captions = Captions::<Pixmap>::default();
        let mut placed = None;
        for (i, view) in [&active, &waiting, &active, &waiting]
            .into_iter()
            .enumerate()
        {
            let at = [200 + i as i32, 300];
            let expected = renderer.render(view, at, screen)?;
            let cached = captions.take(view, at);
            assert_eq!(cached.is_some(), i >= 2);
            let (pix, placement) = match cached {
                Some(pair) => {
                    assert_eq!(pair.0.data(), expected.0.data());
                    assert_eq!(pair.1.origin(at), expected.1.origin(at));
                    pair
                }
                None => expected,
            };
            let bytes = pix.data().len();
            captions.record(view, pix, bytes, placed.replace(placement));
        }

        // The previous caption is the action. A new title, summary,
        // highlight or monitor edge can change the pixels at the tip.
        let previous = &captions.previous.as_ref().unwrap().1;
        for changed in [
            View {
                title: "Other".into(),
                ..active.clone()
            },
            View {
                summary: "Changed".into(),
                ..active.clone()
            },
            View {
                pulse: true,
                ..active.clone()
            },
            View {
                color: 0,
                ..active.clone()
            },
        ] {
            assert!(previous.reuse(&changed, [200, 300]).is_none());
        }
        if renderer.font.is_some() {
            assert!(previous.reuse(&active, [1279, 799]).is_none());
        }
        active.name.push('!');
        assert!(captions.take(&active, [200, 300]).is_none());
        assert!(captions.previous.is_none());
        let big = Pixmap::new(257, 256).unwrap();
        let bytes = big.data().len();
        captions.record(&active, big, bytes, placed);
        assert!(captions.uploaded.is_none());
        active.connected = false;
        captions.record(&active, Pixmap::new(20, 20).unwrap(), 20 * 20 * 4, None);
        assert!(captions.uploaded.is_none());
        Ok(())
    }

    #[test]
    fn single_line_badge_fits_between_neighboring_labels() -> Result<()> {
        let view = View {
            name: "CyberHand".into(),
            color: 0x2563eb,
            ..Default::default()
        };
        for scale in [1., 1.5, 2.] {
            let renderer = Renderer::new(scale, &view);
            let (pix, placement) = renderer.render(&view, [100, 100], [1280, 800])?;
            let [left, top] = placement.origin([100, 100]);
            // In a compact list with 29-pixel row spacing, labels occupy
            // roughly five pixels above and below each row's center. Keep
            // the solid badge out of both lines, allowing a faint shadow.
            for (i, p) in pix.pixels().iter().enumerate() {
                let x = left + (i % pix.width() as usize) as i32;
                let y = top + (i / pix.width() as usize) as i32;
                if (x - 100) as f32 > 19. * scale && p.alpha() >= 128 {
                    assert!((5.0..24.0).contains(&((y - 100) as f32 / scale)));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn hotspot_and_palette() -> Result<()> {
        for color in [0, 0x2563eb, 0xc2410c, 0xffffff] {
            let v = View {
                color,
                name: "CyberHand".into(),
                title: "检查界面".into(),
                summary: "单击".into(),
                ..Default::default()
            };
            for scale in [1., 1.5, 2.] {
                let r = Renderer::new(scale, &v);
                for at in [[0, 0], [1279, 0], [0, 799], [1279, 799], [510, 310]] {
                    let (pix, placement) = r.render(&v, at, [1280, 800])?;
                    let pos = placement.origin(at);
                    assert_eq!(placement.reuse(&v, at), Some(pos));
                    let [x, y] = [at[0] - pos[0], at[1] - pos[1]];
                    assert!(pix.pixel(x as u32, y as u32).unwrap().alpha() > 100);
                    let sample = pix
                        .pixel(
                            (x as f32 + 6. * scale) as u32,
                            (y as f32 + 6. * scale) as u32,
                        )
                        .unwrap();
                    assert_eq!(
                        [sample.red(), sample.green(), sample.blue()],
                        [(color >> 16) as u8, (color >> 8) as u8, color as u8]
                    );
                    // The entire label must fit; the arrow itself can extend
                    // past the monitor edge just like a native mouse pointer.
                    for (i, p) in pix.pixels().iter().enumerate() {
                        let (dx, dy) = (
                            (i % pix.width() as usize) as i32,
                            (i / pix.width() as usize) as i32,
                        );
                        if p.alpha() > 220
                            && ((dx - x).abs().max((dy - y).abs()) as f32) > 19. * scale
                        {
                            assert!(
                                (0..1280).contains(&(pos[0] + dx))
                                    && (0..800).contains(&(pos[1] + dy))
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }
    #[test]
    fn preview() -> Result<()> {
        let Some(path) = std::env::var_os("CYBERHAND_PREVIEW") else {
            return Ok(());
        };
        let mut canvas = Pixmap::new(1280, 352).unwrap();
        canvas.fill(rgb(0xf5f6f8, 255));
        rounded(
            &mut canvas,
            [0., 176., 1280., 176.],
            0.,
            rgb(0x222529, 255),
            Transform::identity(),
        );
        for (i, color) in [0, 0x2563eb, 0x007963, 0xc2410c].into_iter().enumerate() {
            let v = View {
                color,
                follow: i == 0,
                name: "CyberHand".into(),
                title: if i > 1 {
                    "检查界面".into()
                } else {
                    String::new()
                },
                summary: if i == 3 {
                    "向下滚动".into()
                } else {
                    String::new()
                },
                pulse: i == 3,
                ..Default::default()
            };
            let r = Renderer::new(2., &v);
            for y in [32, 208] {
                let at = [[46, 292, 536, 906][i], y];
                let (im, placement) = r.render(&v, at, [1280, 352])?;
                let pos = placement.origin(at);
                canvas.draw_pixmap(
                    pos[0],
                    pos[1],
                    im.as_ref(),
                    &Default::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
        canvas.save_png(path)?;
        Ok(())
    }
}
