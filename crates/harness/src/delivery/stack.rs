//! Unacknowledged cards belong to the current pin. Only the selected
//! notice needs fonts, shaped text and a desktop surface. A live question
//! stays in App::delivery so navigation can never move its reply channel,
//! recorder or text selection to a different card.
use super::{App, Card, Contents, Pages, Voice, Window};
use anyhow::{Result, ensure};
use std::sync::Arc;
use winit::event_loop::ActiveEventLoop;

struct Notice {
    card: Card,
    photo: Option<Arc<image::RgbaImage>>,
    offset: f32,
}

// Each retained document can include a table and a decoded picture.
// Reject excess deliveries explicitly so a runaway task cannot consume
// unbounded memory or silently evict something the user has not read.
// A question always has its own slot, even when the notices are full.
const MAX_NOTICES: usize = 256;

#[derive(Default)]
pub(crate) struct Stack {
    notices: Vec<Notice>,
    // The index addresses the whole stack, including a possible question
    // after the final notice. It survives hiding, when there is no mapped
    // surface from which to recover the reader's position.
    index: usize,
    // A missing notice window can also mean a question is in front.
    // Remember a hide request separately so a later arrival cannot undo it.
    hidden: bool,
    pub(super) window: Option<Box<Window>>,
}

impl Stack {
    pub(crate) fn has_notices(&self) -> bool {
        !self.notices.is_empty()
    }

    fn pages(&self, question: bool) -> Pages {
        // A reply can settle over IPC while the stack is hidden. If the
        // selected page disappeared, prefer the next notice at its index,
        // falling back to the new last page at the end of the stack.
        let count = self.notices.len() + usize::from(question);
        Pages {
            count,
            index: self.index.min(count.saturating_sub(1)),
        }
    }

    fn push(&mut self, card: &Card, photo: Option<Arc<image::RgbaImage>>) -> Result<()> {
        ensure!(
            self.notices.len() < MAX_NOTICES,
            "Open notices are full. Ask the user to dismiss notices before sending more."
        );
        self.notices.push(Notice {
            card: card.clone(),
            photo,
            offset: 0.,
        });
        Ok(())
    }
}

impl App {
    // Unmap before sampling the next backdrop, even if the native
    // window lives until its final focus event. The page being parked
    // may differ from the one the user has just selected.
    fn park_notice(&mut self) {
        if let Some(mut view) = self.shows.window.take() {
            self.shows.notices[view.frame.pages.index].offset = view.page.offset;
            #[cfg(target_os = "linux")]
            if !crate::wayland() && view.focused() {
                self.unmapping = Some(view.surface.as_ref().unwrap().window.clone());
            }
            view.unmount();
        }
    }

    pub(crate) fn show_pages(&self) -> Pages {
        self.shows
            .pages(self.delivery.as_ref().is_some_and(Window::waiting))
    }

    pub(crate) fn result_window(&self) -> Option<&Window> {
        // An unanswered question stays alive behind an older notice.
        // Prefer the mapped notice for window ID and focus checks or its
        // keyboard events would be compared with the parked question.
        self.shows.window.as_deref().or(self.delivery.as_ref())
    }

    pub(crate) fn result_window_mut(&mut self) -> Option<&mut Window> {
        self.shows.window.as_deref_mut().or(self.delivery.as_mut())
    }

    pub(crate) fn shows_hidden(&self) -> bool {
        self.show_pages().count > 0 && self.shows.hidden
    }

    pub(crate) fn notice_visible(&self) -> bool {
        self.shows.window.is_some()
    }

    /// A user can move the stack out of the way while a task continues
    /// to publish results. No incoming notice should undo that gesture.
    pub(crate) fn hide_shows(&mut self) -> Result<()> {
        if self.show_pages().count == 0 {
            return Ok(());
        }
        if self.delivery.as_ref().is_some_and(Window::automatic) {
            self.cancel_spoken_turn();
        }
        if let Some(question) = self.delivery.as_mut().filter(|v| v.waiting()) {
            question.hide()?;
        }
        self.park_notice();
        self.shows.hidden = true;
        self.sync_tray();
        Ok(())
    }

    pub(crate) fn restore_shows(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let pages = self.show_pages();
        if pages.count == 0 {
            return Ok(());
        }
        self.restore_page(events, pages.index)
    }

