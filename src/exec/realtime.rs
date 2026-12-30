//! A Realtime-compatible endpoint can accept more JPEGs while generating
//! a response. Only one response can issue actions on the desktop at a time.
use super::{
    Finish, MAX_RESPONSE, Turn,
    images::{self, Reply},
};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_agent_core::{JPEG_TOKENS, estimate};
use cyberhand_computer_use::desktop::StopToken;
use cyberhand_model_api::Usage;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::watch,
    time::{timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

struct Writer<S> {
    sink: SplitSink<WebSocketStream<S>, Message>,
    pending: bool,
    task: Option<StopToken>,
}

pub(super) struct Connection<S = MaybeTlsStream<TcpStream>> {
    writer: Writer<S>,
    reader: SplitStream<WebSocketStream<S>>,
    responding: Cell<bool>,
}

// Frame uploads, pings and conversation acknowledgements can continue
// indefinitely even after inference stalls. Only model progress renews
// this deadline. Time spent delivering a valid action does not count.
const PROGRESS_TIMEOUT: Duration = Duration::from_secs(120);

fn usage(response: &Value) -> Usage {
    let usage = &response["usage"];
    Usage {
        cache_write_tokens: 0,
        input_tokens: usage["input_tokens"].as_u64().unwrap_or_default(),
        output_tokens: usage["output_tokens"].as_u64().unwrap_or_default(),
        cached_input_tokens: usage["input_token_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or_default(),
        ..Default::default()
    }
}

// The binding is established before the first delta can reach the action
// parser. A delayed fragment cannot complete a later response's JSON line.
#[derive(Default)]
struct Generation {
    id: Option<String>,
    bytes: usize,
}

impl Generation {
    fn start(&mut self, response: &Value) -> Result<()> {
        ensure!(self.id.is_none(), "overlapping JPEG responses");
        let id = response["id"]
            .as_str()
            .filter(|id| (1..=512).contains(&id.len()))
            .context("missing or invalid JPEG response ID")?;
        self.id = Some(id.into());
        self.bytes = 0;
        Ok(())
    }

    fn check(&self, id: &Value) -> Result<()> {
        ensure!(
            self.id.as_ref().is_some_and(|active| id == active.as_str()),
            "unexpected JPEG response ID"
        );
        Ok(())
    }

    fn delta<'a>(&mut self, event: &'a Value) -> Result<&'a str> {
        self.check(&event["response_id"])?;
        let text = event["delta"].as_str().context("missing text delta")?;
        self.bytes += text.len();
        ensure!(self.bytes <= MAX_RESPONSE, "oversized JPEG response");
        Ok(text)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    fn new(socket: WebSocketStream<S>, token: StopToken) -> Self {
        let (sink, reader) = socket.split();
        Self {
            writer: Writer {
                sink,
                pending: false,
                task: Some(token),
            },
            reader,
            responding: Cell::new(false),
        }
    }

    /// Out-of-band text has its own response identity. A late response
    /// carrying actions from the cancelled generation cannot be its report.
    pub async fn report(&mut self, summary: &str, billed: &mut Usage) -> Result<String> {
        // Either half of the WebSocket can flush a partially written
        // message. A cancelled upload makes the entire link unusable.
        ensure!(!self.writer.pending, "unfinished JPEG socket write");
        self.writer.task = None;
        if self.responding.get() {
            send(&mut self.writer, json!({"type":"response.cancel"})).await?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        send(&mut self.writer, json!({"type":"response.create","response":{
            "conversation":"none","metadata":{"stop_report":id},
            "instructions":super::REPORT,"tools":[],"tool_choice":"none","output_modalities":["text"],
            "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":summary}]}]
        }})).await?;
        while let Some(msg) = self.reader.next().await {
            let msg = msg?;
            if !msg.is_binary() && !msg.is_text() {
                continue;
            }
            let event: Value = serde_json::from_slice(&msg.into_data())?;
            let response = &event["response"];
            if event["type"] != "response.done" || response["metadata"]["stop_report"] != id {
                continue;
            }
            billed.add(usage(response));
            ensure!(response["status"] == "completed", "stop report failed");
            let mut text = String::new();
            for item in response["output"]
                .as_array()
                .context("missing stop report")?
            {
                ensure!(item["type"] == "message", "unexpected stop tool");
                for part in item["content"].as_array().context("missing content")? {
                    ensure!(part["type"] == "output_text", "unexpected stop content");
                    let delta = part["text"].as_str().context("missing stop text")?;
                    ensure!(
                        text.len() + delta.len() <= super::REPORT_LIMIT,
                        "stop report too long"
                    );
                    text.push_str(delta);
                }
            }
            return Ok(text);
        }
        bail!("JPEG socket closed during stop report")
    }
}
async fn send<S: AsyncRead + AsyncWrite + Unpin>(writer: &mut Writer<S>, v: Value) -> Result<()> {
    let message = Message::Text(v.to_string().into());
    if let Some(task) = &writer.task {
        task.check()?;
    }
    // SinkExt::send completes only after flushing. Leave the flag set if
    // the future is dropped anywhere between enqueue and the final flush.
    writer.pending = true;
    timeout(Duration::from_secs(15), writer.sink.send(message))
        .await
        .context("JPEG WebSocket send timed out")??;
    writer.pending = false;
    Ok(())
}

