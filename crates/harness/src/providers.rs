//! A local editor for the shared provider catalog. Only the explicit
//! “Use in Harness” action changes the app's active model.
mod draw;
mod form;
mod jsonc;
mod layout;
mod page;
mod store;
mod window;

use crate::{App, Command, Setting, audio, controls::Controls, tray::Event};
use anyhow::{Context, Result, ensure};
use page::Effect;
pub(crate) use window::Editor;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop};

#[derive(Clone, Copy)]
struct Language(bool);

impl Language {
    fn tr(self, zh: &'static str, en: &'static str) -> &'static str {
        if self.0 { zh } else { en }
    }

    fn effort(self, id: &str) -> &str {
        crate::controls::effort_label(id, self.0)
    }
}

#[cfg(test)]
mod tests;

impl App {
    // A settings-only process must not acquire the resident's keyboard,
    // microphone or annotation resources while repairing a broken profile.
    fn reload_after_repair(&mut self) -> Result<()> {
        if self.providers_only {
            self.controls.reload(|_| Ok(()))
        } else {
            self.reload()
        }
    }

    fn publish_catalog(&mut self, profiles: Controls) -> Result<()> {
        self.transition_profile(true, |app| {
            if app.controls.failed {
                app.reload_after_repair()
            } else {
                app.controls.adopt_profiles(profiles);
                Ok(())
            }
        })
    }

    pub(super) fn open_providers(&mut self, events: &ActiveEventLoop) -> Result<()> {
        self.refresh_theme(events);
        if let Some(editor) = &mut self.providers
            && editor.visible()
        {
            return editor.show();
        }
        if self.providers.is_none() {
            let gpu = self
                .preview
                .as_ref()
                .map(|v| &v.canvas.renderer.gpu)
                .or_else(|| self.resources.as_ref().map(|res| &res.gpu));
            self.providers = Some(Editor::open(
                events,
                gpu,
                &self.controls.selected,
                self.controls.appearance(),
            )?);
        }
        // The always-on-top bar would cover the save button on a short
        // screen. Parking it preserves the draft and releases its surface.
        // Do this before the first paint, including after Alt+H, so the
        // X11 backdrop cannot bake the input bar into the model list.
        if self.controls.available
            && self.preview.is_some()
            && self.input().device_state() == audio::State::Off
            && !self.engine.preparing
            && self.engine.duplex().is_none()
        {
            self.execute(events, Command::Hide)?;
        }
        self.providers
            .as_mut()
            .context("model settings unavailable")?
            .show()
    }

    pub(super) fn provider_event(
        &mut self,
        events: &ActiveEventLoop,
        event: WindowEvent,
    ) -> Result<()> {
        let mut editor = self.providers.take().unwrap();
        let effect = match editor.event(event, &self.clipboard) {
            Ok(Effect::Close) => {
                if self.providers_only {
                    events.exit();
                }
                return Ok(());
            }
            Ok(Effect::None) => {
                self.providers = Some(editor);
                return Ok(());
            }
            Ok(effect) => effect,
            Err(e) if self.providers_only => return Err(e),
            Err(e) => {
                eprintln!("Cannot render model settings: {e}");
                return Ok(());
            }
        };
        if let Err(e) = self.edit_provider(&mut editor, effect) {
            editor.page.notice = Some((format!("{e:#}"), true));
        }
        // A repair can reload app.json while this editor is borrowed
        // outside App. Pick up its settings before returning the form.
        editor.appearance(self.controls.appearance());
        self.providers = Some(editor);
        if !self.providers_only {
            self.sync_tray();
        }
        Ok(())
    }

    fn edit_provider(&mut self, editor: &mut Editor, effect: Effect) -> Result<()> {
        if matches!(effect, Effect::Paste) {
            if self.pasting.is_none() {
                let id = editor.id();
                let proxy = self.engine.proxy.clone().unwrap();
                let clipboard = self.clipboard.clone();
                std::thread::Builder::new()
                    .name("settings-paste".into())
                    .spawn(move || {
                        let _ = proxy.send_event(Event::Paste(id, clipboard.read(true)));
                    })?;
                self.pasting = Some((id, editor.changed));
            }
            return Ok(());
        }
        let page = &mut editor.page;
        let lang = page.lang;
        let tr = |z, e| lang.tr(z, e);
        let home = cyberhand_config::home()?;
        let incomplete = tr(
            "请补全配置中引用的模型，或另选主模型",
            "Add the missing models or choose a new main model.",
        );
        let reload_failed = tr(
            "已写入文件，请检查配置后刷新",
            "Saved to disk. Check settings and reload.",
        );
        ensure!(
            self.engine.run.is_none()
                && !self.engine.preparing
                && self.engine.dictation.is_none()
                && !self.context.busy()
                && self.user_voice.is_none()
                && self.input().device_state() == audio::State::Off,
            "{}",
            tr(
                "请先结束任务、压缩或录音再应用修改",
                "Finish the task, compaction or recording before applying changes."
            )
        );
        match effect {
            Effect::Save(remove) => {
                let form = page.form.as_ref().unwrap();
                let (name, profiles) =
                    page.catalog
                        .save(&page.provider, form, remove, &self.controls, page.lang)?;
                let catalog = store::Catalog::open(&home).context(reload_failed)?;
                page.refresh(catalog, &self.controls.selected, &name);
                if let Some(profiles) = profiles {
                    self.publish_catalog(profiles).context(reload_failed)?;
                    page.current.clone_from(&self.controls.selected);
                    page.notice = Some((tr("已保存", "Saved").into(), false));
                } else {
                    page.notice = Some((format!("{}  {incomplete}", tr("已保存", "Saved.")), true));
                }
            }
            Effect::Use(id) => {
                if self.controls.failed {
                    page.catalog.recover_selection(&id).context(incomplete)?;
                    self.transition_profile(true, Self::reload_after_repair)
                        .context(reload_failed)?;
                } else {
                    page.catalog.check()?;
                    // An IPC reload may have replaced an inline route
                    // while this window still shows its previous alias.
                    self.controls.loaded.check(&page.catalog.config, &id)?;
                    self.change_profile(Command::Apply(Setting::Model(id), true))?;
                }
                page.current.clone_from(&self.controls.selected);
                page.notice = Some((
                    tr("已设为 Harness 主模型", "Selected as the Harness model.").into(),
                    false,
                ));
            }
            Effect::Reload => {
                let catalog = store::Catalog::open(&home)?;
                let name = page.provider.clone();
                let profiles =
                    catalog.check_profiles(&catalog.config, &self.controls, page.lang)?;
                self.publish_catalog(profiles.context(incomplete)?)?;
                page.refresh(catalog, &self.controls.selected, &name);
                page.notice = Some((tr("已刷新模型目录", "Catalog reloaded.").into(), false));
            }
            _ => unreachable!("window-local action"),
        }
        if let Some(notice) = self.controls.selection_notice() {
            page.notice = Some((notice.to_owned(), true));
        }
        editor.update();
        Ok(())
    }
}
