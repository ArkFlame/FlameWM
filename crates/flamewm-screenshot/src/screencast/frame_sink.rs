//! Frame seam (S2) between a frame producer and a future stream owner (S3, `PipeWire`).
//!
//! `record.rs` produces `Image` frames through `FrameSource`. `feed_one` adapts one of those
//! frames into a `FrameSink` without copying pixels: the sink receives a borrowed view. Delivery
//! is gated on the session: the frame is pulled only while the session is `Started`, owned by the
//! caller, and the screen is unlocked. No `PipeWire`, no native dependency; the production path
//! does not feed a sink yet.
#![cfg_attr(not(test), allow(dead_code))]

use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use crate::capture::Image;
use crate::record::FrameSource;

use super::session::{LockState, Refusal, SessionTable};

// The dmabuf seam types live in `flamewm-frame-source` so the compositor can implement them.
use flamewm_frame_source::DmabufFrame;
pub use flamewm_frame_source::{DmabufFrameSource, FrameFormat};

/// Picks the first format the producer lists (in its preference order) that the sink also
/// offers. Producers list dmabuf before shm, so a zero-copy path wins when both sides support it.
pub fn negotiate(producer: &[FrameFormat], sink: &[FrameFormat]) -> Option<FrameFormat> {
    producer
        .iter()
        .copied()
        .find(|format| sink.contains(format))
}

/// Frame rate used when the consumer leaves `framerate` unset (SPA sends 0 for "any").
pub const DEFAULT_FPS: u32 = 60;
/// Upper bound on the cap, so a hostile consumer cannot ask for an unbounded pull rate.
pub const MAX_FPS: u32 = 240;

/// The pull rate for a consumer that asked for `requested` fps on an output refreshing at
/// `output_refresh` Hz. `requested == 0` means no value was negotiated and falls back to
/// `DEFAULT_FPS`. `output_refresh == 0` means the refresh is unknown and caps nothing. The result
/// is never above the refresh, never above `MAX_FPS`, and never zero.
pub fn consumer_fps(requested: u32, output_refresh: u32) -> u32 {
    let wanted = match requested {
        0 => DEFAULT_FPS,
        n => n.min(MAX_FPS),
    };
    match output_refresh {
        0 => wanted,
        refresh => wanted.min(refresh),
    }
}

/// Decides, without any clock of its own, whether a producer should pull the next frame.
///
/// Two rules: a frame is pulled only when the screen has damage since the last pull (an idle
/// desktop costs no captures), and pulls are at least one consumer frame interval apart. The
/// caller supplies `now` as a monotonic offset, so the rule is testable without sleeping. A
/// stream owner calls `admit` from its damage notification, not from a timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePacer {
    min_interval: Duration,
    last_pull: Option<Duration>,
}

impl FramePacer {
    /// A pacer for a consumer asking for `fps` frames per second. 0 means unset and takes
    /// `DEFAULT_FPS`; anything above `MAX_FPS` is clamped.
    pub fn new(fps: u32) -> Self {
        Self::for_consumer(fps, 0)
    }

    /// A pacer for a consumer's negotiated `requested` rate, capped at `output_refresh` Hz
    /// (0 = unknown). See `consumer_fps` for the fallback and clamping rules.
    pub fn for_consumer(requested: u32, output_refresh: u32) -> Self {
        let fps = consumer_fps(requested, output_refresh);
        Self {
            min_interval: Duration::from_nanos(1_000_000_000 / u64::from(fps)),
            last_pull: None,
        }
    }

    /// Returns true when the frame at `now` should be pulled, and records it as pulled.
    /// `damaged` is false when nothing on screen changed since the last pull.
    pub fn admit(&mut self, now: Duration, damaged: bool) -> bool {
        if !damaged {
            return false;
        }
        let due = match self.last_pull.and_then(|last| now.checked_sub(last)) {
            // The clock did not move forward (or this is the first pull): admit and restart.
            None => true,
            Some(elapsed) => elapsed >= self.min_interval,
        };
        if due {
            self.last_pull = Some(now);
        }
        due
    }

    /// The minimum spacing between two admitted pulls.
    pub fn min_interval(&self) -> Duration {
        self.min_interval
    }
}

