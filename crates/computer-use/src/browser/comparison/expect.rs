//! In-memory screenshot expectations. Only bytes supplied explicitly
//! can travel to a connected browser. Filenames, update policy and
//! publication of evidence belong to the embedding application.
use super::{PixelTolerance, ScreenshotComparator};
use crate::browser::{
    Page, ScreenshotAnimations, ScreenshotFormat, ScreenshotOptions, ScreenshotScale, server,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

/// The default is a PNG in CSS pixels with hidden carets and disabled
/// animations. Set capture.target to compare a locator on the page.
#[derive(Clone, Debug)]
pub struct ScreenshotExpectation {
    pub capture: ScreenshotOptions,
    pub tolerance: PixelTolerance,
    pub comparator: ScreenshotComparator,
    pub is_not: bool,
}

impl Default for ScreenshotExpectation {
    fn default() -> Self {
        Self {
            capture: ScreenshotOptions {
                animations: ScreenshotAnimations::Disabled,
                scale: ScreenshotScale::Css,
                ..Default::default()
            },
            tolerance: PixelTolerance::default(),
            comparator: ScreenshotComparator::default(),
            is_not: false,
        }
    }
}

const MAX_BYTES: usize = 12 << 20;

impl ScreenshotExpectation {
    pub(in crate::browser) fn params(&self, expected: Option<&[u8]>) -> Result<Value> {
        self.capture.validate()?;
        self.tolerance.validate()?;
        ensure!(
            self.capture.format != ScreenshotFormat::Jpeg && self.capture.quality.is_none(),
            "screenshot assertions require PNG or lossless WebP"
        );
        let mut params = json!(self.capture);
        let map = params.as_object_mut().unwrap();
        map.extend(json!(self.tolerance).as_object().unwrap().clone());
        // Optional fields in channel methods are omitted, not nullable.
        map.retain(|_, v| !v.is_null());
        params["comparator"] = json!(self.comparator);
        params["isNot"] = json!(self.is_not);
        if let Some(bytes) = expected {
            ensure!(
                bytes.len() <= MAX_BYTES,
                "screenshot baseline exceeds 12 MiB"
            );
            params["expected"] = Value::String(STANDARD.encode(bytes));
        }
        Ok(params)
    }
}

/// A failed comparison returns its available evidence. Successful
/// comparisons omit the images, except when requesting a stable image
/// without a baseline. Each image is encoded in its original file format.
#[derive(Debug)]
pub struct ScreenshotAssertion {
    pub passed: bool,
    pub timed_out: bool,
    pub message: Option<String>,
    pub log: Vec<String>,
    pub actual: Option<Vec<u8>>,
    pub previous: Option<Vec<u8>>,
    pub diff: Option<Vec<u8>>,
}

impl ScreenshotAssertion {
    pub(in crate::browser) fn from_row(row: Value) -> Result<Self> {
        let bytes = |key: &str| row[key].as_str().map(|v| STANDARD.decode(v)).transpose();
        Ok(Self {
            passed: row["passed"] == true,
            timed_out: row["timedOut"] == true,
            message: row["message"].as_str().map(str::to_owned),
            log: serde_json::from_value(row["log"].clone())?,
            actual: bytes("actual")?,
            previous: bytes("previous")?,
            diff: bytes("diff")?,
        })
    }
}

// Validate the input before forwarding it. The channel cannot reinterpret
// a filename as a baseline or compare a lossy screenshot by accident.
pub(in crate::browser) fn baseline(p: &Value) -> Result<Option<Vec<u8>>> {
    let kind = p["type"].as_str().unwrap_or("png");
    ensure!(
        matches!(kind, "png" | "webp") && p.get("quality").is_none(),
        "screenshot assertions require PNG or lossless WebP"
    );
    let Some(data) = p.get("expected") else {
        ensure!(
            p["isNot"] != true,
            "negated screenshot assertion requires an expected image"
        );
        return Ok(None);
    };
    let data = data.as_str().context("expected a base64 image")?;
    ensure!(data.len() <= 16 << 20, "screenshot baseline exceeds 12 MiB");
    let data = STANDARD.decode(data)?;
    let valid = if kind == "png" {
        data.starts_with(b"\x89PNG\r\n\x1a\n")
    } else {
        data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
    };
    ensure!(valid, "expected a {kind} screenshot baseline");
    Ok(Some(data))
}

// Normalize replies from both transports without forwarding any other
// fields the peer happened to send. Keep large base64 strings owned
// until an embedding application asks for the underlying bytes.
pub(in crate::browser) fn receipt(
    passed: bool,
    mut details: Value,
    log: &Value,
    needs_actual: bool,
) -> Result<Value> {
    let excerpt = |s: &str| s[..s.floor_char_boundary(s.len().min(1024))].to_owned();
    let lines: Vec<_> = details["log"]
        .as_array()
        .or_else(|| log.as_array())
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(Value::as_str)
        .map(excerpt)
        .collect();
    let mut row = json!({"passed":passed,"timedOut":details["timedOut"]==true,
        "message":details["customErrorMessage"].as_str().map(excerpt),"log":lines});
    for key in ["actual", "previous", "diff"] {
        if let Some(value) = details.get_mut(key) {
            ensure!(
                value
                    .as_str()
                    .is_some_and(|data| !data.is_empty() && data.len() <= 16 << 20),
                "invalid or oversized {key} screenshot"
            );
            row[key] = value.take();
        }
    }
    ensure!(
        !passed || !needs_actual || row["actual"].is_string(),
        "missing stable screenshot"
    );
    Ok(row)
}

impl Page<'_> {
    /// Compare in memory, or wait for two stable captures when expected
    /// is None. The target is resolved again on each attempt.
    pub async fn expect_screenshot(
        &self,
        options: ScreenshotExpectation,
        expected: Option<&[u8]>,
    ) -> Result<ScreenshotAssertion> {
        let mut p = options.params(expected)?;
        let tab = self
            .browser
            .wire
            .state(|s| s.find(&self.top).map(|t| t.info.id.clone()))
            .context("owner page closed")?;
        p["tab"] = json!(tab);
        if let Some(frame) = &self.frame {
            p["frameId"] = json!(frame)
        }
        ScreenshotAssertion::from_row(Box::pin(server::expect::capture(self.browser, &p)).await?)
    }
}
