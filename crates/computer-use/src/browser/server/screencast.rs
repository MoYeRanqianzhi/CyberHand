//! The native screencast mailbox holds one pending image per page.
//! A channel transmits one additional image and waits for its exact
//! acknowledgement. A late ack from an earlier stream cannot unblock
//! the next stream, even on the same page.
use super::channel::{Channel, Command, Object, Outcome, Scope, reference};
use crate::browser::{RecordedVideo, actions::text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Frames {
    next: u64,
    outstanding: HashMap<String, (u64, Uuid)>,
}

impl Frames {
    pub fn forget(&mut self, page: &str) {
        self.outstanding.remove(page);
    }
}

impl Channel {
    pub(super) fn publish_movie(
        &mut self,
        parent: &str,
        scope: &Scope,
        movie: RecordedVideo,
        explicit: bool,
    ) -> Value {
        // The browser, not the page, owns the stream capability. Context
        // disposal must not retire a movie while a save is still pending.
        let absolute_path = if self.recordings.files.is_some() {
            super::driver::files::video_path(movie.path())
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };
        let key = self.create(
            parent,
            "Artifact",
            scope,
            json!({"absolutePath":absolute_path}),
            json!({"explicit":explicit}),
        );
        self.movies.insert(key.clone(), movie);
        reference(&key)
    }

    pub(super) fn frame_events(&mut self) -> Result<()> {
        let ready = self.browser.wire.state(|s| {
            s.targets
                .iter_mut()
                .filter_map(|t| t.take_frame(self.run))
                .collect::<Vec<_>>()
        });
        for (stream, mut frame) in ready {
            let tab = text(&frame, "tab")?;
            let Ok(page) = self.page(tab) else {
                // The page can be revoked while its native target
                // survives. No ack can arrive for an unpublished frame.
                self.release_frame(stream);
                continue;
            };
            self.frames.next += 1;
            let id = self.frames.next;
            self.frames.outstanding.insert(page.clone(), (id, stream));
            self.emit(&page,"screencastFrame",json!({"frameId":id,"data":frame["base64"].take(),
                "timestamp":frame["timestamp"],"viewportWidth":frame["viewportWidth"],"viewportHeight":frame["viewportHeight"]}));
        }
        Ok(())
    }

    pub(super) fn acknowledge(&mut self, guid: &str, p: &Value) -> Result<()> {
        let id = p["frameId"]
            .as_u64()
            .context("invalid frame acknowledgement")?;
        if let Some(&(sent, stream)) = self.frames.outstanding.get(guid)
            && id == sent
        {
            self.frames.forget(guid);
            self.release_frame(stream);
        }
        Ok(())
    }

    fn release_frame(&self, stream: Uuid) {
        self.browser.wire.state(|s| {
            for target in &mut s.targets {
                target.frame_done(stream)
            }
        });
    }

    pub(super) fn cast(&mut self, object: &Object, start: bool, p: &Value) -> Result<Command> {
        let run = self.run;
        let tab = object.scope.tab.clone();
        let browser = self.browser.view();
        if !start {
            if !browser.page(Some(&tab))?.attached(|t| t.owns_cast(run))? {
                return Ok(Command::Reply(Value::Null));
            }
            return Ok(Command::operation(Box::pin(async move {
                let mut page = browser.page(Some(&tab))?;
                page.run = Some(run);
                page.video(&json!({"action":"video-stop"})).await?;
                Ok(Value::Null)
            })));
        }
        let record = p["record"] == true;
        let frames = p["sendFrames"] == true;
        if !record && !frames {
            return Ok(Command::Reply(json!({})));
        }
        ensure!(
            !record || self.movies.len() < 2048,
            "too many movie artifacts"
        );
        // Never copy a client path, script identity or tab selector.
        let mut args = json!({"action":"video-start","format":p["format"].as_str().unwrap_or("webm"),
            "record":record,"framesOnly":!record,"onFrame":frames});
        super::operations::copy(p, &mut args, "size quality fps");
        Ok(Command::Work(Box::pin(async move {
            let mut page = browser.page(Some(&tab))?;
            page.run = Some(run);
            Ok(match page.channel_cast(&args).await? {
                Some(movie) => Outcome::Movie(movie),
                None => Outcome::Value(json!({})),
            })
        })))
    }
}
