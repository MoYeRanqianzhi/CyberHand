//! One socket per manual take. The capture thread never waits for a
//! network write and the editor holds only the most recent hypothesis.
//! A lost packet invalidates this stream. The complete in-memory take
//! remains available for an explicit retry.
use super::MAX_RESPONSE;
use crate::{
    audio::{PACKET, Packet},
    runtime::runtime,
    voice::{self, Socket},
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use serde::Deserialize;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use zeroize::Zeroizing;

const BLOCK: usize = 2 * PACKET;
const TIMEOUT: Duration = Duration::from_secs(60);
type Frame = (usize, Packet);
type Writer = SplitSink<Socket, Message>;

pub struct Online {
    url: String,
    key_env: String,
}

pub struct Live {
    partial: watch::Receiver<String>,
    end: oneshot::Sender<End>,
    result: oneshot::Receiver<Result<String>>,
    // Keep the endpoint identity, never the credential. A long pause
    // must not cause buffered speech to follow a new model selection.
    original: Online,
}

#[derive(Debug)]
struct IdleExpired;

impl std::fmt::Display for IdleExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recording paused past streaming idle limit")
    }
}

struct End {
    // The capture worker has already stopped when this count is
    // available. Check both internal gaps and a lost final packet.
    complete: usize,
    tail: Vec<u8>,
}

enum Source<'a> {
    Microphone(mpsc::Receiver<Frame>, oneshot::Receiver<End>, Duration),
    Recording(&'a [u8]),
}

impl Online {
    pub(super) fn new(url: &str, key_env: &str) -> Self {
        Self {
            url: url.into(),
            key_env: key_env.into(),
        }
    }

    pub fn start(&self) -> Result<(mpsc::Sender<Frame>, Live)> {
        self.start_with_idle(TIMEOUT)
    }

