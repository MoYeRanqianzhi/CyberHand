//! Firefox sends page frames on the renderer connection. WebKit sends
//! them on the stable page proxy and requires a generation on each ack.
//! Keep capture state on that proxy so navigation can replace its target
//! without resetting the recording or acknowledging a successor's frame.
use super::{Client, State, events::event};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) enum Cast {
    #[default]
    Idle,
    Starting(Vec<Value>),
    Running {
        generation: u64,
        offset: Option<f64>,
    },
}

impl State {
    pub(super) fn cast_frame(&mut self, sid: &str, mut p: Value, firefox: bool) -> Result<()> {
        let Some(page) = self.pages.get_mut(sid) else {
            return Ok(());
        };
        let (generation, offset) = match &mut page.cast {
            Cast::Idle => return Ok(()),
            Cast::Starting(batch) => {
                // Frames may precede the generation receipt. Native
                // backpressure limits the number of unacknowledged images.
                ensure!(batch.len() < 8, "too many frames before screencast start");
                batch.push(p);
                return Ok(());
            }
            Cast::Running { generation, offset } => (*generation, offset),
        };
        if let Some(stamp) = p["timestamp"].as_f64() {
            // Firefox measures from process creation. WPE uses the
            // host monotonic clock, and Windows WebKit gives epoch
            // seconds directly. Calibrate once so queueing and host
            // clock adjustments do not change the frame intervals.
            let shift = offset.get_or_insert_with(|| {
                let epoch = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64();
                if firefox {
                    return epoch - stamp;
                }
                #[cfg(target_os = "linux")]
                {
                    use rustix::time::{ClockId, clock_gettime};
                    let t = clock_gettime(ClockId::Monotonic);
                    let monotonic = t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9;
                    if (stamp - monotonic).abs() < (stamp - epoch).abs() {
                        return epoch - monotonic;
                    }
                }
                0.
            });
            p["timestamp"] = json!(stamp + *shift);
        }
        let mut frame = event(sid, "Page.screencastFrame", json!({"sessionId":generation}));
        frame["params"]["data"] = p["data"].take();
        frame["params"]["metadata"] = p;
        self.events.push_back(frame);
        Ok(())
    }
}

impl Client {
    pub(super) async fn cast(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let ff = self.firefox;
        match method {
            "Page.startScreencast" => {
                let mut options =
                    json!({"width":p["maxWidth"],"height":p["maxHeight"],"quality":p["quality"]});
                self.page(sid, |page| {
                    ensure!(matches!(page.cast, Cast::Idle), "screencast already active");
                    page.cast = Cast::Starting(Vec::new());
                    Ok(())
                })?;
                let result = if ff {
                    self.render(sid, method, options).await.map(|_| 0)
                } else {
                    options["toolbarHeight"] = json!(0);
                    self.proxy(sid, "Screencast.startScreencast", options)
                        .await
                        .and_then(|v| {
                            v["generation"]
                                .as_u64()
                                .context("missing WebKit screencast generation")
                        })
                };
                self.state(|s| -> Result<()> {
                    let page = s.pages.get_mut(sid).context("browser tab closed")?;
                    let Cast::Starting(early) = std::mem::take(&mut page.cast) else {
                        anyhow::bail!("screencast stopped during setup")
                    };
                    let generation = result?;
                    page.cast = Cast::Running {
                        generation,
                        offset: None,
                    };
                    for frame in early {
                        s.cast_frame(sid, frame, ff)?
                    }
                    Ok(())
                })?;
            }
            "Page.stopScreencast" => {
                let active = self.page(sid, |page| {
                    Ok(!matches!(std::mem::take(&mut page.cast), Cast::Idle))
                })?;
                if active {
                    if ff {
                        self.render(sid, method, json!({})).await?;
                    } else {
                        self.proxy(sid, "Screencast.stopScreencast", json!({}))
                            .await?;
                    }
                }
            }
            "Page.screencastFrameAck" => {
                if ff {
                    self.render(sid, method, json!({})).await?;
                } else {
                    self.proxy(
                        sid,
                        "Screencast.screencastFrameAck",
                        json!({"generation":p["sessionId"]}),
                    )
                    .await?;
                }
            }
            _ => unreachable!(),
        }
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Engine, Inspector, Launch, Page, Pipe, Transport};
    use super::*;
    use futures_util::FutureExt;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn restart_waits_for_native_stop_and_preserves_early_generation() -> Result<()> {
        let (output, mut calls) = mpsc::channel(8);
        let (replies, input) = mpsc::channel(8);
        let mut wire = Inspector::new(
            Pipe { input, output },
            &Launch {
                browser: Engine::WebKit,
                ..Default::default()
            },
        );
        wire.client
            .state(|s| s.pages.insert("tab".into(), Page::default()));
        // The consumer can abandon its future at any time. The transport
        // still owes the native stop to the first recording.
        for (id, method) in [(1, "start"), (2, "stop"), (3, "start")] {
            wire.send(
                json!({"sessionId":"tab", "id":id, "method":format!("Page.{method}Screencast"),
                "params":{"maxWidth":320,"maxHeight":180,"quality":87}}),
            )
            .await?;
        }
        for (id, method) in [(1, "start"), (2, "stop"), (3, "start")] {
            assert!(wire.receive().now_or_never().is_none());
            let call = calls.try_recv()?;
            assert!(calls.is_empty());
            assert_eq!(call["method"], format!("Screencast.{method}Screencast"));
            assert_eq!(call["pageProxyId"], "tab");
            if method == "start" {
                replies
                    .send(Ok(
                        json!({"pageProxyId":"tab","method":"Screencast.screencastFrame",
                    "params":{"timestamp":100,"data":"jpeg","deviceWidth":800,"deviceHeight":600}}),
                    ))
                    .await?;
                assert!(wire.receive().now_or_never().is_none());
            }
            replies
                .send(Ok(
                    json!({"pageProxyId":"tab","id":call["id"],"result":{"generation":id+10}}),
                ))
                .await?;
            let result = wire.receive().await?.unwrap();
            assert_eq!(result, json!({"id":id,"result":{}}));
            if method == "start" {
                let event = wire.receive().await?.unwrap();
                assert_eq!(event["params"]["sessionId"], id + 10);
                assert_eq!(event["params"]["data"], "jpeg");
                assert_eq!(event["params"]["metadata"]["deviceWidth"], 800);
            }
        }
        Ok(())
    }
}