    pub(crate) fn restore_page(&mut self, events: &ActiveEventLoop, index: usize) -> Result<()> {
        // History has an independent selection and may own a replay.
        // Release it before returning to the unread stack so arrows and
        // audio cannot continue acting on a message no longer in view.
        if self.delivery.as_ref().is_some_and(Window::reviewing) {
            self.delivery = None;
        }
        if let Some(v) = &mut self.preview
            && v.panel.is_timeline()
        {
            v.end_picker();
            v.window.request_redraw();
        }
        self.open_page(events, index, true)
    }

    pub(super) fn add_show(
        &mut self,
        events: &ActiveEventLoop,
        card: &Card,
        photo: Option<Arc<image::RgbaImage>>,
        wait: bool,
    ) -> Result<()> {
        self.refresh_theme(events);
        let hidden = self.shows_hidden();
        // Alt+H can leave an unmapped history detail without any unread
        // pages. It is no longer being read and would block settle_shows
        // forever. Preserve deliberately hidden stacks and live questions.
        if !hidden
            && self
                .delivery
                .as_ref()
                .is_some_and(|v| v.reviewing() && !v.visible())
        {
            self.delivery = None;
        }
        let index = self.shows.notices.len();
        // Hiding applies to this stack only. Once its last item is gone,
        // the first result of a new task must be able to appear again.
        self.shows.hidden = hidden;
        if wait {
            // A waiting tool needs a reply channel even if the user has
            // hidden the stack. Prepare the editor once and defer only the
            // native surface. Restoring it must not ask a second question.
            let pages = Pages {
                index,
                count: index + 1,
            };
            let mut view = Window::prepare(
                events,
                card,
                true,
                self.controls.voice(),
                self.show_gpu(),
                self.preview.is_some(),
                Contents {
                    appearance: self.controls.appearance(),
                    photo,
                    pages,
                    ..Default::default()
                },
            )?;
            self.park_notice();
            self.shows.index = index;
            if hidden {
                self.delivery = Some(view);
            } else {
                view.mount(events, true)?;
                self.install_delivery(view, true)?;
            }
            return Ok(());
        }
        // An untouched latest notice can follow incoming results. Focus,
        // a scroll offset, or a previous page all indicate active reading.
        // Test against the old count: after insertion even the old last
        // page would look like a deliberate step back through the stack.
        let activate = self
            .shows
            .window
            .as_ref()
            .is_some_and(|v| v.owns_shortcut());
        let reading = activate
            || self
                .shows
                .window
                .as_ref()
                .is_some_and(|v| v.page.offset > 0. || v.frame.pages.index + 1 < index);
        self.shows.push(card, photo)?;
        if self.snip.is_some() || self.delivery.as_ref().is_some_and(Window::reviewing) {
            // Queue the new page behind the current reading or selection
            // surface. settle_shows will reveal it without stealing focus.
            if !reading {
                self.shows.index = index;
            }
        } else if !hidden {
            let target = if reading { self.shows.index } else { index };
            if let Err(error) = self.open_page(events, target, activate) {
                // A failed delivery can be retried by the model. Retaining
                // its unacknowledged copy would produce duplicate pages.
                self.shows.notices.pop();
                self.shows.index = self.shows.index.min(index.saturating_sub(1));
                return Err(error);
            }
        }
        Ok(())
    }

    fn show_gpu(&self) -> Option<&crate::render::Graphics> {
        self.resources
            .as_ref()
            .map(|r| &r.gpu)
            .or_else(|| self.preview.as_ref().map(|v| &v.canvas.renderer.gpu))
            .or_else(|| {
                self.result_window()?
                    .surface
                    .as_ref()
                    .map(|s| &s.canvas.renderer.gpu)
            })
    }

