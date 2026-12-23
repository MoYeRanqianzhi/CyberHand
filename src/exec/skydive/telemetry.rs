//! Timing stays on the same ordered channel as the commands it describes.
//! The local clock measures elapsed time. Only capture-to-ready compares
//! against the sender's wall clock, and a clock skew is never actionable.
use super::{RTCDataChannel, send};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    sync::{Arc, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn ms(end: Instant, start: Instant) -> u64 {
    end.saturating_duration_since(start).as_millis() as u64
}

/// Both WebRTC Unix milliseconds and the NTP epoch appear in capture
/// timestamps. Retain the original value in reports. Treat absent, future
/// and unrelated epochs as unavailable rather than a zero-latency sample.
fn age(now: u64, capture: u64) -> Option<u64> {
    let unix = if capture >= 2_208_988_800_000 {
        capture - 2_208_988_800_000
    } else {
        capture
    };
    now.checked_sub(unix).filter(|n| *n <= 86_400_000)
}

pub(in crate::exec) struct Telemetry {
    enabled: bool,
    offered: Instant,
    opened: Arc<OnceLock<Instant>>,
    ready: Instant,
    records: Vec<Value>,
    frames: u64,
    last: Value,
}

impl Telemetry {
    pub(super) fn new(dc: &RTCDataChannel, enabled: bool) -> Self {
        let opened = Arc::new(OnceLock::new());
        if enabled {
            let channel = opened.clone();
            dc.on_open(Box::new(move || {
                let _ = channel.set(Instant::now());
                Box::pin(async {})
            }));
        }
        let offered = Instant::now();
        Self {
            enabled,
            offered,
            opened,
            ready: offered,
            records: Vec::new(),
            frames: 0,
            last: Value::Null,
        }
    }

    fn record(&mut self, kind: &str, data: Value) {
        self.records
            .push(json!({"type":kind,"observed_at_ntp_ms":wall_ms(),"data":data}));
    }

    pub(super) fn startup(&mut self, created: Instant) {
        if self.enabled {
            let open = self.opened.get().copied().unwrap_or(created).min(created);
            self.record(
                "startup",
                json!({
                    "offer_to_data_channel_open_ms":ms(open,self.offered),
                    "data_channel_open_to_session_created_ms":ms(created,open)
                }),
            );
        }
    }

    pub(super) fn review(&mut self, id: &str, start: Instant, end: Instant) {
        if self.enabled {
            self.record(
                "guardian_wait",
                json!({"check_id":id,"client_wait_ms":ms(end,start)}),
            );
        }
    }

    pub(super) fn ready(&mut self, at: Instant) {
        self.ready = at;
    }

    pub(in crate::exec) fn command(&mut self, id: &str, wire: &Value, start: Instant) {
        if !self.enabled {
            return;
        }
        let end = Instant::now();
        let mut data = json!({
            "command_id":id,"ready_to_start_ms":ms(start,self.ready),"execution_ms":ms(end,start)
        });
        if let Some(capture) = wire["input_video_capture_ntp_ms"].as_u64() {
            data["input_video_capture_ntp_ms"] = json!(capture);
            if let Some(delta) = age(wall_ms().saturating_sub(ms(end, self.ready)), capture) {
                data["capture_to_ready_ms"] = json!(delta);
            }
        }
        self.record("command", data);
    }

    // Frame token totals describe a frame. They need not be incremental
    // billing data. Keep only the latest numeric readings and the count,
    // ignoring arbitrary text, the peer's metrics object and media.
    pub(super) fn frame(&mut self, event: &Value) {
        self.frames = self.frames.saturating_add(1);
        self.last = json!({"reports":self.frames});
        for key in ["input_tokens", "output_tokens"] {
            if let Some(value) = event["frame_token_totals"][key].as_u64() {
                self.last[key] = json!(value);
            }
        }
        if let Some(capture) = event["input_video_capture_ntp_ms"].as_u64()
            && let Some(delta) = age(wall_ms(), capture)
        {
            self.last["capture_age_ms"] = json!(delta);
        }
    }

    pub(super) fn summary(&self) -> Option<&Value> {
        (self.frames != 0).then_some(&self.last)
    }

    pub(super) async fn flush(&mut self, dc: &RTCDataChannel) -> Result<()> {
        // A command ID can take 256 bytes, each of which may expand to
        // six JSON bytes. Even the worst batch fits a single SCTP write.
        for records in self.records.chunks(24) {
            send(dc, json!({"type":"telemetry.report","records":records})).await?;
        }
        self.records.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_age_handles_both_epochs_and_rejects_clock_skew() {
        let now = 1_700_000_000_000;
        assert_eq!(age(now, now - 99), Some(99));
        assert_eq!(age(now, now + 2_208_988_800_000 - 99), Some(99));
        assert_eq!(age(now, now + 1), None);
        assert_eq!(age(now, 1), None);
    }
}
