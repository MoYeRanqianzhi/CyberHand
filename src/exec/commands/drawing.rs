//! Skydive coordinates refer to the unpadded video image. Decode ink and
//! geometry here, keeping the desktop renderer independent of the wire.
use anyhow::{Context, Result, bail, ensure};
use cyberhand_computer_use::{
    cursor::annotations::{Annotations, Brush, Canvas, Selection},
    desktop::{Display, Point, Region},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn supported(kind: &str) -> bool {
    matches!(
        kind,
        "ink"
            | "label"
            | "box"
            | "fill"
            | "rect"
            | "line"
            | "platter"
            | "circle"
            | "arc"
            | "polyline"
            | "angle"
            | "canvas"
            | "canvas.list"
            | "annotations.clear"
    )
}

fn pair(value: &Value) -> Result<[f64; 2]> {
    let pair = if let Some(s) = value.as_str() {
        let (x, y) = s.split_once(',').context("missing ink coordinate")?;
        [x.trim().parse()?, y.trim().parse()?]
    } else if let Some(v) = value.as_array() {
        ensure!(v.len() == 2, "invalid point");
        [
            v[0].as_f64().context("invalid x")?,
            v[1].as_f64().context("invalid y")?,
        ]
    } else if let Some(at) = value.get("at") {
        return pair(at);
    } else {
        [
            value["x"].as_f64().context("missing x")?,
            value["y"].as_f64().context("missing y")?,
        ]
    };
    ensure!(pair.iter().all(|v| v.is_finite()), "invalid ink coordinate");
    Ok(pair)
}

pub(super) fn validate_append(field: Option<&str>, append: &Value) -> Result<()> {
    if field == Some("points") {
        for point in append.as_array().context("expected ink point list")? {
            pair(point)?;
        }
    } else {
        ensure!(append.is_string(), "expected text delta");
    }
    Ok(())
}

fn point(value: &Value, size: Point) -> Result<Point> {
    let p = pair(value)?.map(|v| v.round() as i32);
    ensure!(
        p.iter().zip(size).all(|(&v, n)| (0..n).contains(&v)),
        "ink outside display"
    );
    Ok(p)
}

fn points(value: &Value, size: Point) -> Result<Vec<Point>> {
    let items = value.as_array().context("missing points")?;
    ensure!((1..=8192).contains(&items.len()), "invalid point count");
    items.iter().map(|p| point(p, size)).collect()
}

fn color(c: &Value, default: u32) -> Result<u32> {
    let Some(name) = [
        &c["color"],
        &c["style"]["color"],
        &c["style"]["stroke"],
        &c["style"]["fill"],
    ]
    .into_iter()
    .find_map(Value::as_str) else {
        return Ok(default);
    };
    Ok(match name.to_ascii_lowercase().as_str() {
        "black" => 0x111827,
        "white" => 0xffffff,
        "red" => 0xef3340,
        "orange" => 0xff851b,
        "yellow" => 0xffdc00,
        "green" => 0x17bb64,
        "blue" => 0x1467ed,
        "cyan" | "teal" => 0x00cfe8,
        "magenta" | "pink" => 0xfd4c99,
        "indigo" => 0x4f46e5,
        "purple" | "violet" => 0x9333ea,
        "brown" => 0x9a603a,
        "gray" | "grey" => 0x7c879c,
        _ => cyberhand_computer_use::cursor::parse_color(name)?,
    })
}

fn id(value: &Value) -> Result<String> {
    match value {
        Value::String(s) if !s.is_empty() && s.len() <= 128 => Ok(s.clone()),
        Value::Number(n) if n.is_u64() => Ok(n.to_string()),
        _ => bail!("invalid drawing ID"),
    }
}

fn width(c: &Value, default: f32) -> f32 {
    c["size"]
        .as_f64()
        .or_else(|| c["style"]["width"].as_f64())
        .or_else(|| c["style"]["text_style"]["size"].as_f64())
        .map_or(default, |n| n as f32)
}

fn card(canvas: &mut Canvas, c: &Value, at: Point, size: f32) -> Result<()> {
    let text = c["text"]
        .as_str()
        .or_else(|| c["title"].as_str())
        .context("empty annotation")?;
    canvas.text(at, text, color(c, 0x1467ed)?, width(c, size))
}

fn rectangle(a: Point, b: Point) -> [Point; 5] {
    [a, [b[0], a[1]], b, [a[0], b[1]], a]
}

fn shape(kind: &str, c: &Value, size: Point, layer: &mut Canvas) -> Result<()> {
    let first = |names: &[&str]| -> Result<Point> {
        point(names.iter().find_map(|k| c.get(k)).unwrap_or(c), size)
    };
    let path = match kind {
        "line" => vec![first(&["from", "at"])?, point(&c["to"], size)?],
        "polyline" => points(&c["points"], size)?,
        "circle" | "arc" | "angle" => {
            let center = first(&["center", "origin", "at"])?;
            let r = c["radius"].as_f64().context("missing radius")?;
            ensure!(
                r > 0. && r <= f64::from(size[0].max(size[1])),
                "invalid radius"
            );
            let start = c["start_degrees"].as_f64().unwrap_or(0.);
            let end = c["end_degrees"]
                .as_f64()
                .or(c["degrees"].as_f64())
                .unwrap_or(360.);
            let sweep = end - start;
            ensure!(sweep.abs() <= 360. && sweep != 0., "invalid arc");
            let steps = ((sweep.to_radians().abs() * r).sqrt() * 4.)
                .ceil()
                .clamp(3., 2048.) as usize;
            let mut arc = Vec::with_capacity(steps + 3);
            if kind == "angle" {
                arc.push(center);
            }
            for i in 0..=steps {
                let theta = (start + sweep * i as f64 / steps as f64).to_radians();
                arc.push([
                    (f64::from(center[0]) + r * theta.cos()).round() as i32,
                    (f64::from(center[1]) + r * theta.sin()).round() as i32,
                ]);
            }
            if kind == "angle" {
                arc.push(center);
            }
            arc
        }
        "platter" if c["text"].is_string() || c["title"].is_string() => {
            return card(layer, c, first(&["at", "origin", "center"])?, 24.);
        }
        "box" | "rect" | "fill" | "platter" => {
            let a = first(&["from", "origin", "at"])?;
            let b = if let Some(to) = c.get("to") {
                point(to, size)?
            } else {
                let s = &c["size"];
                let wh = if s.is_object() && s.get("width").is_some() {
                    [
                        s["width"].as_f64().context("invalid width")?,
                        s["height"].as_f64().context("invalid height")?,
                    ]
                } else {
                    pair(s)?
                };
                ensure!(
                    wh.iter()
                        .zip(size)
                        .all(|(&n, max)| (1. ..=f64::from(max)).contains(&n)),
                    "invalid rectangle"
                );
                [
                    a[0] + wh[0].round() as i32 - 1,
                    a[1] + wh[1].round() as i32 - 1,
                ]
            };
            rectangle(a, b).to_vec()
        }
        _ => bail!("unknown annotation"),
    };
    let rgb = color(c, 0x1467ed)?;
    let brush = if kind == "fill"
        || kind == "platter"
        || c["style"]["fill"] == true
        || c["style"]["fill"].is_string()
    {
        Brush::Fill { rgb }
    } else {
        Brush::Pen {
            rgb,
            width: width(c, 4.),
        }
    };
    layer.path(&path, brush)
}

#[derive(Default)]
struct Gesture {
    tip: Option<Point>,
    region: Option<Region>,
    selection: Option<Selection>,
}

impl Gesture {
    fn ink(&mut self, layer: &mut Canvas, c: &Value, size: Point) -> Result<()> {
        let ink = c.get("ink").unwrap_or(c);
        let tool = ink["tool"].as_str().context("missing ink tool")?;
        let gesture = ink["gesture"].as_str().unwrap_or("stroke");
        if gesture == "off" || (gesture == "lift" && ink.get("points").is_none()) {
            self.tip = None;
            if tool == "bg" {
                layer.clear();
            }
            return Ok(());
        }
        if tool == "bg" && gesture == "on" {
            return layer.path(
                &rectangle([0, 0], [size[0] - 1, size[1] - 1]),
                Brush::Fill {
                    rgb: color(ink, 0xffffff)?,
                },
            );
        }
        let mut path = if ink["points"].is_null() && tool == "selection" {
            Vec::new()
        } else {
            points(&ink["points"], size)?
        };
        if tool == "selection" {
            if path.len() >= 2 {
                let mut min = path[0];
                let mut max = min;
                for p in &path {
                    for i in 0..2 {
                        min[i] = min[i].min(p[i]);
                        max[i] = max[i].max(p[i]);
                    }
                }
                self.region = Some(Region {
                    at: min,
                    size: [max[0] - min[0] + 1, max[1] - min[1] + 1],
                });
            }
            let selected = self.region.context("missing selection")?;
            match gesture {
                "copy" | "cut" => self.selection = Some(layer.select(selected, gesture == "cut")?),
                "paste" => layer.paste(
                    *path.last().context("missing paste point")?,
                    self.selection.as_ref().context("empty selection")?,
                )?,
                "move" => {
                    let dest = *path.last().context("missing move point")?;
                    let pixels = layer.select(selected, true)?;
                    layer.paste(dest, &pixels)?;
                    self.region = Some(Region {
                        at: dest,
                        ..selected
                    });
                }
                "stroke" | "on" | "down" | "hold" | "lift" => (),
                _ => bail!("unsupported selection gesture"),
            }
            return Ok(());
        }
        ensure!(
            matches!(gesture, "stroke" | "hold" | "lift" | "move" | "down" | "on"),
            "invalid gesture"
        );
        if tool == "text1" {
            return card(layer, ink, path[0], 28.);
        }
        if matches!(gesture, "move" | "hold" | "lift")
            && let Some(p) = self.tip
        {
            path.insert(0, p);
        }
        let brush = match tool {
            "eraser" => Brush::Eraser {
                width: width(ink, 32.),
            },
            "bg" => Brush::Fill {
                rgb: color(ink, 0xffffff)?,
            },
            "pen" | "pen1" | "pen2" | "pen3" | "pen4" | "pen5" | "pen6" | "pen7" => {
                let default = match tool {
                    "pen2" => 0xef3340,
                    "pen3" => 0x17bb64,
                    "pen4" => 0xffdc00,
                    "pen5" => 0x9333ea,
                    "pen6" => 0x111827,
                    "pen7" => 0xffffff,
                    _ => 0x1467ed,
                };
                Brush::Pen {
                    rgb: color(ink, default)?,
                    width: width(ink, 5.),
                }
            }
            _ => bail!("unknown ink tool"),
        };
        layer.path(&path, brush)?;
        self.tip = if matches!(gesture, "stroke" | "lift") {
            None
        } else {
            path.last().copied()
        };
        Ok(())
    }
}

// Erasers operate on the current canvas only. A label is independently
// replaceable by ID and cannot be destroyed by a pen crossing its text.
struct Sheet {
    ink: Canvas,
    gesture: Gesture,
    labels: BTreeMap<String, (Point, Canvas)>,
}

impl Sheet {
    fn new(size: Point) -> Result<Self> {
        Ok(Self {
            ink: Canvas::new(size)?,
            gesture: Gesture::default(),
            labels: BTreeMap::new(),
        })
    }

    fn bytes(&self) -> usize {
        self.ink.bytes()
            + self.gesture.selection.as_ref().map_or(0, Selection::bytes)
            + self.labels.values().map(|(_, c)| c.bytes()).sum::<usize>()
    }

    fn label(&mut self, name: String, c: &Value, size: Point) -> Result<()> {
        let text = c["title"]
            .as_str()
            .or_else(|| c["text"].as_str())
            .context("missing label")?;
        if text.trim().is_empty() {
            self.labels.remove(&name);
            return Ok(());
        }
        ensure!(
            self.labels.contains_key(&name) || self.labels.len() < 64,
            "too many labels"
        );
        let at = match c.get("at") {
            Some(v) => point(v, size)?,
            None => self.labels.get(&name).map_or([12, 12], |(at, _)| *at),
        };
        let mut layer = Canvas::new(size)?;
        card(&mut layer, c, at, 22.)?;
        self.labels.insert(name, (at, layer));
        Ok(())
    }
}

struct Preview {
    id: String,
    command: Value,
    layer: Canvas,
}

#[derive(Default)]
pub(super) struct Drawing {
    overlay: Option<Annotations>,
    sheets: BTreeMap<String, Sheet>,
    active: String,
    visible: bool,
    preview: Option<Preview>,
}

impl Drawing {
    async fn show(&mut self, display: &Display) -> Result<()> {
        // A remote peer can choose arbitrary IDs. Bound both their count
        // and aggregate pixel cost. Drop the entire surface on overflow.
        if self.sheets.values().map(Sheet::bytes).sum::<usize>() > 160 << 20 {
            *self = Self::default();
            bail!("annotation memory limit");
        }
        let mut layers = Vec::new();
        if self.visible {
            if let Some(sheet) = self.sheets.get(&self.active) {
                layers.push(&sheet.ink);
                layers.extend(sheet.labels.values().map(|(_, layer)| layer));
            }
            if let Some(p) = &self.preview {
                layers.push(&p.layer);
            }
        }
        layers.retain(|layer| layer.bytes() != 0);
        if layers.is_empty() {
            self.overlay = None;
            return Ok(());
        }
        if self.overlay.is_none() {
            let target = display.clone();
            self.overlay =
                Some(tokio::task::spawn_blocking(move || Annotations::open(&target)).await??);
        }
        self.overlay.as_mut().unwrap().present(&layers).await
    }

    fn sheet(&mut self, size: Point) -> Result<&mut Sheet> {
        if !self.sheets.contains_key(&self.active) {
            ensure!(self.sheets.len() < 16, "too many annotation canvases");
            self.sheets.insert(self.active.clone(), Sheet::new(size)?);
            self.visible = true;
        }
        Ok(self.sheets.get_mut(&self.active).unwrap())
    }

    pub(super) async fn apply(
        &mut self,
        display: &Display,
        kind: &str,
        c: &Value,
    ) -> Result<Option<Value>> {
        let size = display.size();
        if kind == "canvas.list" {
            return Ok(Some(
                json!({"canvases":self.sheets.keys().collect::<Vec<_>>(), "active":self.active}),
            ));
        }
        if self.active.is_empty() {
            self.active = "default".into();
        }
        if let Some(name) = c.get("canvas_id") {
            self.active = id(name)?;
        }
        match kind {
            "annotations.clear" => {
                if let Some(name) = c.get("drawing_id") {
                    self.sheet(size)?.labels.remove(&id(name)?);
                } else if c.get("canvas_id").is_some() {
                    self.sheets.remove(&self.active);
                } else {
                    *self = Self::default();
                }
            }
            "canvas" => match c["action"].as_str().unwrap_or("activate") {
                "create" | "open" | "activate" | "select" | "show" => {
                    self.sheet(size)?;
                    self.visible = true;
                }
                "hide" => self.visible = false,
                "clear" => {
                    *self.sheet(size)? = Sheet::new(size)?;
                }
                "delete" | "close" | "remove" => {
                    self.sheets.remove(&self.active);
                    self.active = self.sheets.keys().next().cloned().unwrap_or_default();
                }
                _ => bail!("unknown canvas action"),
            },
            "label" => {
                let key = c
                    .get("label_id")
                    .or_else(|| c.get("drawing_id"))
                    .map(id)
                    .transpose()?
                    .unwrap_or_default();
                self.sheet(size)?.label(key, c, size)?;
            }
            "ink" => {
                let sheet = self.sheet(size)?;
                sheet.gesture.ink(&mut sheet.ink, c, size)?;
            }
            _ => {
                let sheet = self.sheet(size)?;
                if let Some(key) = c.get("drawing_id") {
                    let key = id(key)?;
                    ensure!(
                        sheet.labels.contains_key(&key) || sheet.labels.len() < 64,
                        "too many drawings"
                    );
                    let mut layer = Canvas::new(size)?;
                    shape(kind, c, size, &mut layer)?;
                    sheet.labels.insert(key, ([0, 0], layer));
                } else {
                    shape(kind, c, size, &mut sheet.ink)?;
                }
            }
        }
        self.show(display).await?;
        Ok(None)
    }

    // A preview is disposable. It never mutates the committed canvas,
    // dispatches a keyboard command or evaluates a partial memory label.
    pub(super) async fn preview(&mut self, display: &Display, id: &str, u: &Value) -> Result<()> {
        let size = display.size();
        if u["op"] == "begin" {
            if !matches!(
                u["command"]["type"].as_str(),
                Some("computer.label" | "computer.ink" | "label" | "ink")
            ) {
                return Ok(());
            }
            self.preview = Some(Preview {
                id: id.into(),
                command: u["command"].clone(),
                layer: Canvas::new(size)?,
            });
            self.visible = true;
        }
        let Some(p) = self.preview.as_mut().filter(|p| p.id == id) else {
            return Ok(());
        };
        let c = &mut p.command;
        if u["op"] == "delta" {
            let field = u["field"].as_str().unwrap_or("text");
            if field == "points" {
                if c["points"].is_null() {
                    c["points"] = json!([]);
                }
                let values = c["points"].as_array_mut().context("invalid preview")?;
                values.extend_from_slice(u["append"].as_array().context("invalid points")?);
                ensure!(values.len() <= 8192, "too many ink points");
            } else if matches!(field, "text" | "title") {
                let mut text = c[field].as_str().unwrap_or_default().to_owned();
                text.push_str(u["append"].as_str().context("invalid text delta")?);
                ensure!(text.len() <= 16384, "annotation preview too long");
                c[field] = Value::String(text);
            }
        }
        p.layer.clear();
        let is_label = c["type"]
            .as_str()
            .is_some_and(|kind| kind.ends_with("label"));
        if is_label {
            let text = c["text"]
                .as_str()
                .or_else(|| c["title"].as_str())
                .unwrap_or_default();
            if !text.trim().is_empty() && !text.starts_with('@') {
                let at = c
                    .get("at")
                    .map(|v| point(v, size))
                    .transpose()?
                    .unwrap_or([12, 12]);
                card(&mut p.layer, c, at, 22.)?;
            }
        } else if c["points"].as_array().is_some_and(|a| !a.is_empty())
            && c["tool"].is_string()
            && (c["tool"] != "text1" || c["text"].is_string())
        {
            Gesture::default().ink(&mut p.layer, c, size)?;
        }
        self.show(display).await
    }

    pub(super) async fn discard(&mut self, display: &Display, command: Option<&str>) -> Result<()> {
        if self
            .preview
            .as_ref()
            .is_some_and(|p| command.is_none_or(|id| id == p.id))
        {
            self.preview = None;
            self.show(display).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ink_points_and_streamed_deltas_are_distinct_from_desktop_coordinates() -> Result<()> {
        let value = json!(["12,20",[18,12],{"x":19.0,"y":11}]);
        validate_append(Some("points"), &value)?;
        assert_eq!(points(&value, [64, 64])?, [[12, 20], [18, 12], [19, 11]]);
        for broken in [
            json!(["NaN,2"]),
            json!(["1,2,3"]),
            json!([1, 2]),
            json!("1,2"),
        ] {
            assert!(validate_append(Some("points"), &broken).is_err());
        }
        assert!(validate_append(None, &value).is_err());
        Ok(())
    }

    #[test]
    fn shapes_and_nested_ink_do_not_require_a_keyboard_or_window() -> Result<()> {
        let size = [320, 240];
        let mut layer = Canvas::new(size)?;
        for (kind, body) in [
            (
                "box",
                json!({"origin":[10,10],"size":{"width":20,"height":30}}),
            ),
            ("rect", json!({"from":[83,13],"to":[200,26]})),
            ("fill", json!({"at":[0,1],"size":[15,12]})),
            ("line", json!({"from":[5,23],"to":[27,38]})),
            ("circle", json!({"center":[42,52],"radius":15})),
            ("polyline", json!({"points":[[4,5],[12,16],[40,24]]})),
            (
                "arc",
                json!({"center":[90,85],"radius":30,"start_degrees":40,"end_degrees":90}),
            ),
            ("angle", json!({"center":[51,53],"radius":20,"degrees":30})),
            ("platter", json!({"origin":[8,24],"size":[140,9]})),
        ] {
            shape(kind, &body, size, &mut layer)?;
        }
        let mut gesture = Gesture::default();
        for ink in [
            json!({"ink":{"tool":"pen","points":["1,2","15,7"]}}),
            json!({"tool":"selection","gesture":"cut","points":[[0,0],[15,25]]}),
            json!({"tool":"selection","gesture":"paste","points":[[32,40]]}),
            json!({"tool":"eraser","size":10,"points":["33,41"]}),
        ] {
            gesture.ink(&mut layer, &ink, size)?;
        }
        assert!(layer.bytes() > 0);
        Ok(())
    }
}
