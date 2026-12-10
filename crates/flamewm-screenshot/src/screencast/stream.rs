//! PipeWire stream owner (S3 lifecycle): one stream per `Started` session, bounded frame buffers,
//! and teardown on every path that ends a session.
//!
//! The PipeWire connection is behind `StreamBackend`. The production wiring is `NoConnection`,
//! which refuses every stream, because the crate has no PipeWire client yet (`flamewm-pipewire`
//! is the codec only). Nothing here touches D-Bus or the session table: `screencast.rs` decides
//! which streams are live and calls `retain_live` after every change, so a stream cannot outlive
//! its session.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::{HashMap, VecDeque};

use flamewm_frame_source::FrameFormat;

use super::frame_sink::{FrameRef, FrameSink, SinkError};
use super::session::{MAX_SESSIONS, SelectOpts};

/// Frames a stream may hold before the oldest is dropped. Two is enough for a latest-frame
/// consumer: one in flight, one being filled.
pub const FRAME_SLOTS: usize = 2;
/// Bytes a stream may hold across its frames. Bounds memory per session whatever the producer
/// sends; a frame larger than this is refused outright.
pub const MAX_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// Live streams across all sessions. Equal to the session cap, so no stream exists without a slot.
pub const MAX_STREAMS: usize = MAX_SESSIONS;

const SHM_ONLY: &[FrameFormat] = &[FrameFormat::ShmRgba8];

/// Why a stream could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamError {
    /// No PipeWire connection is available.
    NoConnection,
    /// The consumer's format request was rejected by the stream.
    FormatRejected,
    /// A stream already exists for this session.
    Duplicate,
    /// `MAX_STREAMS` streams already exist.
    Limit,
}

/// The PipeWire side of a stream. `create` returns the node id a consumer connects to; `destroy`
/// must be idempotent and must stop the stream before it returns.
pub trait StreamBackend {
    fn create(&mut self, handle: &str, opts: SelectOpts) -> Result<u32, StreamError>;
    fn destroy(&mut self, handle: &str);
}

/// The production stand-in until a PipeWire connection exists: every stream is refused.
pub struct NoConnection;

impl StreamBackend for NoConnection {
    fn create(&mut self, _handle: &str, _opts: SelectOpts) -> Result<u32, StreamError> {
        Err(StreamError::NoConnection)
    }

    fn destroy(&mut self, _handle: &str) {}
}

/// One queued frame, copied out of the producer's buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bytes: Vec<u8>,
}

/// A bounded queue of RGBA8 frames that drops the oldest frame when full. It is the per-stream
/// buffer and the `FrameSink` a producer delivers into.
#[derive(Debug)]
pub struct FrameRing {
    frames: VecDeque<QueuedFrame>,
    queued_bytes: usize,
    max_frames: usize,
    max_bytes: usize,
    /// Frames dropped because the consumer did not keep up.
    pub dropped: u64,
}

impl FrameRing {
    pub fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            queued_bytes: 0,
            max_frames: max_frames.max(1),
            max_bytes,
            dropped: 0,
        }
    }

    /// The production bounds: `FRAME_SLOTS` frames and `MAX_QUEUE_BYTES`.
    pub fn with_defaults() -> Self {
        Self::new(FRAME_SLOTS, MAX_QUEUE_BYTES)
    }

    /// Copies one tightly described RGBA8 frame in. The copy covers exactly `stride * height`
    /// bytes, so a producer cannot make the ring hold more than the frame it declared.
    pub fn push(
        &mut self,
        width: u32,
        height: u32,
        stride: u32,
        bytes: &[u8],
    ) -> Result<(), SinkError> {
        if width == 0 || height == 0 {
            return Err(SinkError::BadFrame("empty frame"));
        }
        let needed = usize::try_from(stride)
            .ok()
            .and_then(|s| s.checked_mul(usize::try_from(height).ok()?))
            .ok_or(SinkError::BadFrame("frame size overflows"))?;
        let data = bytes
            .get(..needed)
            .ok_or(SinkError::BadFrame("buffer shorter than stride * height"))?;
        if needed > self.max_bytes {
            return Err(SinkError::BadFrame("frame exceeds the queue budget"));
        }
        while !self.frames.is_empty()
            && (self.frames.len() >= self.max_frames || self.queued_bytes + needed > self.max_bytes)
        {
            if let Some(old) = self.frames.pop_front() {
                self.queued_bytes -= old.bytes.len();
                self.dropped += 1;
            }
        }
        self.queued_bytes += needed;
        self.frames.push_back(QueuedFrame {
            width,
            height,
            stride,
            bytes: data.to_vec(),
        });
        Ok(())
    }

    /// The oldest queued frame, if any.
    pub fn pop(&mut self) -> Option<QueuedFrame> {
        let frame = self.frames.pop_front()?;
        self.queued_bytes -= frame.bytes.len();
        Some(frame)
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }
}

