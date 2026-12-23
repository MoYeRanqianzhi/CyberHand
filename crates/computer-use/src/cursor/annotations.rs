//! Click-through annotation layers in physical pixels on a single display.
//! Drawing, selection and erasure operate on off-screen ink only. Nothing
//! reads the underlying desktop, changes the OS clipboard or injects input.
mod hover;
use super::{Wake, Window, render};
use crate::desktop::{Display, Point, Region};
use anyhow::{Context, Result, ensure};
pub(super) use hover::Click;
use hover::{Controls, Hover};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use tiny_skia::{
    BlendMode, FillRule, IntRect, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Stroke, Transform,
};
use tokio::sync::oneshot;

/// RGB colors are 0xRRGGBB. Erasure clears alpha as well as color.
#[derive(Clone, Copy, Debug)]
pub enum Brush {
    Pen { rgb: u32, width: f32 },
    Eraser { width: f32 },
    Fill { rgb: u32 },
}

/// Opaque local identity of a canvas. Replacing a layer or clearing its
/// contents invalidates outstanding selections, even on a new display with
/// identical coordinates. Pixels added to a continuing stroke keep its ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerId(u64);

impl LayerId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// An independent layer. Coordinates are relative to the top left of the
/// display. Only the occupied rectangle is allocated, even on a 4K screen.
pub struct Canvas {
    id: LayerId,
    size: Point,
    image: Option<Raster>,
    font: Option<Arc<render::FontFile>>,
}

struct Raster {
    rect: IntRect,
    pixels: Pixmap,
}

fn union(a: IntRect, b: IntRect) -> IntRect {
    IntRect::from_ltrb(
        a.left().min(b.left()),
        a.top().min(b.top()),
        a.right().max(b.right()),
        a.bottom().max(b.bottom()),
    )
    .unwrap()
}

impl Raster {
    fn blank(rect: IntRect) -> Result<Self> {
        let pixels = Pixmap::new(rect.width(), rect.height()).context("invalid canvas size")?;
        Ok(Self { rect, pixels })
    }

