//! Click-through screen annotations. A board belongs to the embedding host,
//! not to the pointer lease. Use one isolation UUID per agent conversation.
//! Layer names and stroke IDs are resolved only inside that conversation.
mod board;
#[cfg(target_os = "linux")]
pub(crate) use board::Overlay;
mod picture;
mod render;

pub use board::{Board, CaptureGuard, Drawing, Frame, Isolation, LayerInfo, Painter, StrokeInfo};
pub use picture::MAX_BYTES;
pub use picture::Picture;
mod scene;

use crate::desktop::Point;
use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

/// Paint a set of edits over an immutable PNG using the same geometry,
/// font and compositing rules as a live board. This path never opens a
/// desktop session, and the image supplies the entire coordinate space.
pub fn annotate_png(input: &[u8], edits: Vec<Edit>) -> Result<Vec<u8>> {
    use crate::desktop::Display;
    use std::{collections::BTreeMap, time::Instant};
    use tiny_skia::{Pixmap, PixmapPaint, Transform};
    // Bound the decoded allocation before constructing the pixmap.
    ensure!(
        input.len() >= 24 && input.starts_with(b"\x89PNG\r\n\x1a\n") && &input[12..16] == b"IHDR",
        "expected PNG data"
    );
    let width = u32::from_be_bytes(input[16..20].try_into()?);
    let height = u32::from_be_bytes(input[20..24].try_into()?);
    ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 16_777_216,
        "annotation image exceeds 16 megapixels"
    );
    let mut pixels = Pixmap::decode_png(input)?;
    if edits.is_empty() {
        return Ok(input.to_vec());
    }
    let display = Display {
        id: "image".into(),
        origin: [0, 0],
        width: width as i32,
        height: height as i32,
        primary: true,
    };
    let now = Instant::now();
    let (scope, _) =
        scene::Scope::default().prepare(edits, std::slice::from_ref(&display), None, now)?;
    let scopes = BTreeMap::from([("image".into(), scope)]);
    if let Some(image) = render::Renderer::default().compose(&scopes, &display, now)? {
        pixels.draw_pixmap(
            image.offset[0],
            image.offset[1],
            image.pixels.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
    Ok(pixels.encode_png()?)
}

/// Explicit user controls for a whole board. Keeping these out of `Edit`
/// prevents a per-conversation batch from reaching other agents' layers.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Management {
    Overview,
    StashAll,
    RestoreAll,
}

impl Management {
    pub fn parse(words: &[String]) -> Option<Self> {
        let [word] = words else { return None };
        Self::from_str(word, false).ok()
    }

    /// Use only the owning application's settings for a restore. Inspection
    /// and withdrawal must remain available even with a broken config file.
    pub async fn execute(self, board: &Board, home: &std::path::Path) -> Result<serde_json::Value> {
        match self {
            Self::Overview => Ok(serde_json::json!({"isolations":board.overview().await?})),
            Self::StashAll => board.stash_all().await,
            Self::RestoreAll => {
                board
                    .restore_all(&crate::config::DesktopSettings::read(home)?.stop)
                    .await
            }
        }
    }
}

/// Geometry is specified in screenshot pixels. Two corners define a box,
/// the first point of an arrow is its tail and text starts at its top left.
/// Drawing into a new layer creates it above the existing layers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Arrow,
    Line,
    Rect,
    Ellipse,
    Path,
    Polygon,
    Highlight,
    Spotlight,
    Text,
    Badge,
    /// Pin a bitmap at one top-left point, preserving its aspect ratio.
    Image,
    /// A reversible cut in the current layer, including only earlier strokes.
    Erase,
    /// A traveling beam. It never enters the persistent undo or safety history.
    Laser,
    Create,
    Show,
    Hide,
    Raise,
    Lower,
    RemoveLayer,
    /// Translate one or more existing strokes, or a complete layer.
    Move,
    /// Duplicate the selection with fresh IDs, preserving its draw order.
    Copy,
    Delete,
    Clear,
    Undo,
    Redo,
    Stash,
    Restore,
    List,
}

/// One edit. A supplied ID on a drawing replaces an existing stroke in
/// place. Otherwise the board assigns a UUID and returns it in the receipt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// A multi-selection for move and copy. A lone `id` also works.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<Point>,
    /// Copy into a new layer to keep the selection independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_layer: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Picture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u16>,
    #[serde(default)]
    pub fill: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

impl Edit {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            layer: None,
            id: None,
            ids: Vec::new(),
            delta: None,
            to_layer: None,
            points: Vec::new(),
            data: None,
            scale: None,
            text: None,
            color: None,
            width: None,
            size: None,
            fill: false,
            duration_ms: None,
        }
    }
}

