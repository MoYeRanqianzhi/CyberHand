//! The application owns the material and cross-conversation controls.
//! Native windows, clipping, timers and undo live in the desktop library.
use crate::{
    App, Command, Event, Item, Panel,
    controls::{Controls, clean},
    palette::Caption,
};
use anyhow::{Context, Result};
use cyberhand_computer_use::{
    annotation::{Board, Drawing, Edit, Frame, Isolation, Kind, Painter, StrokeInfo},
    config::DesktopSettings,
};
use uuid::Uuid;
use winit::event_loop::ActiveEventLoop;

pub fn material(board: &Board, enabled: bool) -> Result<()> {
    // No renderer is created on startup. An existing board repaints once
    // on its owner thread and parks again after the short light sweep.
    pollster::block_on(board.set_painter(enabled.then_some(paint as Painter)))
}

// Work directly in premultiplied space. A thin highlight follows the
// upper edges, a cool reflection falls on the lower rim and the broad
// band travels across the screen, independent of the cropped window's
// changing origin. The original hue remains dominant for color coding.
fn paint(frame: &mut Frame<'_>) {
    let width = frame.width;
    let pixels = frame.pixels.as_chunks_mut::<4>().0;
    let phase = (frame.elapsed.as_secs_f32().min(0.9) * 510.) as i64;
    let [left, top] = frame.origin.map(i64::from);
    let mut protected = Vec::new();
    for y in 0..pixels.len() / width {
        // Pinning a screenshot often illustrates an exact color. Leave its
        // entire rectangle untouched, even for translucent PNG pixels.
        protected.clear();
        for r in frame.pictures {
            if (r.at[1]..r.at[1] + r.size[1]).contains(&(y as i32)) {
                protected.push((r.at[0] as usize, (r.at[0] + r.size[0]) as usize));
            }
        }
        protected.sort_unstable();
        let mut spans = protected.iter().copied().peekable();
        let mut x = 0;
        while x < width {
            if let Some(&(start, end)) = spans.peek()
                && start <= x
            {
                spans.next();
                x = x.max(end);
                continue;
            }
            let i = y * width + x;
            let a = u32::from(pixels[i][3]);
            if a > 0 {
                // Reading only adjacent alpha is safe in place. The shader
                // never changes coverage, including at eraser boundaries.
                let above = if y == 0 {
                    0
                } else {
                    pixels[i - width][3] as u32
                };
                let below = pixels.get(i + width).map_or(0, |p| u32::from(p[3]));
                let before = if x == 0 { 0 } else { pixels[i - 1][3] as u32 };
                let rim = a.saturating_sub(above.min(before));
                let shadow = a.saturating_sub(below) / 6;
                let axis = left + x as i64 + (top + y as i64) * 2 / 3;
                let violet = ((axis & 511) - 256).unsigned_abs() as u32;
                let sweep = 72u32.saturating_sub(((axis - phase) & 511).abs_diff(256) as u32);
                let glint = (sweep * sweep / 70 + rim / 4).min(120);
                let reflection = [65 + violet / 2, 228 - violet / 4, 255];
                for (v, tint) in pixels[i][..3].iter_mut().zip(reflection) {
                    let base = (u32::from(*v) * 212 + (a * tint / 255) * 44 + 128) >> 8;
                    let lit = (base * (256 - glint) + a * glint + 128) >> 8;
                    *v = ((lit * (256 - shadow) + 128) >> 8).min(a) as u8;
                }
            }
            x += 1;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Overview,
    Open(String),
    Layer(String, String),
    Mark(String, String, String),
    Delete(String, String, String),
    Edit(String, Kind, Option<String>),
    StashAll,
    RestoreAll,
}

pub enum Menu {
    Overview(Vec<Isolation>),
    Drawing {
        drawing: Drawing,
        layer: Option<String>,
        mark: Option<String>,
    },
}

impl Action {
    // Resolve the target from the row that was clicked. A pin change or a
    // late response must not redirect an edit to a different conversation.
    async fn run(self, board: &Board) -> Result<Menu> {
        let policy =
            || -> Result<_> { Ok(DesktopSettings::read(&cyberhand_config::home()?)?.stop) };
        let selected = match self {
            Self::Overview => None,
            Self::Open(id) => Some((id, None, None)),
            Self::Layer(id, layer) => Some((id, Some(layer), None)),
            Self::Mark(id, layer, mark) => Some((id, Some(layer), Some(mark))),
            Self::Delete(id, layer, mark) => {
                // Selection and confirmation can be separated by more edits.
                // The board validates all three names in the same transaction.
                let mut edit = Edit::new(Kind::Delete);
                edit.layer = Some(layer.clone());
                edit.id = Some(mark);
                board.apply(&id, None, vec![edit], &policy()?).await?;
                Some((id, Some(layer), None))
            }
            Self::Edit(id, kind, layer) => {
                let mut edit = Edit::new(kind);
                edit.layer = layer.clone();
                board.apply(&id, None, vec![edit], &policy()?).await?;
                Some((id, layer, None))
            }
            Self::StashAll => {
                board.stash_all().await?;
                None
            }
            Self::RestoreAll => {
                board.restore_all(&policy()?).await?;
                None
            }
        };
        // A cleared drawing no longer appears in the overview, but its
        // detail page can still offer Undo until the board reclaims it.
        if let Some((id, layer, mark)) = selected
            && let Some(drawing) = board.inspect(&id, layer.as_deref()).await?
        {
            return Ok(Menu::Drawing {
                drawing,
                layer,
                mark,
            });
        }
        Ok(Menu::Overview(board.overview().await?))
    }
}

fn row(label: impl Into<String>, action: Action) -> Item {
    Item::new(label, Command::Annotations(action))
}

fn submenu(title: &str, rows: Vec<Item>, parent: Action) -> Panel {
    let mut panel = Panel::choices(title, rows);
    panel.caption = Caption::Submenu;
    panel.annotation_parent = Some(parent);
    panel.settings = true;
    panel
}

// Coordinates are local to the original output. Naming the display in
// the detail header keeps two otherwise identical marks distinguishable.
fn mark_label(c: &Controls, mark: &StrokeInfo) -> String {
    let kind = match mark.kind {
        Kind::Arrow => c.tr("箭头", "Arrow"),
        Kind::Line => c.tr("直线", "Line"),
        Kind::Rect => c.tr("矩形", "Rectangle"),
        Kind::Ellipse => c.tr("椭圆", "Ellipse"),
        Kind::Path => c.tr("笔画", "Path"),
        Kind::Polygon => c.tr("多边形", "Polygon"),
        Kind::Highlight => c.tr("高亮", "Highlight"),
        Kind::Spotlight => c.tr("聚光", "Spotlight"),
        Kind::Text => c.tr("文字", "Text"),
        Kind::Badge => c.tr("标记", "Badge"),
        Kind::Image => c.tr("贴图", "Image"),
        Kind::Erase => c.tr("橡皮", "Eraser"),
        Kind::Laser => c.tr("激光笔", "Laser"),
        _ => unreachable!("management commands never enter a layer"),
    };
    let [x, y] = mark.start;
    let mut label = format!("{kind}    ({x}, {y})");
    if let Some(text) = &mark.text {
        label.push_str(&format!("    {}", clean(text)));
    } else if let Some([w, h]) = mark.image_size {
        label.push_str(&format!("    {w} × {h}"));
    } else if mark.start != mark.end {
        let [x, y] = mark.end;
        label.push_str(&format!(" → ({x}, {y})"));
    }
    label
}

impl Menu {
    fn panel(&self, c: &Controls) -> Panel {
        match self {
            Self::Overview(scopes) => Self::overview(c, scopes),
            Self::Drawing {
                drawing,
                layer,
                mark,
            } => {
                let active = &drawing.summary;
                // A timed mark or its transient layer may disappear between
                // pages. Return to the nearest live parent, never a neighbor.
                if !drawing.strokes.is_empty()
                    && let Some(index) = active
                        .layers
                        .iter()
                        .position(|l| Some(&l.layer) == layer.as_ref())
                {
                    return Self::layer(c, drawing, index, mark.as_deref());
                }
                Self::drawing(c, active)
            }
        }
    }

    fn layer(c: &Controls, drawing: &Drawing, index: usize, selected: Option<&str>) -> Panel {
        let active = &drawing.summary;
        let layer = &active.layers[index];
        let id = &active.isolation;
        let name = &layer.layer;
        if let Some(mark) = drawing
            .strokes
            .iter()
            .find(|m| Some(m.id.as_str()) == selected)
        {
            let parent = Action::Layer(id.clone(), name.clone());
            // Repeated Enter on a mark returns to its layer. Deletion
            // requires a deliberate second selection, even with the mouse.
            return submenu(
                &format!(
                    "{}    {}    {}",
                    c.tr("笔迹", "Mark"),
                    &mark.id[..8],
                    clean(&mark.display)
                ),
                vec![
                    row(c.tr("取消", "Cancel"), parent.clone()),
                    row(
                        format!("{}    {}", c.tr("删除", "Delete"), mark_label(c, mark)),
                        Action::Delete(id.clone(), name.clone(), mark.id.clone()),
                    ),
                ],
                parent,
            );
        }

        let edit = |kind| Action::Edit(id.clone(), kind, Some(name.clone()));
        let mut rows = vec![if layer.visible {
            row(c.tr("隐藏图层", "Hide layer"), edit(Kind::Hide))
        } else {
            row(c.tr("显示图层", "Show layer"), edit(Kind::Show))
        }];
        if index + 1 < active.layers.len() {
            rows.push(row(c.tr("上移一层", "Raise layer"), edit(Kind::Raise)));
        }
        if index > 0 {
            rows.push(row(c.tr("下移一层", "Lower layer"), edit(Kind::Lower)));
        }
        // Keep bulk operations off the default selection. All layer
        // changes share the drawing's ordinary undo/redo history.
        rows.push(row(c.tr("清空图层", "Clear layer"), edit(Kind::Clear)));
        rows.push(row(
            c.tr("删除图层", "Remove layer"),
            edit(Kind::RemoveLayer),
        ));
        for mark in drawing.strokes.iter().rev() {
            rows.push(Item {
                hint: format!("{}    ›", &mark.id[..8]),
                ..row(
                    mark_label(c, mark),
                    Action::Mark(id.clone(), name.clone(), mark.id.clone()),
                )
            });
        }
        submenu(
            &format!(
                "{}    {}    {}",
                c.tr("图层", "Layer"),
                clean(name),
                layer.strokes
            ),
            rows,
            Action::Open(id.clone()),
        )
    }

    fn drawing(c: &Controls, active: &Isolation) -> Panel {
        let tr = |zh, en| c.tr(zh, en);
        let mut rows = Vec::new();
        let id = &active.isolation;
        let command = |kind| Action::Edit(id.clone(), kind, None);
        // Only show populated layers. Empty named layers still belong
        // to the drawing and can receive future edits by their name.
        for layer in active.layers.iter().rev().filter(|l| l.strokes > 0) {
            let visibility = if layer.visible {
                tr("可见", "Visible")
            } else {
                tr("已隐藏", "Hidden")
            };
            rows.push(Item {
                hint: format!("{visibility}    {}    ›", layer.strokes),
                ..row(
                    format!("{}    {}", tr("图层", "Layer"), clean(&layer.layer)),
                    Action::Layer(id.clone(), layer.layer.clone()),
                )
            });
        }
        let populated = !rows.is_empty();
        for (enabled, kind, label) in [
            (
                active.can_restore,
                Kind::Restore,
                tr("恢复上一次暂存", "Restore last drawing"),
            ),
            (
                active.undo > 0,
                Kind::Undo,
                tr("撤回上一步", "Undo last edit"),
            ),
            (active.redo > 0, Kind::Redo, tr("重做", "Redo")),
            (
                populated,
                Kind::Stash,
                tr("暂存此会话批注", "Stash this drawing"),
            ),
            (
                populated,
                Kind::Clear,
                tr("清空此会话批注", "Clear this drawing"),
            ),
        ] {
            if enabled {
                rows.push(row(label, command(kind)));
            }
        }
        if rows.is_empty() {
            return Panel::notice(tr("此会话暂无批注", "No marks in this drawing"));
        }
        submenu(
            &format!("{}    {}", tr("屏幕批注", "Annotations"), &id[..8]),
            rows,
            Action::Overview,
        )
    }

    fn overview(c: &Controls, scopes: &[Isolation]) -> Panel {
        let tr = |zh, en| c.tr(zh, en);
        let mut rows = Vec::new();
        let pinned = c.app.pinned_session.as_deref();
        if scopes.iter().any(|s| s.can_restore) {
            rows.push(row(
                tr("恢复全部可用暂存", "Restore available drawings"),
                Action::RestoreAll,
            ));
        }
        if scopes
            .iter()
            .any(|s| s.layers.iter().any(|l| l.strokes > 0))
        {
            rows.push(row(
                tr("暂存全部批注", "Stash all drawings"),
                Action::StashAll,
            ));
        }
        let mut scopes = scopes.iter().collect::<Vec<_>>();
        scopes.sort_by_key(|s| Some(s.isolation.as_str()) != pinned);
        for scope in scopes {
            let id = &scope.isolation;
            let session = if Some(id.as_str()) == pinned {
                tr("当前会话", "Pinned")
            } else {
                tr("隔离区", "Drawing")
            };
            let count: usize = scope.layers.iter().map(|l| l.strokes).sum();
            let mut hint = String::new();
            if count > 0 {
                hint.push_str(&format!("{} {count}    ", tr("笔迹", "Marks")));
            }
            if scope.saved > 0 {
                hint.push_str(&format!("{} {}    ", tr("暂存", "Saved"), scope.saved));
            }
            hint.push('›');
            rows.push(Item {
                hint,
                ..row(
                    format!("{session}    {}", &id[..8]),
                    Action::Open(id.clone()),
                )
            });
        }
        if rows.is_empty() {
            Panel::notice(tr("暂无屏幕批注", "No screen annotations"))
        } else {
            let mut panel = Panel::choices(tr("屏幕批注", "Screen annotations"), rows);
            panel.settings = true;
            panel
        }
    }
}

impl App {
    pub(super) fn annotation_menu(
        &mut self,
        events: &ActiveEventLoop,
        action: Action,
    ) -> Result<()> {
        let proxy = self
            .engine
            .proxy
            .clone()
            .context("missing desktop event loop")?;
        let board = self.engine.annotations.clone();
        let token = Uuid::new_v4();
        let mut loading = Panel::choices(
            self.controls.tr("正在读取批注…", "Loading annotations…"),
            vec![],
        );
        loading.loading_annotations = Some(token);
        loading.settings = true;
        self.panel(events, loading)?;
        // Native uploads and font loading are allowed to block this small
        // worker. The editor must continue receiving keyboard and stop events.
        let sent = std::thread::Builder::new()
            .name("annotation-menu".into())
            .spawn(move || {
                let result = pollster::block_on(action.run(&board));
                let _ = proxy.send_event(Event::Annotations(token, result));
            });
        if let Err(error) = sent {
            self.annotation_ready(token, Err(error.into()));
        }
        Ok(())
    }

    pub(super) fn annotation_ready(&mut self, token: Uuid, result: Result<Menu>) {
        // Navigating away during a slow commit must not reopen a panel.
        if let Some(view) = &mut self.preview
            && view.panel.loading_annotations == Some(token)
        {
            view.panel = match result {
                Ok(menu) => menu.panel(&self.controls),
                Err(error) => {
                    eprintln!("Cannot update annotations: {error:#}");
                    Panel::notice(self.controls.tr(
                        "批注已变化或暂时不可用，请重试",
                        "Drawing changed or unavailable. Try again",
                    ))
                }
            };
            // A notice can replace the picker asynchronously without a
            // keyboard event to restore the editor's composition state.
            view.window
                .set_ime_allowed(!view.panel.settings && !view.input.native());
            view.window.request_redraw();
        }
    }
}

// Management spans all scopes only through explicit, user-facing verbs.
// Per-scope edits share the CLI grammar and the native board's validation.
pub(super) async fn remote(
    board: &Board,
    home: &std::path::Path,
    session: Option<String>,
    display: Option<String>,
    action: Vec<String>,
    picture: Option<cyberhand_computer_use::annotation::Picture>,
    default: &str,
) -> Result<serde_json::Value> {
    use anyhow::ensure;
    use cyberhand_computer_use::annotation::parse;
    if let Some(op) = cyberhand_computer_use::annotation::Management::parse(&action) {
        ensure!(
            session.is_none() && display.is_none() && picture.is_none(),
            "global commands take no session or display"
        );
        return op.execute(board, home).await;
    }
    let edits = if let Some(bytes) = picture {
        ensure!(
            action.first().is_some_and(|a| a == "image") && action.len() >= 2,
            "invalid image"
        );
        let mut words = action;
        words.remove(1);
        let mut edits = parse(&words)?;
        edits[0].data = Some(bytes);
        edits
    } else {
        parse(&action)?
    };
    board
        .apply(
            session.as_deref().unwrap_or(default),
            display.as_deref(),
            edits,
            &DesktopSettings::read(home)?.stop,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberhand_computer_use::desktop::Region;
    use std::time::Duration;

    #[test]
    fn light_moves_but_never_tints_a_picture_or_changes_coverage() {
        let src = (0..3 * 512)
            .flat_map(|i| {
                let a = (i % 256) as u8;
                [a / 4, a / 2, a, a]
            })
            .collect::<Vec<_>>();
        let styled = |ms| {
            let mut pixels = src.clone();
            paint(&mut Frame {
                width: 512,
                origin: [-210, 18],
                elapsed: Duration::from_millis(ms),
                pixels: &mut pixels,
                pictures: &[
                    Region {
                        at: [56, 1],
                        size: [114, 2],
                    },
                    Region {
                        at: [20, 0],
                        size: [50, 3],
                    },
                ],
            });
            pixels
        };
        let start = styled(0);
        let end = styled(900);
        assert_ne!(start, end);
        for (index, (before, after)) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(end.as_chunks::<4>().0)
            .enumerate()
        {
            assert_eq!(before[3], after[3]);
            assert!(after[..3].iter().all(|&v| v <= after[3]));
            if (20..if index >= 512 { 170 } else { 70 }).contains(&(index % 512)) {
                assert_eq!(before, after);
            }
        }
    }

    #[test]
    fn recovery_command_names_the_original_drawing_after_a_pin_change() {
        let mut c = Controls::default();
        let id = Uuid::new_v4().to_string();
        let menu = Menu::Drawing {
            layer: None,
            mark: None,
            drawing: Drawing {
                strokes: vec![],
                summary: Isolation {
                    isolation: id.clone(),
                    layers: vec![],
                    undo: 0,
                    redo: 0,
                    saved: 1,
                    can_restore: true,
                },
            },
        };
        for zh in [true, false] {
            c.chinese = zh;
            c.app.pinned_session = Some(Uuid::new_v4().to_string());
            assert_eq!(
                menu.panel(&c).accept(),
                Some(Command::Annotations(Action::Edit(
                    id.clone(),
                    Kind::Restore,
                    None
                )))
            );
        }
    }

    #[test]
    fn mark_navigation_keeps_full_ids_and_never_deletes_by_default() {
        use cyberhand_computer_use::annotation::LayerInfo;
        let id = Uuid::new_v4().to_string();
        let layer = "notes".to_owned();
        let mark = Uuid::new_v4().to_string();
        let drawing = Drawing {
            summary: Isolation {
                isolation: id.clone(),
                layers: vec![LayerInfo {
                    layer: layer.clone(),
                    visible: false,
                    strokes: 1,
                }],
                undo: 3,
                redo: 0,
                saved: 2,
                can_restore: false,
            },
            strokes: vec![StrokeInfo {
                id: mark.clone(),
                kind: Kind::Text,
                display: "secondary".into(),
                start: [8, 13],
                end: [8, 13],
                text: Some("Step\u{202e}1".into()),
                image_size: None,
            }],
        };
        let mut c = Controls::default();
        for zh in [true, false] {
            c.chinese = zh;
            let mut overview = Menu::overview(&c, std::slice::from_ref(&drawing.summary));
            overview.step(true);
            let hint = &overview.selected_item().unwrap().hint;
            assert!(hint.contains('1') && hint.contains('2'));
            let session = Menu::drawing(&c, &drawing.summary);
            let back = Command::Annotations(Action::Layer(id.clone(), layer.clone()));
            assert_eq!(session.accept(), Some(back.clone()));
            assert_eq!(session.back(), Command::Annotations(Action::Overview));
            let mut list = Menu::layer(&c, &drawing, 0, Some("expired"));
            assert_eq!(list.back(), Command::Annotations(Action::Open(id.clone())));
            list.step(false);
            let label = &list.selected_item().unwrap().label;
            assert!(
                label.contains(c.tr("文字", "Text"))
                    && label.contains("(8, 13)")
                    && label.contains("Step 1")
            );
            assert_eq!(
                list.accept(),
                Some(Command::Annotations(Action::Mark(
                    id.clone(),
                    layer.clone(),
                    mark.clone()
                )))
            );
            let mut confirmation = Menu::layer(&c, &drawing, 0, Some(&mark));
            assert!(confirmation.title.contains("secondary"));
            assert_eq!(confirmation.accept(), Some(back.clone()));
            assert_eq!(confirmation.back(), back);
            confirmation.step(true);
            assert_eq!(
                confirmation.accept(),
                Some(Command::Annotations(Action::Delete(
                    id.clone(),
                    layer.clone(),
                    mark.clone()
                )))
            );
        }
    }
}
