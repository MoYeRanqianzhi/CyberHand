//! Browser captures are scoped to one attachment. A frame chooses what
//! to clip, while the top-level renderer owns scroll offsets, scale and
//! the actual surface. Pixel masks are applied after capture so page
//! scripts cannot move or remove an injected mask element.
use super::{
    Engine, Locator, Page,
    actions::{number, target},
    value,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tiny_skia::{Paint, Pixmap, Rect, Transform};
use uuid::Uuid;

/// CSS pixel coordinates relative to the viewport, or to the document
/// origin for a full-page capture.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ScreenshotClip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotScale {
    #[default]
    Device,
    Css,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotAnimations {
    #[default]
    Allow,
    Disabled,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotCaret {
    #[default]
    Hide,
    Initial,
}

/// Masks start at the top of the same tab. A frame ID pins an existing
/// frame. A chain of iframe locators resolves against the live document.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotMask {
    pub target: Locator,
    #[serde(default)]
    pub frames: Vec<Locator>,
    pub frame_id: Option<String>,
}

impl From<Locator> for ScreenshotMask {
    fn from(target: Locator) -> Self {
        Self {
            target,
            frames: vec![],
            frame_id: None,
        }
    }
}

/// Default capture is a viewport PNG in device pixels. No filesystem
/// paths are accepted by the library. The host publishes the bytes.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScreenshotOptions {
    #[serde(rename = "type")]
    pub format: ScreenshotFormat,
    pub quality: Option<u8>,
    pub scale: ScreenshotScale,
    pub target: Option<Locator>,
    pub full_page: bool,
    pub clip: Option<ScreenshotClip>,
    pub omit_background: bool,
    pub animations: ScreenshotAnimations,
    pub caret: ScreenshotCaret,
    pub style: Option<String>,
    pub mask: Vec<ScreenshotMask>,
    pub mask_color: Option<String>,
    pub timeout: Option<u64>,
}

impl ScreenshotOptions {
    fn parse(p: &Value) -> Result<Self> {
        let mut options = p.clone();
        if p.get("target")
            .or_else(|| p.get("ref"))
            .or_else(|| p.get("selector"))
            .is_some()
        {
            options["target"] = json!(target(p)?);
        }
        if p.get("type").is_none()
            && let Some(path) = p["path"].as_str().or_else(|| p["filename"].as_str())
        {
            options["type"] = json!(match path
                .rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
                .as_deref()
            {
                Some("jpg" | "jpeg") => "jpeg",
                Some("webp") => "webp",
                Some("png") | None => "png",
                _ => bail!("expected a png, jpg, jpeg or webp screenshot path"),
            });
        }
        if let Some(masks) = options.get_mut("mask").and_then(Value::as_array_mut) {
            for item in masks {
                if item.get("target").is_none() {
                    *item = json!(ScreenshotMask::from(Locator::from_value(item)?));
                }
            }
        }
        Ok(serde_json::from_value(options)?)
    }

    pub(super) fn validate(&self) -> Result<()> {
        if let Some(q) = self.quality {
            ensure!(
                self.format != ScreenshotFormat::Png,
                "PNG screenshots do not take a quality"
            );
            ensure!(q <= 100, "expected a screenshot quality from 0 to 100")
        }
        ensure!(
            self.target.is_none() || !self.full_page && self.clip.is_none(),
            "a locator screenshot cannot also specify clip or fullPage"
        );
        ensure!(
            self.mask.len() <= 256 && self.mask.iter().all(|m| m.frames.len() <= 128),
            "too many screenshot mask locators or frames"
        );
        if let Some(c) = self.clip {
            ensure!(
                c.width > 0.
                    && c.height > 0.
                    && c.x.is_finite()
                    && c.y.is_finite()
                    && c.width.is_finite()
                    && c.height.is_finite(),
                "invalid screenshot clip"
            )
        }
        Ok(())
    }
}

