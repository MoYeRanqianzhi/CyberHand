//! The conversation picker can be open while metadata is still arriving.
//! Only a confirmed selection changes the pin. Reading the journals and
//! the independent title index must never block typing or a stop gesture.
use crate::{App, palette::Panel, tray::Event};
use anyhow::{Context, Result};
use cyberhand_computer_use::session::{Session, Summary};
use uuid::Uuid;
use winit::event_loop::ActiveEventLoop;

impl App {
    pub(super) fn open_sessions(&mut self, events: &ActiveEventLoop) -> Result<()> {
        // Loading, empty and error are still a picker, never an expiring
        // notice. A quick second Enter cannot submit the underlying draft.
        let mut panel = Panel::choices(
            self.controls.tr("正在读取会话", "Reading conversations"),
            Vec::new(),
        );
        panel.sessions = Some(Uuid::new_v4());
        self.panel(events, panel)?;
        self.scan_sessions();
        Ok(())
    }

    pub(super) fn refresh_sessions(&mut self) {
        if let Some(view) = &mut self.preview
            && view.panel.sessions.is_some()
        {
            // Resolve the winning name from storage. A queued automatic
            // title may already have lost to a local or IPC rename.
            view.panel.sessions = Some(Uuid::new_v4());
            self.scan_sessions();
        }
    }

    fn scan_sessions(&mut self) {
        if self.session_scan.is_some() {
            return;
        }
        let Some(id) = self.preview.as_ref().and_then(|v| v.panel.sessions) else {
            return;
        };
        // A simultaneous turn in another client may also push the row
        // under the keyboard beyond the cutoff. Keep that identity too.
        let highlighted = self.preview.as_ref().and_then(|v| {
            match v.panel.selected_item()?.command.as_ref()? {
                crate::controls::Command::Pin(id) => Some(id.as_str()),
                _ => None,
            }
        });
        let extra = self
            .controls
            .app
            .pinned_session
            .iter()
            .map(String::as_str)
            .chain(self.drafts.sessions())
            .chain(highlighted)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        self.session_scan = Some(id);
        let start = || -> Result<()> {
            let proxy = self.engine.proxy.clone().context("missing event loop")?;
            std::thread::Builder::new()
                .name("session-picker".into())
                .spawn(move || {
                    let result = cyberhand_config::home().and_then(|home| {
                        Session::recent_including(
                            &home.join("agent"),
                            64,
                            extra.iter().map(String::as_str),
                        )
                    });
                    let _ = proxy.send_event(Event::Sessions(id, result));
                })?;
            Ok(())
        };
        if let Err(error) = start() {
            self.sessions_loaded(id, Err(error));
        }
    }

    pub(super) fn sessions_loaded(&mut self, id: Uuid, recent: Result<Vec<Summary>>) {
        if self.session_scan != Some(id) {
            return;
        }
        self.session_scan = None;
        let Some(view) = &mut self.preview else {
            return;
        };
        if view.panel.sessions != Some(id) {
            // A replacement picker or several late title events need
            // only one fresh scan. A dismissed picker needs none.
            self.scan_sessions();
            return;
        }
        let c = &self.controls;
        let title = match recent {
            Ok(sessions) if !sessions.is_empty() => {
                let rows = c.session_rows(sessions, &self.drafts);
                let title = c.tr(
                    "最近会话     Enter 恢复并固定",
                    "Recent conversations     Enter to pin",
                );
                if view.panel.refresh_choices(title, rows) {
                    view.panel.sessions = Some(id);
                    view.window.request_redraw();
                }
                return;
            }
            Ok(_) => c.tr("还没有会话", "No conversations yet"),
            Err(_) => c.tr(
                "无法读取会话，请重试",
                "Could not read conversations. Try again",
            ),
        };
        // Keep a previous valid selection if refreshing a title failed.
        // Pinning will still validate the identity against the live file.
        view.panel.retry_title(title.into());
        view.window.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        controls::{Command, Controls},
        remote,
    };
    use serde_json::json;

    #[test]
    fn the_active_pin_outlives_the_recent_cutoff_and_a_rename_keeps_the_selected_id() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let store = home.join("agent");
        let mut c = Controls::default();
        c.pin(home, None)?;
        let pin = c.app.pinned_session.clone().unwrap();
        for _ in 0..65 {
            Session::open(&store, None, false, String::new(), String::new())?;
        }
        // Ensure a deterministic cutoff even on coarse file systems.
        let path = store.join("sessions").join(format!("{pin}.jsonl"));
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)?
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86400))?;
        let get = || Session::recent_including(&store, 64, [pin.as_str(), pin.as_str()]);
        let recent = get()?;
        assert_eq!(recent.len(), 65);
        let mut panel = Panel::choices("Sessions", c.session_rows(recent, &Default::default()));
        assert_eq!(panel.accept(), Some(Command::Pin(pin.clone())));
        panel.step(false);
        let selected = panel.accept();
        assert_ne!(selected, Some(Command::Pin(pin.clone())));
        cyberhand_computer_use::session::title::rename(&store, &pin, "Quiet conversation")?;
        assert!(panel.refresh_choices("Sessions", c.session_rows(get()?, &Default::default())));
        assert_eq!(panel.accept(), selected);
        let result = remote::history(
            home,
            json!({"pinned_session":pin,"draft_sessions":[pin]}),
            Some(true),
        )?;
        assert_eq!(result["sessions"].as_array().unwrap().len(), 65);
        assert_eq!(result["session_titles"][&pin], "Quiet conversation");
        Ok(())
    }
}
