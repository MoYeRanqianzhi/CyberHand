//! A remote page can send a frame before the start reply and several
//! more while a handler is running. Keep the newest undelivered image
//! separately from the one in JavaScript, and acknowledge replacements
//! without waiting for a command on the script's serialized host slot.
use super::{PlaywrightBrowser, Rpc, commands::fields, state::State};
use crate::browser::{actions::text, callbacks::run_id, video};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Casts {
    // Keys are local, non-reusable page IDs. A peer may retire a GUID
    // and later issue it for a different page on the same connection.
    pages: HashMap<String, Cast>,
    labels: HashMap<String, Option<Uuid>>,
    overlays: HashMap<String, Overlay>,
    sequence: u64,
}

struct Overlay {
    tab: String,
    owner: Option<Uuid>,
    remote: String,
    expires: Option<Instant>,
}

struct Cast {
    owner: Option<Uuid>,
    id: Uuid,
    frames: bool,
    starting: bool,
    encoder: Option<video::Video>,
    artifact: Option<String>,
    format: &'static str,
    // Variable-rate MP4 stores presentation durations. Its nominal
    // capture rate is the requested rate, not frames / duration.
    fps: u64,
    latest: Option<(u64, Value)>,
    delivered: Option<u64>,
    order: u64,
}

type Effect = (String, &'static str, Value);

impl Casts {
    pub fn take(&mut self, run: Uuid, only: Option<&str>) -> Option<(Uuid, Value)> {
        // Round-robin among busy pages. A continuously changing tab
        // cannot consume the callback budget of a quieter sibling.
        let (_, cast) = self
            .pages
            .iter_mut()
            .filter(|(tab, c)| {
                only.is_none_or(|t| t == tab.as_str())
                    && c.owner == Some(run)
                    && !c.starting
                    && c.delivered.is_none()
                    && c.latest.is_some()
            })
            .min_by_key(|(_, c)| c.order)?;
        let (number, data) = cast.latest.take()?;
        cast.delivered = Some(number);
        self.sequence += 1;
        cast.order = self.sequence;
        Some((cast.id, data))
    }

    fn resumed(&mut self, id: Uuid) -> Option<(String, u64)> {
        let (tab, c) = self.pages.iter_mut().find(|(_, c)| c.id == id)?;
        let id = c.delivered.take()?;
        // Encoded frames were acknowledged as soon as they entered
        // the bounded worker queue, independently of the interpreter.
        c.encoder.is_none().then(|| (tab.clone(), id))
    }
}

impl State {
    pub(super) fn screencast_frame(&mut self, page: &str, mut p: Value) -> Result<()> {
        let number = p["frameId"]
            .as_u64()
            .context("invalid screencast frame id")?;
        let tab = &self.objects[page].id;
        let mut recorded = false;
        if let Some(video) = self
            .casts
            .pages
            .get_mut(tab)
            .and_then(|c| c.encoder.as_mut())
        {
            video.frame(&p);
            recorded = true;
        }
        let discard = if let Some(c) = self.casts.pages.get_mut(tab).filter(|c| c.frames)
            && p["data"]
                .as_str()
                .is_some_and(|b| !b.is_empty() && b.len() <= 2 << 20)
            && ["timestamp", "viewportWidth", "viewportHeight"]
                .iter()
                .all(|key| p[key].is_number())
        {
            let mut data = json!({"handler":c.id.to_string(),"tab":tab,"timestamp":p["timestamp"],
                "viewportWidth":p["viewportWidth"],"viewportHeight":p["viewportHeight"]});
            data["base64"] = p["data"].take();
            c.latest.replace((number, data)).map(|(old, _)| old)
        } else {
            Some(number)
        };
        if let Some(id) = if recorded { Some(number) } else { discard } {
            self.effects
                .push((page.into(), "screencastFrameAck", json!({"frameId":id})));
        }
        Ok(())
    }

    pub(super) fn close_cast(&mut self, tab: &str) {
        self.casts.labels.remove(tab);
        self.casts.overlays.retain(|_, o| o.tab != tab);
        if let Some(artifact) = self.casts.pages.remove(tab).and_then(|c| c.artifact)
            && let Ok(guid) = self.guid(&artifact, "Artifact")
        {
            self.effects.push((guid.to_owned(), "delete", json!({})));
        }
    }

    pub(super) fn release_casts(&mut self, run: Option<Uuid>) -> Vec<Effect> {
        let owned = |owner: Option<Uuid>| owner.is_some() && (run.is_none() || run == owner);
        let mut out = vec![];
        let casts = self
            .casts
            .pages
            .extract_if(|_, c| owned(c.owner))
            .collect::<Vec<_>>();
        for (tab, c) in casts {
            if let Ok(page) = self.guid(&tab, "Page") {
                out.push((page.to_owned(), "screencastStop", json!({})));
            }
            if let Some(id) = c.artifact
                && let Ok(guid) = self.guid(&id, "Artifact")
            {
                out.push((guid.to_owned(), "delete", json!({})));
            }
        }
        let labels = self
            .casts
            .labels
            .extract_if(|_, o| owned(*o))
            .collect::<Vec<_>>();
        for (tab, _) in labels {
            if let Ok(page) = self.guid(&tab, "Page") {
                out.push((page.to_owned(), "screencastHideActions", json!({})));
            }
        }
        let overlays = self
            .casts
            .overlays
            .extract_if(|_, o| owned(o.owner))
            .collect::<Vec<_>>();
        for (_, o) in overlays {
            if let Ok(page) = self.guid(&o.tab, "Page") {
                out.push((
                    page.to_owned(),
                    "screencastRemoveOverlay",
                    json!({"id":o.remote}),
                ));
            }
        }
        out
    }
}

// Reserve a rollback before the first wire call. If the awaiting
// interpreter vanishes, stop only this installation and forget any
// frame that raced ahead of the start acknowledgement.
struct Starting<'a> {
    rpc: &'a Rpc,
    tab: &'a str,
    id: Uuid,
    stop: super::transport::Release,
    active: bool,
}
impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let remove = self.rpc.state(|s| {
            if s.casts.pages.get(self.tab).is_some_and(|c| c.id == self.id) {
                s.casts.pages.remove(self.tab);
                return true;
            }
            false
        });
        if remove {
            self.stop
                .arm(self.tab.to_owned(), "Page", "screencastStop", json!({}));
        }
    }
}