impl ScreenshotClip {
    // Clip the request to the selected surface before device rounding.
    // A viewport clip is relative to the scrolled viewport.
    fn crop(mut self, clip: Option<Self>) -> Result<Self> {
        if let Some(c) = clip {
            let x = c.x.max(0.);
            let y = c.y.max(0.);
            self.width = self.width.min(c.x + c.width) - x;
            self.height = self.height.min(c.y + c.height) - y;
            self.x += x;
            self.y += y;
        }
        ensure!(
            self.width > 0. && self.height > 0.,
            "screenshot clip is outside the selected surface"
        );
        let left = (self.x + 0.001).floor();
        let top = (self.y + 0.001).floor();
        Ok(Self {
            x: left,
            y: top,
            width: (self.x + self.width - 0.001).ceil() - left,
            height: (self.y + self.height - 0.001).ceil() - top,
        })
    }
}

const RESET: &str = "id=>{globalThis.__chCaptures?.get(id)?.()}";

// Arm cleanup before sending a command. A timeout or a lost client can
// drop the capture while a stylesheet has been applied but document
// fonts are still loading. Target only the original isolated world.
struct Effects<'a> {
    root: Page<'a>,
    id: Uuid,
    worlds: Vec<(String, i64)>,
    transparent: bool,
}
impl Effects<'_> {
    fn reset(&self, world: i64) -> Value {
        json!({"functionDeclaration":RESET,"executionContextId":world,"arguments":[{"value":self.id.to_string()}],"returnByValue":true})
    }

    async fn prepare(&mut self, options: &ScreenshotOptions) -> Result<(f64, [u8; 4])> {
        let mut ratio = 1.;
        let mut color = [255, 0, 255, 255];
        let frames = self.root.frames();
        ensure!(
            frames.len() <= 256,
            "too many documents for screenshot styles"
        );
        let mut pages = vec![self.root.clone()];
        for frame in frames.into_iter().filter(|f| f.parent_id.is_some()) {
            pages.push(self.root.frame_by_id(&frame.id).await?);
        }
        for (index, page) in pages.iter().enumerate() {
            let world = page.world(false).await?;
            self.worlds.push((page.session.clone(), world));
            let custom = if index == 0 && !options.mask.is_empty() {
                options.mask_color.as_deref()
            } else {
                None
            };
            let result=value(page.call("Runtime.callFunctionOn",json!({
                "executionContextId":world,"functionDeclaration":include_str!("capture.js"),
                "returnByValue":true,"awaitPromise":true,
                "arguments":[{"value":self.id.to_string()},{"value":options.style},
                {"value":options.caret==ScreenshotCaret::Hide},{"value":options.animations==ScreenshotAnimations::Disabled},
                {"value":custom}]
            })).await?)?;
            if index == 0 {
                ratio = number(&result, "ratio")?;
                if custom.is_some() {
                    color = serde_json::from_value(result["maskColor"].clone())?;
                }
            }
        }
        ensure!(
            ratio.is_finite() && ratio > 0.,
            "invalid device scale factor"
        );
        Ok((ratio, color))
    }

    async fn transparent(&mut self) -> Result<()> {
        ensure!(
            self.root.browser.engine() != Engine::Firefox,
            "Firefox does not implement transparent background capture"
        );
        self.transparent = true;
        self.root
            .call(
                "Emulation.setDefaultBackgroundColorOverride",
                json!({"color":{"r":0,"g":0,"b":0,"a":0}}),
            )
            .await?;
        Ok(())
    }

    async fn restore(&mut self) -> Result<()> {
        if self.transparent {
            self.root
                .call("Emulation.setDefaultBackgroundColorOverride", json!({}))
                .await?;
            self.transparent = false;
        }
        while let Some((session, world)) = self.worlds.last() {
            value(
                self.root
                    .browser
                    .wire
                    .call(session, "Runtime.callFunctionOn", self.reset(*world))
                    .await?,
            )?;
            self.worlds.pop();
        }
        Ok(())
    }
}
impl Drop for Effects<'_> {
    fn drop(&mut self) {
        let wire = &self.root.browser.wire;
        if self.transparent {
            wire.release(
                &self.root.session,
                "Emulation.setDefaultBackgroundColorOverride",
                json!({}),
            );
        }
        for (session, world) in &self.worlds {
            wire.release(session, "Runtime.callFunctionOn", self.reset(*world))
        }
    }
}

