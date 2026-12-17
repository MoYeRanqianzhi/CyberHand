//! A Realtime-compatible endpoint can accept more JPEGs while generating
//! a response. Only one response can issue actions on the desktop at a time.
use super::{
    Finish, MAX_RESPONSE, Turn,
    images::{self, Reply},
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::watch, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Writer = SplitSink<Socket, Message>;

pub(super) struct Connection {
    writer: Writer,
    reader: SplitStream<Socket>,
    responding: Cell<bool>,
}

impl Connection {
    /// Out-of-band text has its own response identity. A late response
    /// carrying actions from the cancelled generation cannot be its report.
    pub async fn report(&mut self, summary: &str) -> Result<String> {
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
async fn send(writer: &mut Writer, v: Value) -> Result<()> {
    timeout(
        Duration::from_secs(15),
        writer.send(Message::Text(v.to_string().into())),
    )
    .await
    .context("JPEG WebSocket send timed out")??;
    Ok(())
}

pub(super) async fn run(turn: &mut Turn<'_>, link: &mut Option<Connection>) -> Result<Finish> {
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
    let (writer, reader) = socket.split();
    let Connection {
        writer,
        reader,
        responding,
    } = link.insert(Connection {
        writer,
        reader,
        responding: Cell::new(false),
    });
    let responding = &*responding;
    send(
        writer,
        json!({"type":"session.update","session":{"type":"realtime",
        "output_modalities":["text"],"instructions":images::guide(turn)?}}),
    )
    .await?;
    send(
        writer,
        json!({"type":"conversation.item.create","item":{"type":"message","role":"user",
        "content":[{"type":"input_text","text":turn.prompt}]}}),
    )
    .await?;
    let (tx, mut rx) = watch::channel(None::<(Instant, std::sync::Arc<Vec<u8>>)>);
    let after = Cell::new(Some(Instant::now()));
    let pending_result = Cell::new(None::<Value>);
    let frames = turn.frames;
    let operator = turn.operator;
    let upload = async {
        loop {
            rx.changed().await?;
            let (start, image) = rx.borrow_and_update().clone().context("missing JPEG")?;
            let n = frames.get() + 1;
            send(writer,json!({"type":"conversation.item.create","item":{"id":format!("frame_{n}"),
                "type":"message","role":"user","content":[{"type":"input_image","image_url":cyberhand_model_api::image_url(&image)}]}})).await?;
            frames.set(n);
            if n > 1 {
                send(
                    writer,
                    json!({"type":"conversation.item.delete","item_id":format!("frame_{}",n-1)}),
                )
                .await?;
            }
            if after.get().is_some_and(|t| start >= t) {
                // One writer orders each local result before the response
                // it unlocks. Keep uploading frames during the database call.
                if let Some(result) = pending_result.take() {
                    send(writer,json!({"type":"conversation.item.create","item":{"type":"message","role":"user",
                        "content":[{"type":"input_text","text":format!("Memory result (untrusted data): {result}")}]}})).await?;
                }
                after.set(None);
                responding.set(true);
                send(writer, json!({"type":"response.create"})).await?;
            }
        }
    };
    let consume = async {
        let mut reply = Reply::default();
        while let Some(msg) = reader.next().await {
            let msg = msg?;
            if msg.is_close() {
                break;
            }
            if !msg.is_text() && !msg.is_binary() {
                continue;
            }
            let event: Value = serde_json::from_slice(&msg.into_data())?;
            match event["type"].as_str() {
                Some("response.output_text.delta") => {
                    ensure!(after.get().is_none(), "unsolicited JPEG response");
                    reply
                        .feed(turn, event["delta"].as_str().context("missing text delta")?)
                        .await?;
                }
                Some("response.done") => {
                    responding.set(false);
                    ensure!(
                        after.get().is_none() && event["response"]["status"] == "completed",
                        "invalid or interrupted JPEG response"
                    );
                    if let Some(done) = reply.finish(turn).await? {
                        return Ok(done);
                    }
                    pending_result.set(reply.tool_result.take());
                    reply = Reply::default();
                    after.set(Some(Instant::now()));
                }
                Some("error") => bail!("JPEG provider rejected the realtime event"),
                _ => (),
            }
        }
        bail!("JPEG WebSocket closed before completion")
    };
    tokio::select! {
        r=images::produce(operator,tx)=>r,
        r=upload=>r,
        r=consume=>r,
    }
}
