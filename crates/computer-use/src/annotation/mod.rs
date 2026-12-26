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