impl FrameSink for FrameRing {
    fn format_offer(&self) -> &[FrameFormat] {
        SHM_ONLY
    }

    fn accept(&mut self, frame: FrameRef<'_>) -> Result<(), SinkError> {
        match frame {
            FrameRef::Shm {
                w,
                h,
                stride,
                bytes,
            } => self.push(w, h, stride, bytes),
            // The ring offers no dmabuf format, so a dmabuf frame cannot be negotiated into it.
            FrameRef::Dmabuf { .. } => Err(SinkError::NoCommonFormat),
        }
    }
}

/// Streams keyed by session handle, each with its own bounded ring.
pub struct StreamTable {
    backend: Box<dyn StreamBackend>,
    streams: HashMap<String, FrameRing>,
}

impl StreamTable {
    pub fn new(backend: Box<dyn StreamBackend>) -> Self {
        Self {
            backend,
            streams: HashMap::new(),
        }
    }

    /// Opens the stream for one started session and returns its node id.
    pub fn open(&mut self, handle: &str, opts: SelectOpts) -> Result<u32, StreamError> {
        if self.streams.contains_key(handle) {
            return Err(StreamError::Duplicate);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(StreamError::Limit);
        }
        let node = self.backend.create(handle, opts)?;
        self.streams
            .insert(handle.to_owned(), FrameRing::with_defaults());
        Ok(node)
    }

    /// Stops and forgets one stream. Returns false when no stream existed (idempotent).
    pub fn close(&mut self, handle: &str) -> bool {
        if self.streams.remove(handle).is_some() {
            self.backend.destroy(handle);
            true
        } else {
            false
        }
    }

    /// Stops every stream, for a lock transition or shutdown. Returns how many stopped.
    pub fn close_all(&mut self) -> usize {
        let handles: Vec<String> = self.streams.keys().cloned().collect();
        for handle in &handles {
            self.backend.destroy(handle);
        }
        self.streams.clear();
        handles.len()
    }

    /// Stops every stream whose handle is not in `live`. Returns how many stopped.
    pub fn retain_live(&mut self, live: &[String]) -> usize {
        let stale: Vec<String> = self
            .streams
            .keys()
            .filter(|handle| !live.iter().any(|kept| kept == *handle))
            .cloned()
            .collect();
        for handle in &stale {
            self.close(handle);
        }
        stale.len()
    }

    /// The ring of one live stream, for the producer to deliver into.
    pub fn ring_mut(&mut self, handle: &str) -> Option<&mut FrameRing> {
        self.streams.get_mut(handle)
    }

    pub fn contains(&self, handle: &str) -> bool {
        self.streams.contains_key(handle)
    }

    pub fn len(&self) -> usize {
        self.streams.len()
    }

    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const A: &str = "/org/freedesktop/portal/desktop/session/flamewm/aa";
    const B: &str = "/org/freedesktop/portal/desktop/session/flamewm/bb";

    fn opts() -> SelectOpts {
        SelectOpts::parse(None, None, None).unwrap()
    }

    /// Hands out node ids and records every destroy, so tests can count torn-down streams.
    struct Fake {
        next_node: u32,
        destroyed: Rc<RefCell<Vec<String>>>,
        refuse: bool,
    }

    impl StreamBackend for Fake {
        fn create(&mut self, _handle: &str, _opts: SelectOpts) -> Result<u32, StreamError> {
            if self.refuse {
                return Err(StreamError::FormatRejected);
            }
            self.next_node += 1;
            Ok(self.next_node)
        }

        fn destroy(&mut self, handle: &str) {
            self.destroyed.borrow_mut().push(handle.to_owned());
        }
    }

    fn table() -> (StreamTable, Rc<RefCell<Vec<String>>>) {
        let destroyed = Rc::new(RefCell::new(Vec::new()));
        let fake = Fake {
            next_node: 40,
            destroyed: Rc::clone(&destroyed),
            refuse: false,
        };
        (StreamTable::new(Box::new(fake)), destroyed)
    }