impl PlaywrightBrowser {
    pub(super) async fn resume_frame(&self, id: Uuid) -> Result<()> {
        let mut ack = self.rpc.reserve_release().await?;
        if let Some((tab, number)) = self.rpc.state(|s| s.casts.resumed(id)) {
            ack.arm(tab, "Page", "screencastFrameAck", json!({"frameId":number}));
        }
        Ok(())
    }

    async fn start_cast(
        &self,
        tab: &str,
        page: &str,
        p: &Value,
        owner: Option<Uuid>,
        limit: Duration,
    ) -> Result<Value> {
        let frames = p["onFrame"] == true;
        ensure!(
            !frames || owner.is_some(),
            "frame callbacks require a script"
        );
        let save = !frames || p["framesOnly"] != true;
        // A restarted Firefox source can briefly send the previous
        // viewport's larger images, which a fixed-size peer recorder
        // cannot pad. Normalize each frame in the Rust encoder. Use
        // that same path for live callbacks and non-Chromium AV1.
        let local = save
            && (frames
                || self.engine == crate::browser::Engine::Firefox
                || p["format"] == "mp4" && self.engine != crate::browser::Engine::Chromium);
        let record = save && !local;
        // A new Windows WebKit view can answer script calls well before
        // its first composite. Wait for that paint before the recorder
        // starts counting time. The probe never leaves the transport.
        #[cfg(windows)]
        if self.engine == crate::browser::Engine::WebKit {
            self.rpc
                .call(
                    page,
                    "screenshot",
                    json!({"type":"jpeg","mask":[],
                "clip":{"x":0,"y":0,"width":1,"height":1}}),
                    limit,
                )
                .await?;
        }
        let stop = self.rpc.reserve_release().await?;
        let id = Uuid::new_v4();
        let (args, info, sequence) = self.rpc.state(|s| -> Result<_> {
            ensure!(
                !s.casts.pages.contains_key(tab),
                "this tab is already recording video"
            );
            ensure!(
                s.casts.pages.len() < 16,
                "too many simultaneous screencasts"
            );
            let viewport = &s.object(page, "Page")?.init["viewportSize"];
            let video::RemoteCapture {
                mut args,
                mut info,
                format,
                encoder,
            } = video::remote_options(p, viewport, local)?;
            args["record"] = json!(record);
            args["sendFrames"] = json!(frames || local);
            if frames {
                info["handler"] = json!(id.to_string())
            }
            s.casts.pages.insert(
                tab.to_owned(),
                Cast {
                    id,
                    owner,
                    frames,
                    starting: true,
                    encoder,
                    format,
                    fps: info["fps"].as_u64().unwrap(),
                    artifact: None,
                    latest: None,
                    delivered: None,
                    order: 0,
                },
            );
            Ok((args, info, s.sequence))
        })?;
        let mut setup = Starting {
            rpc: &self.rpc,
            tab,
            id,
            stop,
            active: true,
        };
        let response = self.rpc.call(page, "screencastStart", args, limit).await?;
        self.rpc.state(|s| -> Result<()> {
            let artifact = if record {
                let item = s.target(&response, "artifact", "Artifact")?;
                // Only accept a newly issued browser artifact. Reusing
                // a context recording here would let stop delete it.
                ensure!(
                    item.parent == self.root
                        && item.order > sequence
                        && !s.movies.owns(&item.id)
                        && !s
                            .casts
                            .pages
                            .values()
                            .any(|c| c.artifact.as_ref() == Some(&item.id)),
                    "foreign screencast artifact"
                );
                Some(item.id.clone())
            } else {
                None
            };
            let c = s
                .casts
                .pages
                .get_mut(tab)
                .filter(|c| c.id == id)
                .context("screencast closed during setup")?;
            c.artifact = artifact;
            c.starting = false;
            Ok(())
        })?;
        setup.active = false;
        Ok(info)
    }