/// What the producer does with one frame request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullDecision {
    /// Capture one frame now.
    Pull,
    /// No `PipeWire` consumer is connected, so nothing would read the frame.
    SkipNoConsumer,
    /// The screen is undamaged, or the last pull is too recent for the consumer's rate.
    SkipPaced,
}

/// Decides whether `pump` captures a frame. A missing consumer is checked first and leaves the
/// pacer untouched, so a stream that nobody reads never advances its pull window. Only an
/// admitted pull is recorded by the pacer.
pub fn pull_decision(
    consumer_connected: bool,
    pacer: &mut FramePacer,
    now: Duration,
    damaged: bool,
) -> PullDecision {
    if !consumer_connected {
        return PullDecision::SkipNoConsumer;
    }
    if pacer.admit(now, damaged) {
        PullDecision::Pull
    } else {
        PullDecision::SkipPaced
    }
}

#[cfg(test)]
mod pull_decision_tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn no_consumer_skips_and_leaves_the_pacer_untouched() {
        let mut pacer = FramePacer::new(50);
        assert_eq!(
            pull_decision(false, &mut pacer, ms(0), true),
            PullDecision::SkipNoConsumer
        );
        // The window was not charged, so a consumer arriving now pulls at once.
        assert_eq!(
            pull_decision(true, &mut pacer, ms(1), true),
            PullDecision::Pull
        );
    }

    #[test]
    fn undamaged_screen_is_skipped_without_charging_the_window() {
        let mut pacer = FramePacer::new(50);
        assert_eq!(
            pull_decision(true, &mut pacer, ms(0), false),
            PullDecision::SkipPaced
        );
        assert_eq!(
            pull_decision(true, &mut pacer, ms(1), true),
            PullDecision::Pull
        );
    }

    #[test]
    fn damaged_pulls_are_spaced_by_the_consumer_interval() {
        let mut pacer = FramePacer::new(50); // 20 ms
        assert_eq!(
            pull_decision(true, &mut pacer, ms(100), true),
            PullDecision::Pull
        );
        assert_eq!(
            pull_decision(true, &mut pacer, ms(110), true),
            PullDecision::SkipPaced
        );
        assert_eq!(
            pull_decision(true, &mut pacer, ms(120), true),
            PullDecision::Pull
        );
    }
}

#[cfg(test)]
mod pacer_tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn first_damaged_frame_is_admitted() {
        let mut pacer = FramePacer::new(60);
        assert!(pacer.admit(ms(0), true));
    }

    #[test]
    fn undamaged_screen_pulls_nothing() {
        let mut pacer = FramePacer::new(60);
        assert!(!pacer.admit(ms(0), false));
        assert!(!pacer.admit(ms(1_000), false));
        // Nothing was recorded, so the first damaged frame still goes through at once.
        assert!(pacer.admit(ms(1_001), true));
    }

    #[test]
    fn pulls_are_spaced_by_the_consumer_interval() {
        let mut pacer = FramePacer::new(50); // 20 ms
        assert!(pacer.admit(ms(100), true));
        assert!(!pacer.admit(ms(110), true));
        assert!(!pacer.admit(ms(119), true));
        assert!(pacer.admit(ms(120), true));
    }

    #[test]
    fn a_skipped_damage_event_does_not_move_the_window() {
        let mut pacer = FramePacer::new(50);
        assert!(pacer.admit(ms(0), true));
        assert!(!pacer.admit(ms(10), false));
        assert!(!pacer.admit(ms(15), true));
        assert!(pacer.admit(ms(20), true));
    }

    #[test]
    fn unset_rate_takes_the_default_and_huge_rates_are_clamped() {
        assert_eq!(
            FramePacer::new(0).min_interval(),
            Duration::from_nanos(16_666_666)
        );
        assert_eq!(
            FramePacer::new(10_000).min_interval(),
            Duration::from_nanos(1_000_000_000 / u64::from(MAX_FPS))
        );
    }

    #[test]
    fn consumer_rate_is_capped_at_output_refresh() {
        assert_eq!(consumer_fps(30, 60), 30);
        assert_eq!(consumer_fps(120, 60), 60);
        // Nothing negotiated: the default 60, but never above a 30 Hz output.
        assert_eq!(consumer_fps(0, 0), 60);
        assert_eq!(consumer_fps(0, 30), 30);
        assert_eq!(consumer_fps(10_000, 0), MAX_FPS);
    }

    #[test]
    fn thirty_fps_consumer_is_paced_at_thirty() {
        let mut pacer = FramePacer::for_consumer(30, 60);
        assert_eq!(pacer.min_interval(), Duration::from_nanos(33_333_333));
        assert!(pacer.admit(ms(0), true));
        assert!(!pacer.admit(ms(16), true));
        assert!(pacer.admit(ms(34), true));
    }

    #[test]
    fn clock_stepping_backwards_restarts_the_window() {
        let mut pacer = FramePacer::new(60);
        assert!(pacer.admit(ms(5_000), true));
        assert!(pacer.admit(ms(100), true));
        assert!(!pacer.admit(ms(101), true));
    }
}