    #[test]
    fn ring_drops_the_oldest_frame_when_full() {
        let mut ring = FrameRing::new(2, 1 << 20);
        for fill in [1u8, 2, 3] {
            ring.push(1, 1, 4, &[fill; 4]).unwrap();
        }
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.dropped, 1);
        assert_eq!(ring.pop().unwrap().bytes, vec![2; 4]);
        assert_eq!(ring.pop().unwrap().bytes, vec![3; 4]);
        assert!(ring.is_empty());
        assert_eq!(ring.queued_bytes(), 0);
    }

    #[test]
    fn ring_stays_within_its_byte_budget() {
        let mut ring = FrameRing::new(8, 10);
        ring.push(1, 1, 4, &[1; 4]).unwrap();
        ring.push(1, 1, 4, &[2; 4]).unwrap();
        // The third frame does not fit beside two, so the oldest goes.
        ring.push(1, 1, 4, &[3; 4]).unwrap();
        assert!(ring.queued_bytes() <= 10);
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.dropped, 1);
    }

    #[test]
    fn frame_larger_than_the_budget_is_refused_without_eviction() {
        let mut ring = FrameRing::new(4, 8);
        ring.push(1, 1, 4, &[1; 4]).unwrap();
        assert!(matches!(
            ring.push(2, 2, 8, &[0; 32]),
            Err(SinkError::BadFrame(_))
        ));
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.dropped, 0);
    }

    #[test]
    fn push_rejects_short_buffers_and_empty_geometry() {
        let mut ring = FrameRing::with_defaults();
        assert!(matches!(
            ring.push(2, 2, 8, &[0; 15]),
            Err(SinkError::BadFrame(_))
        ));
        assert!(matches!(
            ring.push(0, 2, 8, &[0; 16]),
            Err(SinkError::BadFrame(_))
        ));
        assert!(ring.is_empty());
    }

    #[test]
    fn ring_refuses_dmabuf_frames() {
        use std::os::fd::AsFd;
        let file = std::fs::File::open("/dev/null").unwrap();
        let mut ring = FrameRing::with_defaults();
        let frame = FrameRef::Dmabuf {
            fd: file.as_fd(),
            width: 1,
            height: 1,
            modifier: 0,
            stride: 4,
        };
        assert_eq!(ring.accept(frame), Err(SinkError::NoCommonFormat));
        assert_eq!(ring.format_offer(), SHM_ONLY);
    }

    #[test]
    fn open_then_close_is_idempotent_and_destroys_once() {
        let (mut streams, destroyed) = table();
        assert_eq!(streams.open(A, opts()), Ok(41));
        assert!(streams.contains(A));
        assert!(streams.close(A));
        assert!(!streams.close(A));
        assert_eq!(destroyed.borrow().as_slice(), [A.to_owned()]);
    }

    #[test]
    fn a_second_open_for_one_session_is_a_duplicate() {
        let (mut streams, _) = table();
        streams.open(A, opts()).unwrap();
        assert_eq!(streams.open(A, opts()), Err(StreamError::Duplicate));
        assert_eq!(streams.len(), 1);
    }

    #[test]
    fn backend_refusal_leaves_no_stream_behind() {
        let destroyed = Rc::new(RefCell::new(Vec::new()));
        let mut streams = StreamTable::new(Box::new(Fake {
            next_node: 0,
            destroyed: Rc::clone(&destroyed),
            refuse: true,
        }));
        assert_eq!(streams.open(A, opts()), Err(StreamError::FormatRejected));
        assert!(streams.is_empty());
    }

    #[test]
    fn the_production_backend_refuses_every_stream() {
        let mut streams = StreamTable::new(Box::new(NoConnection));
        assert_eq!(streams.open(A, opts()), Err(StreamError::NoConnection));
        assert!(streams.is_empty());
    }

    #[test]
    fn retain_live_tears_down_only_streams_whose_session_ended() {
        let (mut streams, destroyed) = table();
        streams.open(A, opts()).unwrap();
        streams.open(B, opts()).unwrap();
        assert_eq!(streams.retain_live(&[B.to_owned()]), 1);
        assert!(!streams.contains(A));
        assert!(streams.contains(B));
        assert_eq!(destroyed.borrow().as_slice(), [A.to_owned()]);
        // Nothing left to tear down: a second sweep is a no-op.
        assert_eq!(streams.retain_live(&[B.to_owned()]), 0);
    }

    #[test]
    fn close_all_stops_every_stream() {
        let (mut streams, destroyed) = table();
        streams.open(A, opts()).unwrap();
        streams.open(B, opts()).unwrap();
        assert_eq!(streams.close_all(), 2);
        assert!(streams.is_empty());
        assert_eq!(destroyed.borrow().len(), 2);
    }

    #[test]
    fn ring_is_reachable_only_for_a_live_stream() {
        let (mut streams, _) = table();
        assert!(streams.ring_mut(A).is_none());
        streams.open(A, opts()).unwrap();
        streams.ring_mut(A).unwrap().push(1, 1, 4, &[9; 4]).unwrap();
        streams.close(A);
        assert!(streams.ring_mut(A).is_none());
    }
}
