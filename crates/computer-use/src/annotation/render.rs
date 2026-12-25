//! Rasterize only the occupied part of each output. An eraser cuts a
//! private, transparent layer before composition, never the desktop or the
//! pixels of a different isolation.
use super::{
    Kind,
    scene::{Scope, Stroke},
};
use crate::{
    cursor::{FontFile, font},
    desktop::{Display, Point, Region},
};
use ab_glyph::{Font, ScaleFont, point};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, time::Instant};
use tiny_skia::{
    BlendMode, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8,
    Rect, Transform,
};

#[derive(Default)]
pub(super) struct Renderer {
    fonts: [Option<FontFile>; 2],
}

pub(super) struct Image {
    pub pixels: Pixmap,
    pub offset: Point,
    pub pictures: Vec<Region>,
    pub has_ink: bool,
}

impl Image {
    // Bare X11 only accepts a binary shape. Stipple by scanline to keep
    // the application legible through a highlighter or spotlight, without
    // generating a shape rectangle per pixel. Undo premultiplication when
    // promoting a covered sample to an opaque native pixel.
    pub fn binary_alpha(&mut self) {
        let width = self.pixels.width() as usize;
        for (y, row) in self
            .pixels
            .data_mut()
            .chunks_exact_mut(width * 4)
            .enumerate()
        {
            let threshold = [32, 160, 96, 224][(self.offset[1] as usize + y) % 4];
            for p in row.as_chunks_mut::<4>().0 {
                let a = p[3];
                if a < threshold {
                    *p = [0; 4];
                } else if a != 255 {
                    for v in &mut p[..3] {
                        *v = (u16::from(*v) * 255 / u16::from(a)) as u8;
                    }
                    p[3] = 255;
                }
            }
        }
    }
}

type Pair = [f32; 2];

fn paint(rgb: u32, alpha: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha);
    p
}

fn path(pix: &mut Pixmap, shape: &Path, brush: &Paint<'_>, width: f32) {
    if width == 0. {
        pix.fill_path(shape, brush, FillRule::EvenOdd, Transform::identity(), None);
    } else {
        let style = tiny_skia::Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pix.stroke_path(shape, brush, &style, Transform::identity(), None);
    }
}

fn rounded(rect: Rect, radius: f32) -> Option<Path> {
    let mut b = PathBuilder::new();
    let (x, y, r, bottom) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let d = radius.min(rect.width() / 2.).min(rect.height() / 2.);
    b.move_to(x + d, y);
    b.line_to(r - d, y);
    b.quad_to(r, y, r, y + d);
    b.line_to(r, bottom - d);
    b.quad_to(r, bottom, r - d, bottom);
    b.line_to(x + d, bottom);
    b.quad_to(x, bottom, x, bottom - d);
    b.line_to(x, y + d);
    b.quad_to(x, y, x + d, y);
    b.close();
    b.finish()
}

fn length(a: Pair, b: Pair) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

// Clip by arc length, not vertex count. A long straight segment drawn
// with two samples must vanish just as gradually as a densely sampled turn.
fn beam(points: &[Pair], progress: f32) -> (Option<Path>, Pair) {
    let distance = points.windows(2).map(|p| length(p[0], p[1])).sum::<f32>();
    let from = distance * ((progress - 0.42) / 0.58).clamp(0., 1.);
    let to = distance * (progress / 0.55).clamp(0., 1.);
    let mut head = points[0];
    let mut travelled = 0.;
    let mut b = PathBuilder::new();
    for segment in points.windows(2) {
        let (a, z) = (segment[0], segment[1]);
        let len = length(a, z);
        if len > 0. && travelled + len > from && travelled < to {
            let at = |d: f32| -> Pair {
                let t = ((d - travelled) / len).clamp(0., 1.);
                [a[0] + (z[0] - a[0]) * t, a[1] + (z[1] - a[1]) * t]
            };
            if b.is_empty() {
                let [x, y] = at(from);
                b.move_to(x, y);
            }
            head = at(to);
            b.line_to(head[0], head[1]);
        }
        travelled += len;
    }
    (b.finish(), head)
}

