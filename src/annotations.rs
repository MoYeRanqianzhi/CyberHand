//! Shared model-facing controls for the desktop board. The caller supplies
//! the isolation and display binding. Neither is taken from tool arguments
//! when a worker is operating on one observed display.
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::{
    Action, Options, Request,
    annotation::{Board, Edit, Kind, MAX_BYTES, Picture},
    config::Stop,
    desktop::Takeover,
};
use cyberhand_model_api::{Part, Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn tool(main: bool) -> Tool {
    let point = json!({"type":"array","items":{"type":"integer"},"minItems":2,"maxItems":2});
    let kinds = [
        "arrow",
        "line",
        "rect",
        "ellipse",
        "path",
        "polygon",
        "highlight",
        "spotlight",
        "text",
        "badge",
        "image",
        "erase",
        "laser",
        "create",
        "show",
        "hide",
        "raise",
        "lower",
        "remove-layer",
        "move",
        "copy",
        "delete",
        "clear",
        "undo",
        "redo",
        "list",
    ];
    let mut fields = json!({
        "type":{"type":"string","enum":kinds},
        "layer":{"type":"string","description":"Local layer name. New drawing layers stack on top. Clear without a layer clears only your drawing."},
        "points":{"type":"array","items":point,"description":"Pixels. One top left for labels or images, two corners for boxes, tail then tip for arrows, ordered vertices for paths. Erase cuts only earlier ink on the same layer."},
        "text":{"type":"string","description":"Label or badge content."},
        "size":{"type":"integer","minimum":8,"maximum":160},
        "width":{"type":"integer","minimum":1,"maximum":128},
        "color":{"type":"string","description":"#RRGGBB"},
        "fill":{"type":"boolean"},
        "duration_ms":{"type":"integer","description":"Optional lifetime. Laser always expires, 100 to 10000 ms, default 1200."},
        "id":{"type":"string","description":"Stroke ID to replace, delete, move or copy. Omit for new ink."},
        "ids":{"type":"array","items":{"type":"string"},"description":"Move or copy these stroke IDs together."},
        "delta":point,
        "to_layer":{"type":"string","description":"New destination layer for a copy."},
        "screenshot":{"type":"boolean","description":"Set true for an image from the current screenshot, including a region capture."},
        "scale":{"type":"number","minimum":0.001,"maximum":32,"description":"Image scale. 2 doubles the dimensions."}
    });
    if main {
        fields["path"] = json!({"type":"string","description":"PNG or JPEG file using the same access as read. For the latest computer_use screenshot use screenshot instead."});
    }
    let mut properties = json!({
    "offset":{"type":"integer","minimum":0,"description":"Only for list. Continue at next_offset to see more strokes."},
    "edits":{"type":"array","minItems":1,"maxItems":256,"items":{
        "type":"object","properties":fields,"required":["type"],"additionalProperties":false
    }}});
    if main {
        properties["display"] = json!({"type":"string","description":"Output ID from list-displays. Points are local to this output or the primary display by default."});
    }
    Tool {
        name: "annotate".into(),
        description: "Draw click-through screen overlays for the user without modifying apps or moving the pointer. Verify ink via receipts or list, as screenshots omit it. Submit ordered edits. Move or copy by delta [dx,dy] using id, ids or a whole layer. List alone returns your layers and IDs.".into(),
        parameters: json!({"type":"object","properties":properties,"required":["edits"],"additionalProperties":false}),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    pub display: Option<String>,
    offset: Option<usize>,
    pub edits: Vec<Value>,
}

pub(crate) struct Prepared {
    edits: Vec<Edit>,
    offset: usize,
}

impl Batch {
    pub fn parse(args: Value, main: bool) -> Result<Self> {
        let batch: Self = serde_json::from_value(args)
            .context("Supply an edits array. The session owns its isolation.")?;
        ensure!(
            (1..=256).contains(&batch.edits.len()),
            "Supply 1 to 256 edits."
        );
        ensure!(
            main || batch.display.is_none(),
            "The observed display is fixed."
        );
        ensure!(
            batch.offset.is_none() || batch.edits.len() == 1 && batch.edits[0]["type"] == "list",
            "Only list accepts an offset."
        );
        for edit in &batch.edits {
            // The safety checkpoint belongs to the user. An old task or a
            // later model turn cannot silently restore an interrupted overlay.
            ensure!(
                !matches!(edit["type"].as_str(), Some("stash" | "restore")),
                "Only the user can save or restore a safety checkpoint."
            );
            ensure!(edit.get("data").is_none(), "Omit raw image data.");
            ensure!(
                main || edit.get("path").is_none(),
                "Use screenshot:true for an image from the current observation."
            );
        }
        Ok(batch)
    }

    // Source selection happens before decoding but after validating the
    // wire schema. Never accept a model-supplied file path in a worker or
    // let repeated image edits multiply a screenshot without a byte limit.
    pub fn typed(
        self,
        screenshot: Option<&Part>,
        mut read: impl FnMut(&str) -> Result<Picture>,
    ) -> Result<Prepared> {
        let mut remaining = MAX_BYTES;
        let edits = self
            .edits
            .into_iter()
            .enumerate()
            .map(|(i, mut value)| {
                let mut source = None;
                if value["type"] == "image" {
                    let fields = value.as_object_mut().unwrap();
                    source = Some(match (fields.remove("path"), fields.remove("screenshot")) {
                        (Some(Value::String(path)), None) if !path.trim().is_empty() => Some(path),
                        (None, Some(Value::Bool(true))) => None,
                        _ => anyhow::bail!(
                            "Choose exactly one available image source for edits[{i}]."
                        ),
                    });
                }
                let mut edit: Edit = serde_json::from_value(value)
                    .with_context(|| format!("Check the type and fields of edits[{i}]."))?;
                if let Some(path) = source {
                    let picture = match path {
                        Some(path) => read(&path)?,
                        None => {
                            let Some(Part::Image { data, .. }) = screenshot else {
                                anyhow::bail!(
                                    "Request a still screenshot before using screenshot:true."
                                );
                            };
                            ensure!(
                                data.len() <= remaining,
                                "Images exceed 8 MiB. Capture a smaller region."
                            );
                            Picture::new(data.clone())?
                        }
                    };
                    remaining = remaining
                        .checked_sub(picture.encoded_len())
                        .context("Images exceed 8 MiB per batch.")?;
                    edit.data = Some(picture);
                }
                Ok(edit)
            })
            .collect::<Result<_>>()?;
        Ok(Prepared {
            edits,
            offset: self.offset.unwrap_or_default(),
        })
    }
}

// Keep a model's receipt below the tool budget without splitting a UUID
// or silently dropping the last strokes of a large layer. The native list
// retains exact geometry for an editor. A model can work from endpoints.
fn receipt(mut data: Value, offset: usize) -> Value {
    if let Some(layers) = data.get_mut("layers").and_then(Value::as_array_mut) {
        let mut count = 0;
        let mut bytes = 0;
        let mut next = None;
        for layer in layers {
            let Some(strokes) = layer["strokes"].as_array_mut() else {
                continue;
            };
            strokes.retain_mut(|stroke| {
                let index = count;
                count += 1;
                if index < offset || next.is_some() {
                    return false;
                }
                if let Some(points) = stroke["points"].as_array_mut()
                    && points.len() > 8
                {
                    let n = points.len();
                    let end = points.pop().unwrap();
                    points.truncate(1);
                    points.push(end);
                    stroke["point_count"] = json!(n);
                }
                bytes += stroke.to_string().len() + 1;
                if bytes > 48 * 1024 {
                    next = Some(index);
                    return false;
                }
                true
            });
        }
        data["stroke_count"] = json!(count);
        if let Some(next) = next {
            data["next_offset"] = json!(next);
        }
    } else if data.to_string().len() > 60 * 1024 {
        // Large multi-selections can return hundreds of source→copy pairs.
        // The commit succeeded. Never suggest repeating it to get the IDs.
        data["results"] = json!({"applied":true,"hint":"Edits applied. Use list for stroke IDs."});
    }
    data
}

/// Only CLI entry points opt in to an outliving service. Library hosts
/// and Harness keep all rendering and session state inside their process.
pub(crate) async fn apply(
    board: &Board,
    service: Option<&Path>,
    isolation: &str,
    display: &str,
    batch: Prepared,
    stop: &Stop,
) -> Result<Value> {
    let Prepared { edits, offset } = batch;
    ensure!(
        edits
            .iter()
            .all(|edit| !matches!(edit.kind, Kind::Restore | Kind::Stash)),
        "Only the user can save or restore a safety checkpoint."
    );
    if let Some(home) = service {
        let request = Request::new(
            Action::Annotate(edits),
            Options {
                session: Some(isolation.to_owned()),
                display: Some(display.to_owned()),
                ..Default::default()
            },
        )?;
        let mut response = crate::cli::start_desktop(home)
            .await?
            .execute(request)
            .await?
            .into_result()?;
        if response.user_stopped() {
            return Err(Takeover.into());
        }
        Ok(receipt(response.info["data"].take(), offset))
    } else {
        Ok(receipt(
            board.apply(isolation, Some(display), edits, stop).await?,
            offset,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_cannot_select_an_isolation_or_restore_a_checkpoint() {
        for main in [false, true] {
            for args in [
                json!({"edits":[{"type":"list"}],"isolation":"other"}),
                json!({"edits":[{"type":"list","isolation":"other"}]}),
                json!({"edits":[{"type":"stash"}]}),
                json!({"edits":[{"type":"restore"}]}),
                json!({"edits":[{"type":"image","data":"QQ=="}]}),
                json!({"edits":[{"type":"image","screenshot":true,"path":"x"}]}),
            ] {
                assert!(
                    Batch::parse(args, main)
                        .and_then(|b| b.typed(None, |_| unreachable!()))
                        .is_err()
                );
            }
        }
    }

    #[test]
    fn listing_large_drawings_preserves_every_id_in_paint_order() {
        let points: Vec<_> = (0..30).map(|x| [x, x + 1]).collect();
        let layer = |first: usize| {
            let strokes: Vec<_> = (first..first + 512)
                .map(|id| json!({"id":id.to_string(),"type":"path","points":points}))
                .collect();
            json!({"strokes": strokes})
        };
        let drawing = json!({"layers":[layer(0),layer(512)]});
        let mut offset = 0;
        loop {
            let start = offset;
            let page = receipt(drawing.clone(), offset);
            assert_eq!(page["stroke_count"], 1024);
            assert!(page.to_string().len() < 60 * 1024);
            for layer in page["layers"].as_array().unwrap() {
                for stroke in layer["strokes"].as_array().unwrap() {
                    assert_eq!(stroke["id"], offset.to_string());
                    assert_eq!(stroke["points"], json!([[0, 1], [29, 30]]));
                    assert_eq!(stroke["point_count"], 30);
                    offset += 1;
                }
            }
            if offset == 1024 {
                assert!(page.get("next_offset").is_none());
                break;
            }
            assert_eq!(page["next_offset"], offset);
            assert!(offset > start);
        }
    }

    #[test]
    fn workers_may_only_reuse_the_current_frame() -> Result<()> {
        let image = json!({"type":"image","points":[[0,0]],"screenshot":true});
        assert!(Batch::parse(json!({"edits":[image],"display":"other"}), false).is_err());
        assert!(Batch::parse(json!({"edits":[{"type":"image","path":"x"}]}), false).is_err());
        let batch = || Batch::parse(json!({"edits":[image]}), false);
        assert!(batch()?.typed(None, |_| unreachable!()).is_err());
        let frame = Part::Image {
            mime: "image/jpeg".into(),
            data: vec![1; 73],
        };
        let edits = batch()?.typed(Some(&frame), |_| unreachable!())?;
        assert_eq!(edits.edits[0].data.as_ref().unwrap().encoded_len(), 73);
        Ok(())
    }
}
