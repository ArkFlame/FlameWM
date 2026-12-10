//! Frame seam (S2) between a frame producer and a future stream owner (S3, PipeWire).
//!
//! `record.rs` produces `Image` frames through `FrameSource`. `feed_one` adapts one of those
//! frames into a `FrameSink` without copying pixels: the sink receives a borrowed view. Delivery
//! is gated on the session: the frame is pulled only while the session is `Started`, owned by the
//! caller, and the screen is unlocked. No PipeWire, no native dependency; the production path does
//! not feed a sink yet.
#![cfg_attr(not(test), allow(dead_code))]

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use crate::capture::Image;
use crate::record::FrameSource;

use super::session::{LockState, Refusal, SessionTable};

/// A buffer layout a sink can accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFormat {
    /// Tightly packed RGBA8 in host memory (`Image::rgba`, stride `width * 4`).
    ShmRgba8,
    /// A dmabuf with the given DRM format modifier.
    DmaBuf { modifier: u64 },
}

/// Picks the first format the producer lists (in its preference order) that the sink also
/// offers. Producers list dmabuf before shm, so a zero-copy path wins when both sides support it.
pub fn negotiate(producer: &[FrameFormat], sink: &[FrameFormat]) -> Option<FrameFormat> {
    producer
        .iter()
        .copied()
        .find(|format| sink.contains(format))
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
    fn format_offer(&self) -> Vec<FrameFormat>;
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
    negotiate(&[FrameFormat::ShmRgba8], &sink.format_offer())
        .ok_or(FeedError::Sink(SinkError::NoCommonFormat))?;
    let image: Image = source.next_frame().map_err(FeedError::Source)?;
    let stride = image
        .width
        .checked_mul(4)
        .ok_or(FeedError::Sink(SinkError::BadFrame("width overflows")))?;
    let frame =
        FrameRef::shm(image.width, image.height, stride, &image.rgba).map_err(FeedError::Sink)?;
    sink.accept(frame).map_err(FeedError::Sink)
}

/// A compositor-side producer that exports dmabufs (zero-copy). The compositor owns the
/// implementation (`flamewm-wm-wayland` screencopy, see `docs/VENDOR_FUSION_PORTAL_HOOKS.md`);
/// this crate only consumes it. Shm-only producers keep using `FrameSource` and `feed_one`.
pub trait DmabufFrameSource {
    /// Formats this producer can export, in preference order. Only `DmaBuf` entries matter here.
    fn export_formats(&self) -> Vec<FrameFormat>;
    /// Exports the next frame. The frame owns its fd until it is handed back through `release`.
    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String>;
    /// Returns a buffer to the producer once the sink is done with it (accepted or refused).
    fn release(&mut self, frame: DmabufFrame);
}

/// One exported dmabuf. `fd` owns the buffer; `modifier` is the DRM format modifier it was
/// allocated with; `stride` is bytes per row.
#[derive(Debug)]
pub struct DmabufFrame {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub modifier: u64,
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
    let format = negotiate(&source.export_formats(), &sink.format_offer())
        .ok_or(FeedError::Sink(SinkError::NoCommonFormat))?;
    let FrameFormat::DmaBuf { modifier } = format else {
        return Err(FeedError::Sink(SinkError::NoCommonFormat));
    };
    let frame = source.next_dmabuf().map_err(FeedError::Source)?;
    let outcome = if frame.width == 0 || frame.height == 0 || frame.stride == 0 {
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
    };
    source.release(frame);
    outcome.map_err(FeedError::Sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screencast::session::{CaptureGate, CaptureRequest, GateDecision, SelectOpts};
    use std::os::fd::AsFd;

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
        fn format_offer(&self) -> Vec<FrameFormat> {
            self.offer.clone()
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
        assert!(sink.seen.is_empty());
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
        assert!(sink.seen.is_empty());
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
        assert!(sink.seen.is_empty());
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
        fn format_offer(&self) -> Vec<FrameFormat> {
            self.offer.clone()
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
        assert!(sink.accepted.is_empty());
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