impl Stroke {
    fn width(&self) -> f32 {
        self.edit
            .width
            .unwrap_or(if self.edit.kind == Kind::Erase { 24 } else { 4 }) as f32
    }

    // Include the arrowhead, round caps, label overhangs and the small
    // optical rim. Clip these margins only after combining visible paths.
    fn bounds(&self, size: Point) -> [Point; 2] {
        let mut lo = size;
        let mut hi = [0; 2];
        for p in &self.edit.points {
            for i in 0..2 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        if self.edit.kind == Kind::Spotlight {
            return [[0, 0], size];
        }
        if let Some([w, h]) = self.image_size() {
            hi[0] = hi[0].saturating_add(w);
            hi[1] = hi[1].saturating_add(h);
        }
        let pad = if self.edit.kind == Kind::Arrow {
            (self.width() * 4.).ceil() as i32 + 10
        } else {
            self.width() as i32 + 12
        };
        if let Some(text) = &self.edit.text {
            let size = self.edit.size.unwrap_or(24) as i32;
            hi[0] += size * (text.chars().count() as i32 * 2 + 2);
            hi[1] += size * 2;
        }
        [
            std::array::from_fn(|i| (lo[i] - pad).max(0)),
            std::array::from_fn(|i| (hi[i] + pad).min(size[i])),
        ]
    }
}

impl Renderer {
    fn label(&mut self, pix: &mut Pixmap, mark: &Stroke, [x, y]: Pair) -> Result<()> {
        let text = mark.edit.text.as_deref().unwrap();
        let size = mark.edit.size.unwrap_or(24) as f32;
        let chinese = !text.is_ascii();
        let slot = &mut self.fonts[usize::from(chinese)];
        if slot.is_none() {
            *slot = font(chinese);
        }
        let font = slot
            .as_ref()
            .and_then(FontFile::face)
            .context("no system font available for annotations")?;
        let face = font.as_scaled(size);
        let badge = mark.edit.kind == Kind::Badge;
        let width = text
            .chars()
            .map(|c| face.h_advance(face.glyph_id(c)))
            .sum::<f32>();
        let height = size * 1.45;
        let w = (width + size * 0.65).max(height);
        let mut ink = mark.color;
        if badge {
            let shape = rounded(Rect::from_xywh(x, y, w, height).unwrap(), height / 2.).unwrap();
            path(pix, &shape, &paint(ink, 245), 0.);
            ink = if (ink >> 16) * 3 + ((ink >> 8) & 255) * 6 + (ink & 255) > 1500 {
                0x061224
            } else {
                0xffffff
            };
        }
        let mut pos = point(x, y + face.ascent());
        if badge {
            pos.x += (w - width) / 2.;
            pos.y += (height - size) / 2.;
        }
        let (w, h) = (pix.width() as i32, pix.height() as i32);
        for c in text.chars() {
            let id = face.glyph_id(c);
            if let Some(g) = font.outline_glyph(id.with_scale_and_position(face.scale(), pos)) {
                let start = g.px_bounds().min;
                g.draw(|dx, dy, alpha| {
                    let (i, j) = (start.x as i32 + dx as i32, start.y as i32 + dy as i32);
                    if !(0..w).contains(&i) || !(0..h).contains(&j) {
                        return;
                    }
                    let p = &mut pix.pixels_mut()[(j * w + i) as usize];
                    // Antialiased glyphs can lie directly on the desktop.
                    // Preserve fractional coverage on a transparent layer.
                    let mix = |src: u32, dst: u8| {
                        ((src & 255) as f32 * alpha + dst as f32 * (1. - alpha)).round() as u8
                    };
                    *p = PremultipliedColorU8::from_rgba(
                        mix(ink >> 16, p.red()),
                        mix(ink >> 8, p.green()),
                        mix(ink, p.blue()),
                        mix(255, p.alpha()),
                    )
                    .unwrap();
                });
            }
            pos.x += face.h_advance(id);
        }
        Ok(())
    }

