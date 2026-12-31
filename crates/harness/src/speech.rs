//! Only a model's explicit speak payload enters synthesis. Keep playback
//! separate from the model thread and stop it on cancellation, microphone
//! use, or an early answer to the corresponding question.
use crate::{
    Activation, App,
    audio::{Narration, Speaker},
    controls::{Controls, LoadedModels, Speech},
    runtime::{Engine, runtime},
    tray::Event,
};
use anyhow::{Context, Result, anyhow};
use cyberhand::agent::interaction::{Answer, Card, Presentation, PresentationUpdate, Presented};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, oneshot};
use winit::event_loop::ActiveEventLoop;

type Reply = oneshot::Sender<Result<Answer>>;

pub struct Playback {
    pub id: u64,
    stop: Option<oneshot::Sender<()>>,
    cancelled: Arc<AtomicBool>,
    history: Option<mpsc::Sender<PresentationUpdate>>,
    // When a visible question owns the reply, finishing its narration must
    // neither answer it nor create a second prompt.
    // Whether a paired card was actually shown is known only after
    // window creation. Keep that fact until audio playback completes.
    pub receipt: Option<(Reply, bool)>,
    pub question: Option<(String, Reply)>,
    pub question_id: String,
    pub finished: bool,
}

impl Playback {
    // Send exactly once, before releasing the tool receipt. A partial
    // narration remains distinguishable from the complete original.
    fn archive(&mut self, complete: bool) {
        if let Some(history) = self.history.take() {
            let _ = history.try_send(PresentationUpdate::Finished(complete));
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(signal) = self.stop.take() {
            let _ = signal.send(());
        }
        self.archive(false);
    }
}

impl Engine {
    pub fn speak(
        &mut self,
        controls: &Controls,
        text: String,
        history: Option<mpsc::Sender<PresentationUpdate>>,
    ) -> Result<()> {
        let proxy = self.proxy.clone().context("missing event loop")?;
        let config = controls
            .speech()
            .cloned()
            .context("speech service unavailable")?;
        let loaded = controls.loaded.clone();
        let cancelled = Arc::<AtomicBool>::default();
        let flag = cancelled.clone();
        let (stop, rx) = oneshot::channel();
        self.sequence += 1;
        let id = self.sequence;
        // Register the snapshot before opening the device. Stopping a run
        // can cancel the tool while its window still owns the reply sender.
        // The journal writer can then stop playback and take the samples
        // immediately, without waiting for this event loop to run again.
        let audio = history.as_ref().map(|history| {
            let device = Narration::default();
            let saved = device.clone();
            let text = text.clone();
            let stop = cancelled.clone();
            let _ = history.try_send(PresentationUpdate::Recording(Box::new(move |complete| {
                if !complete {
                    stop.store(true, Ordering::Release);
                }
                let (rate, pcm) = saved.take();
                Presented {
                    text,
                    details: serde_json::json!({
                        "kind":"speak", "format":"pcm_s16le", "rate":rate, "complete":complete
                    }),
                    payload: pcm,
                }
            })));
            device
        });
        std::thread::Builder::new()
            .name("speech".into())
            .spawn(move || {
                let result = runtime().and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! {
                            biased;
                            _ = rx => Err(anyhow!("speech cancelled")),
                            result = synthesize(&config, &loaded, &text, flag, audio) => result,
                        }
                    })
                });
                let _ = proxy.send_event(Event::Spoken(id, result));
            })?;
        self.playback = Some(Playback {
            id,
            history,
            cancelled,
            stop: Some(stop),
            receipt: None,
            question: None,
            question_id: uuid::Uuid::new_v4().to_string(),
            finished: false,
        });
        Ok(())
    }
}

