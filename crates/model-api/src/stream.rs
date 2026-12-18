//! Decode transport framing independently of the provider event vocabulary.
//! In particular, TCP chunk boundaries need not coincide with UTF-8 or CRLF.
use super::{Api, Event, MAX_RESPONSE, decode::Decoder};
use anyhow::{Context, Result, ensure};
use reqwest::Response;
use serde_json::Value;

/// Inspect only bounded error responses from input-validation statuses.
/// Proxies sometimes send a plain-text error instead of a JSON envelope.
pub(super) async fn overflow_response(response: &mut Response) -> bool {
    let mut data = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if data.len() + chunk.len() > 16 << 10 {
            return false;
        }
        data.extend_from_slice(&chunk);
    }
    if let Ok(value) = serde_json::from_slice::<Value>(&data) {
        super::decode::overflow(value.get("error").unwrap_or(&value))
    } else {
        super::decode::overflow(&Value::String(String::from_utf8_lossy(&data).into_owned()))
    }
}

pub(super) async fn body(mut response: Response) -> Result<Value> {
    let mut data = Vec::new();
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            data.len() + bytes.len() <= MAX_RESPONSE,
            "oversized model response"
        );
        data.extend_from_slice(&bytes);
    }
    Ok(serde_json::from_slice(&data)?)
}

#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: String,
}

impl Sse {
    fn feed(&mut self, chunk: &[u8], decoder: &mut Decoder) -> Result<()> {
        for fragment in chunk.split_inclusive(|b| *b == b'\n') {
            ensure!(
                self.line.len() + self.data.len() + fragment.len() <= MAX_RESPONSE,
                "oversized SSE event"
            );
            self.line.extend_from_slice(fragment);
            if !self.line.ends_with(b"\n") {
                continue;
            }
            let field = std::str::from_utf8(&self.line)?.trim_end_matches(['\r', '\n']);
            if let Some(data) = field.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            } else if field.is_empty() && !self.data.is_empty() {
                if self.data.trim() == "[DONE]" {
                    decoder.chat_done()?;
                } else {
                    decoder.consume(serde_json::from_str(&self.data)?, true)?;
                }
                self.data.clear();
                if decoder.finished {
                    break;
                }
            }
            self.line.clear();
        }
        Ok(())
    }
}

pub struct Stream {
    response: Option<Response>,
    decoder: Decoder,
    sse: Sse,
    received: usize,
}

impl Stream {
    pub(super) async fn new(api: Api, response: Response) -> Result<Self> {
        let mut decoder = Decoder::new(api);
        let response = if response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"))
            }) {
            Some(response)
        } else {
            decoder.consume(body(response).await?, false)?;
            None
        };
        Ok(Self {
            response,
            decoder,
            sse: Sse::default(),
            received: 0,
        })
    }

    /// Read through Event::Done. EOF alone never completes a tool call.
    pub async fn next(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.decoder.queue.pop_front() {
                return Ok(event);
            }
            ensure!(!self.decoder.finished, "stream already finished");
            let chunk = self
                .response
                .as_mut()
                .context("missing response")?
                .chunk()
                .await
                .map_err(reqwest::Error::without_url)?
                .with_context(|| {
                    format!(
                        "model stream closed without {}. Actions were not retried",
                        self.decoder.completion_event()
                    )
                })?;
            // Bound even an endless sequence of tiny, individually valid
            // deltas or events that never close their content block.
            self.received += chunk.len();
            ensure!(self.received <= 16 << 20, "oversized model stream");
            self.sse.feed(&chunk, &mut self.decoder)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_split_codepoint_and_multiline_event_survive_bytewise_delivery() -> Result<()> {
        let mut parser = Sse::default();
        let mut d = Decoder::new(Api::Chat);
        let data = ": ping\r\n\r\ndata: {\"choices\":\r\ndata: [{\"delta\":{\"content\":\"收到\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        for byte in data.as_bytes() {
            parser.feed(std::slice::from_ref(byte), &mut d)?;
        }
        assert!(matches!(d.queue.pop_front(),Some(Event::Text(t)) if t=="收到"));
        assert!(matches!(
            d.queue.pop_front(),
            Some(Event::Done { batch, .. }) if batch.calls.is_empty()
        ));
        Ok(())
    }
}