impl<'a> Page<'a> {
    fn effects(&self) -> Result<Effects<'a>> {
        let mut root = self.clone();
        if self.frame.is_some() {
            let tab = self
                .browser
                .wire
                .state(|s| s.find(&self.top).map(|t| t.info.id.clone()))
                .context("owner page closed")?;
            root = self.browser.page(Some(&tab))?;
            root.run = self.run;
            root.engines = self.engines.clone();
        }
        Ok(Effects {
            root,
            id: Uuid::new_v4(),
            worlds: vec![],
            transparent: false,
        })
    }

    /// Capture PNG, JPEG or WebP bytes without opening a file or changing
    /// tab selection. A locator inside a child frame uses the whole tab's
    /// rendering surface and its own frame's live bounding box.
    pub async fn screenshot(&self, options: ScreenshotOptions) -> Result<Vec<u8>> {
        let limit = std::time::Duration::from_millis(options.timeout.unwrap_or(30000));
        let data = super::actions::timed(limit, Box::pin(self.shot(&options, false)))
            .await
            .context("screenshot timed out")??;
        Ok(STANDARD.decode(data)?)
    }

    pub(super) async fn capture(&self, action: &str, p: &Value) -> Result<Value> {
        if action == "pdf" {
            let mut effects = self.effects()?;
            ensure!(
                !effects.root.browser.engine().inspector(),
                "PDF output requires Chromium"
            );
            let options = pdf_options(p)?;
            if p["omitBackground"] == true {
                effects.transparent().await?;
            }
            let mut result = effects.root.call("Page.printToPDF", options).await?;
            effects.restore().await?;
            ensure!(result["data"].is_string(), "empty PDF");
            return Ok(json!({"mime":"application/pdf","base64":result["data"].take()}));
        }
        let options = ScreenshotOptions::parse(p)?;
        let data = Box::pin(self.shot(&options, false)).await?;
        let mut result = json!({"mime":format!("image/{}",options.format.name())});
        result["base64"] = Value::String(data);
        Ok(result)
    }

    // Review and screencast previews observe a live surface. Installing
    // temporary styles or waiting for fonts on every frame would affect
    // the application being monitored.
    pub(super) async fn preview(&self, p: &Value) -> Result<Value> {
        let options = ScreenshotOptions::parse(p)?;
        let data = Box::pin(self.shot(&options, true)).await?;
        let mut result = json!({"mime":format!("image/{}",options.format.name())});
        result["base64"] = Value::String(data);
        Ok(result)
    }

    async fn mask_rects(
        &self,
        items: &[ScreenshotMask],
        left: f64,
        top: f64,
    ) -> Result<Vec<ScreenshotClip>> {
        let mut masks = vec![];
        for item in items {
            let mut page = if let Some(id) = &item.frame_id {
                self.frame_by_id(id).await?
            } else {
                self.clone()
            };
            for frame in &item.frames {
                let node = page.resolve(frame, "node", &json!({})).await?;
                ensure!(
                    node.get("retry").is_none(),
                    "screenshot mask frame is missing"
                );
                page = page.frame_from_node(&node).await?;
            }
            if page.frame.is_none()
                && let Some(reference) = item
                    .target
                    .leading_reference()
                    .and_then(|name| self.aria_reference(name))
            {
                page = self.frame_by_id(&reference.frame).await?;
            }
            let boxes = page.resolve(&item.target, "mask-boxes", &json!({})).await?;
            for mut rect in serde_json::from_value::<Vec<ScreenshotClip>>(boxes)? {
                if rect.width <= 0. || rect.height <= 0. {
                    continue;
                }
                ensure!(
                    masks.len() < 4096,
                    "narrow the screenshot mask to at most 4096 elements"
                );
                page.transform.bounds(&mut rect)?;
                rect.x -= left;
                rect.y -= top;
                masks.push(rect);
            }
        }
        Ok(masks)
    }

    async fn shot(&self, options: &ScreenshotOptions, preview: bool) -> Result<String> {
        options.validate()?;
        let mut effects = self.effects()?;
        let document = effects.root.document_id()?;
        let (ratio, color) = if preview {
            (
                effects
                    .root
                    .evaluate("devicePixelRatio")
                    .await?
                    .as_f64()
                    .unwrap_or(1.),
                [0; 4],
            )
        } else {
            Box::pin(effects.prepare(options)).await?
        };
        let target_rect = if let Some(target) = &options.target {
            let row = self
                .query(target, "capture-box", json!({"timeout":options.timeout}))
                .await?;
            let mut rect = serde_json::from_value::<ScreenshotClip>(row["box"].clone())?;
            // Scrolling an inner element may also scroll an ancestor.
            // Read the iframe transforms once the scroll has finished.
            if let Some(frame) = &self.frame {
                effects
                    .root
                    .frame_by_id(frame)
                    .await?
                    .transform
                    .bounds(&mut rect)?;
            }
            Some(rect)
        } else {
            None
        };
        let metrics = effects
            .root
            .call("Page.getLayoutMetrics", json!({}))
            .await?;
        let view = &metrics["cssLayoutViewport"];
        let (x, y) = (number(view, "pageX")?, number(view, "pageY")?);
        let area = if let Some(mut rect) = target_rect {
            rect.x += x;
            rect.y += y;
            rect
        } else if options.full_page {
            serde_json::from_value(metrics["cssContentSize"].clone())?
        } else {
            ScreenshotClip {
                x,
                y,
                width: number(view, "clientWidth")?,
                height: number(view, "clientHeight")?,
            }
        };
        let clip = area.crop(options.clip)?;
        let css = options.scale == ScreenshotScale::Css;
        let scale = if css { 1. } else { ratio };
        ensure!(
            clip.width > 0.
                && clip.height > 0.
                && clip.width * clip.height * scale * scale <= 100_000_000.,
            "invalid or oversized screenshot"
        );
        let masks = Box::pin(
            effects
                .root
                .mask_rects(&options.mask, clip.x - x, clip.y - y),
        )
        .await?;
        let convert = !masks.is_empty()
            || (options.format == ScreenshotFormat::Webp && options.quality.is_none());
        let native = if convert {
            ScreenshotFormat::Png
        } else {
            options.format
        };
        let mut params =
            json!({"format":native,"captureBeyondViewport":true,"fromSurface":true,"clip":clip});
        params["clip"]["scale"] = json!(if css { 1. / ratio } else { 1. });
        if !convert && let Some(q) = options.quality {
            params["quality"] = json!(q);
        }
        if options.omit_background && options.format != ScreenshotFormat::Jpeg {
            effects.transparent().await?;
        }
        let mut result = effects.root.call("Page.captureScreenshot", params).await?;
        ensure!(
            effects.root.document_id()? == document,
            "document changed during screenshot"
        );
        effects.restore().await?;
        let Value::String(data) = result["data"].take() else {
            bail!("empty screenshot")
        };
        if !convert {
            return Ok(data);
        }
        let format = options.format;
        let quality = options.quality;
        tokio::task::spawn_blocking(move || {
            let input = STANDARD.decode(data)?;
            let mut pix = decode_png(&input)?;
            let mut paint = Paint::default();
            paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
            paint.anti_alias = false;
            let sx = pix.width() as f64 / clip.width;
            let sy = pix.height() as f64 / clip.height;
            for m in masks {
                // Round outwards. Fractional pixel edges must not let
                // slivers of the covered element through.
                if let Some(r) = Rect::from_ltrb(
                    (m.x * sx).floor() as f32,
                    (m.y * sy).floor() as f32,
                    ((m.x + m.width) * sx).ceil() as f32,
                    ((m.y + m.height) * sy).ceil() as f32,
                ) {
                    pix.fill_rect(r, &paint, Transform::identity(), None);
                }
            }
            Ok(STANDARD.encode(encode(pix, format, quality)?))
        })
        .await?
    }
}

