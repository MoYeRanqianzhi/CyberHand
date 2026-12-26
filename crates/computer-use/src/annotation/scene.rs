//! History shares immutable geometry and pinned images. Restoring a safety
//! checkpoint must not change the user's desktop or replay any input.
use super::{Edit, Kind};
use crate::desktop::{Display, MAX_STROKE_POINTS};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const UNDO: usize = 64;
const LAYERS: usize = 32;
const MARKS: usize = 1024;
const POINTS: usize = 32_768;
const CHECKPOINTS: usize = 8;

#[derive(Clone)]
pub(super) struct Stroke {
    pub id: String,
    pub edit: Edit,
    pub color: u32,
    pub started: Instant,
    pub end: Option<Instant>,
    // Keep coordinates local to their original output, even if a monitor
    // disappears or another screen is later placed at its old desktop origin.
    pub display: String,
}

impl Stroke {
    pub fn image_size(&self) -> Option<[i32; 2]> {
        let picture = self.edit.data.as_ref()?.pixels();
        let scale = self.edit.scale.unwrap_or(1.);
        Some([picture.width(), picture.height()].map(|n| (n as f32 * scale).round().max(1.) as i32))
    }

    fn fit_image(&self, display: &Display) -> Result<()> {
        if let Some([w, h]) = self.image_size() {
            let [x, y] = self.edit.points[0];
            ensure!(
                w <= display.width - x && h <= display.height - y,
                "image is {w}x{h} pixels. Choose a smaller scale or move the top left further inside the display."
            );
        }
        Ok(())
    }

    // Movement operates on the stored local points. Converting a second
    // time from desktop coordinates would offset marks on a secondary
    // display. Copies keep absolute expiry so no edit can extend a beam.
    fn translated(
        &self,
        delta: [i32; 2],
        displays: &[Display],
        selected: Option<&str>,
        copy: bool,
    ) -> Result<Self> {
        ensure!(
            selected.is_none_or(|id| id == self.display),
            "selection includes another display"
        );
        let display = displays
            .iter()
            .find(|d| d.id == self.display)
            .context("original display is unavailable")?;
        let mut next = self.clone();
        for point in &mut next.edit.points {
            for axis in 0..2 {
                point[axis] = point[axis]
                    .checked_add(delta[axis])
                    .context("movement outside display")?;
            }
            display.desktop_point(*point)?;
        }
        next.fit_image(display)?;
        if copy {
            next.id = Uuid::new_v4().to_string();
        }
        Ok(next)
    }