// Management commands also accept a positional layer or stroke ID. Keeping
// these words out of the point parser makes a negative desktop origin legal.
#[derive(Parser)]
#[command(name = "annotate", disable_help_flag = true)]
struct Arguments {
    #[arg(value_enum)]
    kind: Kind,
    #[arg(long)]
    layer: Option<String>,
    #[arg(long)]
    id: Vec<String>,
    #[arg(long)]
    to_layer: Option<String>,
    #[arg(long)]
    scale: Option<f32>,
    #[arg(long, allow_hyphen_values = true)]
    text: Option<String>,
    #[arg(long)]
    color: Option<String>,
    #[arg(long)]
    width: Option<u16>,
    #[arg(long)]
    size: Option<u16>,
    #[arg(long)]
    fill: bool,
    #[arg(long)]
    duration_ms: Option<u32>,
    #[arg(allow_negative_numbers = true)]
    values: Vec<String>,
}

/// Parse words after `annotate`. Batch JSON uses exactly the same types as
/// native requests. File and stdin access stay outside the desktop service.
pub fn parse(words: &[String]) -> Result<Vec<Edit>> {
    if let [batch, json] = words
        && batch == "batch"
    {
        return serde_json::from_str(json).context("expected an array of annotation edits");
    }
    let a = Arguments::try_parse_from(
        std::iter::once("annotate").chain(words.iter().map(String::as_str)),
    )?;
    let mut edit = Edit {
        kind: a.kind,
        layer: a.layer,
        id: None,
        ids: a.id,
        delta: None,
        to_layer: a.to_layer,
        data: None,
        scale: a.scale,
        text: a.text,
        color: a.color,
        width: a.width,
        size: a.size,
        fill: a.fill,
        duration_ms: a.duration_ms,
        points: Vec::new(),
    };
    if edit.ids.len() == 1 {
        edit.id = edit.ids.pop();
    }
    if matches!(a.kind, Kind::Move | Kind::Copy) {
        let [x, y] = a.values.as_slice() else {
            anyhow::bail!("provide DX DY and --id ID or --layer LAYER");
        };
        edit.delta = Some([
            x.parse().context("invalid DX")?,
            y.parse().context("invalid DY")?,
        ]);
    } else if let [value] = a.values.as_slice() {
        match a.kind {
            Kind::Delete if edit.id.is_none() => edit.id = Some(value.clone()),
            Kind::Create
            | Kind::Show
            | Kind::Hide
            | Kind::Raise
            | Kind::Lower
            | Kind::RemoveLayer
            | Kind::Clear
                if edit.layer.is_none() =>
            {
                edit.layer = Some(value.clone())
            }
            _ => anyhow::bail!("expected coordinate pairs or a single layer or stroke ID"),
        }
    } else {
        let (pairs, extra) = a.values.as_chunks::<2>();
        ensure!(extra.is_empty(), "expected X Y coordinate pairs");
        for [x, y] in pairs {
            edit.points.push([
                x.parse().context("invalid X coordinate")?,
                y.parse().context("invalid Y coordinate")?,
            ]);
        }
    }
    Ok(vec![edit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, Pixmap};

    #[test]
    fn png_edits_are_bounded_and_use_image_coordinates() -> Result<()> {
        let mut background = Pixmap::new(160, 100).unwrap();
        background.fill(Color::WHITE);
        let original = background.encode_png()?;
        assert_eq!(annotate_png(&original, vec![])?, original);
        let edits = parse(&[
            "batch".into(),
            r##"[{"type":"rect","points":[[8,8],[78,44]],"fill":true,"color":"#cc0044"},
            {"type":"text","points":[[10,60]],"size":18,"text":"Review","color":"#007799"}]"##
                .into(),
        ])?;
        let result = Pixmap::decode_png(&annotate_png(&original, edits)?)?;
        assert_eq!(result.pixel(0, 0), background.pixel(0, 0));
        assert_ne!(result.pixel(40, 24), background.pixel(40, 24));
        assert_ne!(
            &result.pixels()[160 * 50..],
            &background.pixels()[160 * 50..]
        );
        let mut bad = Edit::new(Kind::Arrow);
        bad.points = vec![[0, 0], [160, 90]];
        assert!(annotate_png(&original, vec![bad]).is_err());
        assert!(annotate_png(b"not an image", vec![]).is_err());
        let mut oversized = original;
        oversized[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            annotate_png(&oversized, vec![])
                .unwrap_err()
                .to_string()
                .contains("megapixels")
        );
        Ok(())
    }
}