/// One frame, borrowed from the producer for the duration of `accept`.
#[derive(Clone, Copy, Debug)]
pub enum FrameRef<'a> {
    Shm {
        w: u32,
        h: u32,
        stride: u32,
        bytes: &'a [u8],
    },
    #[allow(dead_code)] // fd and stride are stored for the dmabuf import path; no reader yet
    Dmabuf {
        fd: BorrowedFd<'a>,
        width: u32,
        height: u32,
        modifier: u64,
        /// Bytes per row. Format-dependent, so it is not checked against `width * 4`.
        stride: u32,
    },
}

impl<'a> FrameRef<'a> {
    /// A checked RGBA8 view: the stride must cover one row and `bytes` must cover every row.
    pub fn shm(w: u32, h: u32, stride: u32, bytes: &'a [u8]) -> Result<Self, SinkError> {
        if w == 0 || h == 0 {
            return Err(SinkError::BadFrame("empty frame"));
        }
        let row = w
            .checked_mul(4)
            .ok_or(SinkError::BadFrame("width overflows"))?;
        if stride < row {
            return Err(SinkError::BadFrame("stride shorter than one row"));
        }
        let needed = usize::try_from(stride)
            .ok()
            .and_then(|s| s.checked_mul(usize::try_from(h).ok()?))
            .ok_or(SinkError::BadFrame("frame size overflows"))?;
        if bytes.len() < needed {
            return Err(SinkError::BadFrame("buffer shorter than stride * height"));
        }
        Ok(Self::Shm {
            w,
            h,
            stride,
            bytes,
        })
    }
}

/// Why a sink refused a frame or a format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkError {
    /// The sink offers no format the producer can supply.
    NoCommonFormat,
    /// The sink no longer accepts frames (stream stopped or session closed).
    Stopped,
    /// The frame's geometry is invalid.
    BadFrame(&'static str),
}

/// Receives frames. Implemented by the stream owner in S3; tests use a fake.
pub trait FrameSink {
    /// The formats this sink accepts, in its preference order. Borrowed so negotiation on every
    /// frame costs no allocation.
    fn format_offer(&self) -> &[FrameFormat];
    fn accept(&mut self, frame: FrameRef<'_>) -> Result<(), SinkError>;
}

/// Who may receive a frame right now: one session of one caller, checked against the table and
/// the lock state at the moment of delivery.
pub struct Delivery<'a> {
    pub table: &'a SessionTable,
    pub handle: &'a str,
    pub owner: &'a str,
    pub lock: &'a dyn LockState,
}

/// Why `feed_one` did not deliver a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum FeedError {
    /// The session no longer permits delivery (closed, foreign, not started, or locked). No frame
    /// was pulled from the source.
    Revoked(Refusal),
    Source(String),
    Sink(SinkError),
}