    fn build(
        mut edit: Edit,
        displays: &[Display],
        selected: Option<&str>,
        now: Instant,
    ) -> Result<Self> {
        use Kind::*;
        let count = edit.points.len();
        let solid = matches!(edit.kind, Rect | Ellipse | Polygon);
        let label = matches!(edit.kind, Text | Badge);
        ensure!(
            solid || !edit.fill,
            "fill requires rect, ellipse or polygon"
        );
        ensure!(
            label || edit.text.is_none() && edit.size.is_none(),
            "text and size require text or badge"
        );
        ensure!(!label || edit.width.is_none(), "use size for text or badge");
        ensure!(
            edit.width.is_none_or(|v| (1..=128).contains(&v)),
            "width must be 1..128 pixels"
        );
        ensure!(
            edit.size.is_none_or(|v| (8..=160).contains(&v)),
            "size must be 8..160 pixels"
        );
        ensure!(
            edit.duration_ms
                .is_none_or(|ms| (1..=3_600_000).contains(&ms)),
            "duration_ms must be 1..3600000"
        );
        if edit.kind == Laser {
            let duration = edit.duration_ms.get_or_insert(1200);
            ensure!(
                (100..=10000).contains(duration),
                "laser duration_ms must be 100..10000"
            );
        }
        match edit.kind {
            Image => {
                ensure!(
                    count == 1 && edit.data.is_some(),
                    "image needs one X Y position and PNG or JPEG data"
                );
                ensure!(
                    edit.width.is_none() && edit.color.is_none(),
                    "image accepts scale instead of width or color"
                );
                ensure!(
                    (0.001..=32.).contains(&edit.scale.unwrap_or(1.)),
                    "image scale must be 0.001..32"
                );
            }
            Text | Badge => {
                let s = edit.text.as_deref().context("provide text")?;
                let limit = if edit.kind == Badge { 8 } else { 256 };
                ensure!(
                    count == 1
                        && !s.trim().is_empty()
                        && s.chars().count() <= limit
                        && !s.chars().any(char::is_control),
                    "provide one X Y position and 1..{limit} printable characters"
                );
            }
            Path | Laser | Erase | Polygon => {
                let min = match edit.kind {
                    Erase => 1,
                    Polygon => 3,
                    _ => 2,
                };
                ensure!(
                    (min..=MAX_STROKE_POINTS).contains(&count),
                    "expected {min}..{MAX_STROKE_POINTS} points"
                );
                ensure!(
                    edit.kind == Erase || edit.points.windows(2).any(|p| p[0] != p[1]),
                    "path needs distinct points"
                );
                ensure!(
                    edit.kind != Erase || edit.color.is_none(),
                    "erase cuts the selected layer and takes no color"
                );
            }
            _ => {
                ensure!(
                    count == 2 && edit.points[0] != edit.points[1],
                    "provide two distinct points"
                );
                if matches!(edit.kind, Rect | Ellipse | Highlight | Spotlight) {
                    ensure!(
                        (0..2).all(|axis| edit.points[0][axis] != edit.points[1][axis]),
                        "a region needs two opposite corners"
                    );
                }
            }
        }
        let display = if let Some(id) = selected {
            let display = displays
                .iter()
                .find(|d| d.id == id)
                .context("unknown display. Use list-displays.")?;
            for &point in &edit.points {
                display.desktop_point(point)?;
            }
            display
        } else {
            let mut possible = displays
                .iter()
                .filter(|d| edit.points.iter().all(|&p| d.contains(p)));
            let display = possible
                .next()
                .context("keep each annotation on one display")?;
            ensure!(
                possible.next().is_none(),
                "overlapping displays. Select one display ID."
            );
            for p in &mut edit.points {
                *p = display.local_point(*p)?;
            }
            display
        };
        let color = match edit.color.as_deref() {
            Some(value) => crate::cursor::parse_color(value)
                .map_err(|_| anyhow::anyhow!("color must be #RRGGBB"))?,
            None => match edit.kind {
                Highlight => 0xffcd28,
                Laser => 0xff364e,
                Spotlight => 0x0a1631,
                _ => 0x1468ed,
            },
        };
        // Membership is represented by the layer's ordered mark list.
        // A copied mark must not carry the name of its original layer.
        edit.layer = None;
        let id = edit.id.take().unwrap_or_else(|| Uuid::new_v4().to_string());
        let end = edit
            .duration_ms
            .map(|ms| now + Duration::from_millis(ms.into()));
        let stroke = Self {
            id,
            edit,
            color,
            started: now,
            end,
            display: display.id.clone(),
        };
        stroke.fit_image(display)?;
        Ok(stroke)
    }
}

#[derive(Clone)]
pub(super) struct Layer {
    pub name: String,
    pub visible: bool,
    pub marks: Vec<Arc<Stroke>>,
    // A laser targeting an unnamed, otherwise empty layer should leave no
    // empty layer or undo step behind when its last frame expires.
    transient: bool,
}

#[derive(Clone, Default)]
pub(super) struct Sheet(pub Vec<Arc<Layer>>);

impl Sheet {
    fn check_limits(&self) -> Result<()> {
        ensure!(
            self.marks().count() <= MARKS
                && self.marks().map(|s| s.edit.points.len()).sum::<usize>() <= POINTS,
            "drawing limit reached. Clear unused strokes or layers."
        );
        Ok(())
    }

    // Resolve the complete selection before editing any layer. Walk in
    // paint order, even when IDs arrive reversed, so a copied eraser still
    // cuts the same earlier marks. A whole layer gets its own surface.
    fn translate(
        &mut self,
        edit: &Edit,
        displays: &[Display],
        selected: Option<&str>,
        result: &mut Value,
    ) -> Result<bool> {
        let delta = edit.delta.context("provide delta [DX,DY]")?;
        let copy = edit.kind == Kind::Copy;
        ensure!(copy || delta != [0, 0], "move needs a nonzero delta");
        ensure!(edit.id.is_none() || edit.ids.is_empty(), "use id or ids");
        let mut ids = HashSet::new();
        for id in edit.id.iter().chain(&edit.ids) {
            ensure!(ids.insert(id.as_str()), "duplicate stroke ID");
        }
        let whole = ids.is_empty();
        ensure!(
            !whole || edit.layer.is_some(),
            "select a stroke ID, IDs or a layer"
        );
        let target = edit
            .to_layer
            .clone()
            .or_else(|| (whole && copy).then(|| Uuid::new_v4().to_string()));
        let mut changes = Vec::new();
        for (i, layer) in self.0.iter().enumerate() {
            if edit.layer.as_ref().is_some_and(|l| l != &layer.name) {
                continue;
            }
            for (j, mark) in layer.marks.iter().enumerate() {
                if whole || ids.remove(mark.id.as_str()) {
                    changes.push((i, j, mark.translated(delta, displays, selected, copy)?));
                }
            }
        }
        ensure!(
            ids.is_empty(),
            "unknown stroke in this isolation and layer. Use list for IDs."
        );
        ensure!(!changes.is_empty(), "no strokes in the selected layer");
        let remember = changes.iter().any(|(_, _, s)| s.end.is_none());
        let dest = if let Some(name) = target {
            ensure!(
                self.index(&name).is_err(),
                "destination layer already exists"
            );
            let source = changes[0].0;
            ensure!(
                changes.iter().all(|c| c.0 == source),
                "copy to a new layer from one source layer"
            );
            let index = self.add(&name, !remember)?;
            Arc::make_mut(&mut self.0[index]).visible = self.0[source].visible;
            result["layer"] = json!(name);
            Some(index)
        } else {
            None
        };
        let mut receipts = Vec::with_capacity(changes.len());
        for (i, j, stroke) in changes {
            let index = dest.unwrap_or(i);
            receipts.push(
                json!({"source":self.0[i].marks[j].id,"id":stroke.id,"layer":self.0[index].name}),
            );
            let marks = &mut Arc::make_mut(&mut self.0[index]).marks;
            if copy {
                marks.push(Arc::new(stroke));
            } else {
                marks[j] = Arc::new(stroke);
            }
        }
        result["strokes"] = Value::Array(receipts);
        self.check_limits()?;
        Ok(remember)
    }