    fn stroke(&mut self, pix: &mut Pixmap, offset: Point, s: &Stroke, now: Instant) -> Result<()> {
        use Kind::*;
        let kind = s.edit.kind;
        let coords = s
            .edit
            .points
            .iter()
            .map(|p| [(p[0] - offset[0]) as f32, (p[1] - offset[1]) as f32])
            .collect::<Vec<_>>();
        let [x, y] = coords[0];
        let w = s.width();
        let mut brush = paint(s.color, 255);
        if kind == Erase {
            brush.blend_mode = BlendMode::Clear;
        }
        match kind {
            Image => {
                let source = s.edit.data.as_ref().unwrap().pixels();
                let [width, height] = s.image_size().unwrap();
                let scale = Transform::from_scale(
                    width as f32 / source.width() as f32,
                    height as f32 / source.height() as f32,
                );
                // Translate after scaling. The top-left anchor stays on
                // the requested pixel even when the image is magnified.
                let style = tiny_skia::PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..Default::default()
                };
                pix.draw_pixmap(
                    0,
                    0,
                    source.as_ref(),
                    &style,
                    scale.post_translate(x, y),
                    None,
                );
            }
            Text | Badge => return self.label(pix, s, [x, y]),
            Rect | Highlight | Ellipse | Spotlight => {
                let [r, b] = coords[1];
                let rect = tiny_skia::Rect::from_ltrb(x.min(r), y.min(b), x.max(r), y.max(b))
                    .context("empty annotation area")?;
                let shape = if kind == Ellipse {
                    PathBuilder::from_oval(rect)
                } else {
                    rounded(rect, if s.edit.fill { 0. } else { 6. })
                }
                .context("empty outline")?;
                match kind {
                    Highlight => path(pix, &shape, &paint(s.color, 90), 0.),
                    Spotlight => {
                        let mut b = PathBuilder::new();
                        b.push_rect(
                            tiny_skia::Rect::from_xywh(
                                0.,
                                0.,
                                pix.width() as f32,
                                pix.height() as f32,
                            )
                            .unwrap(),
                        );
                        b.push_path(&shape);
                        path(pix, &b.finish().unwrap(), &paint(s.color, 150), 0.);
                    }
                    _ => path(pix, &shape, &brush, if s.edit.fill { 0. } else { w }),
                }
            }
            Laser => {
                let end = s.end.unwrap();
                if now >= end {
                    return Ok(());
                }
                let t = now.saturating_duration_since(s.started).as_secs_f32()
                    / (end - s.started).as_secs_f32();
                let (track, [a, b]) = beam(&coords, t);
                let intensity = ((1. - t) * 10.).min(1.);
                let hot = |rgb, alpha: f32| paint(rgb, (alpha * intensity).round() as u8);
                if let Some(track) = track {
                    for (width, color, alpha) in [
                        (w + 9., s.color, 32.),
                        (w + 4., s.color, 84.),
                        (w, s.color, 255.),
                        (w * 0.35, 0xfff5ed, 225.),
                    ] {
                        path(pix, &track, &hot(color, alpha), width);
                    }
                }
                for (radius, color, alpha) in [
                    (w + 4., s.color, 100.),
                    (w, s.color, 255.),
                    (w * 0.54, 0xffffff, 255.),
                ] {
                    path(
                        pix,
                        &PathBuilder::from_circle(a, b, radius).unwrap(),
                        &hot(color, alpha),
                        0.,
                    );
                }
            }
            Erase if coords.iter().all(|p| *p == coords[0]) => {
                path(
                    pix,
                    &PathBuilder::from_circle(x, y, w / 2.).unwrap(),
                    &brush,
                    0.,
                );
            }
            _ => {
                let mut b = PathBuilder::new();
                b.move_to(x, y);
                for &[a, c] in &coords[1..] {
                    b.line_to(a, c);
                }
                if kind == Polygon {
                    b.close();
                }
                if kind == Arrow {
                    let [a, c] = coords[1];
                    let len = length(coords[0], coords[1]);
                    let height = (w * 3.4).max(9.).min(len * 0.65);
                    let (dx, dy) = ((a - x) * height / len, (c - y) * height / len);
                    b.move_to(a - dx + dy * 0.55, c - dy - dx * 0.55);
                    b.line_to(a, c);
                    b.line_to(a - dx - dy * 0.55, c - dy + dx * 0.55);
                }
                path(
                    pix,
                    &b.finish().context("empty path")?,
                    &brush,
                    if s.edit.fill { 0. } else { w },
                );
            }
        }
        Ok(())
    }