pub(super) async fn run(
    turn: &mut Turn<'_>,
    link: &mut Option<Connection>,
    billed: &mut Usage,
) -> Result<Finish> {
    let mut url = turn.request.client.endpoint().clone();
    url.query_pairs_mut()
        .append_pair("model", turn.request.client.model());
    let mut req = url.as_str().into_client_request()?;
    req.headers_mut()
        .extend(turn.request.client.headers(&turn.session.id)?);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_RESPONSE))
        .max_frame_size(Some(MAX_RESPONSE));
    let (socket, _) = timeout(
        Duration::from_secs(20),
        connect_async_with_config(req, Some(config), true),
    )
    .await
    .context("JPEG WebSocket connection timed out")??;
    let Connection {
        writer,
        reader,
        responding,
    } = link.insert(Connection::new(socket, turn.operator.stop_token()));
    let responding = &*responding;
    let guide = images::guide(turn)?;
    // Only one image survives frame replacement. A server that omits
    // usage still has a known prompt, replies and local memory results.
    let initial = estimate(&guide) + estimate(&turn.prompt) + JPEG_TOKENS + 16;
    send(
        writer,
        json!({"type":"session.update","session":{"type":"realtime",
        "output_modalities":["text"],"instructions":guide}}),
    )
    .await?;
    send(
        writer,
        json!({"type":"conversation.item.create","item":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":turn.prompt}]}}),
    )
    .await?;
    let (tx, mut rx) = watch::channel(None::<(Instant, images::Jpeg)>);
    let after = Cell::new(Some(Instant::now()));
    let pending_result = Cell::new(None::<String>);
    let next = Cell::new((1usize, initial, *billed));
    let request = turn.request;
    let started = turn.started;
    let frames = turn.frames;
    let operator = turn.operator;
    let upload = async {
        loop {
            rx.changed().await?;
            let (start, image) = rx.borrow_and_update().clone().context("missing JPEG")?;
            let n = frames.get() + 1;
            let ready = after.get().is_some_and(|t| start >= t);
            let mut content = vec![
                json!({"type":"input_image","image_url":cyberhand_model_api::image_url(image.bytes())}),
            ];
            if ready {
                // A result persists across turns. The clock belongs to the
                // frame that starts inference and expires with that item,
                // even while more frames arrive during a single response.
                if let Some(result) = pending_result.take() {
                    send(writer,json!({"type":"conversation.item.create","item":{"type":"message","role":"user",
                        "content":[{"type":"input_text","text":result}]}})).await?;
                }
                let (number, tokens, usage) = next.get();
                let mut text = request.status(started, number, tokens, usage);
                // Intermediate frames must not hide movement that happened
                // during inference. Only this one starts a new decision.
                let desktop = operator.desktop()?;
                desktop.observe_pointer();
                if let Some(notice) = desktop.take_pointer_notice() {
                    text.push_str(&format!("\nDesktop update: {}", notice.receipt()));
                }
                content.push(json!({"type":"input_text","text":text}));
            }
            let mut item = json!({"type":"conversation.item.create","item":{"id":format!("frame_{n}"),
                "type":"message","role":"user"}});
            item["item"]["content"] = Value::Array(content);
            send(writer, item).await?;
            frames.set(n);
            if n > 1 {
                send(
                    writer,
                    json!({"type":"conversation.item.delete","item_id":format!("frame_{}",n-1)}),
                )
                .await?;
            }
            if ready {
                after.set(None);
                responding.set(true);
                send(writer, json!({"type":"response.create"})).await?;
            }
        }
    };
    let consume = async {
        let mut reply = Reply::default();
        let mut generation = Generation::default();
        let mut deadline = tokio::time::Instant::now() + PROGRESS_TIMEOUT;
        while let Some(msg) = timeout_at(deadline, reader.next())
            .await
            .context("JPEG model response timed out")?
        {
            let msg = msg?;
            if msg.is_close() {
                break;
            }
            if !msg.is_text() && !msg.is_binary() {
                continue;
            }
            let event: Value = serde_json::from_slice(&msg.into_data())?;
            match event["type"].as_str() {
                Some("response.created") => {
                    ensure!(after.get().is_none(), "unsolicited JPEG response");
                    generation.start(&event["response"])?;
                }
                Some("response.output_text.delta") => {
                    let delta = generation.delta(&event)?;
                    if delta.is_empty() {
                        continue;
                    }
                    reply.feed(turn, delta).await?;
                }
                Some("response.done") => {
                    generation.check(&event["response"]["id"])?;
                    generation.id = None;
                    responding.set(false);
                    let last = usage(&event["response"]);
                    billed.add(last);
                    ensure!(
                        after.get().is_none() && event["response"]["status"] == "completed",
                        "invalid or interrupted JPEG response"
                    );
                    reply.finish(turn).await?;
                    if let Some(done) = reply.outcome()? {
                        return Ok(done);
                    }
                    // The last input already includes one frame. Replacing
                    // that frame costs no extra context. Never use the sum
                    // of all billed inputs as a context size.
                    let (number, previous, _) = next.get();
                    let mut tokens = if last.input_tokens > 0 {
                        last.input_tokens.saturating_add(last.output_tokens)
                    } else {
                        previous.saturating_add((generation.bytes as u64).div_ceil(4) + 8)
                    };
                    if let Some(result) = reply.feedback() {
                        tokens = tokens.saturating_add(estimate(&result) + 8);
                        pending_result.set(Some(result));
                    }
                    next.set((number + 1, tokens, *billed));
                    reply = Reply::default();
                    after.set(Some(Instant::now()));
                }
                Some("error") => bail!("JPEG provider rejected the realtime event"),
                _ => continue,
            }
            deadline = tokio::time::Instant::now() + PROGRESS_TIMEOUT;
        }
        bail!("JPEG WebSocket closed before completion")
    };
    tokio::select! {
        r=images::produce(operator,tx)=>r,
        r=upload=>r,
        r=consume=>r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio_tungstenite::tungstenite::protocol::Role;

    #[tokio::test]
    async fn cancelled_upload_cannot_be_flushed_by_a_stop_report() -> Result<()> {
        // Saturate the actual WebSocket writer mid-frame. The peer reads
        // only after cancellation, when a reused sink would resume sending.
        let (stream, mut peer) = tokio::io::duplex(128);
        let socket = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
        let mut link = Connection::new(socket, StopToken::default());
        link.responding.set(true);
        {
            let mut upload = Box::pin(send(&mut link.writer, json!({"image":"x".repeat(65536)})));
            assert!(futures_util::poll!(&mut upload).is_pending());
        }
        let mut prefix = [0; 128];
        peer.read_exact(&mut prefix).await?;
        let mut billed = Usage::default();
        let mut report = Box::pin(link.report("Stopped.", &mut billed));
        assert!(matches!(
            futures_util::poll!(&mut report),
            std::task::Poll::Ready(Err(_))
        ));
        drop(report);
        drop(link);
        let mut extra = Vec::new();
        peer.read_to_end(&mut extra).await?;
        assert!(extra.is_empty(), "cancelled frame resumed");
        Ok(())
    }

    #[test]
    fn stale_deltas_cannot_reach_the_next_action_parser() -> Result<()> {
        let mut active = Generation::default();
        let old = json!({"response_id":"old","delta":"{\"type\":\"click\"}\n"});
        assert!(active.delta(&old).is_err());
        active.start(&json!({"id":"new"}))?;
        assert!(active.start(&json!({"id":"old"})).is_err());
        assert!(active.delta(&old).is_err());
        assert!(active.check(&json!("old")).is_err());
        assert_eq!(
            active.delta(&json!({"response_id":"new","delta":"ok"}))?,
            "ok"
        );
        Ok(())
    }
}