    fn remove_timed(&mut self, remove: impl Fn(Instant) -> bool) {
        self.0.retain_mut(|layer| {
            if layer.marks.iter().any(|s| s.end.is_some_and(&remove)) {
                Arc::make_mut(layer)
                    .marks
                    .retain(|s| !s.end.is_some_and(&remove));
            }
            !layer.transient || !layer.marks.is_empty()
        });
    }

    fn stored(&self) -> Self {
        let mut sheet = self.clone();
        sheet.remove_timed(|_| true);
        sheet
    }

    fn index(&self, name: &str) -> Result<usize> {
        self.0
            .iter()
            .position(|l| l.name == name)
            .context("unknown layer. Use list for layer IDs.")
    }

    fn add(&mut self, name: &str, transient: bool) -> Result<usize> {
        ensure!(
            self.0.len() < LAYERS,
            "layer limit reached. Remove an unused layer."
        );
        self.0.push(Arc::new(Layer {
            name: name.into(),
            visible: true,
            marks: Vec::new(),
            transient,
        }));
        Ok(self.0.len() - 1)
    }

    fn find(&self, id: &str, layer: Option<&str>) -> Result<(usize, usize)> {
        for (index, l) in self.0.iter().enumerate() {
            if layer.is_none_or(|name| name == l.name)
                && let Some(pos) = l.marks.iter().position(|s| s.id == id)
            {
                return Ok((index, pos));
            }
        }
        bail!("unknown stroke in this isolation and layer. Use list for IDs.")
    }

    pub fn marks(&self) -> impl Iterator<Item = &Stroke> {
        self.0.iter().flat_map(|l| l.marks.iter().map(Arc::as_ref))
    }

    fn populated(&self) -> bool {
        self.0.iter().any(|l| !l.marks.is_empty())
    }
}

// Snapshots share every unchanged layer and all immutable paths. A deletion
// restores the same ID, stacking order and eraser masks on undo.
#[derive(Clone, Default)]
pub(super) struct History {
    pub sheet: Sheet,
    undo: VecDeque<Sheet>,
    redo: Vec<Sheet>,
}

impl History {
    fn sheets(&self) -> impl Iterator<Item = &Sheet> {
        std::iter::once(&self.sheet)
            .chain(&self.undo)
            .chain(&self.redo)
    }
}

#[derive(Clone, Default)]
pub(super) struct Scope {
    pub active: History,
    saved: VecDeque<History>,
}

