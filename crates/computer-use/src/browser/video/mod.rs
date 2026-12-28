//! Per-tab browser video. The CDP reader only acknowledges and queues
//! frames. It never waits for the codec, and neither the recording nor
//! action decorations can shift to a different tab after selection.
mod av1;
mod context;
mod encode;
mod mp4;
mod webm;

use super::{
    Page,
    actions::text,
    events::{Effect, Target},
    wire::Wire,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;

pub(super) use context::Recordings;
pub use context::{RecordedVideo, VideoOptions, VideoSize};
pub(super) use mp4::inspect as mp4_metadata;
pub(super) use webm::inspect as webm_metadata;

#[derive(Clone, Copy)]
struct Config {
    width: usize,
    height: usize,
    fps: u32,
    mp4: bool,
    cursor: bool,
}
struct Movie {
    width: usize,
    height: usize,
    fps: u32,
    samples: Vec<Sample>,
    duration: u64,
}
// The context recorder can write the encoded bytes directly. Only a
// caller that requests an inline artifact needs a base64 representation.
struct Encoded {
    bytes: Vec<u8>,
    metadata: Value,
}
impl Encoded {
    fn inline(mut self) -> Value {
        self.metadata["base64"] = json!(STANDARD.encode(self.bytes));
        self.metadata
    }
}
struct Sample {
    ms: u64,
    data: Vec<u8>,
    key: bool,
}
enum Event {
    Frame { ms: u64, jpeg: String },
    Finish(u64),
}
pub(super) struct Video {
    // The transition guard is tied to this generation. A cancelled
    // start or stop cannot take a replacement recording on the same tab.
    id: Uuid,
    changing: bool,
    owner: Option<Uuid>,
    config: Config,
    start: Instant,
    last: Option<u64>,
    // CDP emits changed frames only. Carry the last change within an
    // already sampled interval to the next tick if the page goes still.
    deferred: Option<(u64, String)>,
    dropped: u64,
    encoder: Option<(SyncSender<Event>, oneshot::Receiver<Result<Encoded>>)>,
    stream: Option<Stream>,
    // Explicit channel recordings are delivered through an Artifact
    // even if the client started reading it before the page closed.
    output: Option<context::Writer>,
}

// The callback has its own single-frame mailbox. A slow script never
// delays network interception or accumulates stale images.
struct Stream {
    latest: Option<Value>,
    busy: bool,
    viewport: [u64; 2],
}

impl Config {
    fn parse(p: &Value, viewport: &Value, extension: bool) -> Result<Self> {
        let (w, h) = match &p["size"] {
            Value::String(s) => {
                let (w, h) = s.split_once('x').context("expected WIDTHxHEIGHT")?;
                (w.parse()?, h.parse()?)
            }
            Value::Object(_) => (
                p["size"]["width"]
                    .as_u64()
                    .context("expected video width")?,
                p["size"]["height"]
                    .as_u64()
                    .context("expected video height")?,
            ),
            Value::Null => {
                let w = viewport["clientWidth"].as_u64().unwrap_or(800);
                let h = viewport["clientHeight"].as_u64().unwrap_or(600);
                let scale = (800. / w.max(h) as f64).min(1.);
                (
                    (w as f64 * scale).round() as u64,
                    (h as f64 * scale).round() as u64,
                )
            }
            _ => bail!("expected video size"),
        };
        ensure!(
            (16..=4096).contains(&w) && (16..=4096).contains(&h) && w * h <= 8_847_360,
            "invalid video size"
        );
        let fps = p
            .get("fps")
            .map(|value| value.as_u64().context("expected a frame rate"))
            .transpose()?
            .unwrap_or(25);
        ensure!(
            (1..=120).contains(&fps),
            "frame rate must be between 1 and 120"
        );
        let mp4 = match p["format"].as_str() {
            None => !extension,
            Some("mp4") => true,
            Some("webm") => false,
            _ => bail!("choose .mp4 or .webm"),
        };
        Ok(Self {
            width: w as usize & !1,
            height: h as usize & !1,
            mp4,
            fps: fps as u32,
            cursor: p["cursor"] == true,
        })
    }
    fn mime(self) -> &'static str {
        if self.mp4 { "video/mp4" } else { "video/webm" }
    }
}