    fn start_with_idle(&self, idle: Duration) -> Result<(mpsc::Sender<Frame>, Live)> {
        let (tx, rx) = mpsc::channel(64);
        let (end, finish) = oneshot::channel();
        let (progress, partial) = watch::channel(String::new());
        let (mut reply, result) = oneshot::channel();
        let service = Self::new(&self.url, &self.key_env);
        std::thread::Builder::new()
            .name("streaming-asr".into())
            .spawn(move || {
                let answer = runtime().and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            biased;
                            _ = reply.closed() => bail!("recording cancelled"),
                            answer = service.run(Source::Microphone(rx, finish, idle), Some(&progress)) => answer,
                        }
                    })
                });
                if answer.is_err() {
                    progress.send_replace(String::new());
                }
                let _ = reply.send(answer);
            })?;
        Ok((
            tx,
            Live {
                partial,
                end,
                result,
                original: Self::new(&self.url, &self.key_env),
            },
        ))
    }

    pub(super) async fn recorded(&self, pcm: &[u8]) -> Result<String> {
        timeout(TIMEOUT, self.run(Source::Recording(pcm), None)).await?
    }

    async fn run(
        &self,
        source: Source<'_>,
        partial: Option<&watch::Sender<String>>,
    ) -> Result<String> {
        let key = Zeroizing::new(
            std::env::var(&self.key_env).context("missing transcription credential")?,
        );
        ensure!(!key.trim().is_empty(), "empty transcription credential");
        let socket = timeout(
            Duration::from_secs(5),
            voice::socket(&self.url, Some(&key), MAX_RESPONSE),
        )
        .await??;
        let (mut writer, mut reader) = socket.split();
        let ended = AtomicBool::new(false);
        let send = async {
            let start = serde_json::json!({"type":"start","format":"pcm_s16le","sample_rate":16000,"channels":1});
            write(&mut writer, Message::Text(start.to_string().into())).await?;
            match source {
                Source::Recording(pcm) => {
                    for frame in pcm.chunks(BLOCK) {
                        write(&mut writer, Message::Binary(frame.to_vec().into())).await?;
                    }
                }
                Source::Microphone(mut packets, mut end, idle) => {
                    let mut next = 0;
                    let end = loop {
                        tokio::select! {
                            biased;
                            done = &mut end => break done?,
                            frame = timeout(idle, packets.recv()) => {
                                send_frame(&mut writer, &mut next, frame.context(IdleExpired)?.context("capture ended")?).await?;
                            }
                        }
                    };
                    while let Ok(frame) = packets.try_recv() {
                        send_frame(&mut writer, &mut next, frame).await?;
                    }
                    ensure!(end.complete == next, "incomplete audio stream");
                    if !end.tail.is_empty() {
                        write(&mut writer, Message::Binary(end.tail.into())).await?;
                    }
                }
            }
            ended.store(true, Ordering::Release);
            write(&mut writer, Message::Text(r#"{"type":"end"}"#.into())).await
        };
        let receive = async {
            #[derive(Deserialize)]
            #[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
            enum Response {
                Partial { text: String },
                Final { text: String },
            }
            loop {
                let message = reader
                    .next()
                    .await
                    .context("transcription connection closed")??;
                let text = match message {
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Text(t) => t,
                    _ => bail!("invalid transcription message"),
                };
                match serde_json::from_str(&text)
                    .map_err(|_| anyhow::anyhow!("invalid transcript"))?
                {
                    Response::Partial { text } => {
                        if let Some(tx) = partial {
                            tx.send_replace(text);
                        }
                    }
                    Response::Final { text } => {
                        ensure!(
                            ended.load(Ordering::Acquire),
                            "premature transcription result"
                        );
                        ensure!(!text.trim().is_empty(), "no speech recognized");
                        return Ok(text);
                    }
                }
            }
        };
        let ((), text) = tokio::try_join!(send, receive)?;
        Ok(text)
    }
}

async fn write(writer: &mut Writer, message: Message) -> Result<()> {
    timeout(Duration::from_secs(5), writer.send(message)).await??;
    Ok(())
}

async fn send_frame(writer: &mut Writer, next: &mut usize, (index, frame): Frame) -> Result<()> {
    ensure!(index == *next, "streaming audio gap");
    write(writer, voice::pcm_message(frame)).await?;
    *next += 1;
    Ok(())
}

impl Live {
    pub fn partial(&mut self) -> Option<String> {
        let value = self.partial.borrow_and_update();
        value.has_changed().then(|| value.clone())
    }

    pub(super) async fn finish(self, pcm: &[u8]) -> Result<String> {
        let complete = pcm.len() / BLOCK;
        let _ = self.end.send(End {
            complete,
            tail: pcm[complete * BLOCK..].to_vec(),
        });
        match timeout(TIMEOUT, self.result).await?? {
            // No end marker was sent on a local idle timeout. Replay once,
            // only when the user explicitly submits this complete take.
            // Never issue a second request on auth errors, malformed frames,
            // early finals, a cancelled editor or an uncertain final receipt.
            Err(e) if e.is::<IdleExpired>() => self.original.recorded(pcm).await,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{WebSocketStream, accept_async};

    async fn service() -> Result<(TcpListener, Online)> {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("ws://{}/voice", server.local_addr()?);
        // Cargo supplies a non-secret value to the test process. Never
        // load a user's configured provider key into a test server.
        Ok((server, Online::new(&url, "CARGO_PKG_NAME")))
    }

    async fn accept(server: &TcpListener) -> Result<WebSocketStream<TcpStream>> {
        let (socket, _) = timeout(Duration::from_secs(5), server.accept()).await??;
        let mut peer = accept_async(socket).await?;
        let start = peer.next().await.unwrap()?.into_text()?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&start)?,
            serde_json::json!({"type":"start","format":"pcm_s16le","sample_rate":16000,"channels":1})
        );
        Ok(peer)
    }

    #[tokio::test]
    async fn partial_revisions_and_tail_share_one_recording() -> Result<()> {
        let (server, online) = service().await?;
        let (samples, mut live) = online.start()?;
        let mut peer = accept(&server).await?;
        samples
            .send((0, Zeroizing::new([0x1234; PACKET])))
            .await
            .unwrap();
        assert_eq!(
            peer.next().await.unwrap()?.into_data(),
            [0x34_u8, 0x12].repeat(PACKET)
        );
        for text in ["this", "this is", "that was"] {
            let reply = serde_json::json!({"type":"partial","text":text});
            peer.send(Message::Text(reply.to_string().into())).await?;
            timeout(Duration::from_secs(3), live.partial.changed()).await??;
            assert_eq!(live.partial.borrow().as_str(), text);
        }
        let mut pcm = [0x34, 0x12].repeat(PACKET);
        pcm.extend([0xee, 0xff]);
        let reply = async {
            assert_eq!(
                peer.next().await.unwrap()?.into_data().as_ref(),
                &[0xee, 0xff]
            );
            assert_eq!(
                peer.next().await.unwrap()?.into_text()?.as_str(),
                r#"{"type":"end"}"#
            );
            peer.send(Message::Text(r#"{"type":"final","text":"Final."}"#.into()))
                .await?;
            anyhow::Ok(())
        };
        let (text, ()) = tokio::try_join!(live.finish(&pcm), reply)?;
        assert_eq!(text, "Final.");
        Ok(())
    }

    #[tokio::test]
    async fn a_long_pause_replays_the_whole_take_once_on_submit() -> Result<()> {
        let (server, online) = service().await?;
        let (_sender, live) = online.start_with_idle(Duration::from_millis(50))?;
        let mut peer = accept(&server).await?;
        // Wait for the peer to close rather than guessing when its timer
        // fired. No end marker means this interim stream cannot commit.
        assert!(!matches!(
            timeout(Duration::from_secs(3), peer.next()).await?,
            Some(Ok(Message::Binary(_) | Message::Text(_)))
        ));
        let pcm = vec![3; BLOCK + 2];
        let receive = async {
            let mut peer = accept(&server).await?;
            for frame in pcm.chunks(BLOCK) {
                assert_eq!(peer.next().await.unwrap()?.into_data().as_ref(), frame);
            }
            assert_eq!(
                peer.next().await.unwrap()?.into_text()?.as_str(),
                r#"{"type":"end"}"#
            );
            peer.send(Message::Text(
                r#"{"type":"final","text":"Recovered."}"#.into(),
            ))
            .await?;
            anyhow::Ok(())
        };
        let (text, ()) = tokio::try_join!(live.finish(&pcm), receive)?;
        assert_eq!(text, "Recovered.");
        Ok(())
    }

    #[tokio::test]
    async fn premature_final_gaps_and_cancellation_never_commit_partial_text() -> Result<()> {
        let (server, online) = service().await?;
        for case in ["early", "gap", "cancel"] {
            let (samples, mut live) = online.start()?;
            let mut peer = accept(&server).await?;
            match case {
                "early" => {
                    peer.send(Message::Text(r#"{"type":"final","text":"early"}"#.into()))
                        .await?;
                    assert!(
                        timeout(Duration::from_secs(3), &mut live.result)
                            .await??
                            .is_err()
                    );
                }
                "gap" => {
                    samples
                        .send((1, Zeroizing::new([28; PACKET])))
                        .await
                        .unwrap();
                    assert!(live.finish(&[0; BLOCK * 2]).await.is_err());
                }
                _ => drop(live),
            }
            assert!(!matches!(
                timeout(Duration::from_secs(3), peer.next()).await?,
                Some(Ok(Message::Binary(_) | Message::Text(_)))
            ));
        }
        Ok(())
    }
}