async fn synthesize(
    speech: &Speech,
    loaded: &LoadedModels,
    text: &str,
    cancelled: Arc<AtomicBool>,
    audio: Option<Narration>,
) -> Result<()> {
    let home = cyberhand_config::home()?;
    let config = cyberhand_config::Config::read(&home)?;
    let model = loaded.check(&config, &speech.model)?;
    let mut stream = cyberhand::model_api::Speech::start(
        model,
        model.key(&home)?.as_deref(),
        &speech.voice,
        text,
    )
    .await?;
    // Backpressure the reader at 320 ms of queued speech. The player
    // consumes 40 ms blocks independently of transport boundaries.
    let rate = stream.sample_rate();
    let packet_bytes = 2 * (rate as usize / 25);
    let (tx, rx) = mpsc::channel(8);
    let mut speaker = Speaker::new(rx, cancelled.clone(), rate);
    speaker.narration = audio;
    let play = tokio::task::spawn_blocking(move || speaker.play());
    let pump = async {
        let mut packet = Vec::with_capacity(packet_bytes);
        while let Some(bytes) = stream.next_pcm().await? {
            let mut input = bytes.as_slice();
            while !input.is_empty() {
                let count = input.len().min(packet_bytes - packet.len());
                packet.extend_from_slice(&input[..count]);
                input = &input[count..];
                if packet.len() == packet_bytes {
                    tx.send(std::mem::replace(
                        &mut packet,
                        Vec::with_capacity(packet_bytes),
                    ))
                    .await?;
                }
            }
        }
        if !packet.is_empty() {
            tx.send(packet).await?;
        }
        anyhow::Ok(())
    }
    .await;
    if pump.is_err() {
        cancelled.store(true, Ordering::Release);
    }
    drop(tx);
    play.await??;
    pump
}

impl App {
    /// Give a spoken question a visible reply surface without changing who
    /// may answer. An audio error alone is not a manual reply gesture.
    pub fn reveal_spoken_question(&mut self, events: &ActiveEventLoop) -> Result<()> {
        if let Some(((text, reply), id)) = self
            .engine
            .playback
            .as_mut()
            .and_then(|p| p.question.take().map(|item| (item, p.question_id.clone())))
        {
            self.present_with_id(
                events,
                Presentation {
                    card: Some(Card {
                        text,
                        ..Default::default()
                    }),
                    speech: None,
                    wait_for_reply: true,
                    reply,
                    // Revealing a spoken question is another view of the
                    // same message, not a second show from the model.
                    history: None,
                },
                // An IPC caller may already hold the ID of the spoken
                // question. Mounting it cannot invalidate that receipt.
                Some(id),
            )?;
        }
        Ok(())
    }

    /// Explicit editor activation reserves the pending answer for the
    /// user. The main draft is never used as the answer to a question.
    pub fn wake_editor(&mut self, events: &ActiveEventLoop, shortcut: bool) -> Result<()> {
        self.cancel_spoken_turn();
        self.reveal_spoken_question(events)?;
        if let Some(view) = &mut self.delivery
            && view.waiting()
        {
            view.manual_reply();
            return self.focus_delivery(events);
        }
        self.reveal(
            events,
            if shortcut {
                Activation::Shortcut
            } else {
                Activation::Focus
            },
        )
    }

    pub fn spoken(&mut self, events: &ActiveEventLoop, id: u64, result: Result<()>) {
        let Some(job) = self.engine.playback.as_mut().filter(|job| job.id == id) else {
            return;
        };
        let failed = result.is_err();
        job.archive(!failed);
        if let Some((reply, shown)) = job.receipt.take() {
            // Avoid forwarding an HTTP error body, local device details or
            // provider configuration to an unrelated main model.
            let _ = reply.send(match result {
                Ok(()) => Ok(Answer::Delivered),
                Err(_) if shown => Ok(Answer::ShownWithoutSpeech),
                Err(_) => Err(anyhow!(
                    "Speech playback failed. Use show if the message is still needed."
                )),
            });
        }
        if job.question.is_some() {
            job.finished = true;
            if failed || !self.controls.available {
                // If the user cannot hear a question or has no way to
                // reopen the app, expose the same reply in a text window.
                let _ = self.wake_editor(events, false);
            }
            return;
        }
        self.engine.playback = None;
    }
}