// Apply the same size, codec and rate constraints to both transports.
// A remote peer receives only display parameters. A caller-supplied
// filename is always resolved on the machine that owns the workspace.
pub(super) struct RemoteCapture {
    pub args: Value,
    pub info: Value,
    pub format: &'static str,
    pub encoder: Option<Video>,
}

pub(super) fn remote_options(p: &Value, viewport: &Value, local: bool) -> Result<RemoteCapture> {
    let config = Config::parse(
        p,
        &json!({"clientWidth":viewport["width"],"clientHeight":viewport["height"]}),
        true,
    )?;
    let format = if config.mp4 { "mp4" } else { "webm" };
    let quality = p["quality"].as_u64().unwrap_or(88);
    ensure!(quality <= 100, "JPEG quality must be between 0 and 100");
    let args = json!({"size":{"width":config.width,"height":config.height},"fps":config.fps,"format":format,"quality":quality});
    let info =
        json!({"width":config.width,"height":config.height,"fps":config.fps,"mime":config.mime()});
    let encoder = local
        .then(|| Video::new(config, None, &Value::Null, &Value::Null))
        .transpose()?;
    Ok(RemoteCapture {
        args,
        info,
        format,
        encoder,
    })
}

impl Video {
    fn encoder(config: Config) -> Result<(SyncSender<Event>, oneshot::Receiver<Result<Encoded>>)> {
        let (tx, rx) = mpsc::sync_channel(5);
        let (complete, done) = oneshot::channel();
        // Codec work also runs under the current process lifetime. An
        // explicit worker stack avoids relying on the host's main stack.
        std::thread::Builder::new()
            .name("browser-video".into())
            .stack_size(8 << 20)
            .spawn(move || {
                let result = encode::encode(config, rx).and_then(|movie| {
                    let frames = movie.samples.len();
                    let ms = movie.duration;
                    let bytes = if config.mp4 { mp4::mux(movie)? } else { webm::mux(movie) };
                    Ok(Encoded{bytes,metadata:json!({"mime":config.mime(),
                        "width":config.width,"height":config.height,"fps":config.fps,"frames":frames,"duration":ms})})
                });
                let _ = complete.send(result);
            })?;
        Ok((tx, done))
    }
    fn new(config: Config, owner: Option<Uuid>, p: &Value, viewport: &Value) -> Result<Self> {
        let stream = (p["onFrame"] == true).then(|| Stream {
            latest: None,
            busy: false,
            viewport: [
                viewport["clientWidth"].as_u64().unwrap_or(0),
                viewport["clientHeight"].as_u64().unwrap_or(0),
            ],
        });
        ensure!(
            stream.is_none() || owner.is_some(),
            "frame callbacks require a script"
        );
        let encode = stream.is_none() || p["framesOnly"] != true;
        Ok(Self {
            id: Uuid::new_v4(),
            changing: false,
            owner,
            stream,
            encoder: encode.then(|| Self::encoder(config)).transpose()?,
            output: None,
            start: Instant::now(),
            last: None,
            deferred: None,
            dropped: 0,
            config,
        })
    }
    pub(super) fn frame(&mut self, p: &Value) {
        let ms = self.start.elapsed().as_millis() as u64;
        let fps = self.config.fps as u64;
        let Some(image) = p["data"].as_str() else {
            return;
        };
        let tick = ms * fps / 1000;
        if self.last.is_some_and(|t| t * fps / 1000 == tick) {
            if self.encoder.is_some() && image.len() <= 12 << 20 {
                let next = ((tick + 1) * 1000).div_ceil(fps);
                self.deferred = Some((next, image.to_owned()));
            }
            return;
        }
        if let Some(s) = self.stream.as_mut()
            && image.len() <= 2 << 20
        {
            let meta = &p["metadata"];
            let stamp = meta["timestamp"]
                .as_f64()
                .map(|n| n * 1000.)
                .unwrap_or_else(|| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs_f64()
                        * 1000.
                });
            s.latest = Some(
                json!({"handler":self.id.to_string(),"base64":image,"timestamp":stamp,
                "viewportWidth":meta["deviceWidth"].as_f64().unwrap_or(s.viewport[0] as f64).round() as u64,
                "viewportHeight":meta["deviceHeight"].as_f64().unwrap_or(s.viewport[1] as f64).round() as u64}),
            );
        }
        let Some((tx, _)) = &self.encoder else {
            self.last = Some(ms);
            return;
        };
        // A newer image in the next interval supersedes our candidate.
        // Only enqueue the candidate when there is a gap to fill.
        if let Some((at, jpeg)) = self.deferred.take()
            && at * fps / 1000 < tick
            && tx.try_send(Event::Frame { ms: at, jpeg }).is_err()
        {
            self.dropped += 1;
        }
        if image.len() > 12 << 20
            || tx
                .try_send(Event::Frame {
                    ms,
                    jpeg: image.to_owned(),
                })
                .is_err()
        {
            self.dropped += 1
        } else {
            self.last = Some(ms)
        }
    }
    pub(super) async fn inline(self, final_frame: Option<String>) -> Result<Value> {
        Ok(self
            .finish(final_frame)
            .await?
            .map(Encoded::inline)
            .unwrap_or_default())
    }

    async fn finish(self, final_frame: Option<String>) -> Result<Option<Encoded>> {
        let ms = self.start.elapsed().as_millis() as u64;
        let Some((tx, done)) = self.encoder else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            if let Some((at, jpeg)) = self.deferred
                && at <= ms
            {
                let _ = tx.send(Event::Frame { ms: at, jpeg });
            }
            if let Some(jpeg) = final_frame {
                let _ = tx.send(Event::Frame { ms, jpeg });
            }
            let _ = tx.send(Event::Finish(ms));
        })
        .await?;
        let mut value = done.await.context("video encoder exited unexpectedly")??;
        value.metadata["droppedFrames"] = json!(self.dropped);
        if let Some(writer) = self.output {
            writer.finish(value).await?;
            return Ok(None);
        }
        Ok(Some(value))
    }
}

