//! One device pair per call. The WebSocket never waits for the renderer.
//! A generation owns a separate queue and cancellation flag, so even an
//! already completed response can be cut off before the last audible sample.
use super::{PACKET, Packet, RATE, Speaker, Stream};
use anyhow::{Context, Result, ensure};
use cyberhand::agent::duplex::Device;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::Poll,
};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Connecting,
    Buffering,
    Listening,
    Speaking,
    Thinking,
    Playing,
}

impl State {
    pub fn label(self, screen: bool, chinese: bool) -> &'static str {
        match (self, screen, chinese) {
            (Self::Connecting, true, true) => "正在连接麦克风和主屏共享   Esc 退出",
            (Self::Connecting, true, false) => "Connecting mic and screen   Esc to end",
            (Self::Connecting, false, true) => "正在连接全双工语音   Esc 退出",
            (Self::Connecting, false, false) => "Connecting voice call   Esc to end",
            (Self::Buffering, true, true) => "正在恢复通话   暂存麦克风和主屏   Esc 退出",
            (Self::Buffering, true, false) => {
                "Restoring call   Buffering mic and screen   Esc to end"
            }
            (Self::Buffering, false, true) => "正在恢复通话   暂存麦克风   Esc 退出",
            (Self::Buffering, false, false) => "Restoring call   Buffering microphone   Esc to end",
            (Self::Listening, true, true) => "麦克风和主屏共享中   请说话   Esc 退出",
            (Self::Listening, true, false) => "Mic and screen live   Listening   Esc to end",
            (Self::Listening, false, true) => "麦克风已开启   请说话   Esc 退出",
            (Self::Listening, false, false) => "Mic live   Listening   Esc to end",
            (Self::Speaking, true, true) => "正在听你说话和看主屏   Esc 退出",
            (Self::Speaking, true, false) => "Hearing you and seeing screen   Esc to end",
            (Self::Speaking, false, true) => "正在听你说话   Esc 退出",
            (Self::Speaking, false, false) => "Hearing you   Esc to end",
            (Self::Thinking, true, true) => "麦克风和主屏共享中   思考中   Esc 退出",
            (Self::Thinking, true, false) => "Mic and screen live   Thinking   Esc to end",
            (Self::Thinking, false, true) => "麦克风已开启   思考中   Esc 退出",
            (Self::Thinking, false, false) => "Mic live   Thinking   Esc to end",
            (Self::Playing, true, true) => "麦克风和主屏共享中   可插话   Esc 退出",
            (Self::Playing, true, false) => "Mic and screen live   Interrupt anytime   Esc to end",
            (Self::Playing, false, true) => "麦克风已开启   可随时插话   Esc 退出",
            (Self::Playing, false, false) => "Mic live   Interrupt anytime   Esc to end",
        }
    }
}

// Retain a rolling lead for delayed VAD starts. Once speech begins,
// keep the whole interval, with the same limit as a manual recording.
// Packet boundaries need not coincide with either VAD timestamp.
#[derive(Default)]
struct Samples {
    packets: VecDeque<Packet>,
    total: u64,
    start: Option<u64>,
    committed: u64,
    // Device coordinates never reset. Each new socket starts VAD at zero
    // and can include samples captured before its handshake completed.
    origin: u64,
    hold: Option<u64>,
    replayed_until: Option<u64>,
}

impl Samples {
    fn first(&self) -> u64 {
        self.total - self.packets.len() as u64 * PACKET as u64
    }

    fn push(&mut self, packet: Packet) -> Result<[u8; 1280]> {
        let mut bytes = [0; 1280];
        for (dst, sample) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(packet.iter()) {
            *dst = sample.to_le_bytes();
        }
        self.total += PACKET as u64;
        self.packets.push_back(packet);
        // A long buffered prefix can be sent faster than real time. Keep
        // its beginning until the peer has had a full VAD lead to react.
        if self
            .replayed_until
            .is_some_and(|end| self.total > end + 4 * RATE as u64)
        {
            self.replayed_until = None;
        }
        let keep = self
            .hold
            .or(self.start)
            .or_else(|| self.replayed_until.map(|_| self.origin.max(self.committed)))
            .unwrap_or(self.total.saturating_sub(4 * RATE as u64));
        while self.first() + PACKET as u64 <= keep {
            self.packets.pop_front();
        }
        ensure!(
            self.packets.len() <= 604 * RATE / PACKET,
            "speech interval too long"
        );
        Ok(bytes)
    }

    fn begin(&mut self, ms: u64) -> Result<()> {
        let start = ms
            .checked_mul(16)
            .and_then(|n| self.origin.checked_add(n))
            .context("invalid VAD start")?;
        ensure!(
            self.start.is_none() && (self.first()..=self.total).contains(&start),
            "VAD start outside retained microphone samples"
        );
        // Clamp only a validated VAD lead. A stale timestamp outside
        // the retained window must never select an unrelated interval.
        self.start = Some(start.max(self.committed));
        Ok(())
    }

    fn buffer(&mut self) {
        // If speech_started has not arrived yet, the rolling lead may
        // already contain the next word. Never resubmit a committed prefix.
        let from = self
            .start
            .take()
            .or_else(|| self.replayed_until.map(|_| self.origin))
            .unwrap_or_else(|| self.first());
        self.hold.get_or_insert(from.max(self.committed));
    }

    fn resume(&mut self) -> Vec<u8> {
        self.origin = self.hold.take().expect("buffered microphone");
        self.replayed_until = Some(self.total);
        let mut bytes = Vec::with_capacity((self.total - self.origin) as usize * 2);
        self.copy(self.origin, self.total, &mut bytes);
        bytes
    }

    fn cut(&mut self, ms: u64) -> Result<Vec<u8>> {
        let start = self.start.take().context("missing VAD start")?;
        let end = ms
            .checked_mul(16)
            .and_then(|n| self.origin.checked_add(n))
            .context("invalid VAD end")?;
        ensure!(
            end > start && end <= self.total && end - start <= super::LIMIT as u64,
            "invalid VAD end"
        );
        let bytes = (end - start) as usize * 2;
        let mut wav = Vec::with_capacity(super::WAV_HEADER + bytes);
        super::write_wav_header(&mut wav, bytes);
        self.copy(start, end, &mut wav);
        self.committed = end;
        // The detector can split a buffered interval into several turns.
        // A commit retires only its own prefix. Keep the remaining samples
        // until detection catches up or the normal rolling lead expires.
        if self.replayed_until.is_some_and(|until| end >= until) {
            self.replayed_until = None;
        }
        Ok(wav)
    }

    fn copy(&self, start: u64, end: u64, out: &mut Vec<u8>) {
        let first = self.first();
        for (i, packet) in self.packets.iter().enumerate() {
            let offset = first + (i * PACKET) as u64;
            if offset >= end {
                break;
            }
            let from = start.saturating_sub(offset) as usize;
            let to = ((end - offset) as usize).min(PACKET);
            if from < to {
                for sample in &packet[from..to] {
                    out.extend_from_slice(&sample.to_le_bytes());
                }
            }
        }
    }
}

