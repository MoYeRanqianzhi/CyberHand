//! Screenshot assertions keep all captures and comparisons on the
//! server. The client owns baseline paths and receives only the stable
//! image or the evidence for a failed comparison.
use super::{Channel, Command, Failure, Object, selector};
use crate::browser::{
    Browser, PixelTolerance, ScreenshotComparator, ScreenshotDifference,
    actions::{duration, text},
    server::operations,
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, sleep, timeout_at};

type Image = Arc<[u8]>;

pub(in crate::browser::server) fn prepare(
    peer: &Channel,
    object: &Object,
    p: &Value,
) -> Result<Command> {
    let mut check = Capture::new(peer, object, p).map_err(Failure::invalid)?;
    // A selector error is an ordinary rejected command. Only assertion
    // failures carry the image evidence the client can unwrap.
    Ok(Command::operation(Box::pin(
        async move { check.run().await },
    )))
}

struct Capture {
    browser: Browser,
    handlers: Option<Arc<super::super::handlers::Handlers>>,
    options: Value,
    tolerance: PixelTolerance,
    comparator: ScreenshotComparator,
    expected: Option<Image>,
    negate: bool,
    limit: Duration,
}

impl Capture {
    fn new(peer: &Channel, object: &Object, p: &Value) -> Result<Self> {
        let mut options = json!({"action":"screenshot","_script":peer.run.to_string(),
            "tab":object.scope.tab,"context":object.scope.context});
        operations::screenshot(peer, object, p, &mut options)?;
        if let Some(locator) = p.get("locator") {
            operations::screenshot_target(peer, object, locator, &mut options)?;
        }
        let ctx = peer.context(&object.scope.context)?;
        selector::attach(&peer.objects[&ctx].data, &mut options)?;
        let kind = p["type"].as_str().unwrap_or("png");
        ensure!(
            matches!(kind, "png" | "webp"),
            "screenshot assertions require PNG or WebP"
        );
        let comparator: ScreenshotComparator = serde_json::from_value(
            p.get("comparator")
                .cloned()
                .unwrap_or_else(|| json!("pixelmatch")),
        )?;
        let mut limits = json!({});
        operations::copy(p, &mut limits, "threshold maxDiffPixels maxDiffPixelRatio");
        let tolerance: PixelTolerance = serde_json::from_value(limits)?;
        tolerance.validate()?;
        let negate = p["isNot"] == true;
        let expected = if p.get("expected").is_some() {
            let data = STANDARD.decode(text(p, "expected")?)?;
            let valid = if kind == "png" {
                data.starts_with(b"\x89PNG\r\n\x1a\n")
            } else {
                data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
            };
            ensure!(valid, "expected a {kind} screenshot baseline");
            Some(Image::from(data))
        } else {
            None
        };
        ensure!(
            !negate || expected.is_some(),
            "negated screenshot assertion requires an expected image"
        );
        Ok(Self {
            browser: peer.browser.view(),
            handlers: peer.handlers.for_page(&object.scope.tab),
            options,
            tolerance,
            comparator,
            expected,
            negate,
            limit: duration(p),
        })
    }

    // A capture re-enters the entire frame chain on every attempt.
    // Closing the page or cancelling the channel drops the normal
    // screenshot guard, including its temporary page styles.
    async fn take(&mut self, deadline: Instant) -> Result<Image> {
        if let Some(handlers) = &self.handlers {
            Box::pin(handlers.check(&self.browser)).await?;
        }
        let mut options = self.options.clone();
        options["timeout"] = json!(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .max(1)
        );
        let row = Box::pin(self.browser.execute(options)).await?;
        let encoded = text(&row["result"], "base64")?;
        ensure!(
            encoded.len() <= 16 << 20,
            "screenshot exceeds the assertion size limit"
        );
        Ok(STANDARD.decode(encoded)?.into())
    }