    /// Unmap before sampling the desktop for the next glass surface.
    /// A focused question is paused while another page is in front of it.
    pub(super) fn open_page(
        &mut self,
        events: &ActiveEventLoop,
        index: usize,
        activate: bool,
    ) -> Result<()> {
        let count = self.show_pages().count;
        if index >= count {
            return Ok(());
        }
        let pages = Pages { index, count };
        if let Some(view) = self.result_window_mut().filter(|v| {
            v.visible() && v.frame.pages.index == index && v.frame.pages.top() == pages.top()
        }) {
            // Once the strip exists, changing its markers leaves the
            // document origin intact. Reuse the surface to keep a scroll
            // drag alive. Crossing the one-page boundary changes both
            // the text origin and the physical size and needs a remount.
            view.update_strip(pages);
            return if activate { view.focus() } else { Ok(()) };
        }
        let gpu = self.show_gpu().cloned();
        self.park_notice();
        if let Some(question) = self
            .delivery
            .as_mut()
            .filter(|v| v.waiting() && v.visible())
        {
            if index < self.shows.notices.len() {
                // A previous notice cannot receive a spoken reply.
                // Discard an automatic take to prevent an unseen submit.
                // Hiding pauses a manual take so it can be resumed.
                question.end_automatic();
                question.hide()?;
            } else {
                question.clear_skip();
                question.unmount();
            }
        }
        self.shows.index = index;
        self.shows.hidden = false;
        if let Some(notice) = self.shows.notices.get(index) {
            let mut view = Window::prepare(
                events,
                &notice.card,
                false,
                Voice::Unavailable,
                gpu.as_ref(),
                true,
                Contents {
                    appearance: self.controls.appearance(),
                    photo: notice.photo.clone(),
                    pages,
                    offset: notice.offset,
                    review: None,
                },
            )?;
            view.mount(events, activate)?;
            self.shows.window = Some(Box::new(view));
        } else {
            let question = self.delivery.as_mut().unwrap();
            question.update_pages(pages);
            question.mount(events, true)?;
        }
        self.map_delivery(activate || index == self.shows.notices.len())?;
        self.sync_tray();
        Ok(())
    }

    /// A tool can settle via the keyboard, microphone, IPC, or cancellation.
    /// Once its question has gone, expose the adjacent notice passively.
    /// It must not take focus away from the agent's next desktop action.
    pub(crate) fn settle_shows(&mut self, events: &ActiveEventLoop) {
        let pages = self.show_pages();
        if pages.count == 0 {
            self.shows.hidden = false;
            self.shows.index = 0;
            return;
        }
        // A cancelled question may have been the last page of a hidden
        // stack. Keep the surviving selection stable on the next arrival.
        self.shows.index = pages.index;
        if self.shows.hidden || self.delivery.is_some() || self.snip.is_some() {
            return;
        }
        if self
            .shows
            .window
            .as_ref()
            .is_none_or(|v| v.frame.pages != pages)
            && let Err(error) = self.open_page(events, pages.index, false)
        {
            // A disconnected display must not turn into a busy retry loop.
            self.shows.hidden = true;
            eprintln!("Cannot reopen pending result: {error}");
        }
    }

    pub(super) fn close_notice(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let view = self.shows.window.as_ref().unwrap();
        // Do not passively remount the next card underneath an active
        // reader, or steal focus when a global dismissal came from elsewhere.
        let activate = view.owns_shortcut();
        let index = view.frame.pages.index;
        self.park_notice();
        self.shows.notices.remove(index);
        self.shows.index = self.show_pages().index;
        self.open_page(events, self.shows.index, activate)?;
        self.sync_tray();
        Ok(())
    }

    // Bulk acknowledgement never sends an answer or cancels a question.
    // The user may only be clearing notices to reach an unfinished reply.
    // Keep its draft and hidden state, and require a separate skip gesture.
    pub(crate) fn dismiss_all(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if !self.shows.has_notices() {
            return Ok(());
        }
        let hidden = self.shows_hidden();
        self.park_notice();
        self.shows = Stack::default();
        if self.delivery.as_ref().is_some_and(Window::waiting) {
            self.shows.hidden = hidden;
            if !hidden {
                self.open_page(events, 0, true)?;
            }
        }
        self.sync_tray();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::Command;

    #[test]
    fn a_full_hidden_stack_preserves_every_notice_and_the_tray_entry() -> Result<()> {
        let mut app = App::default();
        let count = |app: &App| {
            app.tray_menu()
                .items
                .into_iter()
                .find(|item| item.command == Some(Command::Shows))
                .map(|item| item.label)
        };
        assert_eq!(count(&app), None);
        for i in 0..MAX_NOTICES {
            app.shows.push(
                &Card {
                    title: format!("Notice {i}"),
                    ..Default::default()
                },
                None,
            )?;
        }
        app.hide_shows()?;
        assert!(app.shows_hidden());
        assert!(app.shows.push(&Card::default(), None).is_err());
        assert!(count(&app).unwrap().ends_with(&MAX_NOTICES.to_string()));
        assert_eq!(app.shows.notices[0].card.title, "Notice 0");
        assert_eq!(app.shows.pages(true).count, MAX_NOTICES + 1);
        assert!(app.result_window().is_none());
        Ok(())
    }
}
