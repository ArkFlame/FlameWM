//! Frame seam (S2) between a frame producer and a future stream owner (S3, PipeWire).
//!
//! `record.rs` produces `Image` frames through `FrameSource`. `feed_one` adapts one of those
//! frames into a `FrameSink` without copying pixels: the sink receives a borrowed view. No
//! PipeWire, no native dependency; the production path does not feed a sink yet.
#![cfg_attr(not(test), allow(dead_code))]

use std::os::fd::BorrowedFd;

use crate::capture::Image;
use crate::record::FrameSource;

/// A buffer layout a sink can accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFormat {
    /// Tightly packed RGBA8 in host memory (`Image::rgba`, stride `width * 4`).
    ShmRgba8,
    /// A dmabuf with the given DRM format modifier.
    DmaBuf { modifier: u64 },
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
        modifier: u64,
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

/// Why `feed_one` did not deliver a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum FeedError {
    Source(String),
    Sink(SinkError),
}

/// Pulls one frame from `source` and offers it to `sink` as RGBA8. The source is not touched
/// unless the sink accepts that format, so a mismatch never costs a capture.
pub fn feed_one<S: FrameSource + ?Sized>(
    source: &mut S,
    sink: &mut dyn FrameSink,
) -> Result<(), FeedError> {
    if !sink.format_offer().contains(&FrameFormat::ShmRgba8) {
        return Err(FeedError::Sink(SinkError::NoCommonFormat));
    }
    let image: Image = source.next_frame().map_err(FeedError::Source)?;
    let stride = image
        .width
        .checked_mul(4)
        .ok_or(FeedError::Sink(SinkError::BadFrame("width overflows")))?;
    let frame =
        FrameRef::shm(image.width, image.height, stride, &image.rgba).map_err(FeedError::Sink)?;
    sink.accept(frame).map_err(FeedError::Sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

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
        let mut source = Synthetic::new(2, 2, 0xAB);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        feed_one(&mut source, &mut sink).unwrap();
        assert_eq!(source.pulled, 1);
        assert_eq!(sink.seen.len(), 1);
        let (w, h, stride, bytes) = &sink.seen[0];
        assert_eq!((*w, *h, *stride), (2, 2, 8));
        assert_eq!(bytes, &vec![0xAB; 16]);
    }

    #[test]
    fn no_common_format_refuses_before_pulling_a_frame() {
        let mut source = Synthetic::new(2, 2, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::DmaBuf { modifier: 0 }]);
        assert_eq!(
            feed_one(&mut source, &mut sink),
            Err(FeedError::Sink(SinkError::NoCommonFormat))
        );
        assert_eq!(source.pulled, 0);
        assert!(sink.seen.is_empty());
    }

    #[test]
    fn source_error_is_reported_not_swallowed() {
        let mut source = Synthetic::new(2, 2, 0);
        source.fail = Some("screencopy unavailable");
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        assert_eq!(
            feed_one(&mut source, &mut sink),
            Err(FeedError::Source("screencopy unavailable".into()))
        );
        assert!(sink.seen.is_empty());
    }

    #[test]
    fn stopped_sink_reports_stopped() {
        let mut source = Synthetic::new(1, 1, 0);
        let mut sink = Recorder::offering(vec![FrameFormat::ShmRgba8]);
        sink.stopped = true;
        assert_eq!(
            feed_one(&mut source, &mut sink),
            Err(FeedError::Sink(SinkError::Stopped))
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
            modifier: 0,
            stride: 4,
        };
        let mut sink = Recorder::offering(vec![FrameFormat::DmaBuf { modifier: 0 }]);
        assert_eq!(sink.accept(frame), Err(SinkError::NoCommonFormat));
    }
}