/// Pulls one frame from `source` and offers it to `sink` as RGBA8. The session is checked first,
/// then the format; the source is not touched unless both pass, so a revoked session or a format
/// mismatch never costs a capture.
pub fn feed_one<S: FrameSource + ?Sized>(
    source: &mut S,
    sink: &mut dyn FrameSink,
    delivery: &Delivery<'_>,
) -> Result<(), FeedError> {
    delivery
        .table
        .delivery_allowed(delivery.handle, delivery.owner, delivery.lock)
        .map_err(FeedError::Revoked)?;
    negotiate(&[FrameFormat::ShmRgba8], sink.format_offer())
        .ok_or(FeedError::Sink(SinkError::NoCommonFormat))?;
    let image: Image = source.next_frame().map_err(FeedError::Source)?;
    let outcome = offer_shm(&image, sink);
    // `FrameRef` borrows `image` only for the call above, so the buffer is free to go back now.
    source.recycle(image);
    outcome
}

/// Lends one captured RGBA8 frame to `sink` for the duration of `accept`.
fn offer_shm(image: &Image, sink: &mut dyn FrameSink) -> Result<(), FeedError> {
    let stride = image
        .width
        .checked_mul(4)
        .ok_or(FeedError::Sink(SinkError::BadFrame("width overflows")))?;
    let frame =
        FrameRef::shm(image.width, image.height, stride, &image.rgba).map_err(FeedError::Sink)?;
    sink.accept(frame).map_err(FeedError::Sink)
}

/// Releases one pulled dmabuf frame exactly once, even when `sink.accept` unwinds.
///
/// `feed_dmabuf` holds the frame here once `next_dmabuf` succeeds. The normal path calls
/// [`Self::release`]; a panic or early return skips that, and `Drop` ends the lease instead, so a
/// slot is never lost for the export ring's lifetime.
struct FrameLease<'a, S: DmabufFrameSource + ?Sized> {
    source: &'a mut S,
    frame: Option<DmabufFrame>,
}

impl<'a, S: DmabufFrameSource + ?Sized> FrameLease<'a, S> {
    fn new(source: &'a mut S, frame: DmabufFrame) -> Self {
        Self {
            source,
            frame: Some(frame),
        }
    }

    fn frame(&self) -> &DmabufFrame {
        self.frame
            .as_ref()
            .expect("frame is live until the lease is released")
    }

    /// Ends the lease now. A later drop finds nothing left to release.
    fn release(&mut self) {
        if let Some(frame) = self.frame.take() {
            self.source.release(frame);
        }
    }
}

impl<S: DmabufFrameSource + ?Sized> Drop for FrameLease<'_, S> {
    fn drop(&mut self) {
        self.release();
    }
}

