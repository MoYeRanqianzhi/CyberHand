//! The application owns the material and cross-conversation controls.
//! Native windows, clipping, timers and undo live in the desktop library.
use crate::{App, Command, Event, Item, Panel, controls::Controls};
use anyhow::{Context, Result};
use cyberhand_computer_use::{
    annotation::{Board, Edit, Frame, Isolation, Kind, Painter},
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
    Edit(String, Kind, Option<String>),
    StashAll,
    RestoreAll,
}

pub struct Menu {
    selected: Option<String>,
    scopes: Vec<Isolation>,
}

impl Action {
    // Resolve the target from the row that was clicked. A pin change or a
    // late response must not redirect an edit to a different conversation.
    async fn run(self, board: &Board) -> Result<Menu> {
        let policy =
            || -> Result<_> { Ok(DesktopSettings::read(&cyberhand_config::home()?)?.stop) };
        let selected = match self {
            Self::Overview => None,
            Self::Open(id) => Some(id),
            Self::Edit(id, kind, layer) => {
                let mut edit = Edit::new(kind);
                edit.layer = layer;
                board.apply(&id, None, vec![edit], &policy()?).await?;
                Some(id)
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
        Ok(Menu {
            selected,
            scopes: board.overview().await?,
        })
    }
}

impl Menu {
    fn panel(&self, c: &Controls) -> Panel {
        let tr = |zh, en| c.tr(zh, en);
        let mut rows = Vec::new();
        let row = |name: &str, action| Item::new(name, Command::Annotations(action));
        let pinned = c.app.pinned_session.as_deref();
        if let Some(active) = self
            .scopes
            .iter()
            .find(|s| Some(s.isolation.as_str()) == self.selected.as_deref())
        {
            let command = |kind, layer| Action::Edit(active.isolation.clone(), kind, layer);
            let strokes: usize = active.layers.iter().map(|l| l.strokes).sum();
            for (enabled, kind, label) in [
                (
                    active.can_restore,
                    Kind::Restore,
                    tr("恢复上一次暂存", "Restore last drawing"),
                ),
                (
                    active.undo > 0,
                    Kind::Undo,
                    tr("撤回上一笔", "Undo last edit"),
                ),
                (active.redo > 0, Kind::Redo, tr("重做", "Redo")),
                (
                    strokes > 0,
                    Kind::Stash,
                    tr("暂存此会话批注", "Stash this drawing"),
                ),
                (
                    !active.layers.is_empty(),
                    Kind::Clear,
                    tr("清空此会话批注", "Clear this drawing"),
                ),
            ] {
                if enabled {
                    rows.push(row(label, command(kind, None)));
                }
            }
            for layer in active.layers.iter().rev() {
                let (verb, kind) = if layer.visible {
                    (tr("隐藏", "Hide"), Kind::Hide)
                } else {
                    (tr("显示", "Show"), Kind::Show)
                };
                rows.push(Item {
                    hint: layer.strokes.to_string(),
                    ..row(
                        &format!("{verb}    {}", crate::controls::clean(&layer.layer)),
                        command(kind, Some(layer.layer.clone())),
                    )
                });
            }
            rows.push(row(tr("返回全部批注", "All drawings"), Action::Overview));
            return Panel::choices(
                &format!(
                    "{}    {}",
                    tr("屏幕批注", "Annotations"),
                    &active.isolation[..8]
                ),
                rows,
            );
        }
        if self.scopes.iter().any(|s| s.can_restore) {
            rows.push(row(
                tr("恢复全部可用暂存", "Restore available drawings"),
                Action::RestoreAll,
            ));
        }
        if self
            .scopes
            .iter()
            .any(|s| s.layers.iter().any(|l| l.strokes > 0))
        {
            rows.push(row(
                tr("暂存全部批注", "Stash all drawings"),
                Action::StashAll,
            ));
        }
        let mut scopes = self.scopes.iter().collect::<Vec<_>>();
        scopes.sort_by_key(|s| Some(s.isolation.as_str()) != pinned);
        for scope in scopes {
            let id = &scope.isolation;
            let session = if Some(id.as_str()) == pinned {
                tr("当前会话", "Pinned")
            } else {
                tr("隔离区", "Drawing")
            };
            let count: usize = scope.layers.iter().map(|l| l.strokes).sum();
            rows.push(Item {
                hint: if scope.saved > 0 {
                    format!("{} {}    ›", tr("暂存", "Saved"), scope.saved)
                } else {
                    format!("{} {}    ›", tr("笔迹", "Marks"), count)
                },
                ..row(
                    &format!("{session}    {}", &id[..8]),
                    Action::Open(id.clone()),
                )
            });
        }
        if rows.is_empty() {
            Panel::notice(tr("暂无屏幕批注", "No screen annotations"))
        } else {
            Panel::choices(tr("屏幕批注", "Screen annotations"), rows)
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
    if let [op] = action.as_slice()
        && matches!(op.as_str(), "overview" | "stash-all" | "restore-all")
    {
        ensure!(
            session.is_none() && display.is_none(),
            "global commands take no session or display"
        );
        return match op.as_str() {
            "overview" => Ok(serde_json::json!({"isolations":board.overview().await?})),
            "stash-all" => board.stash_all().await,
            _ => board.restore_all(&DesktopSettings::read(home)?.stop).await,
        };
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
        let menu = Menu {
            selected: Some(id.clone()),
            scopes: vec![Isolation {
                isolation: id.clone(),
                layers: vec![],
                undo: 0,
                redo: 0,
                saved: 1,
                can_restore: true,
            }],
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
}