    async fn stop_cast(
        &self,
        tab: &str,
        page: &str,
        owner: Option<Uuid>,
        limit: Duration,
    ) -> Result<Value> {
        let mut delete = self.rpc.reserve_release().await?;
        let mut stop = self.rpc.reserve_release().await?;
        let c = self.rpc.state(|s| -> Result<Cast> {
            let c = s
                .casts
                .pages
                .get(tab)
                .filter(|c| c.owner == owner)
                .context("no recording owned by this caller on this tab")?;
            ensure!(!c.starting, "screencast is still starting");
            Ok(s.casts.pages.remove(tab).unwrap())
        })?;
        stop.arm(tab.to_owned(), "Page", "screencastStop", json!({}));
        if let Some(id) = &c.artifact {
            delete.arm(id.clone(), "Artifact", "delete", json!({}));
        }
        // The last paint can share a sampling interval with stop or
        // arrive after a page changed to a new renderer. A stalled
        // dialog must not strand the capture or hold the script open.
        let last = if c.encoder.is_some() {
            self.rpc
                .call(
                    page,
                    "screenshot",
                    json!({"type":"jpeg","quality":88,"mask":[]}),
                    if limit.is_zero() {
                        Duration::from_secs(1)
                    } else {
                        limit.min(Duration::from_secs(1))
                    },
                )
                .await
                .ok()
                .and_then(|frame| {
                    frame["binary"]
                        .as_str()
                        .filter(|v| v.len() <= 12 << 20)
                        .map(String::from)
                })
        } else {
            None
        };
        // The peer clears any outstanding acknowledgements on stop.
        // Frames arriving during finalization are automatically acked.
        self.rpc
            .call(page, "screencastStop", json!({}), limit)
            .await?;
        stop.disarm();
        if let Some(video) = c.encoder {
            return video.inline(last).await;
        }
        if let Some(id) = c.artifact {
            let mut movie = self.movie_data(&id, c.format, limit).await?;
            if c.format == "mp4" {
                movie["fps"] = json!(c.fps);
            }
            return Ok(movie);
        }
        Ok(Value::Null)
    }