/// Pulls one dmabuf frame from `source` and offers it to `sink` as a borrowed `FrameRef::Dmabuf`.
/// The session is checked first, then negotiation, and the source is not touched unless both
/// pass. Once `next_dmabuf` has succeeded the frame is always released, accepted or refused.
/// Only dmabuf negotiation is handled here; a common shm format is reported as `NoCommonFormat`.
pub fn feed_dmabuf<S: DmabufFrameSource + ?Sized>(
    source: &mut S,
    sink: &mut dyn FrameSink,
    delivery: &Delivery<'_>,
) -> Result<(), FeedError> {
    delivery
        .table
        .delivery_allowed(delivery.handle, delivery.owner, delivery.lock)
        .map_err(FeedError::Revoked)?;
    let format = negotiate(&source.export_formats(), sink.format_offer())
        .ok_or(FeedError::Sink(SinkError::NoCommonFormat))?;
    let FrameFormat::DmaBuf { modifier } = format else {
        return Err(FeedError::Sink(SinkError::NoCommonFormat));
    };
    let frame = source.next_dmabuf().map_err(FeedError::Source)?;
    let mut lease = FrameLease::new(source, frame);
    let outcome = {
        let frame = lease.frame();
        if frame.width == 0 || frame.height == 0 || frame.stride == 0 {
            Err(SinkError::BadFrame("empty dmabuf"))
        } else if frame.modifier != modifier {
            Err(SinkError::BadFrame("modifier differs from negotiated"))
        } else {
            sink.accept(FrameRef::Dmabuf {
                fd: frame.fd.as_fd(),
                width: frame.width,
                height: frame.height,
                modifier: frame.modifier,
                stride: frame.stride,
            })
        }
    };
    lease.release();
    outcome.map_err(FeedError::Sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screencast::session::{CaptureGate, CaptureRequest, GateDecision, SelectOpts};
    use flamewm_frame_source::DmabufFrame;
    use std::os::fd::{AsFd, OwnedFd};

    const OWNER: &str = ":1.20";
    const APP: &str = "org.example.App";

    struct Unlocked;
    impl LockState for Unlocked {
        fn locked(&self) -> bool {
            false
        }
    }

    struct Locked;
    impl LockState for Locked {
        fn locked(&self) -> bool {
            true
        }
    }

    struct Allow;
    impl CaptureGate for Allow {
        fn allow(&self, _req: &CaptureRequest) -> GateDecision {
            GateDecision::Allow
        }
    }

    /// A table with one `Started` session owned by `OWNER`.
    fn started() -> (SessionTable, String) {
        let mut table = SessionTable::default();
        let handle = table.create(OWNER, APP).unwrap();
        table
            .select(&handle, OWNER, SelectOpts::parse(None, None, None).unwrap())
            .unwrap();
        table.start(&handle, OWNER, &Allow).unwrap();
        (table, handle)
    }

    /// Produces frames of a fixed size and counts how often it was pulled.
    struct Synthetic {
        width: u32,
        height: u32,
        fill: u8,
        pulled: u32,
        fail: Option<&'static str>,
    }

    impl Synthetic {
        fn new(width: u32, height: u32, fill: u8) -> Self {
            Self {
                width,
                height,
                fill,
                pulled: 0,
                fail: None,
            }
        }
    }

    impl FrameSource for Synthetic {
        fn next_frame(&mut self) -> Result<Image, String> {
            self.pulled += 1;
            if let Some(error) = self.fail {
                return Err(error.into());
            }
            let len = self.width as usize * self.height as usize * 4;
            Ok(Image {
                width: self.width,
                height: self.height,
                rgba: vec![self.fill; len],
                captured_at: std::time::Instant::now(),
            })
        }
    }

    /// Records every frame it accepts; can be told to stop.
    struct Recorder {
        offer: Vec<FrameFormat>,
        stopped: bool,
        seen: Vec<(u32, u32, u32, Vec<u8>)>,
    }

    impl Recorder {
        fn offering(offer: Vec<FrameFormat>) -> Self {
            Self {
                offer,
                stopped: false,
                seen: Vec::new(),
            }
        }
    }

    impl FrameSink for Recorder {
        fn format_offer(&self) -> &[FrameFormat] {
            &self.offer
        }

        fn accept(&mut self, frame: FrameRef<'_>) -> Result<(), SinkError> {
            if self.stopped {
                return Err(SinkError::Stopped);
            }
            match frame {
                FrameRef::Shm {
                    w,
                    h,
                    stride,
                    bytes,
                    ..
                } => self.seen.push((w, h, stride, bytes.to_vec())),
                FrameRef::Dmabuf { .. } => return Err(SinkError::NoCommonFormat),
            }
            Ok(())
        }
    }

    #[test]
    fn rgba_frame_reaches_sink_unchanged() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0xAB);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        feed_one(&mut source, &mut sink, &delivery).unwrap();
        assert_eq!(source.pulled, 1);
        assert_eq!(sink.seen.len(), 1);
        let (w, h, stride, bytes) = &sink.seen[0];
        assert_eq!((*w, *h, *stride), (2, 2, 8));
        assert_eq!(bytes, &vec![0xAB; 16]);
    }

    #[test]
    fn no_common_format_refuses_before_pulling_a_frame() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::DmaBuf { modifier: 0 }]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Sink(SinkError::NoCommonFormat))
        );
        assert_eq!(source.pulled, 0);
        assert_eq!(sink.seen.len(), 0);
    }

    #[test]
    fn source_error_is_reported_not_swallowed() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        source.fail = Some("screencopy unavailable");
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Source("screencopy unavailable".into()))
        );
        assert_eq!(sink.seen.len(), 0);
    }

    #[test]
    fn stopped_sink_reports_stopped() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(1, 1, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        sink.stopped = true;
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Sink(SinkError::Stopped))
        );
    }

    #[test]
    fn locked_screen_delivers_nothing_and_pulls_nothing() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Locked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Revoked(Refusal::Locked))
        );
        assert_eq!(source.pulled, 0);
        assert_eq!(sink.seen.len(), 0);
    }

    #[test]
    fn closed_session_delivers_nothing() {
        let (mut table, handle) = started();
        table.close_all();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Revoked(Refusal::UnknownSession))
        );
        assert_eq!(source.pulled, 0);
    }

    #[test]
    fn foreign_caller_delivers_nothing() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: ":1.99",
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Revoked(Refusal::UnknownSession))
        );
        assert_eq!(source.pulled, 0);
    }

    #[test]
    fn unstarted_session_delivers_nothing() {
        let mut table = SessionTable::default();
        let handle = table.create(OWNER, APP).unwrap();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink, &delivery),
            Err(FeedError::Revoked(Refusal::WrongPhase))
        );
        assert_eq!(source.pulled, 0);
    }

    #[test]
    fn negotiation_prefers_the_producer_order_and_needs_a_match() {
        let dma = FrameFormat::DmaBuf { modifier: 7 };
        assert_eq!(
            negotiate(&[dma, FrameFormat::ShmRgba8], &[FrameFormat::ShmRgba8, dma]),
            Some(dma)
        );
        assert_eq!(
            negotiate(&[dma, FrameFormat::ShmRgba8], &[FrameFormat::ShmRgba8]),
            Some(FrameFormat::ShmRgba8)
        );
        assert_eq!(
            negotiate(
                &[FrameFormat::DmaBuf { modifier: 1 }],
                &[FrameFormat::DmaBuf { modifier: 2 }]
            ),
            None
        );
    }

    #[test]
    fn shm_view_rejects_short_or_zero_geometry() {
        assert!(FrameRef::shm(2, 2, 8, &[0; 16]).is_ok());
        assert_eq!(
            FrameRef::shm(2, 2, 8, &[0; 15]).unwrap_err(),
            SinkError::BadFrame("buffer shorter than stride * height")
        );
        assert_eq!(
            FrameRef::shm(2, 2, 7, &[0; 16]).unwrap_err(),
            SinkError::BadFrame("stride shorter than one row")
        );
        assert_eq!(
            FrameRef::shm(0, 2, 0, &[]).unwrap_err(),
            SinkError::BadFrame("empty frame")
        );
    }

    #[test]
    fn shm_view_rejects_overflowing_geometry() {
        assert_eq!(
            FrameRef::shm(u32::MAX, 1, u32::MAX, &[]).unwrap_err(),
            SinkError::BadFrame("width overflows")
        );
    }

    #[test]
    fn dmabuf_frame_is_borrowed_not_copied() {
        let file = std::fs::File::open("/dev/null").unwrap();
        let frame = FrameRef::Dmabuf {
            fd: file.as_fd(),
            width: 1,
            height: 1,
            modifier: 0,
            stride: 4,
        };
        let mut sink = Recorder::offering(vec![FrameFormat::DmaBuf { modifier: 0 }]);
        assert_eq!(sink.accept(frame), Err(SinkError::NoCommonFormat));
    }

    /// A dmabuf producer that counts pulls and releases. `frame_modifier` may differ from the
    /// offered one to exercise the mismatch path.
    struct FakeDmabuf {
        export: Vec<FrameFormat>,
        frame_modifier: u64,
        pulled: u32,
        released: u32,
    }

    impl FakeDmabuf {
        fn new(modifier: u64) -> Self {
            Self {
                export: vec![FrameFormat::DmaBuf { modifier }],
                frame_modifier: modifier,
                pulled: 0,
                released: 0,
            }
        }
    }

    impl DmabufFrameSource for FakeDmabuf {
        fn export_formats(&self) -> Vec<FrameFormat> {
            self.export.clone()
        }

        fn next_dmabuf(&mut self) -> Result<DmabufFrame, String> {
            self.pulled += 1;
            let file = std::fs::File::open("/dev/null").map_err(|e| e.to_string())?;
            Ok(DmabufFrame {
                fd: OwnedFd::from(file),
                width: 1920,
                height: 1080,
                stride: 7680,
                modifier: self.frame_modifier,
                lease: None,
            })
        }

        fn release(&mut self, _frame: DmabufFrame) {
            self.released += 1;
        }
    }

    /// Accepts dmabuf frames and records (width, height, modifier); refuses shm; can be stopped.
    struct DmabufSink {
        offer: Vec<FrameFormat>,
        accepted: Vec<(u32, u32, u64)>,
        stopped: bool,
    }

    impl FrameSink for DmabufSink {
        fn format_offer(&self) -> &[FrameFormat] {
            &self.offer
        }

        fn accept(&mut self, frame: FrameRef<'_>) -> Result<(), SinkError> {
            if self.stopped {
                return Err(SinkError::Stopped);
            }
            match frame {
                FrameRef::Dmabuf {
                    width,
                    height,
                    modifier,
                    ..
                } => {
                    self.accepted.push((width, height, modifier));
                    Ok(())
                }
                FrameRef::Shm { .. } => Err(SinkError::NoCommonFormat),
            }
        }
    }

    #[test]
    fn dmabuf_frame_is_delivered_borrowed_then_released() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = FakeDmabuf::new(5);
        let mut sink = DmabufSink {
            offer: vec![FrameFormat::DmaBuf { modifier: 5 }],
            accepted: Vec::new(),
            stopped: false,
        };
        assert_eq!(feed_dmabuf(&mut source, &mut sink, &delivery), Ok(()));
        assert_eq!(sink.accepted, vec![(1920, 1080, 5)]);
        assert_eq!((source.pulled, source.released), (1, 1));
    }

    #[test]
    fn revoked_or_locked_session_pulls_no_dmabuf() {
        let mut table = SessionTable::default();
        let handle = table.create(OWNER, APP).unwrap();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = FakeDmabuf::new(5);
        let mut sink = DmabufSink {
            offer: vec![FrameFormat::DmaBuf { modifier: 5 }],
            accepted: Vec::new(),
            stopped: false,
        };
        assert_eq!(
            feed_dmabuf(&mut source, &mut sink, &delivery),
            Err(FeedError::Revoked(Refusal::WrongPhase))
        );
        assert_eq!(source.pulled, 0);

        let (started_table, started_handle) = started();
        let locked = Delivery {
            table: &started_table,
            handle: &started_handle,
            owner: OWNER,
            lock: &Locked,
        };
        assert_eq!(
            feed_dmabuf(&mut source, &mut sink, &locked),
            Err(FeedError::Revoked(Refusal::Locked))
        );
        assert_eq!((source.pulled, source.released), (0, 0));
    }

    #[test]
    fn modifier_mismatch_is_refused_and_still_released() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = FakeDmabuf::new(5);
        source.frame_modifier = 6;
        let mut sink = DmabufSink {
            offer: vec![FrameFormat::DmaBuf { modifier: 5 }],
            accepted: Vec::new(),
            stopped: false,
        };
        assert_eq!(
            feed_dmabuf(&mut source, &mut sink, &delivery),
            Err(FeedError::Sink(SinkError::BadFrame(
                "modifier differs from negotiated"
            )))
        );
        assert_eq!(sink.accepted.len(), 0);
        assert_eq!(source.released, 1);
    }

    #[test]
    fn stopped_sink_refusal_still_releases_the_buffer() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = FakeDmabuf::new(5);
        let mut sink = DmabufSink {
            offer: vec![FrameFormat::DmaBuf { modifier: 5 }],
            accepted: Vec::new(),
            stopped: true,
        };
        assert_eq!(
            feed_dmabuf(&mut source, &mut sink, &delivery),
            Err(FeedError::Sink(SinkError::Stopped))
        );
        assert_eq!((source.pulled, source.released), (1, 1));
    }

    #[test]
    fn shm_only_negotiation_never_pulls_a_dmabuf() {
        let (table, handle) = started();
        let delivery = Delivery {
            table: &table,
            handle: &handle,
            owner: OWNER,
            lock: &Unlocked,
        };
        let mut source = FakeDmabuf::new(5);
        source.export = vec![FrameFormat::ShmRgba8];
        let mut sink = DmabufSink {
            offer: vec![FrameFormat::ShmRgba8],
            accepted: Vec::new(),
            stopped: false,
        };
        assert_eq!(
            feed_dmabuf(&mut source, &mut sink, &delivery),
            Err(FeedError::Sink(SinkError::NoCommonFormat))
        );
        assert_eq!(source.pulled, 0);
    }
}