    fn draw(&mut self, at: Point, pixels: &Pixmap) {
        self.pixels.draw_pixmap(
            at[0] - self.rect.x(),
            at[1] - self.rect.y(),
            pixels.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    fn origin(&self) -> Point {
        [self.rect.x(), self.rect.y()]
    }

    fn local(&self, r: IntRect) -> IntRect {
        r.translate(-self.rect.x(), -self.rect.y()).unwrap()
    }
}

/// A private copy of annotation pixels. It never contains a screenshot.
pub struct Selection(Pixmap);

impl Selection {
    /// Whether a paste would leave the destination unchanged.
    pub fn is_empty(&self) -> bool {
        self.0.pixels().iter().all(|p| p.alpha() == 0)
    }

    /// Allocated pixel storage, for applications keeping multiple selections.
    pub fn bytes(&self) -> usize {
        self.0.data().len()
    }
}

impl Canvas {
    fn display_bounds(size: Point) -> Result<IntRect> {
        ensure!(
            size.iter().all(|n| (1..=32767).contains(n))
                && i64::from(size[0]) * i64::from(size[1]) <= 36_000_000,
            "invalid canvas dimensions"
        );
        Ok(IntRect::from_xywh(0, 0, size[0] as u32, size[1] as u32).unwrap())
    }

    /// Use the dimensions of the same display passed to the overlay.
    pub fn new(size: Point) -> Result<Self> {
        Self::display_bounds(size)?;
        Ok(Self {
            id: LayerId::next(),
            size,
            image: None,
            font: None,
        })
    }

    /// Use the ID for local controls, independently of names supplied by
    /// the drawing source. It has no meaning outside this process.
    pub fn id(&self) -> LayerId {
        self.id
    }

    /// Display-local storage bounds including the brush margin. Erasing
    /// part of a stroke can leave transparent pixels within these bounds.
    pub fn region(&self) -> Option<Region> {
        self.image.as_ref().map(|r| Region {
            at: r.origin(),
            size: [r.rect.width() as i32, r.rect.height() as i32],
        })
    }

    /// Pixel storage currently retained by this layer.
    pub fn bytes(&self) -> usize {
        self.image.as_ref().map_or(0, |i| i.pixels.data().len())
    }

    /// Remove the drawing and release its pixel storage.
    pub fn clear(&mut self) {
        self.image = None;
        self.id = LayerId::next();
    }

    // A fully erased object must cease to be selectable and release the
    // backing pixels. Opaque pixels normally occur near the first scanline.
    fn discard_empty(&mut self) {
        if self
            .image
            .as_ref()
            .is_some_and(|r| r.pixels.pixels().iter().all(|p| p.alpha() == 0))
        {
            self.clear();
        }
    }

    fn cover(&mut self, region: IntRect) -> Result<&mut Raster> {
        let target = region
            .intersect(&Self::display_bounds(self.size)?)
            .context("drawing outside display")?;
        let rect = self
            .image
            .as_ref()
            .map_or(target, |old| union(old.rect, target));
        if self.image.as_ref().is_none_or(|i| i.rect != rect) {
            let mut next = Raster::blank(rect)?;
            if let Some(old) = self.image.as_ref() {
                next.draw(old.origin(), &old.pixels);
            }
            self.image = Some(next);
        }
        Ok(self.image.as_mut().unwrap())
    }

    /// Draw a connected stroke, a single dot or a closed filled polygon.
    /// The brush is clipped to this display, including at its edges.
    pub fn path(&mut self, points: &[Point], brush: Brush) -> Result<()> {
        ensure!((1..=8192).contains(&points.len()), "invalid stroke length");
        let (width, rgb) = match brush {
            Brush::Pen { width, rgb } => (width, rgb),
            Brush::Eraser { width } => (width, 0),
            Brush::Fill { rgb } => {
                ensure!(points.len() >= 3, "fill requires a polygon");
                (1., rgb)
            }
        };
        ensure!(
            (0.25..=2048.).contains(&width) && rgb <= 0xffffff,
            "invalid brush"
        );
        let mut lo = points[0];
        let mut hi = lo;
        for &[x, y] in points {
            ensure!(
                x >= 0 && y >= 0 && x < self.size[0] && y < self.size[1],
                "point outside display"
            );
            lo = [lo[0].min(x), lo[1].min(y)];
            hi = [hi[0].max(x), hi[1].max(y)];
        }
        let margin = (width * 0.5).ceil() as i32 + 1;
        let rect = IntRect::from_ltrb(
            lo[0] - margin,
            lo[1] - margin,
            hi[0] + margin + 1,
            hi[1] + margin + 1,
        )
        .unwrap();
        let mut paint = Paint::default();
        paint.set_color_rgba8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255);
        let raster = if matches!(brush, Brush::Eraser { .. }) {
            // Erasing empty space never extends the allocated rectangle.
            let Some(old) = &mut self.image else {
                return Ok(());
            };
            if old.rect.intersect(&rect).is_none() {
                return Ok(());
            }
            paint.blend_mode = BlendMode::Clear;
            old
        } else {
            self.cover(rect)?
        };
        let tr =
            Transform::from_translate(0.5 - raster.rect.x() as f32, 0.5 - raster.rect.y() as f32);
        let dot = lo == hi;
        let path = if dot {
            PathBuilder::from_circle(lo[0] as f32, lo[1] as f32, width * 0.5)
        } else {
            let mut builder = PathBuilder::new();
            builder.move_to(points[0][0] as f32, points[0][1] as f32);
            for p in &points[1..] {
                builder.line_to(p[0] as f32, p[1] as f32);
            }
            if matches!(brush, Brush::Fill { .. }) {
                builder.close()
            }
            builder.finish()
        }
        .context("invalid path")?;
        if dot || matches!(brush, Brush::Fill { .. }) {
            raster
                .pixels
                .fill_path(&path, &paint, FillRule::Winding, tr, None);
        } else {
            let stroke = Stroke {
                width,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            raster.pixels.stroke_path(&path, &paint, &stroke, tr, None);
        }
        if matches!(brush, Brush::Eraser { .. }) {
            self.discard_empty();
        }
        Ok(())
    }

    /// Paint a readable reply on a contrasting card. Reposition it inward
    /// at the right or bottom edge, keeping the complete text visible.
    pub fn text(&mut self, mut at: Point, text: &str, rgb: u32, size: f32) -> Result<()> {
        ensure!(
            !text.trim().is_empty()
                && text.len() <= 16384
                && rgb <= 0xffffff
                && (6.0..=512.0).contains(&size),
            "invalid annotation text"
        );
        ensure!(
            (0..self.size[0]).contains(&at[0]) && (0..self.size[1]).contains(&at[1]),
            "text outside display"
        );
        if self.font.is_none() {
            // A page of independent text layers only needs one system
            // font mapping. Release it along with the last text canvas.
            static FONT: Mutex<Weak<render::FontFile>> = Mutex::new(Weak::new());
            let mut cache = FONT.lock().unwrap();
            if let Some(font) = cache.upgrade() {
                self.font = Some(font);
            } else if let Some(font) = render::font(true) {
                let font = Arc::new(font);
                *cache = Arc::downgrade(&font);
                self.font = Some(font);
            }
        }
        let card = self
            .font
            .as_ref()
            .context("no system font for annotations")?
            .card(text, rgb, size, self.size)?;
        at[0] = at[0].min(self.size[0] - card.width() as i32);
        at[1] = at[1].min(self.size[1] - card.height() as i32);
        self.paste(at, &Selection(card))
    }

    /// Copy or cut ink inside a display-local rectangle. Transparent space
    /// in the selection stays transparent when pasted over other drawings.
    pub fn select(&mut self, area: Region, cut: bool) -> Result<Selection> {
        Self::select_layers(self.size, &mut [self], area, cut)
    }

    /// Copy a rectangular selection across independent layers, back to
    /// front. A cut clears every intersected layer without flattening
    /// unaffected ink. Validate all displays before changing any pixels.
    pub fn select_layers(
        size: Point,
        layers: &mut [&mut Canvas],
        area: Region,
        cut: bool,
    ) -> Result<Selection> {
        let bounds = Self::display_bounds(size)?;
        ensure!(
            layers.iter().all(|layer| layer.size == size),
            "annotation display changed"
        );
        let rect = IntRect::from_xywh(
            area.at[0],
            area.at[1],
            area.size[0].try_into()?,
            area.size[1].try_into()?,
        )
        .context("invalid selection")?;
        ensure!(
            rect.intersect(&bounds) == Some(rect),
            "selection outside display"
        );
        let mut selected = Raster::blank(rect)?;
        for layer in layers {
            let Some(old) = layer.image.as_mut() else {
                continue;
            };
            let Some(overlap) = rect.intersect(&old.rect) else {
                continue;
            };
            selected.draw(old.origin(), &old.pixels);
            if cut {
                let paint = Paint {
                    blend_mode: BlendMode::Clear,
                    ..Default::default()
                };
                old.pixels.fill_rect(
                    old.local(overlap).to_rect(),
                    &paint,
                    Transform::identity(),
                    None,
                );
                layer.discard_empty();
            }
        }
        Ok(Selection(selected.pixels))
    }

    /// Composite a selection at a new origin, clipped to this layer.
    pub fn paste(&mut self, at: Point, selection: &Selection) -> Result<()> {
        let pix = &selection.0;
        let target = IntRect::from_xywh(at[0], at[1], pix.width(), pix.height())
            .context("invalid origin")?;
        self.cover(target)?.draw(at, pix);
        Ok(())
    }
}

enum Change {
    Paint(Option<Raster>, Option<Controls>),
    Enable(bool),
}

struct Update {
    change: Change,
    reply: oneshot::Sender<Result<()>>,
}

/// An input-transparent, non-activating native overlay. The window is
/// owned by a sleeping event thread and destroyed synchronously on drop.
/// Calls to present complete after the platform accepts the pixels.
/// Visible ink may appear in screenshots and shared screen video.
pub struct Annotations {
    display: Display,
    wake: Arc<Wake>,
    tx: Option<mpsc::SyncSender<Update>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Annotations {
    /// Bind to an existing display without reserving or hiding the pointer.
    pub fn open(display: &Display) -> Result<Self> {
        Canvas::new(display.size())?;
        display.desktop_point([display.width - 1, display.height - 1])?;
        let (tx, rx) = mpsc::sync_channel(1);
        let wake = Arc::new(Wake::new()?);
        let signal = wake.clone();
        let target = display.clone();
        let (started, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("desktop-annotations".into())
            .spawn(move || {
                let mut surface = match Surface::open(&target) {
                    Ok(window) => window,
                    Err(error) => {
                        let _ = started.send(Err(error));
                        return;
                    }
                };
                if started.send(Ok(())).is_err() {
                    return;
                }
                let mut controls = Button::default();
                loop {
                    match rx.try_recv() {
                        Ok(Update { change, reply }) => {
                            if !reply.is_closed() {
                                let result = controls.apply(&mut surface, &target, change);
                                let _ = reply.send(result);
                            }
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            if let Some(h) = &mut controls.hover {
                                if h.wait(&signal, &target).is_err() {
                                    controls.hover = None;
                                }
                            } else if surface.wait(&signal).is_err() {
                                return;
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => return,
                    }
                }
            })?;
        result.recv().context("annotation thread failed")??;
        Ok(Self {
            display: display.clone(),
            tx: Some(tx),
            wake,
            worker: Some(worker),
        })
    }

    /// Composite layers from back to front in one update. An empty slice
    /// hides the window. No borrowed bitmap survives a cancelled update.
    pub async fn present(&mut self, layers: &[&Canvas]) -> Result<()> {
        self.render(layers, None).await
    }

    /// Present individually dismissible drawings. On Windows and X11
    /// with pointer tracking, hovering reveals a small close control.
    /// Its callback runs on the event thread and must not block. The host
    /// validates the ID, removes the layer and presents the remaining ink.
    /// Supply a keyboard alternative on desktops without hover support.
    pub async fn present_dismissible(
        &mut self,
        layers: &[&Canvas],
        dismiss: impl Fn(LayerId) + Send + 'static,
    ) -> Result<()> {
        self.render(layers, Some(Controls::new(layers, dismiss)))
            .await
    }

    /// Suspend the button before sending pointer input. Ink stays
    /// visible. Re-enabling waits for fresh motion before showing it.
    pub async fn enable_controls(&mut self, enabled: bool) -> Result<()> {
        self.submit(Change::Enable(enabled)).await
    }

    async fn render(&mut self, layers: &[&Canvas], controls: Option<Controls>) -> Result<()> {
        ensure!(
            layers.iter().all(|c| c.size == self.display.size()),
            "annotation display changed"
        );
        let rect = layers
            .iter()
            .filter_map(|c| c.image.as_ref().map(|i| i.rect))
            .reduce(union);
        let image = if let Some(rect) = rect {
            let mut image = Raster::blank(rect)?;
            for layer in layers.iter().filter_map(|c| c.image.as_ref()) {
                image.draw(layer.origin(), &layer.pixels);
            }
            Some(image)
        } else {
            None
        };
        let controls = controls.filter(|_| image.is_some());
        self.submit(Change::Paint(image, controls)).await
    }

    async fn submit(&mut self, change: Change) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.tx
            .as_ref()
            .unwrap()
            .try_send(Update { change, reply })
            .map_err(|_| anyhow::anyhow!("annotation surface is unavailable"))?;
        self.wake.notify();
        result.await.context("annotation window closed")?
    }
}

impl Drop for Annotations {
    fn drop(&mut self) {
        drop(self.tx.take());
        self.wake.notify();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// An unavailable button must leave the ink transparent and the host's
// keyboard controls usable. In particular, Wayland never opens an X11
// window or requests a second screen capture just to observe the pointer.
#[derive(Default)]
struct Button {
    hover: Option<Hover>,
    suspended: bool,
}

impl Button {
    fn apply(&mut self, surface: &mut Surface, display: &Display, change: Change) -> Result<()> {
        match change {
            Change::Enable(enabled) => {
                self.suspended = !enabled;
                if let Some(h) = &mut self.hover
                    && h.enable(display, enabled).is_err()
                {
                    self.hover = None;
                }
            }
            Change::Paint(image, controls) => {
                let presented = surface.paint(display, image);
                let Some(controls) =
                    controls.filter(|_| presented.is_ok() && matches!(surface, Surface::Window(_)))
                else {
                    self.hover = None;
                    return presented;
                };
                if let Some(h) = &mut self.hover {
                    if h.replace(display, controls).is_err() {
                        self.hover = None;
                    }
                } else if let Ok(mut h) = Hover::open(display, controls)
                    && h.enable(display, !self.suspended).is_ok()
                {
                    self.hover = Some(h);
                }
            }
        }
        Ok(())
    }
}

enum Surface {
    Window(Window),
    #[cfg(target_os = "linux")]
    Wayland(Box<crate::desktop::wayland::annotations::Layer>),
}

impl Surface {
    fn open(_display: &Display) -> Result<Self> {
        #[cfg(windows)]
        let window = Window::ink()?;
        #[cfg(target_os = "linux")]
        let window = {
            if crate::desktop::is_wayland() {
                return Ok(Self::Wayland(Box::new(
                    crate::desktop::wayland::annotations::Layer::open(_display)?,
                )));
            }
            Window::new(true)?
        };
        Ok(Self::Window(window))
    }

    fn paint(&mut self, display: &Display, image: Option<Raster>) -> Result<()> {
        match self {
            Self::Window(window) => {
                let Some(image) = image else {
                    return window.hide(false);
                };
                let at = display.desktop_point(image.origin())?;
                window.upload(image.pixels, at)?;
                window.reveal(false)
            }
            #[cfg(target_os = "linux")]
            Self::Wayland(layer) => layer.paint(image.map(|i| (i.origin(), i.pixels))),
        }
    }

    fn wait(&mut self, signal: &Wake) -> Result<()> {
        match self {
            Self::Window(window) => window.wait(signal, None),
            #[cfg(target_os = "linux")]
            Self::Wayland(layer) => layer.wait(&signal.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(canvas: &Canvas, [x, y]: Point) -> Option<[u8; 4]> {
        let image = canvas.image.as_ref()?;
        let p = image
            .pixels
            .pixel((x - image.rect.x()) as u32, (y - image.rect.y()) as u32)?;
        Some([p.red(), p.green(), p.blue(), p.alpha()])
    }

    #[test]
    fn growth_keeps_pixels_and_erasure_is_local() -> Result<()> {
        let mut canvas = Canvas::new([3840, 2160])?;
        let pen = Brush::Pen {
            rgb: 0x0088ff,
            width: 6.,
        };
        canvas.path(&[[110, 90]], pen)?;
        assert!(canvas.bytes() < 1024);
        canvas.path(&[[0, 0], [42, 42]], pen)?;
        assert_eq!(color(&canvas, [110, 90]), Some([0, 136, 255, 255]));
        let eraser = Brush::Eraser { width: 8. };
        canvas.path(&[[12, 12], [28, 28]], eraser)?;
        assert_eq!(color(&canvas, [20, 20]), Some([0; 4]));
        assert_eq!(color(&canvas, [2, 2]), Some([0, 136, 255, 255]));
        let used = canvas.bytes();
        canvas.path(&[[3700, 800]], eraser)?;
        assert_eq!(canvas.bytes(), used);
        let selection = canvas.select(
            Region {
                at: [104, 84],
                size: [12, 12],
            },
            true,
        )?;
        assert_eq!(color(&canvas, [110, 90]), Some([0; 4]));
        canvas.paste([90, 10], &selection)?;
        assert_eq!(color(&canvas, [96, 16]), Some([0, 136, 255, 255]));
        canvas.clear();
        assert_eq!(canvas.bytes(), 0);
        Ok(())
    }

    #[test]
    fn cuts_preserve_layer_order_and_retire_only_empty_layers() -> Result<()> {
        let size = [100, 80];
        let mut lower = Canvas::new(size)?;
        let mut upper = Canvas::new(size)?;
        let mut moved = Canvas::new(size)?;
        let area = Region {
            at: [0, 0],
            size: [30, 30],
        };
        let blue = Brush::Pen {
            rgb: 0x0000ff,
            width: 7.,
        };
        lower.path(&[[8, 16], [80, 16]], blue)?;
        upper.path(
            &[[16, 16]],
            Brush::Pen {
                rgb: 0xff0000,
                width: 9.,
            },
        )?;
        let old = [lower.id(), upper.id()];
        assert_ne!(old[0], old[1]);
        let mut other = Canvas::new([80, 80])?;
        assert!(Canvas::select_layers(size, &mut [&mut lower, &mut other], area, true).is_err());
        assert_eq!(color(&lower, [8, 16]), Some([0, 0, 255, 255]));
        let cut = Canvas::select_layers(size, &mut [&mut lower, &mut upper], area, true)?;
        assert!(!cut.is_empty());
        assert_eq!(upper.region(), None);
        assert_ne!(upper.id(), old[1]);
        assert_eq!(lower.id(), old[0]);
        assert_eq!(color(&lower, [16, 16]), Some([0; 4]));
        assert_eq!(color(&lower, [80, 16]), Some([0, 0, 255, 255]));
        moved.paste([0, 40], &cut)?;
        assert_eq!(color(&moved, [8, 56]), Some([0, 0, 255, 255]));
        assert_eq!(color(&moved, [16, 56]), Some([255, 0, 0, 255]));
        let identity = moved.id();
        moved.path(&[[8, 56], [29, 56]], Brush::Eraser { width: 32. })?;
        assert_ne!(identity, moved.id());
        assert_eq!(moved.bytes(), 0);
        assert!(lower.select(area, false)?.is_empty());
        Ok(())
    }

    #[test]
    fn ink_cannot_expand_into_an_adjacent_display() -> Result<()> {
        let mut canvas = Canvas::new([32, 32])?;
        let pen = Brush::Pen {
            rgb: 0xff0000,
            width: 3.,
        };
        for point in [[-1, 0], [0, 32], [i32::MAX, 10]] {
            assert!(canvas.path(&[point], pen).is_err());
        }
        assert!(canvas.text([1, 0], "oversized", 0xffffff, 120.).is_err());
        assert_eq!(canvas.bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an interactive desktop, draws a temporary annotation"]
    async fn native_annotation_lifecycle() -> Result<()> {
        let desktop = crate::desktop::Desktop::open()?;
        #[cfg(target_os = "linux")]
        let _ = desktop.capture_source().await?;
        let mut canvas = Canvas::new(desktop.size())?;
        let mut window = Annotations::open(desktop.capture_display())?;
        canvas.path(
            &[[40, 40], [120, 40]],
            Brush::Pen {
                rgb: 0xb526d1,
                width: 12.,
            },
        )?;
        canvas.text([36, 66], "CyberHand", 0x004488, 20.)?;
        window.present(&[&canvas]).await?;
        #[cfg(target_os = "linux")]
        {
            let pixels = desktop.pixels()?;
            let start = (40 * desktop.size()[0] as usize + 80) * 4;
            assert_eq!(&pixels[start..start + 3], &[209, 38, 181]);
        }
        window.present(&[]).await?;
        drop(window);
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "draws a small test mark on each Windows display"]
    async fn capture_includes_presented_ink_on_each_display() -> Result<()> {
        use crate::desktop::{ScreenCapture, displays};
        use windows_sys::Win32::Graphics::Dwm::DwmFlush;

        let _lease = crate::session::coordinate_lock()?;
        let outputs = displays()?;
        ensure!(!outputs.is_empty());
        for display in outputs {
            let at = [display.width / 2, 48.min(display.height / 2)];
            // Read just the center of the disposable mark. Changing its
            // color distinguishes a current frame from a stale presentation.
            let mut reader = ScreenCapture::for_region(
                &display,
                Region {
                    at: display.desktop_point(at)?,
                    size: [1, 1],
                },
            )?;
            let mut ink = Annotations::open(&display)?;
            let mut layer = Canvas::new(display.size())?;
            for rgb in [0xb526d1, 0x55d183] {
                layer.path(&[at], Brush::Pen { rgb, width: 12. })?;
                ink.present(&[&layer]).await?;
                // SAFETY: Wait for composition without changing focus or input.
                ensure!(unsafe { DwmFlush() } >= 0, "desktop did not present");
                ensure!(
                    reader.frame()?[..3] == rgb.to_le_bytes()[..3],
                    "the captured pixel does not match the visible annotation"
                );
            }
        }
        Ok(())
    }
}