impl ScreenshotFormat {
    fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Jpeg => "jpeg",
        }
    }
}

// Check the uncompressed cost before asking the codec to allocate.
// Snapshot baselines and browser responses are both untrusted input.
pub(super) fn decode_png(input: &[u8]) -> Result<Pixmap> {
    ensure!(
        input.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && input.len() >= 24,
        "invalid PNG header"
    );
    let w = u32::from_be_bytes(input[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(input[20..24].try_into().unwrap());
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 100_000_000,
        "invalid or oversized PNG"
    );
    Ok(Pixmap::decode_png(input)?)
}

// A page-only Web Inspector always returns a PNG at the device scale.
// Keep the conversion at the protocol boundary so traces and previews
// get the same format and dimensions as an explicit screenshot.
pub(super) async fn view_snapshot(
    encoded: &str,
    params: &Value,
    size: Option<(u32, u32)>,
) -> Result<Value> {
    let format: ScreenshotFormat = serde_json::from_value(params["format"].clone())?;
    if size.is_none() && format == ScreenshotFormat::Png {
        return Ok(json!({"data":encoded}));
    }
    let quality = params["quality"].as_u64().map(|v| v.min(100) as u8);
    let encoded = encoded.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut source = decode_png(&STANDARD.decode(encoded)?)?;
        if let Some((width, height)) = size
            && (width != source.width() || height != source.height())
        {
            ensure!(
                u64::from(width) * u64::from(height) <= 100_000_000,
                "oversized CSS screenshot"
            );
            let mut out = Pixmap::new(width, height).context("invalid CSS dimensions")?;
            let transform = Transform::from_scale(
                width as f32 / source.width() as f32,
                height as f32 / source.height() as f32,
            );
            let paint = tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            };
            out.draw_pixmap(0, 0, source.as_ref(), &paint, transform, None);
            source = out;
        }
        Ok(json!({"data":STANDARD.encode(encode(source,format,quality)?)}))
    })
    .await?
}