impl Target {
    pub fn finish_cast(&mut self) {
        if self.video.as_ref().is_some_and(|v| v.output.is_some())
            && let Some(video) = self.video.take()
        {
            // A renderer can close its own window. Finalize using the
            // last accepted frame without retaining a detached target.
            tokio::spawn(async move {
                let _ = video.finish(None).await;
            });
        }
    }

    pub fn owns_cast(&self, run: Uuid) -> bool {
        self.video.as_ref().is_some_and(|v| v.owner == Some(run))
    }

    pub fn frame_waiting(&self, run: Uuid) -> bool {
        self.video
            .as_ref()
            .filter(|v| !v.changing && v.owner == Some(run))
            .and_then(|v| v.stream.as_ref())
            .is_some_and(|s| !s.busy && s.latest.is_some())
    }
    pub fn take_frame(&mut self, run: Uuid) -> Option<(Uuid, Value)> {
        if !self.frame_waiting(run) {
            return None;
        }
        let video = self.video.as_mut()?;
        let s = video.stream.as_mut()?;
        let mut data = s.latest.take()?;
        data["tab"] = json!(self.info.id);
        s.busy = true;
        Some((video.id, data))
    }
    pub fn frame_done(&mut self, id: Uuid) {
        if let Some(s) = self
            .video
            .as_mut()
            .filter(|v| v.id == id)
            .and_then(|v| v.stream.as_mut())
        {
            s.busy = false
        }
    }
    pub fn screencast(&mut self, p: &Value) {
        if let Some(video) = &mut self.video {
            video.frame(p)
        }
    }
    pub fn cancel_video(&mut self, run: Option<Uuid>, effects: &mut Vec<Effect>) {
        let release = |owner: Option<Uuid>| owner.is_some_and(|id| run.is_none_or(|run| run == id));
        if self.video.as_ref().is_some_and(|v| release(v.owner)) {
            self.video = None;
            if !self.auto_video {
                effects.push((self.session.clone(), "Page.stopScreencast", json!({})));
            }
        }
        self.decorations.retain(|owner, _| !release(*owner));
        self.overlay_worlds.retain(|id,world|{
            if !release(Some(*id)){return true}
            effects.push((self.session.clone(),"Runtime.callFunctionOn",json!({
                "executionContextId":*world,"functionDeclaration":include_str!("overlay.js"),
                "arguments":[{"value":{"kind":"release","owner":id.to_string()}}],"returnByValue":true
            })));
            false
        });
    }
}