    pub(super) async fn cast_command(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
        limit: Duration,
    ) -> Result<Value> {
        let owner = p.get("_script").map(|_| run_id(p)).transpose()?;
        let page = self.rpc.state(|s| s.guid(tab, "Page").map(String::from))?;
        ensure!(
            p.get("frameId").is_none() && p.get("worker").is_none(),
            "record a whole tab"
        );
        let (method, args) = match action {
            "video-start" => return self.start_cast(tab, &page, p, owner, limit).await,
            "video-stop" => return self.stop_cast(tab, &page, owner, limit).await,
            "video-drain" => {
                let run = owner.context("frame callbacks require a script")?;
                return Ok(self.rpc.state(|s| {
                    s.casts
                        .take(run, Some(tab))
                        .map(|(_, task)| task)
                        .unwrap_or_default()
                }));
            }
            "video-show-actions" | "video-hide-actions" => {
                let show = action == "video-show-actions";
                let changed = self.rpc.state(|s| -> Result<bool> {
                    ensure!(
                        s.casts.labels.get(tab).is_none_or(|o| *o == owner),
                        "action display belongs to another controller"
                    );
                    if show {
                        s.casts.labels.insert(tab.into(), owner);
                        Ok(true)
                    } else {
                        Ok(s.casts.labels.remove(tab).is_some())
                    }
                })?;
                if !changed {
                    return Ok(Value::Null);
                }
                if show {
                    (
                        "screencastShowActions",
                        fields(p, "duration position cursor fontSize style"),
                    )
                } else {
                    ("screencastHideActions", json!({}))
                }
            }
            "video-overlay" => {
                let duration = p["duration"].as_u64().unwrap_or(0);
                ensure!(
                    text(p, "html")?.len() <= 65536 && duration <= 300000,
                    "invalid overlay size or duration"
                );
                self.rpc.state(|s| -> Result<()> {
                    s.casts
                        .overlays
                        .retain(|_, o| o.expires.is_none_or(|t| t > Instant::now()));
                    ensure!(s.casts.overlays.len() < 64, "too many overlays");
                    Ok(())
                })?;
                let result = self
                    .rpc
                    .call(
                        &page,
                        "screencastShowOverlay",
                        fields(p, "html duration"),
                        limit,
                    )
                    .await?;
                let remote = text(&result, "id")?;
                ensure!(remote.len() <= 512, "invalid overlay id");
                let id = Uuid::new_v4().to_string();
                self.rpc.state(|s| -> Result<()> {
                    s.guid(tab, "Page")?;
                    ensure!(
                        !s.casts
                            .overlays
                            .values()
                            .any(|o| o.tab == tab && o.remote == remote),
                        "duplicate overlay id"
                    );
                    s.casts.overlays.insert(
                        id.clone(),
                        Overlay {
                            tab: tab.into(),
                            owner,
                            remote: remote.into(),
                            expires: (duration > 0)
                                .then(|| Instant::now() + Duration::from_millis(duration)),
                        },
                    );
                    Ok(())
                })?;
                return Ok(json!(id));
            }
            "video-remove-overlay" => {
                let id = text(p, "identifier")?;
                let remote = self.rpc.state(|s| -> Result<_> {
                    if let Some(o) = s.casts.overlays.get(id) {
                        ensure!(
                            o.tab == tab && o.owner == owner,
                            "overlay belongs to another controller"
                        );
                    }
                    Ok(s.casts.overlays.remove(id).map(|o| o.remote))
                })?;
                let Some(remote) = remote else {
                    return Ok(Value::Null);
                };
                ("screencastRemoveOverlay", json!({"id":remote}))
            }
            "video-overlays" => {
                // The peer's visibility toggle affects every overlay
                // on this connection. Do not change a sibling run's UI.
                ensure!(
                    self.rpc.state(|s| s
                        .casts
                        .overlays
                        .values()
                        .all(|o| o.tab != tab || o.owner == owner)),
                    "overlays belong to another controller"
                );
                ("screencastSetOverlayVisible", fields(p, "visible"))
            }
            "video-chapter" => ("screencastChapter", fields(p, "title description duration")),
            _ => bail!("unknown video command"),
        };
        self.rpc.call(&page, method, args, limit).await?;
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_frames_coalesce_and_old_ack_cannot_unblock_successor() -> Result<()> {
        let mut state = State::default();
        state.event(json!({"guid":"","method":"__create__","params":{"guid":"page","type":"Page","initializer":{}}}))?;
        let tab = state.objects["page"].id.clone();
        let run = Uuid::new_v4();
        let first = Uuid::new_v4();
        let begin = |s: &mut State, id| {
            s.casts.pages.insert(
                tab.clone(),
                Cast {
                    owner: Some(run),
                    id,
                    frames: true,
                    starting: true,
                    artifact: None,
                    format: "webm",
                    encoder: None,
                    fps: 25,
                    latest: None,
                    delivered: None,
                    order: 0,
                },
            );
        };
        let send = |s: &mut State, n| {
            s.event(json!({"guid":"page","method":"screencastFrame",
            "params":{"frameId":n,"data":"AQ==","timestamp":n,"viewportWidth":320,"viewportHeight":240}}))
        };
        begin(&mut state, first);
        send(&mut state, 1)?;
        send(&mut state, 2)?;
        assert_eq!(state.effects.len(), 1);
        assert_eq!(state.effects[0].2["frameId"], 1);
        assert!(state.casts.take(run, None).is_none());
        state.casts.pages.get_mut(&tab).unwrap().starting = false;
        assert!(state.casts.take(Uuid::new_v4(), None).is_none());
        let (stream, frame) = state.casts.take(run, None).unwrap();
        assert_eq!(frame["timestamp"], 2);
        assert_eq!(frame["tab"], tab);
        send(&mut state, 3)?;
        send(&mut state, 4)?;
        assert!(state.casts.take(run, None).is_none());
        assert_eq!(state.effects[1].2["frameId"], 3);
        assert_eq!(state.casts.resumed(stream), Some((tab.clone(), 2)));
        assert_eq!(state.casts.take(run, None).unwrap().1["timestamp"], 4);
        assert!(state.release_casts(Some(Uuid::new_v4())).is_empty());
        assert_eq!(state.release_casts(Some(run))[0].1, "screencastStop");
        send(&mut state, 5)?;
        assert_eq!(state.effects[2].2["frameId"], 5);
        let next = Uuid::new_v4();
        begin(&mut state, next);
        state.casts.pages.get_mut(&tab).unwrap().starting = false;
        send(&mut state, 6)?;
        assert_eq!(state.casts.take(run, None).unwrap().0, next);
        assert!(state.casts.resumed(first).is_none());
        assert_eq!(state.casts.resumed(next), Some((tab.clone(), 6)));
        state.event(json!({"guid":"page","method":"__dispose__"}))?;
        assert!(state.casts.pages.is_empty());
        Ok(())
    }
}
