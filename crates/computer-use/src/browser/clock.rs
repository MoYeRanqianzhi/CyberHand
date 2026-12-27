//! A context owns one timeline. The renderer owns callback functions and
//! their argument objects. Never serialize those objects through a script
//! host, and never change the process clock or its cancellation deadlines.
use super::{Browser, Page, actions::text, events::State, init::Registration};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use time::{
    Date, OffsetDateTime,
    format_description::well_known::{Iso8601, Rfc3339},
};
use uuid::Uuid;

/// Absolute times are Unix milliseconds. Relative durations advance the
/// monotonic timeline, even when the visible date is fixed.
#[derive(Debug, Clone, Copy)]
pub enum ClockAction {
    Install(Option<i64>),
    SetFixedTime(i64),
    SetSystemTime(i64),
    PauseAt(i64),
    Resume,
    RunFor(Duration),
    FastForward(Duration),
    Read,
    /// Discard simulated timers and restore the original browser APIs.
    Reset,
}

/// The wall clock may move independently of animation and timer time.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockReading {
    pub now: i64,
    pub ticks: i64,
    pub time_origin: i64,
    pub installed: bool,
    pub paused: bool,
    pub fixed: bool,
}

const MAX_TIME: i64 = 8_640_000_000_000_000;
fn wall() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone)]
pub(super) struct Model {
    // The key is an identity for a JS closure, never a host capability.
    key: Uuid,
    generation: Uuid,
    anchor: Instant,
    real: i64,
    reading: ClockReading,
}

impl Model {
    fn new(now: i64) -> Self {
        Self {
            key: Uuid::new_v4(),
            generation: Uuid::new_v4(),
            anchor: Instant::now(),
            real: wall(),
            reading: ClockReading {
                now,
                ticks: 0,
                time_origin: now,
                installed: false,
                paused: false,
                fixed: false,
            },
        }
    }
    fn sample(&self) -> ClockReading {
        let mut reading = self.reading;
        if !reading.paused {
            let elapsed = self.anchor.elapsed().as_millis() as i64;
            reading.ticks += elapsed;
            if !reading.fixed {
                reading.now += elapsed;
            }
        }
        reading
    }
    fn update(previous: Option<&Self>, change: ClockAction) -> Result<Self> {
        use ClockAction::*;
        if let Install(Some(t)) | SetSystemTime(t) | SetFixedTime(t) | PauseAt(t) = change {
            ensure!(
                t.unsigned_abs() <= MAX_TIME as u64,
                "date outside JavaScript range"
            );
        }
        let mut model = previous.cloned().unwrap_or_else(|| Self::new(wall()));
        let mut r = model.sample();
        match change {
            Install(time) => {
                ensure!(!r.installed, "clock already installed");
                let now = time.unwrap_or_else(wall);
                r = ClockReading {
                    now,
                    ticks: 0,
                    time_origin: now,
                    installed: true,
                    paused: false,
                    fixed: false,
                };
            }
            SetFixedTime(time) | SetSystemTime(time) => {
                r.fixed = matches!(change, SetFixedTime(_));
                r.now = time;
                if previous.is_none() {
                    r.time_origin = time;
                    r.ticks = 0
                }
            }
            PauseAt(time) => {
                if previous.is_none() {
                    r.time_origin = time;
                    r.ticks = 0;
                } else {
                    ensure!(
                        time >= r.now,
                        "cannot pause in the past, use setSystemTime to move the date"
                    );
                    r.ticks += time - r.now;
                }
                r.paused = true;
                r.installed = true;
                r.fixed = false;
                r.now = time;
            }
            Resume => r.paused = false,
            RunFor(duration) | FastForward(duration) => {
                let delta = duration.as_millis()
                    + u128::from(!duration.subsec_nanos().is_multiple_of(1_000_000));
                ensure!(delta <= MAX_TIME as u128, "invalid clock duration");
                r.ticks += delta as i64;
                if !r.fixed {
                    r.now += delta as i64;
                }
                r.installed = true;
            }
            Read | Reset => unreachable!(),
        }
        ensure!(
            r.now.unsigned_abs() <= MAX_TIME as u64 && r.ticks <= MAX_TIME,
            "date outside JavaScript range"
        );
        model.anchor = Instant::now();
        model.real = wall();
        model.generation = Uuid::new_v4();
        model.reading = r;
        Ok(model)
    }
    fn config(&self) -> Value {
        json!({"key":self.key.to_string(),"generation":self.generation.to_string(),"real":self.real,"state":self.reading})
    }
    pub fn source(&self) -> String {
        // Only generated numeric data, booleans and UUIDs become source.
        // Dates and durations supplied by a caller are parsed in Rust.
        format!(
            "({})({});\n//# sourceURL={}\n",
            include_str!("clock.js"),
            self.config(),
            super::coverage::HELPER_URL
        )
    }
}