struct Playback {
    cancel: Arc<AtomicBool>,
    rendered: Arc<AtomicUsize>,
    pcm: zeroize::Zeroizing<Vec<u8>>,
    sender: Option<mpsc::Sender<Vec<u8>>>,
    worker: tokio::task::JoinHandle<Result<()>>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Playback {
    fn open() -> Self {
        // Generative speech often arrives several times faster than real
        // time. Cap queued PCM at 120 s. Never block the interruption reader.
        let (tx, rx) = mpsc::channel(120 * 25);
        let cancel = Arc::<AtomicBool>::default();
        let rendered = Arc::default();
        let speaker = Speaker {
            rendered: Some(Arc::clone(&rendered)),
            #[cfg(windows)]
            communications: true,
            ..Speaker::new(rx, cancel.clone(), 24_000)
        };
        Self {
            cancel,
            rendered,
            pcm: Default::default(),
            sender: Some(tx),
            worker: tokio::task::spawn_blocking(move || speaker.play()),
        }
    }

    fn interrupt(self) -> Option<Vec<u8>> {
        self.cancel.store(true, Ordering::Release);
        let frames = self
            .rendered
            .load(Ordering::Acquire)
            .min(self.pcm.len() / 2);
        if frames < 3 {
            return None;
        }
        // The output clock runs at 24 kHz but historical audio is 16 kHz.
        // Integrate each 1.5-sample interval in complete groups of three.
        // Truncate before conversion so no queued sample can influence the
        // final audible one, even if a response arrived far ahead of time.
        let mut wav = Vec::with_capacity(super::WAV_HEADER + (frames / 3) * 4);
        super::write_wav_header(&mut wav, (frames / 3) * 4);
        for [a, b, c, d, e, f] in self.pcm[..frames * 2].as_chunks::<6>().0 {
            let x = i32::from(i16::from_le_bytes([*a, *b]));
            let y = i32::from(i16::from_le_bytes([*c, *d]));
            let z = i32::from(i16::from_le_bytes([*e, *f]));
            for value in [2 * x + y, y + 2 * z] {
                wav.extend_from_slice(&((value / 3) as i16).to_le_bytes());
            }
        }
        Some(wav)
    }
}

pub struct Audio {
    device: Option<String>,
    microphone: Option<Stream>,
    samples: Samples,
    playback: Option<Playback>,
    notify: Box<dyn Fn(State) + Send>,
}

impl Audio {
    pub fn new(device: Option<String>, notify: impl Fn(State) + Send + 'static) -> Self {
        Self {
            device,
            microphone: None,
            samples: Samples::default(),
            playback: None,
            notify: Box::new(notify),
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        // Cancel output before waiting for any native capture callback.
        self.playback = None;
    }
}

impl Device for Audio {
    fn start(&mut self) -> Result<()> {
        self.microphone = Some(Stream::open(self.device.clone(), true)?);
        Ok(())
    }

    fn stop(&mut self) {
        self.playback = None;
        self.microphone = None;
        self.samples = Samples::default();
    }

    fn buffer(&mut self) {
        self.samples.buffer();
        (self.notify)(State::Buffering);
    }

    fn resume(&mut self) -> Vec<u8> {
        let pcm = self.samples.resume();
        (self.notify)(State::Listening);
        pcm
    }

    fn poll(&mut self, cx: &mut std::task::Context<'_>) -> Poll<Result<Option<[u8; 1280]>>> {
        if let Some(playback) = &mut self.playback
            && let Poll::Ready(result) = std::pin::Pin::new(&mut playback.worker).poll(cx)
        {
            result??;
            self.playback = None;
            (self.notify)(State::Listening);
            return Poll::Ready(Ok(None));
        }
        let stream = self.microphone.as_mut().context("microphone inactive")?;
        let packet =
            std::task::ready!(stream.packets.poll_recv(cx)).context("microphone disconnected")?;
        if stream.interval.stopped() {
            return Poll::Ready(Err(anyhow::anyhow!("microphone backlog exceeded")));
        }
        let bytes = self.samples.push(packet)?;
        if self.samples.total == PACKET as u64 && self.samples.hold.is_none() {
            (self.notify)(State::Listening);
        }
        Poll::Ready(Ok(Some(bytes)))
    }

    fn speaking(&mut self, start_ms: u64) -> Result<()> {
        self.samples.begin(start_ms)?;
        (self.notify)(State::Speaking);
        Ok(())
    }

    fn commit(&mut self, end_ms: u64) -> Result<Vec<u8>> {
        let wav = self.samples.cut(end_ms)?;
        (self.notify)(State::Thinking);
        Ok(wav)
    }

    fn play(&mut self, pcm: Vec<u8>) -> Result<()> {
        if self.playback.is_none() {
            self.playback = Some(Playback::open());
            (self.notify)(State::Playing);
        }
        let playback = self.playback.as_mut().unwrap();
        let tx = playback.sender.as_ref().context("late audio")?;
        for block in pcm.chunks(1920) {
            tx.try_send(block.to_vec())
                .ok()
                .context("speaker queue full")?;
        }
        // Retain just this generation until it drains. The transport
        // enforces the same ten-minute limit as microphone recordings.
        playback.pcm.extend_from_slice(&pcm);
        Ok(())
    }

    fn finish(&mut self) {
        if let Some(play) = &mut self.playback {
            play.sender = None;
        }
    }