fn encode(mut pix: Pixmap, format: ScreenshotFormat, quality: Option<u8>) -> Result<Vec<u8>> {
    let (w, h) = (pix.width(), pix.height());
    match format {
        ScreenshotFormat::Png => Ok(pix.encode_png()?),
        ScreenshotFormat::Jpeg => {
            let image = turbojpeg::Image {
                pixels: pix.data(),
                width: w as usize,
                height: h as usize,
                pitch: w as usize * 4,
                format: turbojpeg::PixelFormat::RGBA,
            };
            Ok(turbojpeg::compress(
                image,
                quality.unwrap_or(80).max(1) as i32,
                turbojpeg::Subsamp::None,
            )?
            .to_vec())
        }
        ScreenshotFormat::Webp => {
            ensure!(
                w <= 16384 && h <= 16384,
                "WebP dimensions are limited to 16384 pixels"
            );
            // WebP stores straight channels, unlike the premultiplied
            // pixels used for blending on the CPU.
            for p in pix.data_mut().as_chunks_mut::<4>().0 {
                let alpha = p[3] as u32;
                if alpha == 0 || alpha == 255 {
                    continue;
                }
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
            let mut bytes = Vec::new();
            image_webp::WebPEncoder::new(&mut bytes).encode(
                pix.data(),
                w,
                h,
                image_webp::ColorType::Rgba8,
            )?;
            Ok(bytes)
        }
    }
}

// Page.printToPDF uses inches. Public dimensions use CSS units and
// unitless pixel values, independent of the emulated device scale.
fn inches(value: &Value) -> Result<f64> {
    let n = if let Some(n) = value.as_f64() {
        n / 96.
    } else {
        let raw = value
            .as_str()
            .context("expected a CSS dimension")?
            .trim()
            .to_ascii_lowercase();
        let (n, units) = [("in", 1.), ("cm", 2.54), ("mm", 25.4), ("px", 96.)]
            .into_iter()
            .find_map(|(suffix, units)| raw.strip_suffix(suffix).map(|s| (s, units)))
            .unwrap_or((&raw, 96.));
        n.trim()
            .parse::<f64>()
            .context("expected a CSS dimension in px, in, mm or cm")?
            / units
    };
    ensure!(
        n.is_finite() && n >= 0.,
        "expected a non-negative CSS dimension"
    );
    Ok(n)
}

fn pdf_options(p: &Value) -> Result<Value> {
    let mut params = json!({"marginTop":0,"marginBottom":0,"marginLeft":0,"marginRight":0});
    for name in [
        "landscape",
        "displayHeaderFooter",
        "printBackground",
        "scale",
        "paperWidth",
        "paperHeight",
        "marginTop",
        "marginBottom",
        "marginLeft",
        "marginRight",
        "pageRanges",
        "headerTemplate",
        "footerTemplate",
        "preferCSSPageSize",
        "generateTaggedPDF",
        "generateDocumentOutline",
    ] {
        if let Some(v) = p.get(name) {
            params[name] = v.clone();
        }
    }
    if let Some(format) = p.get("format") {
        let size = match format
            .as_str()
            .context("expected paper format")?
            .to_ascii_lowercase()
            .as_str()
        {
            "letter" => [8.5, 11.],
            "legal" => [8.5, 14.],
            "tabloid" => [11., 17.],
            "ledger" => [17., 11.],
            "a0" => [841. / 25.4, 1189. / 25.4],
            "a1" => [594. / 25.4, 841. / 25.4],
            "a2" => [420. / 25.4, 594. / 25.4],
            "a3" => [297. / 25.4, 420. / 25.4],
            "a4" => [210. / 25.4, 297. / 25.4],
            "a5" => [148. / 25.4, 210. / 25.4],
            "a6" => [105. / 25.4, 148. / 25.4],
            _ => bail!("unknown PDF paper format"),
        };
        params["paperWidth"] = json!(size[0]);
        params["paperHeight"] = json!(size[1]);
    } else {
        for (key, name) in [("width", "paperWidth"), ("height", "paperHeight")] {
            if let Some(v) = p.get(key) {
                let n = inches(v)?;
                ensure!(n > 0., "paper dimensions must be positive");
                params[name] = json!(n);
            }
        }
    }
    if let Some(margin) = p.get("margin") {
        ensure!(margin.is_object(), "expected PDF margin object");
        for (key, name) in [
            ("top", "marginTop"),
            ("left", "marginLeft"),
            ("right", "marginRight"),
            ("bottom", "marginBottom"),
        ] {
            if let Some(v) = margin.get(key) {
                params[name] = json!(inches(v)?);
            }
        }
    }
    if let Some(outline) = p.get("outline") {
        params["generateDocumentOutline"] = outline.clone();
    }
    if p["outline"] == true {
        params["generateTaggedPDF"] = json!(true);
    } else if let Some(tagged) = p.get("tagged") {
        params["generateTaggedPDF"] = tagged.clone();
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_is_optional_and_paths_select_the_encoder() -> Result<()> {
        let opts = ScreenshotOptions::parse(&json!({"path":"capture.JPG"}))?;
        assert!(opts.mask.is_empty());
        assert_eq!(opts.format, ScreenshotFormat::Jpeg);
        let masks = ScreenshotOptions::parse(&json!({"mask":["h1", "text=Moon"]}))?;
        assert_eq!(masks.mask.len(), 2);
        Ok(())
    }

    #[test]
    fn pdf_uses_css_pixels_and_explicit_paper_size() -> Result<()> {
        let p = pdf_options(
            &json!({"width":192,"height":"25.4mm","margin":{"right":"1in","top":"2.54cm"},"outline":true}),
        )?;
        assert_eq!(p["paperWidth"], 2.);
        assert_eq!(p["paperHeight"], 1.);
        assert_eq!(p["marginTop"], 1.);
        assert_eq!(p["marginRight"], 1.);
        assert_eq!(p["generateTaggedPDF"], true);
        assert_eq!(
            pdf_options(&json!({"format":"Letter","width":7}))?["paperWidth"],
            8.5
        );
        for v in [json!("-12px"), json!("2vw"), json!("NaN"), json!("0mm")] {
            assert!(pdf_options(&json!({"height":v})).is_err())
        }
        Ok(())
    }
}