// A cancelled transition retires only its own native stream. An
// automatic context recording can continue using the same source.
struct Transition<'a> {
    wire: &'a Wire,
    session: &'a str,
    id: Uuid,
    armed: bool,
}
impl Drop for Transition<'_> {
    fn drop(&mut self) {
        if self.armed
            && self.wire.state(|s| {
                if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session)
                    && t.video.as_ref().is_some_and(|v| v.id == self.id)
                {
                    t.video = None;
                    return !t.auto_video;
                }
                false
            })
        {
            self.wire
                .release(self.session, "Page.stopScreencast", json!({}))
        }
    }
}

impl Page<'_> {
    pub(super) async fn channel_cast(&self, p: &Value) -> Result<Option<RecordedVideo>> {
        let writer = if p["record"] == true {
            Some(context::Writer::private(p["format"] == "mp4").await?)
        } else {
            None
        };
        let movie = writer.as_ref().map(|writer| writer.0.clone());
        self.video_start(p, writer).await?;
        Ok(movie)
    }

    async fn video_start(&self, p: &Value, writer: Option<context::Writer>) -> Result<Value> {
        ensure!(
            self.attached(|t| t.video.is_none())?,
            "this tab is already recording video"
        );
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let config = Config::parse(
            p,
            &metrics["cssLayoutViewport"],
            self.browser.extension.is_some(),
        )?;
        let mut video = Video::new(config, self.run, p, &metrics["cssLayoutViewport"])?;
        let id = video.id;
        video.changing = true;
        video.output = writer;
        let handler = video.stream.as_ref().map(|_| id.to_string());
        let quality = p["quality"].as_u64().unwrap_or(88);
        ensure!(quality <= 100, "JPEG quality must be between 0 and 100");
        self.browser.wire.state(|s| -> Result<()> {
            let t = s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session)
                .context("tab closed")?;
            ensure!(t.video.is_none(), "another recording started");
            t.video = Some(video);
            Ok(())
        })?;
        let mut installing = Transition {
            id,
            wire: &self.browser.wire,
            session: &self.session,
            armed: true,
        };
        if !self.attached(|t| t.auto_video)? {
            self.call("Page.startScreencast",json!({"format":"jpeg","quality":quality,"maxWidth":config.width,"maxHeight":config.height,"everyNthFrame":1})).await?;
        }
        // A blank compositor frame can precede WebKit's first
        // document paint on Windows. An explicit capture waits
        // for that paint even if a placeholder arrived already.
        if (cfg!(windows) && self.browser.engine() == super::Engine::WebKit)
            || self.attached(|t| t.video.as_ref().is_some_and(|v| v.last.is_none()))?
        {
            let image = self
                .call(
                    "Page.captureScreenshot",
                    json!({"format":"jpeg","quality":quality}),
                )
                .await?;
            self.browser.wire.state(|s| {
                if let Some(t) = s.targets.iter_mut().find(|t| {
                    t.session == self.session && t.video.as_ref().is_some_and(|v| v.id == id)
                }) {
                    t.screencast(&image)
                }
            });
        }
        self.browser.wire.state(|s| -> Result<()> {
            let v = s
                .targets
                .iter_mut()
                .find(|t| t.session == self.session)
                .and_then(|t| t.video.as_mut())
                .filter(|v| v.id == id)
                .context("screencast closed during setup")?;
            v.changing = false;
            Ok(())
        })?;
        installing.armed = false;
        Ok(
            json!({"width":config.width,"height":config.height,"fps":config.fps,"mime":config.mime(),"handler":handler}),
        )
    }

    pub(super) async fn video(&self, p: &Value) -> Result<Value> {
        ensure!(self.frame.is_none(), "record a whole tab");
        match text(p, "action")? {
            "video-start" => self.video_start(p, None).await,
            "video-drain" => {
                let run = self.run.context("frame callbacks require a script")?;
                Ok(self.browser.wire.state(|s| {
                    // Consume the mailbox once. A callback that is already
                    // busy can call stop itself without nesting its handler.
                    s.targets
                        .iter_mut()
                        .find(|t| t.session == self.session)
                        .and_then(|t| t.take_frame(run))
                        .map(|(_, data)| data)
                        .unwrap_or_default()
                }))
            }
            "video-stop" => {
                let id = self.browser.wire.state(|s| -> Result<Uuid> {
                    let v = s
                        .targets
                        .iter_mut()
                        .find(|t| t.session == self.session)
                        .and_then(|t| t.video.as_mut())
                        .filter(|v| v.owner == self.run)
                        .context("no recording owned by this caller on this tab")?;
                    ensure!(!v.changing, "screencast is already starting or stopping");
                    v.changing = true;
                    Ok(v.id)
                })?;
                let mut cleanup = Transition {
                    id,
                    wire: &self.browser.wire,
                    session: &self.session,
                    armed: true,
                };
                // Retain the last changed image even when recording stops
                // in the very same frame as the final interaction.
                let mut final_frame = None;
                if self.attached(|t| {
                    t.dialog.is_none() && t.video.as_ref().is_some_and(|v| v.encoder.is_some())
                })? && let Ok(Ok(last)) = tokio::time::timeout(
                    Duration::from_secs(1),
                    self.call(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","quality":88}),
                    ),
                )
                .await
                {
                    final_frame = last["data"]
                        .as_str()
                        .filter(|s| s.len() <= 12 << 20)
                        .map(str::to_owned);
                }
                let shared = self
                    .attached(|t| {
                        t.video
                            .as_ref()
                            .filter(|v| v.id == id)
                            .map(|_| t.auto_video)
                    })?
                    .context("recording stopped")?;
                if !shared {
                    self.call("Page.stopScreencast", json!({})).await?;
                }
                let video = self
                    .browser
                    .wire
                    .state(|s| {
                        s.targets
                            .iter_mut()
                            .find(|t| t.session == self.session)
                            .and_then(|t| t.video.take_if(|v| v.id == id))
                    })
                    .context("recording stopped")?;
                cleanup.armed = false;
                video.inline(final_frame).await
            }
            "video-show-actions" | "video-hide-actions" => {
                let show = p["action"] == "video-show-actions";
                if show {
                    if let Some(size) = p.get("fontSize") {
                        ensure!(
                            size.as_u64().is_some_and(|v| (1..=512).contains(&v)),
                            "expected action font size between 1 and 512"
                        );
                    }
                    ensure!(
                        matches!(p["cursor"].as_str(), None | Some("pointer" | "none")),
                        "expected pointer or none"
                    );
                    ensure!(
                        matches!(
                            p["position"].as_str(),
                            None | Some(
                                "top-left"
                                    | "top-right"
                                    | "bottom-left"
                                    | "bottom-right"
                                    | "center"
                                    | "top"
                                    | "bottom"
                            )
                        ),
                        "invalid action title position"
                    );
                    ensure!(
                        p["duration"].as_u64().unwrap_or(500) <= 60_000,
                        "invalid action duration"
                    );
                }
                let style = json!({"style":p["style"],"cursor":p["cursor"],"duration":p["duration"],"position":p["position"],"fontSize":p["fontSize"]});
                ensure!(style.to_string().len() <= 8192, "action style too long");
                self.browser.wire.state(|s| -> Result<()> {
                    if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                        // A temporary preference shadows the host style
                        // for that run without mutating the shared default.
                        if show {
                            t.decorations.insert(self.run, style);
                        } else {
                            t.decorations.remove(&self.run);
                        }
                    }
                    Ok(())
                })?;
                if !show {
                    self.paint(json!({"kind":"hide"})).await?
                }
                Ok(Value::Null)
            }
            "video-overlay" => {
                let html = text(p, "html")?;
                ensure!(
                    html.len() <= 65536 && p["duration"].as_u64().unwrap_or(0) <= 300000,
                    "invalid overlay size or duration"
                );
                let id = Uuid::new_v4().to_string();
                self.paint(json!({"kind":"overlay","html":html,"id":id,"duration":p["duration"]}))
                    .await?;
                Ok(json!(id))
            }
            "video-remove-overlay" => {
                self.paint(json!({"kind":"remove","id":text(p,"identifier")?}))
                    .await?;
                Ok(Value::Null)
            }
            "video-overlays" => {
                self.paint(json!({"kind":"visible","visible":p["visible"]==true}))
                    .await?;
                Ok(Value::Null)
            }
            "video-chapter" => {
                let title = text(p, "title")?;
                let duration = p["duration"].as_u64().unwrap_or(2000);
                ensure!(
                    duration <= 60_000 && title.len() <= 4096,
                    "invalid chapter title or duration"
                );
                self.paint(json!({"kind":"chapter","title":title,"description":p["description"],"duration":duration})).await?;
                tokio::time::sleep(Duration::from_millis(duration)).await;
                Ok(Value::Null)
            }
            _ => bail!("unknown video command"),
        }
    }
    async fn paint(&self, mut options: Value) -> Result<()> {
        let world = self.world(false).await?;
        if let Some(id) = self.run {
            options["owner"] = json!(id.to_string());
            self.browser.wire.state(|s| {
                if let Some(t) = s.targets.iter_mut().find(|t| t.session == self.session) {
                    t.overlay_worlds.insert(id, world);
                }
            });
        }
        let response=self.call("Runtime.callFunctionOn",json!({"executionContextId":world,
            "functionDeclaration":include_str!("overlay.js"),"arguments":[{"value":options}],"returnByValue":true})).await?;
        super::value(response)?;
        Ok(())
    }
    pub(super) async fn decorate(
        &self,
        action: &str,
        point: Option<(f64, f64)>,
        rect: &Value,
    ) -> Result<bool> {
        let options = self.browser.wire.state(|s| {
            let t = s.find(&self.top)?;
            let style = t
                .decorations
                .get(&self.run)
                .or_else(|| t.decorations.get(&None))
                .cloned();
            let cursor = point.is_some()
                && (style.as_ref().is_some_and(|v| v["cursor"] != "none")
                    || style.is_none()
                        && t.video.as_ref().is_some_and(|v| {
                            v.config.cursor && (v.owner.is_none() || v.owner == self.run)
                        }));
            if style.is_none() && !cursor {
                return None;
            }
            let mut bounds = rect.clone();
            for (i, k) in ["x", "y"].into_iter().enumerate() {
                if let Some(v) = bounds[k].as_f64() {
                    bounds[k] = json!(v + self.offset[i])
                }
            }
            Some((
                t.info.id.clone(),
                cursor,
                json!({"kind":"action","action":action,"point":point,
                "bounds":bounds,"cursor":cursor,"decoration":style}),
            ))
        });
        if let Some((id, cursor, options)) = options {
            let mut top = self.browser.page(Some(&id))?;
            top.run = self.run;
            top.paint(options).await?;
            if cursor {
                tokio::time::sleep(Duration::from_millis(800)).await
            }
            return Ok(cursor);
        }
        Ok(false)
    }
}