    fn interrupt(&mut self) -> Option<Vec<u8>> {
        let heard = self.playback.take().and_then(Playback::interrupt);
        // A cancellation may precede the next speech start, or arrive
        // without one. Do not leave a stopped speaker marked as playing.
        (self.notify)(State::Listening);
        heard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires a microphone and a playback device"]
    async fn simultaneous_capture_and_interruptible_playback() -> Result<()> {
        let mut audio = Audio::new(None, |_| {});
        audio.start()?;
        let next = async |audio: &mut Audio| std::future::poll_fn(|cx| audio.poll(cx)).await;
        let _ = next(&mut audio).await?.unwrap();
        let start = std::time::Instant::now();
        audio.play(vec![0; 48000 * 8])?;
        audio.finish();
        for _ in 0..75 {
            assert!(next(&mut audio).await?.is_some());
        }
        let elapsed = start.elapsed().as_millis();
        eprintln!("48000 samples in {elapsed} ms");
        assert!((2800..=3200).contains(&elapsed));
        let cancel = audio.playback.as_ref().unwrap().cancel.clone();
        let played = audio.interrupt().context("missing playback progress")?;
        let samples = (played.len() - super::super::WAV_HEADER) / 2;
        eprintln!("interrupted after {samples} rendered samples at 16 kHz");
        assert!((32_000..=52_000).contains(&samples));
        assert!(cancel.load(Ordering::Acquire));
        audio.play(vec![0; 4800])?;
        audio.finish();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while next(&mut audio).await?.is_some() {}
            anyhow::Ok(())
        })
        .await??;
        audio.stop();
        Ok(())
    }
    #[test]
    fn vad_intervals_slice_exact_samples_after_long_idle_and_across_packets() -> Result<()> {
        let mut s = Samples::default();
        for _ in 0..(25 * 3600) {
            s.push(Packet::new([0; PACKET]))?;
        }
        assert_eq!(s.packets.len(), 100);
        let offset = 3600 * 1000;
        for i in 0..10 {
            let mut p = Packet::new([0; PACKET]);
            for (n, v) in p.iter_mut().enumerate() {
                *v = (i * PACKET + n) as i16;
            }
            s.push(p)?;
        }
        s.begin(offset + 15)?;
        assert_eq!(
            s.cut(offset + 171)?,
            super::super::wav(&(240..2736).collect::<Vec<_>>())
        );
        s.begin(offset + 160)?;
        assert_eq!(
            s.cut(offset + 245)?,
            super::super::wav(&(2736..3920).collect::<Vec<_>>())
        );
        assert!(s.begin(0).is_err());
        assert!(s.begin(u64::MAX).is_err());
        s.begin(offset + 301)?;
        assert!(s.cut(offset + 999).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn paused_speaker_has_a_hard_bound_and_interrupt_drops_all_queued_pcm() -> Result<()> {
        let (tx, mut rx) = mpsc::channel(2);
        let cancel = Arc::<AtomicBool>::default();
        let mut audio = Audio::new(None, |state| assert_eq!(state, State::Listening));
        audio.playback = Some(Playback {
            cancel: cancel.clone(),
            rendered: Arc::new(AtomicUsize::new(3)),
            pcm: Default::default(),
            sender: Some(tx),
            worker: tokio::spawn(async { Ok(()) }),
        });
        let mut pcm = vec![1; 3840];
        pcm[..6].copy_from_slice(&[3, 0, 6, 0, 9, 0]);
        audio.play(pcm)?;
        assert_eq!(
            audio.play(vec![2; 2]).unwrap_err().to_string(),
            "speaker queue full"
        );
        assert_eq!(audio.interrupt().unwrap(), super::super::wav(&[4, 8]));
        assert!(rx.is_closed() && cancel.load(Ordering::Acquire));
        // The worker must reject even data it had already received before
        // the cancellation, without waiting to drain those two blocks.
        let first = rx.recv().await.unwrap();
        assert_eq!(first.len(), 1920);
        tokio::task::spawn_blocking(move || Speaker::new(rx, cancel, 24_000).play()).await??;
        Ok(())
    }

    #[test]
    fn recovery_starts_after_the_last_commit_and_tracks_a_new_vad_origin() -> Result<()> {
        let mut s = Samples::default();
        for v in [1, 2] {
            s.push(Packet::new([v; PACKET]))?;
        }
        s.begin(0)?;
        s.cut(55)?;
        s.buffer();
        // A checkpoint may last longer than the normal four-second lead.
        for _ in 0..150 {
            s.push(Packet::new([3; PACKET]))?;
        }
        let pcm = s.resume();
        assert_eq!(pcm.len(), (25 + 6000) * 32);
        assert_eq!(&pcm[..25 * 32], [2, 0].repeat(25 * 16));
        assert_eq!(&pcm[25 * 32..], [3, 0].repeat(6000 * 16));
        s.push(Packet::new([4; PACKET]))?;
        s.begin(10)?;
        // Lose the connection again in mid-speech, before a commit.
        s.buffer();
        let again = s.resume();
        assert_eq!(again.len(), (15 + 6000 + 40) * 32);
        assert_eq!(&again[..15 * 32], [2, 0].repeat(15 * 16));
        s.begin(0)?;
        let wav = s.cut(6017)?;
        assert_eq!(&wav[44..], &again[..6017 * 32]);
        assert!(s.begin(u64::MAX).is_err());
        Ok(())
    }

    #[test]
    fn recovery_retains_later_vad_intervals_until_the_buffer_has_been_examined() -> Result<()> {
        let mut samples = Samples::default();
        samples.buffer();
        for n in 0..250 {
            samples.push(Packet::new([n; PACKET]))?;
        }
        let replay = samples.resume();
        samples.begin(40)?;
        assert_eq!(&samples.cut(800)?[44..], &replay[40 * 32..800 * 32]);
        // The second speech start is delayed past another device tick.
        // Its audio predates the normal four-second rolling window.
        samples.push(Packet::new([250; PACKET]))?;
        samples.begin(1500)?;
        assert_eq!(&samples.cut(2000)?[44..], &replay[1500 * 32..2000 * 32]);
        samples.push(Packet::new([251; PACKET]))?;
        samples.buffer();
        let tail = samples.resume();
        assert!(tail.starts_with(&replay[2000 * 32..]));
        assert_eq!(tail.len(), replay.len() - 2000 * 32 + 2 * 1280);
        for _ in 0..110 {
            samples.push(Packet::new([0; PACKET]))?;
        }
        assert_eq!(samples.packets.len(), 100);
        Ok(())
    }
}

#[cfg(test)]
mod loopback {
    use super::*;
    use cyberhand::agent::{
        duplex,
        interaction::{Event, Interaction},
    };
    use cyberhand_config::Config;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use std::{fs, time::Duration};
    use tokio::{
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

    // The peer advances both device clocks explicitly. It can leave a
    // completed answer queued, then start the next utterance before drain.
    struct Simulated {
        samples: Samples,
        signal: mpsc::UnboundedSender<&'static str>,
        ticks: mpsc::Receiver<Option<i16>>,
        playing: bool,
    }
    impl Device for Simulated {
        fn start(&mut self) -> Result<()> {
            self.signal.send("opened")?;
            Ok(())
        }
        fn stop(&mut self) {
            self.samples = Samples::default();
        }
        fn buffer(&mut self) {
            self.samples.buffer();
            self.signal.send("buffering").unwrap();
        }
        fn resume(&mut self) -> Vec<u8> {
            self.signal.send("resumed").unwrap();
            self.samples.resume()
        }
        fn poll(&mut self, cx: &mut std::task::Context<'_>) -> Poll<Result<Option<[u8; 1280]>>> {
            let tick = std::task::ready!(self.ticks.poll_recv(cx)).context("closed")?;
            if tick.is_none() {
                assert!(std::mem::take(&mut self.playing));
            }
            Poll::Ready(
                tick.map(|v| self.samples.push(Packet::new([v; PACKET])))
                    .transpose(),
            )
        }
        fn speaking(&mut self, start_ms: u64) -> Result<()> {
            self.samples.begin(start_ms)
        }
        fn commit(&mut self, end_ms: u64) -> Result<Vec<u8>> {
            self.samples.cut(end_ms)
        }
        fn play(&mut self, pcm: Vec<u8>) -> Result<()> {
            assert_eq!(pcm, [1, 2]);
            self.playing = true;
            self.signal.send("playing")?;
            Ok(())
        }
        fn finish(&mut self) {
            self.signal.send("draining").unwrap();
        }
        fn interrupt(&mut self) -> Option<Vec<u8>> {
            if std::mem::take(&mut self.playing) {
                self.signal.send("cancelled").unwrap();
                return Some(super::super::wav(&[21, 22, 23]));
            }
            None
        }
    }
    type Peer = WebSocketStream<TcpStream>;
    async fn send(ws: &mut Peer, v: Value) -> Result<()> {
        ws.send(Message::text(v.to_string())).await?;
        Ok(())
    }
    async fn read(ws: &mut Peer) -> Result<Value> {
        Ok(serde_json::from_str(
            ws.next().await.context("closed")??.to_text()?,
        )?)
    }

    async fn confirm_playback(ws: &mut Peer) -> Result<()> {
        let correction = read(ws).await?;
        assert_eq!(correction["type"], "conversation.item.create");
        assert_eq!(correction["item"]["content"][1]["audio"], "FQAWABcA");
        send(
            ws,
            json!({"type":"conversation.item.created","item":correction["item"]}),
        )
        .await
    }
    async fn utterance(ws: &mut Peer, id: &str, start: u64) -> Result<()> {
        send(
            ws,
            json!({"type":"input_audio_buffer.speech_started","item_id":id,"audio_start_ms":start}),
        )
        .await?;
        send(ws,json!({"type":"input_audio_buffer.speech_stopped","item_id":id,"audio_end_ms":start+40})).await?;
        send(
            ws,
            json!({"type":"input_audio_buffer.committed","item_id":id}),
        )
        .await?;
        if id == "b" {
            let old = read(ws).await?;
            assert_eq!(old["type"], "conversation.item.delete");
            assert_eq!(old["item_id"], "item-a");
            // The pending commit must not authorize a response before
            // the deletion is confirmed, even when both are in flight.
            send(
                ws,
                json!({"type":"conversation.item.deleted","item_id":"item-a"}),
            )
            .await?;
            confirm_playback(ws).await?;
        }
        Ok(())
    }
    async fn turn(ws: &mut Peer, id: &str, start: u64) -> Result<()> {
        utterance(ws, id, start).await?;
        assert_eq!(read(ws).await?["type"], "response.create");
        send(ws, json!({"type":"response.created","response":{"id":id}})).await
    }
    async fn speech(ws: &mut Peer, id: &str, transcript: &str, tokens: u64) -> Result<()> {
        send(
            ws,
            json!({"type":"response.audio.delta","response_id":id,"item_id":format!("item-{id}"),"delta":"AQI="}),
        )
        .await?;
        send(ws, json!({"type":"response.audio.done","response_id":id})).await?;
        send(ws,json!({"type":"response.done","response":{"id":id,"status":"completed",
            "usage":{"input_tokens":tokens},"output":[{"type":"message","role":"assistant","status":"completed",
            "content":[{"type":"audio","transcript":transcript}]}]}})).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn full_duplex_barge_in_foreground_tool_and_checkpoint() -> Result<()> {
        exercise(Scenario::Interrupt).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_corrects_bad_tools_and_attaches_errors_to_the_right_call() -> Result<()> {
        exercise(Scenario::ToolErrors).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_user_voice_precedes_detection_and_never_opens_a_task() -> Result<()> {
        exercise(Scenario::UserVoice).await?;
        exercise(Scenario::UserVoiceRestore).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_barge_in_during_a_spoken_preamble_revokes_the_tool() -> Result<()> {
        exercise(Scenario::Preamble).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for a foreground wait"]
    async fn duplex_barge_in_aborts_a_running_tool_before_the_next_action() -> Result<()> {
        exercise(Scenario::RunningTool).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_checks_budget_before_continuing_an_executed_tool() -> Result<()> {
        exercise(Scenario::ToolBudget).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_retries_a_rejected_reply_once_without_repeating_the_tool() -> Result<()> {
        exercise(Scenario::Overflow).await?;
        exercise(Scenario::RepeatedOverflow).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_barge_in_at_high_pressure_preserves_the_new_utterance() -> Result<()> {
        exercise(Scenario::BargeBudget).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_compacts_many_short_turns_even_at_low_reported_token_usage() -> Result<()> {
        exercise(Scenario::MediaBudget).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_speech_during_checkpoint_supersedes_the_planned_tool_reply() -> Result<()> {
        exercise(Scenario::Preempt).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_disconnect_during_playback_does_not_replay_the_request() -> Result<()> {
        exercise(Scenario::Disconnect).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session and the 30-second response timeout"]
    async fn duplex_stalled_reply_expires_despite_continued_microphone_input() -> Result<()> {
        exercise(Scenario::Stalled).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_recovery_respects_hangup_and_the_retry_limit() -> Result<()> {
        exercise(Scenario::StopBuffering).await?;
        exercise(Scenario::Exhausted).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_missing_deletion_ack_preserves_only_the_unsent_reply() -> Result<()> {
        exercise(Scenario::Unconfirmed).await?;
        exercise(Scenario::Rejected).await?;
        exercise(Scenario::WrongEcho).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_hangup_retains_the_played_prefix_without_a_closing_request() -> Result<()> {
        exercise(Scenario::Hangup).await
    }

    #[tokio::test]
    #[ignore = "captures the primary display for a local loopback peer"]
    async fn duplex_recovers_speech_and_screen_after_a_failed_handshake() -> Result<()> {
        exercise(Scenario::Screen).await
    }

    #[tokio::test]
    #[ignore = "requires a desktop session for the passive stop listener"]
    async fn duplex_microphone_backlog_stops_without_splicing_samples() -> Result<()> {
        exercise(Scenario::Backlog).await
    }

    #[derive(PartialEq)]
    enum Scenario {
        UserVoice,
        UserVoiceRestore,
        Interrupt,
        Preamble,
        RunningTool,
        ToolErrors,
        ToolBudget,
        Overflow,
        RepeatedOverflow,
        BargeBudget,
        MediaBudget,
        Preempt,
        Disconnect,
        Stalled,
        StopBuffering,
        Exhausted,
        Unconfirmed,
        Rejected,
        WrongEcho,
        Hangup,
        Screen,
        Backlog,
    }

    async fn exercise(scenario: Scenario) -> Result<()> {
        let with_sample = matches!(scenario, Scenario::UserVoice | Scenario::UserVoiceRestore);
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let models = json!({"providers":{"local":{"base_url":format!("ws://{}/test",server.local_addr()?),
            "api":"qwen-realtime","models":[{"id":"voice","type":"omni","tools":true,
            "input":["text","live_audio","live_video"],"output":["text","live_audio"],"context_window":65536}]}}});
        fs::write(home.path().join("models.json"), models.to_string())?;
        let mut config = Config::read(home.path())?;
        config.agent.model = "local/voice".into();
        let (control, ui) = Interaction::new(false, move |event| {
            let Event::Ready { accept, .. } = event else {
                panic!("unexpected UI event")
            };
            accept.send(Ok(())).unwrap();
            Ok(())
        });
        let ui = if scenario == Scenario::Screen {
            ui.with_live_screen()
        } else if with_sample {
            ui.with_user_voice(uuid::Uuid::new_v4(), super::super::wav(&[0; 3]))?
        } else {
            ui
        };
        let (signal, mut observed) = mpsc::unbounded_channel();
        let (tick, ticks) = mpsc::channel(96);
        if scenario == Scenario::Backlog {
            // Release a burst before the writer can run. The reader must
            // reject a full upload queue without waiting for network I/O.
            for _ in 0..96 {
                tick.try_send(Some(1))?;
            }
        }
        let device = Simulated {
            signal,
            ticks,
            samples: Samples::default(),
            playing: false,
        };
        // Leave an older exchange to summarize while retaining the
        // interrupted request and both recordings around the barge-in.
        let seeded = matches!(
            scenario,
            Scenario::BargeBudget
                | Scenario::ToolBudget
                | Scenario::Preempt
                | Scenario::Overflow
                | Scenario::RepeatedOverflow
        );
        let mut options = cyberhand::agent::Options::default();
        if seeded || scenario == Scenario::UserVoiceRestore {
            let mut log = cyberhand::session::Session::open(
                &home.path().join("agent"),
                None,
                false,
                String::new(),
                String::new(),
            )?;
            log.record("user", "Earlier question")?;
            if scenario == Scenario::UserVoiceRestore {
                // The transcript fits a text-only summary but crosses 75%
                // of the window when the example is added to the call.
                log.record("done", &"x".repeat(193_000))?;
            } else {
                log.record("done", "Earlier reply")?;
            }
            options.session = Some(log.id.clone());
        }
        let run = duplex::run(
            home.path().into(),
            config,
            options,
            ui,
            "Tina".into(),
            Box::new(device),
        );
        let barge = matches!(scenario, Scenario::BargeBudget | Scenario::MediaBudget);
        let earlier = if scenario == Scenario::MediaBudget {
            72
        } else {
            0
        };
        let serve = async {
            if scenario == Scenario::UserVoiceRestore {
                let mut summary = accept_async(server.accept().await?.0).await?;
                send(&mut summary, json!({"type":"session.created"})).await?;
                let setup = read(&mut summary).await?["session"].clone();
                assert_eq!(setup["modalities"], json!(["text"]));
                send(
                    &mut summary,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                loop {
                    let event = read(&mut summary).await?;
                    if event["type"] == "response.create" {
                        break;
                    }
                    assert_eq!(event["type"], "conversation.item.create");
                    assert!(!event.to_string().contains("This is the user's voice."));
                }
                send(
                    &mut summary,
                    json!({"type":"response.created","response":{"id":"sum"}}),
                )
                .await?;
                send(&mut summary, json!({"type":"response.done","response":{"id":"sum","status":"completed",
                "output":[{"type":"message","status":"completed","role":"assistant","content":[{"type":"text","text":"Earlier reply summarized."}]}]}})).await?;
            }
            let stream = server.accept().await?.0;
            stream.set_nodelay(true)?;
            let mut ws = accept_async(stream).await?;
            send(&mut ws, json!({"type":"session.created"})).await?;
            let mut s = read(&mut ws).await?["session"].clone();
            if with_sample {
                // No real utterance has occurred. Replay the example with
                // detection disabled, then arm the live microphone once.
                assert!(s["turn_detection"].is_null());
                send(&mut ws, json!({"type":"session.updated","session":s})).await?;
                let label = read(&mut ws).await?;
                assert_eq!(
                    label["item"]["content"][0]["text"],
                    "This is the user's voice."
                );
                assert_eq!(read(&mut ws).await?["audio"], "AAAAAAAA");
                assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.commit");
                if scenario == Scenario::UserVoiceRestore {
                    assert!(
                        read(&mut ws)
                            .await?
                            .to_string()
                            .contains("Earlier question")
                    );
                    assert!(
                        read(&mut ws)
                            .await?
                            .to_string()
                            .contains("Earlier reply summarized.")
                    );
                }
                assert!(
                    read(&mut ws)
                        .await?
                        .to_string()
                        .contains("Wait for new microphone input")
                );
                let enable = read(&mut ws).await?;
                assert_eq!(enable["type"], "session.update");
                s["turn_detection"] = enable["session"]["turn_detection"].clone();
                assert!(observed.try_recv().is_err());
            }
            if seeded {
                assert!(s["turn_detection"].is_null());
                send(&mut ws, json!({"type":"session.updated","session":s})).await?;
                let mut earlier = false;
                loop {
                    let event = read(&mut ws).await?;
                    if event["type"] == "session.update" {
                        s["turn_detection"] = event["session"]["turn_detection"].clone();
                        break;
                    }
                    assert_eq!(event["type"], "conversation.item.create");
                    earlier |= event.to_string().contains("Earlier reply");
                }
                assert!(earlier);
            }
            assert_eq!(s["turn_detection"]["type"], "server_vad");
            assert_eq!(s["turn_detection"]["create_response"], false);
            let direct = s["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["name"] == "computer_use")
                .unwrap();
            assert!(direct["parameters"]["properties"]["background"].is_null());
            assert!(
                !direct["parameters"]["properties"]["observe"]
                    .to_string()
                    .contains("screenshot")
            );
            send(&mut ws, json!({"type":"session.updated","session":s})).await?;
            assert_eq!(observed.recv().await, Some("opened"));
            if scenario == Scenario::Backlog {
                return Ok(());
            }
            tick.send(Some(1)).await?;
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
            if with_sample {
                control.stop();
                return Ok(());
            }
            if scenario == Scenario::ToolErrors {
                // A rejected suffix must not run the preceding write or
                // disconnect the tool channel. Correct both calls on the
                // same socket, then verify per-call attachment handling.
                let note = home.path().join("note.txt");
                let photo = home.path().join("photo.png");
                fs::write(&photo, b"private image")?;
                turn(&mut ws, "bad", 0).await?;
                let write = json!({"path":note,"content":"ok"});
                for (id, name, args, hint) in [
                    (
                        "bad",
                        "subagent",
                        json!({"action":"start","task":"x"}),
                        "listed tool",
                    ),
                    (
                        "bg",
                        "shell",
                        json!({"background":true,"command":"echo x"}),
                        "foreground",
                    ),
                    (
                        "shot",
                        "computer_use",
                        json!({"observe":"screenshot"}),
                        "snapshot",
                    ),
                ] {
                    if id != "bad" {
                        send(
                            &mut ws,
                            json!({"type":"response.created","response":{"id":id}}),
                        )
                        .await?;
                    }
                    send(&mut ws,json!({"type":"response.done","response":{"id":id,"status":"completed","output":[
                        {"type":"function_call","status":"completed","call_id":format!("first-{id}"),"name":"write","arguments":write.to_string()},
                        {"type":"function_call","status":"completed","call_id":format!("last-{id}"),"name":name,"arguments":args.to_string()}
                    ]}})).await?;
                    for slot in ["first", "last"] {
                        let item = read(&mut ws).await?["item"].clone();
                        assert_eq!(item["call_id"], format!("{slot}-{id}"));
                        let result: Value = serde_json::from_str(item["output"].as_str().unwrap())?;
                        let error = result["error"].as_str().unwrap();
                        assert!(
                            error.contains("calls[1]")
                                && error.contains(hint)
                                && error.contains("No tools ran")
                        );
                    }
                    assert!(!note.exists());
                    assert_eq!(read(&mut ws).await?["type"], "response.create");
                }
                send(
                    &mut ws,
                    json!({"type":"response.created","response":{"id":"ok"}}),
                )
                .await?;
                send(&mut ws,json!({"type":"response.done","response":{"id":"ok","status":"completed","output":[
                    {"type":"function_call","status":"completed","call_id":"media","name":"read","arguments":json!({"path":photo}).to_string()},
                    {"type":"function_call","status":"completed","call_id":"text","name":"write","arguments":write.to_string()}
                ]}})).await?;
                for id in ["media", "text"] {
                    let item = read(&mut ws).await?["item"].clone();
                    assert_eq!(item["call_id"], id);
                    let result: Value = serde_json::from_str(item["output"].as_str().unwrap())?;
                    if id == "media" {
                        assert_eq!(result["error"], "tool_media_unavailable");
                        assert!(result["message"].is_string());
                    } else {
                        assert_eq!(result["bytes"], 2);
                        assert!(result.get("error").is_none());
                    }
                }
                assert_eq!(read(&mut ws).await?["type"], "response.create");
                assert_eq!(fs::read_to_string(note)?, "ok");
                control.stop();
                return Ok(());
            }
            if matches!(scenario, Scenario::StopBuffering | Scenario::Exhausted) {
                ws.close(None).await?;
                assert_eq!(observed.recv().await, Some("buffering"));
                tick.send(Some(2)).await?;
                if scenario == Scenario::StopBuffering {
                    // A hangup while the recovery handshake is pending
                    // must also release the not-yet-uploaded microphone.
                    let mut pending = accept_async(server.accept().await?.0).await?;
                    control.stop();
                    assert!(matches!(
                        pending.next().await,
                        None | Some(Err(_)) | Some(Ok(Message::Close(_)))
                    ));
                } else {
                    for _ in 0..3 {
                        let mut failed = accept_async(server.accept().await?.0).await?;
                        failed.close(None).await?;
                    }
                }
                assert_eq!(observed.recv().await, None);
                assert!(
                    timeout(Duration::from_millis(100), server.accept())
                        .await
                        .is_err()
                );
                return Ok(());
            }
            if scenario == Scenario::Screen {
                let frame = read(&mut ws).await?;
                assert_eq!(frame["type"], "input_image_buffer.append");
                assert!(frame["image"].as_str().unwrap().starts_with("/9j/"));
                send(&mut ws,json!({"type":"input_audio_buffer.speech_started","item_id":"old","audio_start_ms":10})).await?;
                ws.close(None).await?;
                assert_eq!(observed.recv().await, Some("buffering"));
                tick.send(Some(2)).await?;
                // Lose the first recovery link before negotiation. Neither
                // the device clock nor the screen grant may reset.
                let mut failed = accept_async(server.accept().await?.0).await?;
                failed.close(None).await?;
                let mut fresh = accept_async(server.accept().await?.0).await?;
                send(&mut fresh, json!({"type":"session.created"})).await?;
                let mut setup = read(&mut fresh).await?["session"].clone();
                assert!(setup["turn_detection"].is_null());
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                let mut restored = false;
                loop {
                    let event = read(&mut fresh).await?;
                    match event["type"].as_str().unwrap() {
                        "session.update" => {
                            setup["turn_detection"] = event["session"]["turn_detection"].clone();
                            break;
                        }
                        "input_image_buffer.append" => restored |= event["image"] == frame["image"],
                        "input_audio_buffer.append"
                        | "input_audio_buffer.commit"
                        | "conversation.item.create" => (),
                        _ => panic!("unexpected screen recovery event"),
                    }
                }
                assert!(restored);
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                assert_eq!(observed.recv().await, Some("resumed"));
                let replay = read(&mut fresh).await?;
                let pcm = replay["audio"].as_str().unwrap();
                assert_eq!(pcm.len(), (70usize * 32).div_ceil(3) * 4);
                assert!(pcm.starts_with("AQABAAEA"));
                turn(&mut fresh, "recovered", 0).await?;
                speech(&mut fresh, "recovered", "resumed speech", 300).await?;
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                tick.send(None).await?;
                tick.send(Some(3)).await?;
                assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.append");
                control.stop();
                return Ok(());
            }
            // With low reported usage, the 73rd request, its interrupted
            // playback and the next question reach the audio turn limit.
            for n in 0..earlier {
                let id = format!("early-{n}");
                turn(&mut ws, &id, n * 40).await?;
                speech(&mut ws, &id, &format!("early reply {n}."), 42).await?;
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                tick.send(None).await?;
                tick.send(Some(1)).await?;
                assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
            }
            let offset = earlier * 40;
            if scenario == Scenario::Stalled {
                utterance(&mut ws, "silent", 0).await?;
                assert_eq!(read(&mut ws).await?["type"], "response.create");
                // Simulate a peer that still accepts microphone audio,
                // but never confirms or starts the requested generation.
                let start = tokio::time::Instant::now();
                let mut input = tokio::time::interval(Duration::from_secs(1));
                for _ in 0..30 {
                    input.tick().await;
                    tick.send(Some(2)).await?;
                    assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
                }
                assert_eq!(observed.recv().await, Some("buffering"));
                assert!(start.elapsed() >= Duration::from_secs(29));
                let mut fresh = accept_async(server.accept().await?.0).await?;
                send(&mut fresh, json!({"type":"session.created"})).await?;
                let mut settings = read(&mut fresh).await?["session"].clone();
                assert!(settings["turn_detection"].is_null());
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":settings}),
                )
                .await?;
                let mut interrupted = false;
                loop {
                    let event = read(&mut fresh).await?;
                    assert_ne!(event["type"], "response.create");
                    if event["type"] == "session.update" {
                        settings["turn_detection"] = event["session"]["turn_detection"].clone();
                        break;
                    }
                    interrupted |= event.to_string().contains("interrupted");
                }
                assert!(interrupted);
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":settings}),
                )
                .await?;
                assert_eq!(observed.recv().await, Some("resumed"));
                // The writer replays thirty 40 ms packets as one second
                // plus the remaining 200 ms, with no committed samples.
                for bytes in [32_000usize, 6400] {
                    let packet = read(&mut fresh).await?;
                    assert_eq!(packet["type"], "input_audio_buffer.append");
                    let encoded = packet["audio"].as_str().unwrap();
                    assert!(encoded.starts_with("AgACAAIA"));
                    assert_eq!(encoded.len(), bytes.div_ceil(3) * 4);
                }
                // The old response.create may have reached the server.
                // Only a new speech interval can authorize another reply.
                assert!(
                    timeout(Duration::from_millis(700), read(&mut fresh))
                        .await
                        .is_err()
                );
                turn(&mut fresh, "new", 0).await?;
                speech(&mut fresh, "new", "resumed", 55).await?;
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                tick.send(None).await?;
                tick.send(Some(3)).await?;
                assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.append");
                control.stop();
                return Ok(());
            }
            turn(&mut ws, "a", offset).await?;
            let overflow = matches!(scenario, Scenario::Overflow | Scenario::RepeatedOverflow);
            let tool = overflow || matches!(scenario, Scenario::ToolBudget | Scenario::Preempt);
            speech(
                &mut ws,
                "a",
                "unheard",
                if scenario == Scenario::BargeBudget {
                    55000
                } else {
                    42
                },
            )
            .await?;
            assert_eq!(observed.recv().await, Some("playing"));
            assert_eq!(observed.recv().await, Some("draining"));
            if scenario == Scenario::Hangup {
                control.stop();
                assert!(matches!(
                    ws.next().await,
                    None | Some(Err(_)) | Some(Ok(Message::Close(_)))
                ));
                return Ok(());
            }
            let unsent = matches!(
                scenario,
                Scenario::Unconfirmed | Scenario::Rejected | Scenario::WrongEcho
            );
            if scenario == Scenario::Disconnect || unsent {
                if unsent {
                    // The new utterance is already in the local journal,
                    // but the peer never confirms removal of the old reply.
                    tick.send(Some(2)).await?;
                    assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
                    utterance(&mut ws, "retry", 40).await?;
                    assert_eq!(read(&mut ws).await?["type"], "conversation.item.delete");
                    if scenario == Scenario::Rejected {
                        send(
                            &mut ws,
                            json!({"type":"error","error":{"code":"invalid_item"}}),
                        )
                        .await?;
                    } else if scenario == Scenario::WrongEcho {
                        send(
                            &mut ws,
                            json!({"type":"conversation.item.deleted","item_id":"item-a"}),
                        )
                        .await?;
                        let mut correction = read(&mut ws).await?["item"].take();
                        assert_eq!(correction["content"][1]["audio"], "FQAWABcA");
                        correction["content"][1]["audio"] = json!("AAAA");
                        send(
                            &mut ws,
                            json!({"type":"conversation.item.created","item":correction}),
                        )
                        .await?;
                    }
                    assert!(matches!(
                        ws.next().await,
                        None | Some(Err(_)) | Some(Ok(Message::Close(_)))
                    ));
                } else {
                    ws.close(None).await?;
                }
                assert_eq!(observed.recv().await, Some("cancelled"));
                assert_eq!(observed.recv().await, Some("buffering"));
                tick.send(Some(9)).await?;
                let mut fresh = accept_async(server.accept().await?.0).await?;
                send(&mut fresh, json!({"type":"session.created"})).await?;
                let mut restored = read(&mut fresh).await?["session"].clone();
                assert!(restored["turn_detection"].is_null());
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":restored}),
                )
                .await?;
                let mut history_audio = 0;
                loop {
                    let event = read(&mut fresh).await?;
                    assert!(!event.to_string().contains("unheard"));
                    match event["type"].as_str().unwrap() {
                        "session.update" => {
                            restored["turn_detection"] = event["session"]["turn_detection"].clone();
                            break;
                        }
                        "input_audio_buffer.commit" => history_audio += 1,
                        "conversation.item.create" | "input_audio_buffer.append" => (),
                        _ => panic!("unexpected history request"),
                    }
                }
                assert_eq!(history_audio, if unsent { 3 } else { 2 });
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":restored}),
                )
                .await?;
                assert_eq!(observed.recv().await, Some("resumed"));
                let replay = read(&mut fresh).await?;
                assert_eq!(replay["type"], "input_audio_buffer.append");
                assert!(replay["audio"].as_str().unwrap().starts_with("CQAJAAkA"));
                if unsent {
                    assert_eq!(read(&mut fresh).await?["type"], "response.create");
                    send(
                        &mut fresh,
                        json!({"type":"response.created","response":{"id":"late"}}),
                    )
                    .await?;
                    speech(&mut fresh, "late", "answered after recovery", 500).await?;
                    assert_eq!(observed.recv().await, Some("playing"));
                    assert_eq!(observed.recv().await, Some("draining"));
                    tick.send(None).await?;
                } else {
                    assert!(
                        timeout(Duration::from_millis(600), read(&mut fresh))
                            .await
                            .is_err()
                    );
                }
                tick.send(Some(10)).await?;
                assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.append");
                control.stop();
                return Ok(());
            }
            tick.send(Some(2)).await?;
            assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
            if barge {
                // No response may be requested on this socket. Compaction
                // closes it instead of applying a stale correction there.
                send(&mut ws,json!({"type":"input_audio_buffer.speech_started","item_id":"b","audio_start_ms":offset+40})).await?;
                let deletion = read(&mut ws).await?;
                assert_eq!(deletion["type"], "conversation.item.delete");
                send(
                    &mut ws,
                    json!({"type":"conversation.item.deleted","item_id":"item-a"}),
                )
                .await?;
                confirm_playback(&mut ws).await?;
                send(&mut ws,json!({"type":"input_audio_buffer.speech_stopped","item_id":"b","audio_end_ms":offset+80})).await?;
                send(
                    &mut ws,
                    json!({"type":"input_audio_buffer.committed","item_id":"b"}),
                )
                .await?;
            } else {
                turn(&mut ws, "b", 40).await?;
            }
            assert_eq!(observed.recv().await, Some("cancelled"));
            let preamble = matches!(scenario, Scenario::Interrupt | Scenario::Preamble);
            if !barge {
                let mut output = vec![];
                if preamble {
                    send(&mut ws,json!({"type":"response.audio.delta","response_id":"b","item_id":"item-b","delta":"AQI="})).await?;
                    send(
                        &mut ws,
                        json!({"type":"response.audio.done","response_id":"b"}),
                    )
                    .await?;
                    output.push(json!({"type":"message","role":"assistant","id":"item-b","status":"completed",
                        "content":[{"type":"audio","transcript":"I will write a note."}]}));
                }
                if scenario == Scenario::RunningTool {
                    output.push(json!({"type":"function_call","status":"completed","call_id":"hold","name":"computer_use",
                        "arguments":json!({"actions":[{"type":"wait","ms":3000}]}).to_string()}));
                }
                output.push(json!({"type":"function_call","status":"completed","call_id":"file","name":"write",
                    "arguments":json!({"path":"note.txt","content":"blue"}).to_string()}));
                send(&mut ws,json!({"type":"response.done","response":{"id":"b","status":"completed",
                    "usage":{"input_tokens":if tool && !overflow {65000} else {500},"output_tokens":256},"output":output}})).await?;
            }
            if preamble {
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                if scenario != Scenario::Preamble {
                    tick.send(None).await?;
                }
            }
            if matches!(scenario, Scenario::Preamble | Scenario::RunningTool) {
                if scenario == Scenario::RunningTool {
                    timeout(Duration::from_secs(2), async {
                        while !control.tasks().iter().any(|t| t.tool == "computer_use") {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await?;
                }
                tick.send(Some(3)).await?;
                assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
                send(&mut ws,json!({"type":"input_audio_buffer.speech_started","item_id":"cancel","audio_start_ms":80})).await?;
                if scenario == Scenario::Preamble {
                    assert_eq!(observed.recv().await, Some("cancelled"));
                }
                assert_eq!(observed.recv().await, Some("buffering"));
                assert!(control.tasks().is_empty());
                // Dropping the old socket retires its orphaned function
                // calls even when the provider already generated them.
                assert!(matches!(
                    ws.next().await,
                    None | Some(Err(_)) | Some(Ok(Message::Close(_)))
                ));
                let mut fresh = accept_async(server.accept().await?.0).await?;
                send(&mut fresh, json!({"type":"session.created"})).await?;
                let mut setup = read(&mut fresh).await?["session"].clone();
                assert!(setup["turn_detection"].is_null());
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                let mut uncertain = false;
                loop {
                    let e = read(&mut fresh).await?;
                    if e["type"] == "session.update" {
                        setup["turn_detection"] = e["session"]["turn_detection"].clone();
                        break;
                    }
                    let history = e.to_string();
                    assert!(!history.contains("note.txt") && !history.contains("I will write"));
                    assert_ne!(e["item"]["type"], "function_call");
                    uncertain |= history.contains("Incomplete exchange");
                }
                assert_eq!(uncertain, scenario == Scenario::RunningTool);
                send(
                    &mut fresh,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                assert_eq!(observed.recv().await, Some("resumed"));
                assert!(
                    read(&mut fresh).await?["audio"]
                        .as_str()
                        .unwrap()
                        .starts_with("AwADAAMA")
                );
                turn(&mut fresh, "new", 0).await?;
                speech(&mut fresh, "new", "cancel acknowledged", 55).await?;
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                tick.send(None).await?;
                tick.send(Some(4)).await?;
                assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.append");
                control.stop();
                return Ok(());
            }
            if overflow {
                let result = read(&mut ws).await?;
                assert_eq!(result["item"]["type"], "function_call_output");
                assert_eq!(result["item"]["call_id"], "file");
                assert_eq!(read(&mut ws).await?["type"], "response.create");
                send(
                    &mut ws,
                    json!({"type":"error","error":{"code":"context_length_exceeded"}}),
                )
                .await?;
            }
            if !tool && !barge {
                let result = read(&mut ws).await?;
                assert_eq!(result["item"]["type"], "function_call_output");
                assert_eq!(result["item"]["call_id"], "file");
                assert_eq!(read(&mut ws).await?["type"], "response.create");
                send(
                    &mut ws,
                    json!({"type":"response.created","response":{"id":"after"}}),
                )
                .await?;
                speech(&mut ws, "after", "heard", 60000).await?;
                assert_eq!(observed.recv().await, Some("playing"));
                assert_eq!(observed.recv().await, Some("draining"));
                // This prefix reached the old socket just before the speaker
                // drained. VAD has not acknowledged it yet.
                for _ in 0..8 {
                    tick.send(Some(3)).await?;
                    assert_eq!(read(&mut ws).await?["type"], "input_audio_buffer.append");
                }
                tick.send(None).await?;
            }
            assert_eq!(observed.recv().await, Some("buffering"));
            assert!(matches!(
                ws.next().await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
            tick.send(Some(4)).await?;
            if scenario == Scenario::Preempt {
                tick.send(Some(5)).await?;
            }

            // A small token window can require several summaries,
            // even though the peer billed only a few tokens per turn.
            let mut summarized = 0;
            let mut replies = 0;
            loop {
                let mut summary = accept_async(server.accept().await?.0).await?;
                send(&mut summary, json!({"type":"session.created"})).await?;
                let setup = read(&mut summary).await?["session"].clone();
                assert!(setup["turn_detection"].is_null() && setup["tools"].is_null());
                assert_eq!(setup["modalities"], json!(["text"]));
                send(
                    &mut summary,
                    json!({"type":"session.updated","session":setup}),
                )
                .await?;
                let before = summarized;
                let mut previous = false;
                loop {
                    let event = read(&mut summary).await?;
                    if event["type"] == "response.create" {
                        break;
                    }
                    if seeded {
                        assert_ne!(event["type"], "input_audio_buffer.append");
                    }
                    if event["type"] == "input_audio_buffer.commit" {
                        summarized += 1;
                    }
                    if let Some(text) = event["item"]["content"][0]["text"].as_str() {
                        previous |= text.contains("Saved the note.");
                        if text.contains("early reply ") {
                            assert!(text.contains(&format!("early reply {replies}.")));
                            replies += 1;
                        }
                    }
                    assert_ne!(event["type"], "input_image_buffer.append");
                }
                assert_eq!(previous, before != 0);
                send(
                    &mut summary,
                    json!({"type":"response.created","response":{"id":"sum"}}),
                )
                .await?;
                send(&mut summary,json!({"type":"response.done","response":{"id":"sum","status":"completed",
                "output":[{"type":"message","status":"completed","role":"assistant","content":[{"type":"text","text":"Saved the note."}]}]}})).await?;
                if summarized >= earlier {
                    break;
                }
                assert!(summarized > before);
            }
            if barge {
                assert_eq!(summarized, earlier);
                assert_eq!(replies, earlier);
            }
            let mut fresh = accept_async(server.accept().await?.0).await?;
            send(&mut fresh, json!({"type":"session.created"})).await?;
            let mut restored = read(&mut fresh).await?["session"].clone();
            assert!(restored["turn_detection"].is_null());
            send(
                &mut fresh,
                json!({"type":"session.updated","session":restored}),
            )
            .await?;
            let mut checkpoint = false;
            let mut evidence = false;
            let mut active = 0;
            let mut ended = false;
            loop {
                let event = read(&mut fresh).await?;
                if event["type"] == "session.update" {
                    restored["turn_detection"] = event["session"]["turn_detection"].clone();
                    break;
                }
                match event["type"].as_str().unwrap() {
                    "conversation.item.create" => {
                        evidence |= event.to_string().contains("note.txt");
                        if event.to_string().contains("END ASSISTANT PLAYBACK") {
                            assert_eq!(active, 2);
                            ended = true;
                        }
                    }
                    "input_audio_buffer.append" => {
                        if active == 0 {
                            assert!(event["audio"].as_str().unwrap().starts_with("AQABAAEA"));
                        } else if active == 1 {
                            assert_eq!(event["audio"], "FQAWABcA");
                        } else {
                            assert!(ended);
                            assert!(event["audio"].as_str().unwrap().starts_with("AgACAAIA"));
                        }
                    }
                    "input_audio_buffer.commit" => active += 1,
                    _ => panic!("unexpected resumed item"),
                }
                checkpoint |= event.to_string().contains("Saved the note.");
            }
            assert_eq!(evidence, tool);
            assert_eq!(active, if barge || tool { 3 } else { 0 });
            assert!(checkpoint);
            send(
                &mut fresh,
                json!({"type":"session.updated","session":restored}),
            )
            .await?;
            assert_eq!(observed.recv().await, Some("resumed"));
            let replay = read(&mut fresh).await?;
            assert_eq!(replay["type"], "input_audio_buffer.append");
            let pcm = replay["audio"].as_str().unwrap();
            if tool || barge {
                assert!(pcm.starts_with("BAAEAAQA"));
                if scenario == Scenario::Preempt {
                    // Two utterances were already captured at restore.
                    // Neither the tool nor the earlier utterance can
                    // launch a stale response while VAD catches up.
                    utterance(&mut fresh, "earlier", 0).await?;
                    assert!(
                        timeout(Duration::from_millis(70), read(&mut fresh))
                            .await
                            .is_err()
                    );
                    turn(&mut fresh, "new", 40).await?;
                    assert!(
                        timeout(Duration::from_millis(600), read(&mut fresh))
                            .await
                            .is_err()
                    );
                } else {
                    assert_eq!(read(&mut fresh).await?["type"], "response.create");
                    if scenario == Scenario::RepeatedOverflow {
                        send(
                            &mut fresh,
                            json!({"type":"error","error":{"code":"context_length_exceeded"}}),
                        )
                        .await?;
                        assert!(matches!(
                            fresh.next().await,
                            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
                        ));
                        return Ok(());
                    }
                    send(
                        &mut fresh,
                        json!({"type":"response.created","response":{"id":"new"}}),
                    )
                    .await?;
                }
            } else {
                assert_eq!(pcm.len(), 9 * 1280 / 3 * 4);
                assert!(pcm.starts_with("AwADAAMA") && pcm.ends_with("BAAEAAQA"));
                // A fresh VAD event must select precisely the replayed tail.
                turn(&mut fresh, "new", 320).await?;
            }
            speech(&mut fresh, "new", "continued", 500).await?;
            assert_eq!(observed.recv().await, Some("playing"));
            assert_eq!(observed.recv().await, Some("draining"));
            tick.send(None).await?;
            tick.send(Some(5)).await?;
            assert_eq!(read(&mut fresh).await?["type"], "input_audio_buffer.append");
            control.stop();
            anyhow::Ok(())
        };
        let seconds = if scenario == Scenario::Stalled {
            40
        } else {
            10
        };
        let (report, served) = timeout(Duration::from_secs(seconds), async {
            tokio::join!(Box::pin(run), serve)
        })
        .await?;
        served?;
        if scenario == Scenario::Exhausted {
            assert_eq!(
                report.unwrap_err().to_string(),
                "duplex reconnect limit reached"
            );
            return Ok(());
        }
        if scenario == Scenario::Backlog {
            assert_eq!(report.unwrap_err().to_string(), "duplex upload fell behind");
            return Ok(());
        }
        if scenario == Scenario::RepeatedOverflow {
            assert_eq!(
                report.unwrap_err().to_string(),
                "duplex context full after compaction"
            );
            return Ok(());
        }
        let report = report?;
        if scenario == Scenario::ToolErrors {
            assert_eq!(report["status"], "done");
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            assert_eq!(log.matches(r#""role":"rejected""#).count(), 3);
            assert_eq!(log.matches(r#""role":"intent""#).count(), 1);
            return Ok(());
        }
        if with_sample {
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            let restored = usize::from(scenario == Scenario::UserVoiceRestore);
            assert_eq!(log.matches("user_voice").count(), restored);
            assert_eq!(log.matches(r#""role":"user""#).count(), restored);
            return Ok(());
        }
        if matches!(scenario, Scenario::Stalled | Scenario::StopBuffering) {
            assert_eq!(report["status"], "done");
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            let stalled = scenario == Scenario::Stalled;
            assert_eq!(
                log.matches(r#""role":"user""#).count(),
                if stalled { 2 } else { 0 }
            );
            assert_eq!(
                log.matches(r#""role":"interrupted""#).count(),
                usize::from(stalled)
            );
            assert_eq!(log.contains("resumed"), stalled);
            return Ok(());
        }
        if matches!(scenario, Scenario::Preamble | Scenario::RunningTool) {
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            assert_eq!(
                log.matches(r#""playback":true"#).count(),
                if scenario == Scenario::Preamble { 2 } else { 1 }
            );
            assert_eq!(
                log.contains(r#""role":"intent""#),
                scenario == Scenario::RunningTool
            );
            assert!(log.contains("cancel acknowledged") && !log.contains("I will write"));
            assert_eq!(report["compactions"], 0);
            assert!(
                !home
                    .path()
                    .join(format!("agent/workspaces/{id}/note.txt"))
                    .exists()
            );
            return Ok(());
        }
        if matches!(
            scenario,
            Scenario::Disconnect
                | Scenario::Hangup
                | Scenario::Unconfirmed
                | Scenario::Rejected
                | Scenario::WrongEcho
        ) {
            assert_eq!(report["status"], "done");
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            assert_eq!(log.matches(r#""playback":true"#).count(), 1);
            assert_eq!(log.matches(r#""role":"interrupted""#).count(), 1);
            assert!(!log.contains("unheard"));
            assert_eq!(
                log.contains("answered after recovery"),
                matches!(
                    scenario,
                    Scenario::Unconfirmed | Scenario::Rejected | Scenario::WrongEcho
                )
            );
            return Ok(());
        }
        if scenario == Scenario::Screen {
            let id = report["session"].as_str().unwrap();
            let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
            assert_eq!(log.matches(r#""live_audio":true"#).count(), 1);
            assert!(log.contains("resumed speech") && !log.contains("/9j/"));
            return Ok(());
        }
        assert_eq!(report["compactions"], 1);
        let id = report["session"].as_str().unwrap();
        if !barge {
            assert_eq!(
                fs::read_to_string(home.path().join(format!("agent/workspaces/{id}/note.txt")))?,
                "blue"
            );
        }
        let log = fs::read_to_string(home.path().join(format!("agent/sessions/{id}.jsonl")))?;
        assert_eq!(
            log.matches(r#""role":"intent""#).count(),
            usize::from(!barge)
        );
        assert_eq!(
            log.matches(r#""live_audio":true"#).count(),
            earlier as usize
                + match scenario {
                    Scenario::Interrupt => 4,
                    Scenario::Preempt => 5,
                    _ => 3,
                }
        );
        assert!(log.contains("continued"));
        assert_eq!(
            log.contains("I will write a note."),
            scenario == Scenario::Interrupt
        );
        assert_eq!(log.matches(r#""playback":true"#).count(), 1);
        assert!(!log.contains("unheard") && log.contains("interrupted"));
        Ok(())
    }
}