fn timestamp(input: &Value) -> Result<i64> {
    if let Some(n) = input.as_i64() {
        return Ok(n);
    }
    let s = input
        .as_str()
        .context("expected an ISO date or Unix milliseconds")?;
    if let Ok(n) = s.parse::<i64>() {
        return Ok(n);
    }
    let date = OffsetDateTime::parse(s, &Rfc3339)
        .or_else(|_| Date::parse(s, &Iso8601::DATE).map(|d| d.midnight().assume_utc()))
        .context("invalid date, use YYYY-MM-DD or an ISO timestamp with an offset")?;
    Ok((date.unix_timestamp_nanos() / 1_000_000) as i64)
}

fn ticks(v: &Value) -> Result<Duration> {
    let millis = if let Some(s) = v.as_str() {
        let parts = s.split(':').collect::<Vec<_>>();
        ensure!((1..=3).contains(&parts.len()), "invalid clock ticks");
        let mut n = 0;
        for part in parts {
            ensure!(
                part.len() == 2 && part.bytes().all(|v| v.is_ascii_digit()),
                "expected SS, MM:SS or HH:MM:SS"
            );
            let value = part.parse::<u64>()?;
            ensure!(value < 60, "expected a two-digit value below 60");
            n = n * 60 + value;
        }
        (n * 1000) as f64
    } else {
        v.as_f64().context("expected finite milliseconds")?
    };
    ensure!(
        (0.0..=MAX_TIME as f64).contains(&millis),
        "invalid clock ticks"
    );
    Ok(Duration::from_millis(millis.ceil() as u64))
}

type Scope = (String, Option<String>);
impl State {
    fn timeline(&self, scope: &Scope) -> Option<(Uuid, Model)> {
        self.scripts.iter().find_map(|r| {
            if r.context == scope.0 && r.tab == scope.1 {
                r.clock.clone().map(|model| (r.id, model))
            } else {
                None
            }
        })
    }
    fn clock_worlds(&self, scope: &Scope) -> Vec<(String, i64)> {
        self.targets
            .iter()
            .filter(|t| {
                !t.storage_document
                    && matches!(t.info.kind.as_str(), "page" | "iframe")
                    && t.info.context == scope.0
                    && scope
                        .1
                        .as_ref()
                        .is_none_or(|tab| self.page_owner(&t.session).as_ref() == Some(tab))
            })
            .flat_map(|t| t.worlds.values().map(|id| (t.session.clone(), *id)))
            .collect()
    }
}

// Commands may yield to a binding callback on the same connection. A
// nested clock operation must not retire a newer registration or advance
// half the frames twice. Dropping the future releases just its own lease.
struct Updating<'a> {
    browser: &'a Browser,
    scope: Scope,
    cancel: Option<(&'static str, Value)>,
}
impl Drop for Updating<'_> {
    fn drop(&mut self) {
        let commands = self.browser.wire.state(|s| {
            s.clock_busy.remove(&self.scope);
            let Some((mode, config)) = &self.cancel else {
                return vec![];
            };
            s.clock_worlds(&self.scope)
                .into_iter()
                .map(|(sid, world)| {
                    (
                        sid,
                        "Runtime.callFunctionOn",
                        parameters(world, config, mode),
                    )
                })
                .collect()
        });
        self.browser.wire.release_all(commands);
    }
}

impl Page<'_> {
    /// Drive every tab in this context. An extension connection limits
    /// changes to this approved tab and its attached child frames.
    pub async fn clock(&self, action: ClockAction) -> Result<Option<ClockReading>> {
        let context = self.context_id()?;
        let tab = self.browser.extension.is_some().then(|| self.id.clone());
        self.browser.change_clock((context, tab), action).await
    }
}

impl Browser {
    // Detaching an authorized session leaves its pages alive. Restore
    // their native functions while we still have the original sessions.
    pub(super) async fn restore_clocks(&self) {
        let scopes = self.wire.state(|s| {
            s.scripts
                .iter()
                .filter(|r| r.clock.is_some())
                .map(|r| (r.context.clone(), r.tab.clone()))
                .collect::<Vec<_>>()
        });
        for scope in scopes {
            let _ = self.change_clock(scope, ClockAction::Reset).await;
        }
    }

    /// Configure a named context even before creating its first page.
    /// Pass None to target the default browser context.
    pub async fn context_clock(
        &self,
        name: Option<&str>,
        action: ClockAction,
    ) -> Result<Option<ClockReading>> {
        ensure!(
            self.extension.is_none(),
            "context changes require a browser-wide connection"
        );
        let context = self.setting_context("", &json!({"context":name.unwrap_or_default()}))?;
        self.change_clock((context, None), action).await
    }