    async fn compare(
        &self,
        expected: &Image,
        actual: &Image,
        diff: bool,
    ) -> Result<ScreenshotDifference> {
        let a = expected.clone();
        let b = actual.clone();
        let tolerance = self.tolerance;
        let comparator = self.comparator;
        // Keep the channel responsive while decoding or generating a
        // full-page diff. Each attempt holds at most two source images.
        tokio::task::spawn_blocking(move || tolerance.compare_with(comparator, &a, &b, diff))
            .await?
    }

    async fn run(&mut self) -> Result<Value> {
        let deadline = Instant::now() + self.limit;
        let mut previous: Option<Image> = None;
        let mut latest: Option<Image> = None;
        let mut log = vec![
            if self.negate {
                "waiting for a different screenshot"
            } else {
                "waiting for a stable screenshot"
            }
            .to_owned(),
        ];
        let mut attempts = 0;
        let mut stable = false;
        while Instant::now() < deadline {
            let delay = match attempts {
                0 => 0,
                1 => 100,
                2 => 250,
                3 => 500,
                _ => 1000,
            };
            attempts += 1;
            if delay > 0 {
                sleep(
                    Duration::from_millis(delay)
                        .min(deadline.saturating_duration_since(Instant::now())),
                )
                .await;
                if Instant::now() >= deadline {
                    break;
                }
            }
            let frame = match timeout_at(deadline, Box::pin(self.take(deadline))).await {
                Err(_) => break,
                Ok(Err(error)) => {
                    let message = error.root_cause().to_string();
                    if ![
                        "Execution context was destroyed",
                        "frame has no active document",
                        "Document changed during lookup",
                        "Cannot find context with specified id",
                        "timed out",
                        "not visible",
                    ]
                    .iter()
                    .any(|s| message.contains(s))
                    {
                        return Err(error);
                    }
                    if log.len() < 12 {
                        log.push(message)
                    }
                    continue;
                }
                Ok(Ok(frame)) => frame,
            };
            if let Some(expected) = &self.expected
                && (self.negate || latest.is_none())
            {
                let matches = self.compare(expected, &frame, false).await?.matches;
                if matches != self.negate {
                    return Ok(json!({}));
                }
                if self.negate {
                    continue;
                }
            }
            previous = latest.replace(frame);
            if let (Some(a), Some(b)) = (&previous, &latest) {
                if a == b || self.compare(a, b, false).await?.matches {
                    stable = true;
                    break;
                }
                if log.len() < 12 {
                    log.push("the page changed between captures".into())
                }
            }
        }
        let mut details = json!({"timedOut":!stable});
        let mut message = if self.negate {
            "Screenshot still matches the expected image.".to_owned()
        } else {
            "Failed to take two consecutive stable screenshots.".to_owned()
        };
        if let Some(actual) = latest {
            if stable && self.expected.is_none() {
                return Ok(json!({"actual":STANDARD.encode(actual)}));
            }
            let reference = if let Some(other) = previous.as_ref().filter(|_| !stable) {
                details["previous"] = json!(STANDARD.encode(other));
                Some(other)
            } else {
                self.expected.as_ref()
            };
            if let Some(expected) = reference {
                let summary = self.compare(expected, &actual, true).await?;
                if stable {
                    if summary.matches {
                        return Ok(json!({}));
                    }
                    message = mismatch(&summary);
                }
                if let Some(diff) = summary.png {
                    // A large uncompressible diagnostic must never
                    // disconnect sibling pages on this connection.
                    if diff.len() <= 12 << 20 {
                        details["diff"] = json!(STANDARD.encode(diff))
                    }
                }
            }
            details["actual"] = json!(STANDARD.encode(actual));
        }
        log.push(message.clone());
        details["log"] = json!(log);
        details["customErrorMessage"] = json!(message);
        Err(Failure { details, log }.into())
    }
}

fn mismatch(d: &ScreenshotDifference) -> String {
    let mut msg = String::new();
    if d.expected != d.actual {
        let [w, h] = d.expected;
        let [x, y] = d.actual;
        msg = format!("Expected an image {w}px by {h}px, received {x}px by {y}px. ");
    }
    format!(
        "{msg}{} pixels (ratio {:.2} of all image pixels) are different.",
        d.pixels,
        (d.ratio * 100.).ceil() / 100.
    )
}