    pub fn compose(
        &mut self,
        scopes: &BTreeMap<String, Scope>,
        display: &Display,
        now: Instant,
    ) -> Result<Option<Image>> {
        let layers = || {
            scopes
                .values()
                .flat_map(|scope| scope.active.sheet.0.iter())
                .filter(|layer| layer.visible)
        };
        let on_display = |s: &&std::sync::Arc<Stroke>| {
            s.display == display.id && s.end.is_none_or(|end| end > now)
        };
        let mut offset = display.size();
        let mut edge = [0; 2];
        for stroke in layers().flat_map(|l| l.marks.iter()).filter(on_display) {
            let [lo, hi] = stroke.bounds(display.size());
            for axis in 0..2 {
                offset[axis] = offset[axis].min(lo[axis]);
                edge[axis] = edge[axis].max(hi[axis]);
            }
        }
        if (0..2).any(|i| edge[i] <= offset[i]) {
            return Ok(None);
        }
        let (width, height) = ((edge[0] - offset[0]) as u32, (edge[1] - offset[1]) as u32);
        ensure!(
            u64::from(width) * u64::from(height) <= 16_777_216,
            "annotation area exceeds 16 megapixels"
        );
        let blank = || Pixmap::new(width, height).context("invalid annotation dimensions");
        let mut pixels = blank()?;
        let mut cutout = None;
        let mut pictures = Vec::new();
        let mut has_ink = false;
        for l in layers() {
            let mut marks = l.marks.iter().filter(on_display).peekable();
            if marks.peek().is_none() {
                continue;
            }
            // Only layers with erasers need a separate destination. Reuse
            // that scratch image across layers, never across display changes.
            let erase = marks.clone().any(|s| s.edit.kind == Kind::Erase);
            let buffer = if erase {
                if cutout.is_none() {
                    cutout = Some(blank()?);
                }
                let scratch = cutout.as_mut().unwrap();
                scratch.data_mut().fill(0);
                scratch
            } else {
                &mut pixels
            };
            for mark in marks {
                if let Some(size) = mark.image_size() {
                    let [x, y] = mark.edit.points[0];
                    pictures.push(Region {
                        at: [x - offset[0], y - offset[1]],
                        size,
                    });
                } else {
                    has_ink |= mark.edit.kind != Kind::Erase;
                }
                self.stroke(buffer, offset, mark, now)?;
            }
            if erase {
                pixels.draw_pixmap(
                    0,
                    0,
                    cutout.as_ref().unwrap().as_ref(),
                    &Default::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
        Ok(Some(Image {
            pixels,
            offset,
            pictures,
            has_ink,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::time::Duration;

    fn output() -> Display {
        Display {
            id: "screen".into(),
            origin: [0, 0],
            width: 320,
            height: 240,
            primary: true,
        }
    }

    fn scene(edits: Value, now: Instant) -> Result<Scope> {
        Ok(Scope::default()
            .prepare(serde_json::from_value(edits)?, &[output()], None, now)?
            .0)
    }

    fn sample(image: &Image, x: i32, y: i32) -> PremultipliedColorU8 {
        image
            .pixels
            .pixel((x - image.offset[0]) as u32, (y - image.offset[1]) as u32)
            .unwrap()
    }

    #[test]
    fn erasing_reveals_lower_layers_and_other_agents_without_cutting_later_strokes() -> Result<()> {
        let now = Instant::now();
        let background =
            json!({"type":"rect","points":[[40,40],[140,140]],"fill":true,"color":"#e61523"});
        let mut scopes = BTreeMap::from([
            ("a".into(), scene(json!([background]), now)?),
            (
                "b".into(),
                scene(
                    json!([
                        {"type":"rect","layer":"bottom","points":[[80,40],[120,120]],"fill":true,"color":"#00ff00"},
                        {"type":"rect","points":[[30,30],[150,150]],"fill":true,"color":"#0000ff"},
                        {"type":"erase","width":20,"points":[[50,80],[110,80]]},
                        {"type":"line","points":[[70,60],[70,100]],"width":4,"color":"#ffffff"}
                    ]),
                    now,
                )?,
            ),
        ]);
        let mut r = Renderer::default();
        let image = r.compose(&scopes, &output(), now)?.unwrap();
        assert_eq!(sample(&image, 60, 80).red(), 230);
        assert_eq!(sample(&image, 90, 80).green(), 255);
        assert_eq!(sample(&image, 70, 80).red(), 255);
        assert_eq!(sample(&image, 90, 100).blue(), 255);
        scopes.remove("a");
        let image = r.compose(&scopes, &output(), now)?.unwrap();
        assert_eq!(sample(&image, 60, 80).alpha(), 0);
        Ok(())
    }

    #[test]
    fn beam_retracts_by_distance_and_has_no_terminal_dot() -> Result<()> {
        let now = Instant::now();
        let scopes = BTreeMap::from([(
            "a".into(),
            scene(
                json!([
                    {"type":"laser","points":[[16,50],[17,50],[17,50],[18,50],[210,50]],"duration_ms":1000}
                ]),
                now,
            )?,
        )]);
        let mut r = Renderer::default();
        let mut draw = |ms| r.compose(&scopes, &output(), now + Duration::from_millis(ms));
        let start = draw(350)?.unwrap();
        let end = draw(800)?.unwrap();
        assert_ne!(sample(&start, 70, 50).alpha(), 0);
        assert_eq!(sample(&start, 180, 50).alpha(), 0);
        assert_eq!(sample(&end, 70, 50).alpha(), 0);
        assert_ne!(sample(&end, 180, 50).alpha(), 0);
        assert!(draw(1000)?.is_none());
        Ok(())
    }

    #[test]
    fn pinned_images_use_display_pixels_and_share_decoded_storage() -> Result<()> {
        use crate::annotation::{Edit, Picture};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let budget = Arc::new(AtomicUsize::new(0));
        let mut source = Pixmap::new(8, 5).unwrap();
        source.fill(tiny_skia::Color::from_rgba8(240, 20, 30, 128));
        let mut picture = Picture::new(source.encode_png()?)?;
        picture.decode(&budget)?;
        let mut edit = Edit::new(Kind::Image);
        edit.points.push([56, 48]);
        edit.data = Some(picture);
        edit.scale = Some(3.);
        let now = Instant::now();
        let (state, receipt) = Scope::default().prepare(vec![edit], &[output()], None, now)?;
        let id = receipt[0]["id"].clone();
        assert_eq!(receipt[0]["size"], json!([24, 15]));
        let copy = serde_json::from_value(json!({"type":"copy","id":id,"delta":[30,0]}))?;
        let (both, _) = state.prepare(vec![copy], &[output()], None, now)?;
        let outside = serde_json::from_value(json!({"type":"move","id":id,"delta":[250,0]}))?;
        assert!(both.prepare(vec![outside], &[output()], None, now).is_err());
        assert_eq!(budget.load(Ordering::Relaxed), 40);
        let scopes = BTreeMap::from([("a".into(), both)]);
        let image = Renderer::default()
            .compose(&scopes, &output(), now)?
            .unwrap();
        for x in [56, 86] {
            assert_eq!(sample(&image, x - 1, 48).alpha(), 0);
            assert_eq!(sample(&image, x, 48).alpha(), 128);
            assert_eq!(sample(&image, x + 23, 62).alpha(), 128);
            assert_eq!(sample(&image, x + 24, 62).alpha(), 0);
        }
        drop((scopes, state));
        assert_eq!(budget.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn text_keeps_transparent_glyph_edges() -> Result<()> {
        if font(false).is_none() {
            return Ok(());
        }
        let now = Instant::now();
        let scopes = BTreeMap::from([(
            "a".into(),
            scene(
                json!([
                    {"type":"text","points":[[18,20]],"size":32,"text":"Sail","color":"#ffffff"}
                ]),
                now,
            )?,
        )]);
        let image = Renderer::default()
            .compose(&scopes, &output(), now)?
            .unwrap();
        assert!(
            image
                .pixels
                .pixels()
                .iter()
                .any(|p| (1..255).contains(&p.alpha()))
        );
        assert!(image.pixels.pixels().iter().all(|p| p.red() == p.alpha()));
        Ok(())
    }
}