    pub(super) async fn clock_command(&self, tab: &str, p: &Value) -> Result<Value> {
        use ClockAction::*;
        let op = match text(p, "action")? {
            "clock-install" => Install(p.get("time").map(timestamp).transpose()?),
            "clock-set-fixed-time" => SetFixedTime(timestamp(&p["time"])?),
            "clock-set-system-time" => SetSystemTime(timestamp(&p["time"])?),
            "clock-pause-at" => PauseAt(timestamp(&p["time"])?),
            "clock-run-for" => RunFor(ticks(&p["ticks"])?),
            "clock-fast-forward" => FastForward(ticks(&p["ticks"])?),
            "clock-resume" => Resume,
            "clock-status" => Read,
            "clock-reset" => Reset,
            _ => bail!("unknown clock action"),
        };
        let reading = if p["contextWide"] == true {
            self.context_clock(p["context"].as_str(), op).await?
        } else {
            self.page(Some(tab))?.clock(op).await?
        };
        Ok(serde_json::to_value(reading)?)
    }

    async fn change_clock(&self, scope: Scope, op: ClockAction) -> Result<Option<ClockReading>> {
        let old = self.wire.state(|s| s.timeline(&scope));
        if matches!(op, ClockAction::Read) {
            return Ok(old.map(|(_, m)| m.sample()));
        }
        ensure!(
            self.wire.state(|s| s.clock_busy.insert(scope.clone())),
            "clock update in progress"
        );
        let mut updating = Updating {
            browser: self,
            scope: scope.clone(),
            cancel: None,
        };
        let mode = match op {
            ClockAction::RunFor(_) => "run",
            ClockAction::FastForward(_) | ClockAction::PauseAt(_) => "jump",
            ClockAction::Reset => "reset",
            ClockAction::Install(_) => "install",
            _ => "sync",
        };
        let model = if mode == "reset" {
            let Some((_, m)) = &old else { return Ok(None) };
            m.clone()
        } else {
            let m = Model::update(old.as_ref().map(|(_, m)| m), op)?;
            // runImmediately can affect the first live document before
            // every renderer has acknowledged installation. Roll it back
            // if installation is interrupted before ownership transfers.
            if old.is_none() {
                updating.cancel = Some(("reset", m.config()));
            }
            self.install_script(Registration::clock(
                scope.0.clone(),
                scope.1.clone(),
                m.clone(),
            ))
            .await?;
            m
        };
        if let Some((id, _)) = old {
            self.wire
                .release_all(self.wire.state(|s| s.remove_script(id)));
        }
        let worlds = self.wire.state(|s| s.clock_worlds(&scope));
        let config = model.config();
        updating.cancel = Some((
            if mode == "reset" { "reset" } else { "cancel" },
            config.clone(),
        ));
        // A callback may navigate or close its page. Advance the rest
        // before returning the first error from a still-live document.
        let mut results = stream::iter(worlds)
            .map(|(sid, world)| {
                let config = &config;
                async move {
                    let result = self.advance_world(&sid, world, config, mode).await;
                    if result.is_err()
                        && self.wire.state(|s| {
                            s.find(&sid)
                                .is_none_or(|t| !t.worlds.values().any(|v| *v == world))
                        })
                    {
                        return Ok(());
                    }
                    result
                }
            })
            .buffer_unordered(16);
        let mut first = None;
        while let Some(result) = results.next().await {
            if let Err(e) = result
                && first.is_none()
            {
                first = Some(e);
            }
        }
        if let Some(e) = first {
            return Err(e);
        }
        updating.cancel = None;
        Ok((mode != "reset").then(|| model.sample()))
    }
    async fn advance_world(&self, sid: &str, world: i64, config: &Value, mode: &str) -> Result<()> {
        // A renderer advances in bounded batches. It cannot keep running
        // a large manual advance after the host stops asking for more.
        for _ in 0..4096 {
            let reply = self
                .wire
                .call(
                    sid,
                    "Runtime.callFunctionOn",
                    parameters(world, config, mode),
                )
                .await?;
            let data = super::value(reply)?;
            if data != "more" {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
        bail!("too many callbacks in a single clock advance")
    }
}

fn parameters(world: i64, config: &Value, mode: &str) -> Value {
    json!({
        "executionContextId":world,"functionDeclaration":
            "function(c,mode){return globalThis[c.key]?.(c,mode)}",
        "arguments":[{"value":config},{"value":mode}],
        "awaitPromise":true,"returnByValue":true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_inputs_are_checked_before_registration() {
        assert_eq!(timestamp(&json!("1970-01-02")).unwrap(), 86_400_000);
        assert_eq!(timestamp(&json!("1970-01-01T02:00:00+02:00")).unwrap(), 0);
        assert_eq!(
            ticks(&json!("02:34:10")).unwrap(),
            Duration::from_secs(9250)
        );
        assert_eq!(ticks(&json!(0.5)).unwrap(), Duration::from_millis(1));
        for bad in [
            json!(-1),
            json!("01:60"),
            json!("1:10"),
            json!("00:11:22:33"),
        ] {
            assert!(ticks(&bad).is_err());
        }
        assert!(Model::update(None, ClockAction::SetFixedTime(i64::MIN)).is_err());
    }
}
