//! A lost picture can leave the decoder without a reference even after
//! packet retransmission. Observe negotiated Picture Loss Indications in
//! the RTC driver, which consumes incoming RTCP before track delivery.
use rtc::{
    interceptor::{Interceptor, Packet, Registry, Slot, StreamInfo, TaggedPacket},
    peer_connection::configuration::media_engine::MIME_TYPE_H264,
    rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
    sansio::Protocol,
    shared::error::Error,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

// The driver and the capture thread share two independent flags, never
// pixels or a queue of requests. Several loss reports can describe one
// damaged picture. One new IDR satisfies all of them.
#[derive(Default)]
pub(super) struct Refresh {
    negotiated: AtomicBool,
    pending: AtomicBool,
}

impl Refresh {
    pub(super) fn register(self: &Arc<Self>, registry: Registry) -> Registry {
        // Read the feedback before the NACK responder, preserving the
        // entire compound packet for retransmission and receiver reports.
        registry.with(
            Slot::Custom(usize::from(Slot::NackResponder) - 1),
            Feedback {
                refresh: self.clone(),
                ..Default::default()
            },
        )
    }

    pub(super) fn negotiated(&self) -> bool {
        self.negotiated.load(Ordering::Relaxed)
    }

    pub(super) fn request(&self) {
        self.pending.store(true, Ordering::Relaxed);
    }

    pub(super) fn take(&self) -> bool {
        self.pending.swap(false, Ordering::Relaxed)
    }
}

#[derive(Default)]
struct Feedback {
    refresh: Arc<Refresh>,
    screen: Option<u32>,
    incoming: VecDeque<TaggedPacket>,
    outgoing: VecDeque<TaggedPacket>,
}

impl Interceptor for Feedback {
    fn bind_local_stream(&mut self, info: &StreamInfo) {
        if info.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264) {
            let enabled = info.rtcp_feedback.iter().any(|f| {
                f.typ.eq_ignore_ascii_case("nack") && f.parameter.eq_ignore_ascii_case("pli")
            });
            self.screen = enabled.then_some(info.ssrc);
            self.refresh.negotiated.store(enabled, Ordering::Relaxed);
        }
    }

    fn unbind_local_stream(&mut self, info: &StreamInfo) {
        if self.screen == Some(info.ssrc) {
            self.screen = None;
            self.refresh.negotiated.store(false, Ordering::Relaxed);
            self.refresh.pending.store(false, Ordering::Relaxed);
        }
    }

    fn bind_remote_stream(&mut self, _: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _: &StreamInfo) {}
}

// RTC drains each direction after a batch. Forward media and control in
// their original order without cloning a packet or changing its metadata.
impl Protocol<TaggedPacket, TaggedPacket, ()> for Feedback {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = Error;
    type Time = Instant;

    fn handle_read(&mut self, msg: TaggedPacket) -> Result<(), Error> {
        if let Some(screen) = self.screen
            && let Packet::Rtcp(reports) = &msg.message.packet
            && reports.iter().any(|report| {
                report
                    .as_any()
                    .downcast_ref::<PictureLossIndication>()
                    .is_some_and(|pli| pli.media_ssrc == screen)
            })
        {
            self.refresh.request();
        }
        self.incoming.push_back(msg);
        Ok(())
    }

    fn poll_read(&mut self) -> Option<TaggedPacket> {
        self.incoming.pop_front()
    }

    fn handle_write(&mut self, msg: TaggedPacket) -> Result<(), Error> {
        self.outgoing.push_back(msg);
        Ok(())
    }

    fn poll_write(&mut self) -> Option<TaggedPacket> {
        self.outgoing.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::video::Video;
    use rtc::interceptor::RTCPFeedback;
    use std::time::Duration;

    fn request(feedback: &mut Feedback, media_ssrc: u32) {
        let packet = TaggedPacket {
            now: Instant::now(),
            transport: Default::default(),
            message: Packet::Rtcp(vec![Box::new(PictureLossIndication {
                sender_ssrc: 4,
                media_ssrc,
            })])
            .into(),
        };
        let payload = packet.message.packet.clone();
        feedback.handle_read(packet).unwrap();
        assert_eq!(feedback.poll_read().unwrap().message.packet, payload);
        assert!(feedback.poll_read().is_none());
    }

    // An IDR slice (NAL unit type 5) can restart the decoder. A P-frame
    // or a skipped picture must not count as satisfying a loss report.
    fn idr(video: &mut Video, ms: u64) -> bool {
        let bytes = video
            .encode(&[128; 64 * 64 * 4], Duration::from_millis(ms))
            .unwrap();
        assert!(!bytes.is_empty());
        openh264::nal_units(&bytes).any(|unit| unit[3] & 31 == 5)
    }

    #[test]
    fn only_a_negotiated_screen_can_request_a_refresh() {
        let mut feedback = Feedback::default();
        let mut stream = StreamInfo {
            mime_type: MIME_TYPE_H264.into(),
            ssrc: 7,
            ..Default::default()
        };
        feedback.bind_local_stream(&stream);
        request(&mut feedback, 7);
        assert!(!feedback.refresh.negotiated() && !feedback.refresh.take());
        let mut video = Video::new([64, 64], feedback.refresh.clone()).unwrap();
        for index in 0..=15 {
            assert_eq!(idr(&mut video, index * 1000 / 15), index % 15 == 0);
        }
        stream.rtcp_feedback.push(RTCPFeedback {
            typ: "nack".into(),
            parameter: "pli".into(),
        });
        feedback.bind_local_stream(&stream);
        assert!(feedback.refresh.negotiated());
        request(&mut feedback, 8);
        assert!(!feedback.refresh.take());
        request(&mut feedback, 7);
        request(&mut feedback, 7);
        assert!(feedback.refresh.take());
        assert!(!feedback.refresh.take());
        feedback.unbind_local_stream(&stream);
        request(&mut feedback, 7);
        assert!(!feedback.refresh.negotiated() && !feedback.refresh.take());
    }

    #[test]
    fn refresh_is_prompt_then_rate_limited_with_a_periodic_backup() {
        let refresh = Arc::new(Refresh::default());
        refresh.negotiated.store(true, Ordering::Relaxed);
        let mut video = Video::new([64, 64], refresh.clone()).unwrap();
        assert!(idr(&mut video, 0));
        refresh.request();
        assert!(idr(&mut video, 100));
        for ms in (200..1100).step_by(100) {
            refresh.request();
            assert!(!idr(&mut video, ms));
        }
        assert!(idr(&mut video, 1100));
        for ms in (1200..5100).step_by(100) {
            assert!(!idr(&mut video, ms));
        }
        assert!(idr(&mut video, 5100));
    }
}
