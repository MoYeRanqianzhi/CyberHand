//! Decode transport framing independently of the provider event vocabulary.
//! In particular, TCP chunk boundaries need not coincide with UTF-8 or CRLF.
#[cfg(test)]
use super::Api;
use super::{Event, MAX_RESPONSE, Transient, decode::Decoder, retry};
use anyhow::{Context, Result, ensure};
use reqwest::Response;
use serde_json::Value;

pub(super) async fn body(mut response: Response) -> Result<Value> {
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(retry::transport)? {
        ensure!(
            data.len() + bytes.len() <= MAX_RESPONSE,
            "oversized model response"
        );
        data.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&data).map_err(|e| {
        if e.is_eof() {
            Transient::new("model response ended prematurely").into()
        } else {
            e.into()
        }
    })
}

#[derive(Default)]
pub(super) struct Sse {
    line: Vec<u8>,
    data: String,
}

impl Sse {
    fn feed(&mut self, chunk: &[u8], decoder: &mut Decoder) -> Result<()> {
        self.events(chunk, |data| {
            if data.trim() == "[DONE]" {
                decoder.chat_done()?;
            } else {
                decoder.consume(serde_json::from_str(data)?, true)?;
            }
            Ok(decoder.finished)
        })
    }

    /// Only frame SSE here. Language and audio streams have independent
    /// limits, payload vocabularies and completion conditions.
    pub(super) fn events(
        &mut self,
        chunk: &[u8],
        mut event: impl FnMut(&str) -> Result<bool>,
    ) -> Result<()> {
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
                let finished = event(&self.data)?;
                self.data.clear();
                if finished {
                    self.line.clear();
                    break;
                }
            }
            self.line.clear();
        }
        Ok(())
    }
}

enum Transport {
    Http(Option<Response>),
    Realtime(Box<super::realtime::Session>),
}

pub struct Stream {
    transport: Transport,
    decoder: Decoder,
    sse: Sse,
    received: usize,
}

impl Stream {
    pub(super) fn realtime(session: super::realtime::Session, decoder: Decoder) -> Self {
        Self {
            transport: Transport::Realtime(Box::new(session)),
            decoder,
            sse: Sse::default(),
            received: 0,
        }
    }

    pub(super) async fn with_decoder(mut decoder: Decoder, response: Response) -> Result<Self> {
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
            transport: Transport::Http(response),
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
            let response = match &mut self.transport {
                Transport::Realtime(session) => {
                    self.decoder.consume(session.event().await?, true)?;
                    continue;
                }
                Transport::Http(response) => response,
            };
            let chunk = response
                .as_mut()
                .context("missing response")?
                .chunk()
                .await
                .map_err(retry::transport)?
                .ok_or_else(|| {
                    Transient::new(format!(
                        "model stream closed without {}",
                        self.decoder.completion_event()
                    ))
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
    use serde_json::json;

    #[test]
    fn chat_stream_reassembles_argument_only_deltas_before_handoff() -> Result<()> {
        // Replay the same four frames with one wire variation at a time.
        // An empty initial argument is not an empty object, and even valid
        // JSON in the third delta must remain private until the turn ends.
        for (typed, pending) in [(true, None), (true, Some("")), (false, None)] {
            let mut parser = Sse::default();
            let mut decoder = Decoder::new(Api::OpenaiCompletions);
            let mut head = json!({"index":0,"id":"call_1",
                "function":{"name":"handoff","arguments":""}});
            if typed {
                head["type"] = json!("function");
            }
            let args = |s: &str| json!({"tool_calls":[{"index":0,"function":{"arguments":s}}]});
            for (delta, reason) in [
                (json!({"tool_calls":[head]}), pending),
                (args(r#"{"completed":true,"#), pending),
                (args(r#""text":"OK"}"#), pending),
                (json!({}), Some("tool_calls")),
            ] {
                let frame = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
                parser.feed(format!("data: {frame}\r\n\r\n").as_bytes(), &mut decoder)?;
                assert!(decoder.queue.is_empty());
            }
            parser.feed(b"data: [DONE]\r\n\r\n", &mut decoder)?;
            let Some(Event::Done { batch, .. }) = decoder.queue.pop_front() else {
                panic!("no completed turn")
            };
            let [call] = batch.calls.as_slice() else {
                panic!("expected one handoff")
            };
            assert_eq!(call.id, "call_1");
            assert_eq!(call.name, "handoff");
            assert_eq!(call.arguments, r#"{"completed":true,"text":"OK"}"#);
            assert!(decoder.queue.is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_split_codepoint_and_multiline_event_survive_bytewise_delivery() -> Result<()> {
        let mut parser = Sse::default();
        let mut d = Decoder::new(Api::OpenaiCompletions);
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