impl Scope {
    /// Reserve the committed pixels before touching the live drawing.
    /// Only the oldest undo states in this candidate may be dropped. A
    /// rejected batch must preserve all histories, including the caller's.
    pub fn fit_images<'a>(
        &mut self,
        others: impl Iterator<Item = &'a Scope>,
        mut available: usize,
    ) -> Result<usize> {
        // A copied bitmap and every occurrence in history share the same
        // immutable allocation. All sheets live throughout this count.
        let mut seen = HashSet::new();
        let mut fits = |sheet: &Sheet| {
            for mark in sheet.marks() {
                if let Some(image) = &mark.edit.data {
                    let pixels = image.pixels();
                    if seen.insert(std::ptr::from_ref(pixels)) {
                        let Some(left) = available.checked_sub(pixels.data().len() / 4) else {
                            return false;
                        };
                        available = left;
                    }
                }
            }
            true
        };
        let mut protected = others
            .flat_map(|s| std::iter::once(&s.active).chain(&s.saved))
            .chain(&self.saved)
            .flat_map(History::sheets)
            .chain(std::iter::once(&self.active.sheet))
            .chain(&self.active.redo);
        ensure!(
            protected.all(&mut fits),
            "annotation image memory is full. Remove an unused image or pin a smaller crop."
        );
        let undo = &mut self.active.undo;
        let keep = undo.iter().rev().take_while(|s| fits(s)).count();
        let dropped = undo.len() - keep;
        undo.drain(..dropped);
        Ok(dropped)
    }

    pub fn expire(&mut self, now: Instant) {
        self.active.sheet.remove_timed(|end| end <= now);
    }

    pub fn empty(&self) -> bool {
        self.active.sheet.0.is_empty()
            && self.active.undo.is_empty()
            && self.active.redo.is_empty()
            && self.saved.is_empty()
    }

    // A cleared sheet may still own named layers and undo/redo history.
    // Keep that state addressable by UUID, but it is neither a drawing to
    // list nor a reason to turn away a new session on a saturated board.
    // Hidden ink and safety checkpoints still belong to the user.
    pub fn cleared(&self) -> bool {
        !self.active.sheet.populated() && self.saved.is_empty()
    }

    pub fn visible(&self, displays: &[Display]) -> bool {
        self.active.sheet.0.iter().any(|layer| {
            layer.visible
                && layer.marks.iter().any(|stroke| {
                    stroke.edit.kind != Kind::Erase
                        && displays.iter().any(|d| d.id == stroke.display)
                })
        })
    }

    pub fn stash(&mut self) -> bool {
        // The safety key can fire in two listeners during an agent run.
        // An empty second stop must never replace the recovery checkpoint.
        self.active.sheet.remove_timed(|_| true);
        if !self.active.sheet.populated() {
            return false;
        }
        if self.saved.len() == CHECKPOINTS {
            self.saved.pop_front();
        }
        self.saved.push_back(std::mem::take(&mut self.active));
        true
    }

    pub fn restore(&mut self) -> Result<()> {
        ensure!(
            !self.active.sheet.populated(),
            "clear the current drawing before restoring. The saved drawing is unchanged."
        );
        self.active = self
            .saved
            .pop_back()
            .context("no saved drawing in this isolation")?;
        Ok(())
    }

    pub fn can_restore(&self) -> bool {
        !self.saved.is_empty() && !self.active.sheet.populated()
    }

    pub fn summary(&self, id: &str) -> super::Isolation {
        super::Isolation {
            isolation: id.to_owned(),
            layers: self
                .active
                .sheet
                .0
                .iter()
                .map(|l| super::LayerInfo {
                    layer: l.name.clone(),
                    visible: l.visible,
                    strokes: l.marks.len(),
                })
                .collect(),
            undo: self.active.undo.len(),
            redo: self.active.redo.len(),
            saved: self.saved.len(),
            can_restore: self.can_restore(),
        }
    }

    // Keep labels local to an explicit layer inspection. Neither the
    // cross-session overview nor the model's list needs their contents.
    pub fn inspect(&self, id: &str, layer: Option<&str>) -> super::Drawing {
        let strokes = self
            .active
            .sheet
            .0
            .iter()
            .find(|l| Some(l.name.as_str()) == layer)
            .into_iter()
            .flat_map(|l| &l.marks)
            .map(|s| super::StrokeInfo {
                id: s.id.clone(),
                kind: s.edit.kind,
                display: s.display.clone(),
                // Every admitted drawing has at least one output-local
                // point, even a text label or single tap of the eraser.
                start: s.edit.points[0],
                end: *s.edit.points.last().unwrap(),
                text: s.edit.text.clone(),
                image_size: s.image_size(),
            })
            .collect();
        super::Drawing {
            summary: self.summary(id),
            strokes,
        }
    }

    fn describe(&self) -> Value {
        let layers = self
            .active
            .sheet
            .0
            .iter()
            .map(|l| {
                let strokes = l
                    .marks
                    .iter()
                    .map(|s| {
                        let mut info = json!({"id":s.id,"type":s.edit.kind,"display":s.display,"points":s.edit.points});
                        if let Some(size) = s.image_size() {
                            info["size"] = json!(size);
                        }
                        info
                    })
                    .collect::<Vec<_>>();
                json!({"layer":l.name,"visible":l.visible,"strokes":strokes})
            })
            .collect::<Vec<_>>();
        json!({"layers":layers,"undo":self.active.undo.len(),"redo":self.active.redo.len(),"saved":self.saved.len()})
    }

    fn edit(
        &mut self,
        edit: Edit,
        displays: &[Display],
        selected: Option<&str>,
        now: Instant,
    ) -> Result<Value> {
        use Kind::*;
        let kind = edit.kind;
        ensure!(
            kind == Image || edit.data.is_none() && edit.scale.is_none(),
            "image data and scale require image"
        );
        ensure!(
            matches!(kind, Move | Copy) || edit.ids.is_empty() && edit.delta.is_none(),
            "ids and delta require move or copy"
        );
        ensure!(
            kind == Copy || edit.to_layer.is_none(),
            "to_layer requires copy"
        );
        for name in edit.layer.iter().chain(&edit.to_layer) {
            ensure!(
                (1..=64).contains(&name.len())
                    && !name.trim().is_empty()
                    && !name.chars().any(char::is_control),
                "layer must be a printable name of 1..64 bytes"
            );
        }
        if matches!(
            kind,
            Create
                | Hide
                | Show
                | Raise
                | Lower
                | RemoveLayer
                | Move
                | Copy
                | Delete
                | Clear
                | List
                | Undo
                | Redo
                | Stash
                | Restore
        ) {
            ensure!(
                edit.points.is_empty()
                    && edit.color.is_none()
                    && !edit.fill
                    && edit.text.is_none()
                    && edit.duration_ms.is_none()
                    && edit.width.is_none()
                    && edit.size.is_none(),
                "drawing fields are invalid for this operation"
            );
            ensure!(
                matches!(kind, Delete | Move | Copy) || edit.id.is_none(),
                "id requires delete, move, copy or a replacement stroke"
            );
        }
        if matches!(kind, Undo | Redo | Stash | Restore | List) {
            ensure!(
                edit.layer.is_none(),
                "this command acts on your entire isolation"
            );
            let h = &mut self.active;
            match kind {
                List => return Ok(self.describe()),
                Stash => {
                    ensure!(self.stash(), "no persistent strokes to save");
                }
                Restore => self.restore()?,
                Undo => {
                    let previous = h
                        .undo
                        .pop_back()
                        .context("nothing to undo in this isolation")?;
                    h.redo.push(h.sheet.stored());
                    h.sheet = previous;
                }
                Redo => {
                    let next = h.redo.pop().context("nothing to redo in this isolation")?;
                    h.undo.push_back(h.sheet.stored());
                    h.sheet = next;
                }
                _ => unreachable!(),
            }
            return Ok(json!({"type":kind}));
        }
        let h = &mut self.active;
        let sheet = &mut h.sheet;
        let mut result = json!({"type":kind});
        let previous = sheet.stored();
        let mut remember = true;
        match kind {
            Create | Hide | Show | Raise | Lower | RemoveLayer => {
                let name = edit.layer.as_deref().context("provide a layer ID")?;
                result["layer"] = json!(name);
                if kind == Create {
                    ensure!(sheet.index(name).is_err(), "layer already exists");
                    sheet.add(name, false)?;
                } else {
                    let i = sheet.index(name)?;
                    match kind {
                        Hide | Show => {
                            remember = sheet.0[i].visible != (kind == Show);
                            Arc::make_mut(&mut sheet.0[i]).visible = kind == Show;
                        }
                        Raise | Lower => {
                            let next = if kind == Raise {
                                (i + 1).min(sheet.0.len() - 1)
                            } else {
                                i.saturating_sub(1)
                            };
                            remember = i != next;
                            sheet.0.swap(i, next);
                        }
                        RemoveLayer => {
                            sheet.0.remove(i);
                        }
                        _ => unreachable!(),
                    }
                }
            }
            Move | Copy => {
                remember = sheet.translate(&edit, displays, selected, &mut result)?;
            }
            Delete => {
                let id = edit.id.as_deref().context("provide a stroke ID")?;
                let (i, pos) = sheet.find(id, edit.layer.as_deref())?;
                let removed = Arc::make_mut(&mut sheet.0[i]).marks.remove(pos);
                remember = removed.end.is_none();
                result["id"] = json!(id);
            }
            Clear => {
                if let Some(name) = edit.layer.as_deref() {
                    let i = sheet.index(name)?;
                    remember = sheet.0[i].marks.iter().any(|s| s.end.is_none());
                    Arc::make_mut(&mut sheet.0[i]).marks.clear();
                    result["layer"] = json!(name);
                } else {
                    remember = !previous.0.is_empty();
                    sheet.0.clear();
                }
            }
            _ => {
                let replace = edit
                    .id
                    .as_deref()
                    .map(|id| sheet.find(id, edit.layer.as_deref()))
                    .transpose()?;
                let layer_name = edit.layer.clone();
                let stroke = Arc::new(Stroke::build(edit, displays, selected, now)?);
                remember = stroke.end.is_none();
                let index = if let Some((i, pos)) = replace {
                    let old = &sheet.0[i].marks[pos];
                    ensure!(
                        old.end.is_none() == remember,
                        "replacement must keep the same lifetime class"
                    );
                    ensure!(
                        old.edit.kind != Laser && kind != Laser,
                        "draw a new laser instead of extending one"
                    );
                    Arc::make_mut(&mut sheet.0[i]).marks[pos] = stroke.clone();
                    i
                } else {
                    let name = layer_name.as_deref().unwrap_or("main");
                    let i = match sheet.index(name) {
                        Ok(i) => i,
                        Err(_) if kind == Erase => bail!("no drawing on this layer to erase"),
                        Err(_) => sheet.add(name, !remember)?,
                    };
                    let layer = Arc::make_mut(&mut sheet.0[i]);
                    layer.transient &= !remember;
                    layer.marks.push(stroke.clone());
                    i
                };
                result["id"] = json!(stroke.id);
                result["layer"] = json!(sheet.0[index].name);
                if let Some(size) = stroke.image_size() {
                    result["size"] = json!(size);
                }
                sheet.check_limits()?;
            }
        }
        if remember {
            h.redo.clear();
            if h.undo.len() == UNDO {
                h.undo.pop_front();
            }
            h.undo.push_back(previous);
        }
        Ok(result)
    }

    // Validate against a candidate copy. Even a late malformed item, invalid
    // layer or failed native upload leaves the old journal available.
    pub fn prepare(
        &self,
        edits: Vec<Edit>,
        displays: &[Display],
        selected: Option<&str>,
        now: Instant,
    ) -> Result<(Self, Vec<Value>)> {
        ensure!(
            (1..=256).contains(&edits.len()),
            "expected 1..256 annotation edits"
        );
        ensure!(
            edits.len() == 1 || edits.iter().all(|e| e.kind != Kind::List),
            "use list separately"
        );
        let mut next = self.clone();
        next.expire(now);
        // Repeated translations can each return an entire layer even if
        // the final sheet is tiny. Bound the complete atomic receipt before
        // accepting the next operation or committing any geometry.
        let mut translated = 0;
        let results = edits
            .into_iter()
            .enumerate()
            .map(|(index, edit)| {
                let value = next
                    .edit(edit, displays, selected, now)
                    .map_err(|e| anyhow::anyhow!("annotation {index}: {e}"))?;
                translated += value["strokes"].as_array().map_or(0, Vec::len);
                ensure!(translated <= 4096, "batch exceeds 4096 translated strokes");
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((next, results))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> Display {
        Display {
            id: "left".into(),
            origin: [-960, 0],
            width: 960,
            height: 600,
            primary: false,
        }
    }

    fn run(scope: &mut Scope, edit: Value) -> Result<Value> {
        let (next, mut values) = scope.prepare(
            vec![serde_json::from_value(edit)?],
            &[display()],
            Some("left"),
            Instant::now(),
        )?;
        *scope = next;
        Ok(values.pop().unwrap())
    }

    #[test]
    fn inspecting_a_layer_exposes_only_its_current_marks_and_keeps_stable_ids() -> Result<()> {
        let mut scope = Scope::default();
        run(&mut scope, json!({"type":"line","points":[[2,4],[9,10]]}))?;
        let id = run(
            &mut scope,
            json!({"type":"text","layer":"labels","points":[[30,50]],"text":"Example"}),
        )?["id"]
            .clone();
        run(&mut scope, json!({"type":"hide","layer":"labels"}))?;
        let overview = scope.inspect("drawing", None);
        assert!(overview.strokes.is_empty());
        assert_eq!(overview.summary.layers.len(), 2);
        let layer = scope.inspect("drawing", Some("labels"));
        assert!(!layer.summary.layers[1].visible);
        assert_eq!(layer.strokes.len(), 1);
        let mark = &layer.strokes[0];
        assert_eq!(mark.id, id);
        assert_eq!(mark.text.as_deref(), Some("Example"));
        assert_eq!(mark.display, "left");
        assert_eq!(mark.start, [30, 50]);
        assert_eq!(mark.end, mark.start);
        assert!(run(&mut scope, json!({"type":"delete","layer":"main","id":id})).is_err());
        run(
            &mut scope,
            json!({"type":"delete","layer":"labels","id":id}),
        )?;
        assert!(scope.inspect("drawing", Some("labels")).strokes.is_empty());
        run(&mut scope, json!({"type":"undo"}))?;
        assert_eq!(scope.inspect("drawing", Some("labels")).strokes[0].id, id);
        Ok(())
    }

    #[test]
    fn isolation_is_stronger_than_a_layer_name_or_stroke_id() -> Result<()> {
        let (mut a, mut b) = (Scope::default(), Scope::default());
        let line = json!({"type":"line","points":[[1,2],[30,40]],"layer":"ink"});
        let id = run(&mut a, line.clone())?["id"].clone();
        let other = run(&mut b, line)?["id"].clone();
        assert_ne!(id, other);
        assert!(run(&mut b, json!({"type":"delete","id":id})).is_err());
        run(
            &mut a,
            json!({"type":"rect","points":[[4,5],[20,50]],"layer":"paper"}),
        )?;
        run(&mut a, json!({"type":"lower","layer":"paper"}))?;
        run(&mut a, json!({"type":"hide","layer":"ink"}))?;
        run(&mut a, json!({"type":"delete","id":id}))?;
        assert!(!a.active.sheet.0[1].visible);
        assert!(b.active.sheet.0[0].visible);
        run(&mut a, json!({"type":"undo"}))?;
        assert_eq!(a.describe()["layers"][1]["strokes"][0]["id"], id);
        run(&mut a, json!({"type":"redo"}))?;
        assert!(a.active.sheet.0[1].marks.is_empty());
        assert_eq!(b.describe()["layers"][0]["strokes"][0]["id"], other);
        Ok(())
    }

    #[test]
    fn a_cleared_drawing_keeps_its_history_but_not_an_overview_row() -> Result<()> {
        let mut scope = Scope::default();
        run(&mut scope, json!({"type":"create","layer":"ink"}))?;
        assert!(scope.cleared());
        let id = run(
            &mut scope,
            json!({"type":"line","layer":"ink","points":[[1,2],[3,4]]}),
        )?["id"]
            .clone();
        run(&mut scope, json!({"type":"hide","layer":"ink"}))?;
        assert!(!scope.cleared());
        for action in [
            json!({"type":"clear"}),
            json!({"type":"clear","layer":"ink"}),
            json!({"type":"remove-layer","layer":"ink"}),
            json!({"type":"delete","id":id}),
        ] {
            run(&mut scope, action)?;
            assert!(scope.cleared() && !scope.empty());
            run(&mut scope, json!({"type":"undo"}))?;
            assert!(!scope.cleared());
            assert_eq!(scope.describe()["layers"][0]["strokes"][0]["id"], id);
        }
        assert!(scope.stash());
        assert!(scope.can_restore() && !scope.cleared());
        scope.restore()?;
        run(&mut scope, json!({"type":"undo"}))?;
        run(&mut scope, json!({"type":"undo"}))?;
        assert!(scope.cleared() && !scope.empty());
        run(&mut scope, json!({"type":"redo"}))?;
        assert!(!scope.cleared());
        Ok(())
    }

    #[test]
    fn image_budget_counts_copies_once_and_preserves_safety_checkpoints() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let total = Arc::new(AtomicUsize::new(0));
        let add = |scope: &mut Scope| -> Result<()> {
            let png = tiny_skia::Pixmap::new(4, 4).unwrap().encode_png()?;
            let mut picture = super::super::Picture::new(png)?;
            picture.decode(&total)?;
            let mut edit = Edit::new(Kind::Image);
            edit.data = Some(picture);
            edit.points.push([1, 1]);
            *scope = scope
                .prepare(vec![edit], &[display()], Some("left"), Instant::now())?
                .0;
            Ok(())
        };
        let mut saved = Scope::default();
        add(&mut saved)?;
        assert!(saved.stash());
        let mut active = Scope::default();
        add(&mut active)?;
        run(
            &mut active,
            json!({"type":"copy","layer":"main","delta":[20,0]}),
        )?;
        assert_eq!(active.fit_images([&saved].into_iter(), 32)?, 0);
        run(&mut active, json!({"type":"clear"}))?;
        add(&mut active)?;
        assert_eq!(total.load(Ordering::Relaxed), 48);
        assert!(active.fit_images([&saved].into_iter(), 31).is_err());
        assert_eq!(active.active.undo.len(), 4);
        assert_eq!(active.fit_images([&saved].into_iter(), 32)?, 3);
        assert_eq!(total.load(Ordering::Relaxed), 32);
        run(&mut active, json!({"type":"undo"}))?;
        assert!(active.active.sheet.0.is_empty());
        saved.restore()?;
        assert_eq!(saved.active.sheet.marks().count(), 1);
        Ok(())
    }

    #[test]
    fn a_selection_moves_atomically_and_copies_in_layer_order() -> Result<()> {
        let mut a = Scope::default();
        let line = run(
            &mut a,
            json!({"type":"line","points":[[2,2],[950,60]],"layer":"ink"}),
        )?["id"]
            .clone();
        let cut = run(
            &mut a,
            json!({"type":"erase","points":[[60,6]],"layer":"ink"}),
        )?["id"]
            .clone();
        let positions = |a: &Scope| {
            a.active
                .sheet
                .marks()
                .map(|s| s.edit.points[0])
                .collect::<Vec<_>>()
        };
        let before = positions(&a);
        for bad in [
            json!({"type":"move","ids":[line,cut],"delta":[10,5]}),
            json!({"type":"move","ids":[line,"foreign"],"delta":[1,0]}),
            json!({"type":"copy","ids":[line,line],"delta":[1,0]}),
            json!({"type":"copy","layer":"ink","to_layer":"ink","delta":[1,0]}),
            json!({"type":"move","delta":[1,0]}),
        ] {
            assert!(run(&mut a, bad).is_err());
            assert_eq!(positions(&a), before);
        }
        run(
            &mut a,
            json!({"type":"move","ids":[cut,line],"delta":[-1,10]}),
        )?;
        assert_eq!(positions(&a), [[1, 12], [59, 16]]);
        assert_eq!(a.describe()["layers"][0]["strokes"][0]["id"], line);
        run(&mut a, json!({"type":"undo"}))?;
        assert_eq!(positions(&a), before);
        let receipt = run(
            &mut a,
            json!({"type":"copy","layer":"ink","delta":[0,80],"to_layer":"draft"}),
        )?;
        assert_eq!(receipt["strokes"][0]["source"], line);
        assert_ne!(receipt["strokes"][0]["id"], line);
        assert_eq!(receipt["strokes"][1]["source"], cut);
        assert_eq!(a.active.sheet.0[1].name, "draft");
        assert_eq!(positions(&a), [[2, 2], [60, 6], [2, 82], [60, 86]]);
        run(&mut a, json!({"type":"undo"}))?;
        assert_eq!(positions(&a), before);
        run(&mut a, json!({"type":"redo"}))?;
        assert_eq!(
            a.describe()["layers"][1]["strokes"][0]["id"],
            receipt["strokes"][0]["id"]
        );
        Ok(())
    }

    #[test]
    fn safety_saves_history_but_never_a_beam_or_an_expired_mark() -> Result<()> {
        let mut a = Scope::default();
        let id = run(
            &mut a,
            json!({"type":"text","text":"Hello","points":[[3,5]]}),
        )?["id"]
            .clone();
        run(&mut a, json!({"type":"laser","points":[[20,4],[50,7]]}))?;
        run(&mut a, json!({"type":"hide","layer":"main"}))?;
        assert!(a.stash());
        assert!(!a.stash());
        assert!(run(&mut a, json!({"type":"undo"})).is_err());
        assert_eq!(a.describe()["saved"], 1);
        run(&mut a, json!({"type":"restore"}))?;
        assert!(!a.active.sheet.0[0].visible);
        run(&mut a, json!({"type":"undo"}))?;
        assert!(a.active.sheet.0[0].visible);
        assert_eq!(a.active.sheet.marks().count(), 1);
        assert_eq!(a.describe()["layers"][0]["strokes"][0]["id"], id);
        Ok(())
    }

    #[test]
    fn malformed_batches_do_not_commit_a_valid_prefix() -> Result<()> {
        let a = Scope::default();
        let edit = json!({"type":"laser","points":[[-5,7],[-30,40]]});
        let (mut b, _) = a.prepare(
            vec![serde_json::from_value(edit.clone())?],
            &[display()],
            None,
            Instant::now(),
        )?;
        assert_eq!(
            b.active.sheet.marks().next().unwrap().edit.points[0],
            [955, 7]
        );
        b.expire(Instant::now() + Duration::from_secs(2));
        assert!(b.empty());
        for bad in [
            json!({"type":"laser","duration_ms":0,"points":[[-20,2],[-20,8]]}),
            json!({"type":"laser","duration_ms":10001,"points":[[-20,2],[-20,8]]}),
            json!({"type":"path","points":[[-30,1],[5,6]]}),
            json!({"type":"clear","points":[[1,2]]}),
            json!({"type":"delete","id":"unknown"}),
        ] {
            let edits = serde_json::from_value(json!([edit, bad]))?;
            let error = a
                .prepare(edits, &[display()], None, Instant::now())
                .err()
                .unwrap();
            assert!(error.to_string().starts_with("annotation 1:"));
            assert!(a.empty());
        }
        Ok(())
    }
}
