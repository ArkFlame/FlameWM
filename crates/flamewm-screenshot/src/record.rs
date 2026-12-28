//! Screen recording pipeline: one fixed-rate capture worker hands raw RGBA frames to the
//! writer (ffmpeg stdin). The hand-off slot holds one frame. When the writer is busy the worker
//! skips the tick without capturing, so no capture work is spent on a frame the slot cannot
//! accept; missed ticks are skipped too, keeping memory bounded and frames never queued.
//! Retention in the queues is structurally capped at the channel capacities times the frame
//! size: one frame in the hand-off channel plus two encoded frames awaiting reuse on the
//! return channel, regardless of encoder speed. A slow encoder therefore paces capture
//! through the single permit instead of growing a queue of full frames.

use crate::capture::{self, Image, Rect};
use crate::outputs::Grid;
use flamewm_api::child_wait;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::collections::VecDeque;
use std::io;
use std::io::Write;
use std::process::{Child, ChildStdin, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Produces one frame per call. Implemented by X11 capture and by synthetic sources in tests.
pub trait FrameSource {
    fn next_frame(&mut self) -> Result<Image, String>;

    fn next_frame_until(&mut self, _: &AtomicBool) -> Result<Option<Image>, String> {
        self.next_frame().map(Some)
    }

    /// Takes back a frame after the writer consumed it, so its buffer can be reused.
    fn recycle(&mut self, _image: Image) {}
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames the worker actually grabbed: incremented only after the source returns
    /// `Some(frame)`, never for a tick skipped while the hand-off slot was busy. A frame
    /// grabbed while `stop` landed is counted here even though it is then discarded
    /// without being sent, so `captured` is a grab count, not a hand-off count. The same
    /// holds for a grab that straddles the recording deadline: the worker only re-checks
    /// `stop`/`pipeline_stop` after the grab, so the frame is queued and counted here,
    /// and the writer then discards it before its first chunk because its
    /// `captured_at` is at or after the deadline (see `dropped`).
    pub captured: u64,
    /// Frames the writer wrote in full. Incremented only after `write_frame` completes a
    /// whole frame; a partial final frame is counted in `captured` but never here. Every
    /// written frame was captured first, so `written <= captured` always holds.
    pub written: u64,
    /// Scheduled ticks skipped without capturing: the writer still owned the hand-off slot,
    /// or capture ran late and the missed ticks were skipped. Only ticks before the recording
    /// deadline are counted: a grab that overshoots it does not inflate `dropped` with ticks
    /// that were never scheduled. This does not count frames
    /// that were grabbed but never fully written (see the `captured` note, a writer receipt
    /// that raced `stop`, a frame left queued in the hand-off channel at `stop`, or a
    /// successor captured and queued while a truncated final frame was being written), so
    /// neither `captured == written + dropped` nor "`truncated` implies
    /// `captured == written + 1`" holds in general. On a plain deadline expiry with no stop
    /// or write error, `captured == written` and `truncated` is false, except for a
    /// straddler whose grab completed at or after the deadline (`captured_at >= deadline`):
    /// such a frame, queued before the deadline but received after it, is aborted by
    /// `write_frame` before its first chunk and discarded uncounted (in `captured`, not
    /// `written`, not `dropped`) with `truncated` still false -- by design, not an
    /// accounting leak. A queued frame whose grab completed before the deadline but which
    /// is received after it is instead flushed: written in full and counted, because the
    /// deadline bounds capture, not the drain of one already-grabbed frame. The flush
    /// decision is made once, at frame start; a frame started before the deadline still
    /// aborts mid-write when the deadline passes, so the trickle bound is preserved.
    pub dropped: u64,
    /// `stop` ended the final frame after at least one byte of it reached the sink, so
    /// some of its bytes are already there: it is excluded from `written`, and such a
    /// sink must be treated as mid-frame and dropped (EOF discards the incomplete raw
    /// frame) rather than reused for another recording, whose frames would start at
    /// the wrong offset. A stop before the first successful chunk of the final frame
    /// leaves `truncated` false: the sink is still on a frame boundary and reusable.
    /// When true, the partial frame is in `captured` but not `written`
    /// (`written < captured`); it does not by itself fix the size of that gap.
    pub truncated: bool,
}

pub fn frame_period(fps: u32) -> Duration {
    Duration::from_nanos((1_000_000_000 / u64::from(fps.max(1))).max(1))
}

/// Owns the hand-off slot permit from before capture until the frame is accepted. Dropping it
/// returns the permit, so a full channel, a disconnected writer, a source error or a panic can
/// never leak the slot. Only a successful send disarms it; the writer returns it on receipt.
struct PermitGuard {
    permits: Arc<AtomicUsize>,
    armed: bool,
}

impl PermitGuard {
    /// `None` means the writer still owns the slot, so this tick must be skipped.
    #[allow(deprecated)] // fetch_update: deprecated alias of try_update; kept on purpose
    fn take(permits: &Arc<AtomicUsize>) -> Option<Self> {
        permits
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .ok()
            .map(|_| Self {
                permits: Arc::clone(permits),
                armed: true,
            })
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PermitGuard {
    fn drop(&mut self) {
        if self.armed {
            self.permits.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Sets `pipeline_stop` and `grab_stop` when dropped, including on unwind. The writer
/// sets `pipeline_stop` explicitly on every normal exit path, but a panic outside the
/// caught writer loop unwinds this closure-local guard before `thread::scope` joins the
/// spawned threads, so the scope join of the forwarder is still bounded by its poll cap (50 ms).
/// Setting `grab_stop` here too covers a forwarder that already exited without setting
/// it (its own panic): the worker's in-flight grab then cancels via this guard instead
/// of waiting for a flag nobody will set again. The guard must stay closure-local and
/// declared before both spawns. Exact unwind order: `scope.spawn` panics on OS
/// thread-creation failure inside the closure, unwinding its frame; locals drop in
/// reverse declaration order, so the `JoinHandle`s drop before this guard — dropping
/// a handle is inert (it neither joins nor detaches scope tracking) — and the guard
/// then sets both flags. Only after the closure frame has fully dropped does
/// `thread::scope` join the spawned threads, so the flags are already set at every
/// join, in whichever order the scope joins. Per spawn-failure point: a
/// forwarder-spawn failure leaves no thread to join; a worker-spawn failure drops the
/// unrun worker closure (its sender, `make_source` and return receiver) while the
/// forwarder exits on `pipeline_stop` within one poll (at most 50 ms); a panic in the scope body
/// after both spawns likewise sets both flags up front, so the worker — joined first,
/// in reverse spawn order — sees them at its loop top, park loop and in-grab poll and
/// exits, and the forwarder join behind it is bounded by the same poll cap. The writer
/// has no spawn point: it runs on the scope thread, with its sink panic caught and
/// both flags set explicitly before its joins. Declaring the guard in `run` before
/// `thread::scope` instead would drop it only after those joins complete,
/// deadlocking the forwarder on a flag nobody sets.
struct PipelineStopOnDrop<'a>(&'a AtomicBool, &'a AtomicBool);

impl Drop for PipelineStopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        self.1.store(true, Ordering::Relaxed);
    }
}

/// Bounds a panic payload before it becomes the user-visible `run` error: keep only
/// the first line, drop control characters, and cap at 120 characters (counted by
/// `chars`, never bytes, so multibyte text cannot split). Panic messages raised by
/// code running on the recording threads are not written for this error surface: a
/// `scope.spawn` failure or a sink/source `panic!` can embed file paths, frame
/// snippets or a multi-line dump, and `main` prints this `Err` to the user and log.
/// A payload that sanitizes to nothing degrades to the plain message.
fn recording_panic_error(message: &str) -> String {
    const MAX_LEN: usize = 120;
    let first_line = message.lines().next().unwrap_or("");
    let cleaned: String = first_line
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LEN)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "recording thread panicked".to_owned()
    } else {
        format!("recording thread panicked: {cleaned}")
    }
}

/// Longest single wait for a sink to become writable. `stop` is a plain `AtomicBool` with no
/// wake channel, so this cap is what bounds how long a full pipe delays `stop`.
const WRITABLE_WAIT_CAP: Duration = Duration::from_millis(50);

/// A sink the recording writer can wait on. `wait_writable` returns once the sink may accept
/// bytes, or after `timeout`, whichever comes first; the caller re-checks `stop`, the deadline and
/// the stall bound on every return. The default has no descriptor to poll, so it parks for at most
/// 5 ms, the wait every sink used before this hook existed.
pub trait FrameSink: Write {
    fn wait_writable(&mut self, timeout: Duration) -> io::Result<()> {
        thread::park_timeout(timeout.min(Duration::from_millis(5)));
        Ok(())
    }
}

/// Frame bytes are handed to the sink in bounded chunks so `stop` and the recording
/// `deadline` are re-checked between chunks instead of only between frames: a single
/// `write_all` of a whole frame strands shutdown for as long as the sink stalls. On
/// `stop`, or once `deadline` passes, it returns `Ok((false, bytes))`, where `bytes` is
/// how much of this frame reached the sink before the abort was seen; the caller drops
/// that frame uncounted either way, but only a nonzero `bytes` leaves the sink
/// mid-frame (`Stats::truncated`). A full frame returns `Ok((true, len))`.
/// A sink that accepts nothing for five seconds fails with `TimedOut`. On `WouldBlock` the
/// caller waits in `FrameSink::wait_writable`, capped at `WRITABLE_WAIT_CAP` and at the time
/// left before `deadline` and the stall bound, so an `EncoderInput` pipe that is full costs one
/// wakeup per cap instead of a 5 ms spin, and wakes at once when it drains.
/// `Interrupted` keeps a 5 ms park: it makes no progress, so the stall
/// bound still limits a sink that returns EINTR forever. Progress resets the stall
/// bound but never the recording deadline: a trickle sink making tiny writes forever
/// still aborts at `deadline` (plus at most one in-flight chunk write, see below).
/// A sink whose `write` blocks instead of surfacing `WouldBlock` can still park inside one
/// chunk `write` indefinitely; `EncoderInput` avoids that by being non-blocking.
fn write_frame(
    sink: &mut dyn FrameSink,
    mut bytes: &[u8],
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> io::Result<(bool, usize)> {
    const CHUNK: usize = 64 * 1024;
    const STALL: Duration = Duration::from_secs(5);
    let mut last_progress = Instant::now();
    let mut written = 0usize;
    while !bytes.is_empty() {
        if stop.load(Ordering::Relaxed)
            || deadline.is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Ok((false, written));
        }
        let chunk = &bytes[..bytes.len().min(CHUNK)];
        match sink.write(chunk) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                bytes = &bytes[n..];
                written += n;
                last_progress = Instant::now();
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                let stalled = last_progress.elapsed();
                if stalled >= STALL {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "encoder write stalled",
                    ));
                }
                if e.kind() == io::ErrorKind::WouldBlock {
                    let mut wait = STALL.saturating_sub(stalled).min(WRITABLE_WAIT_CAP);
                    if let Some(deadline) = deadline {
                        wait = wait.min(deadline.saturating_duration_since(Instant::now()));
                    }
                    sink.wait_writable(wait)?;
                } else {
                    thread::park_timeout(Duration::from_millis(5));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok((true, written))
}

/// Records for `duration` (or until `stop` is set) at `fps`. `make_source` runs on the worker
/// thread, so a source may own a non-`Send` resource such as an X connection. A stop or the
/// recording deadline landing mid-frame after at least one byte of that frame reached the sink
/// leaves a partial final frame: it is excluded from `Stats::written` and reported as
/// `Stats::truncated`, and the caller must discard the sink instead of reusing it for another
/// recording. A stop or deadline before the first successful chunk of the final frame leaves
/// the sink on a frame boundary, so
/// `truncated` stays false and the sink may be reused. On every `Err` return (writer or
/// worker panic, scope spawn panic, source or write error) the counts accumulated up to
/// the failure are discarded with the error rather than returned: the caller drops the
/// sink and the output file on `Err`, so no `Stats` value is observable on those paths
/// and none is attached to the error string.
pub fn run<S, F>(
    make_source: F,
    sink: &mut dyn FrameSink,
    fps: u32,
    duration: Duration,
    stop: &AtomicBool,
) -> Result<Stats, String>
where
    S: FrameSource,
    F: FnOnce() -> Result<S, String> + Send,
{
    if duration.is_zero() || stop.load(Ordering::Relaxed) {
        return Ok(Stats::default());
    }
    let period = frame_period(fps);
    let (tx, rx) = mpsc::sync_channel::<Image>(1);
    // One permit represents the free hand-off slot. The worker claims it before capturing and
    // the writer returns it after taking the frame, so capture is never spent on a frame that
    // the slot cannot accept.
    let permits = Arc::new(AtomicUsize::new(1));
    let pipeline_stop = AtomicBool::new(false);
    // The flag handed to the source's cancellable grab. A source can only poll
    // one flag, so this merges the caller's `stop` with `pipeline_stop` (set by
    // the writer on every exit path, write error included): without the merge a
    // grab in flight at a writer error would poll the untouched caller flag
    // until its own timeout. The forwarder below exits when `pipeline_stop`
    // lands, which the writer sets before joining the worker on all paths;
    // `PipelineStopOnDrop` covers a writer panic, and the writer joins the
    // forwarder explicitly (bound: its 50 ms poll cap) before joining the worker, so
    // no recording leaves a detached forwarder behind.
    // A grab already inside an uninterruptible X11 reply wait still runs to
    // that reply; the flag only gates entry and future waits.
    let grab_stop = AtomicBool::new(false);
    // The worker's recording deadline, published once its source is ready (the worker's
    // `start + duration`) so the writer aborts a frame at the same instant instead of
    // only learning of expiry from the sender drop between frames.
    let shared_deadline = Arc::new(OnceLock::new());
    // A `scope.spawn` OS thread-creation failure panics inside the scope closure; the
    // closure-local guard sets both stop flags during that unwind and `thread::scope`
    // then joins any spawned threads before the panic reaches this catch, so converting
    // it to `Err` here preserves the stop/recycle/queue semantics while keeping the
    // panic from escaping `run` past the caller's `Result` handling.
    let scoped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::scope(|scope| {
            let pipeline_stop = &pipeline_stop;
            let grab_stop = &grab_stop;
            let _pipeline_guard = PipelineStopOnDrop(pipeline_stop, grab_stop);
            let forwarder = scope.spawn(move || {
                // The flags are plain atomics with no wake channel: poll them, but
                // back off so an idle recording does not wake every 5 ms.
                let mut pause = Duration::from_millis(5);
                while !pipeline_stop.load(Ordering::Relaxed) {
                    if stop.load(Ordering::Relaxed) {
                        grab_stop.store(true, Ordering::Relaxed);
                    }
                    thread::park_timeout(pause);
                    pause = (pause * 2).min(Duration::from_millis(50));
                }
                grab_stop.store(true, Ordering::Relaxed);
            });
            let worker_permits = Arc::clone(&permits);
            // Frames the writer has encoded travel back here so the worker can reuse their buffers.
            // Bounded like the hand-off channel: the permit flow can leave at most two encoded
            // frames awaiting pickup (one just written while its successor occupies the slot), and
            // a full return channel must never block the writer, so sends below use `try_send`.
            let (return_tx, return_rx) = mpsc::sync_channel::<Image>(2);
            let worker_deadline = Arc::clone(&shared_deadline);
            let worker = scope.spawn(move || -> Result<(u64, u64), String> {
                let mut source = make_source()?;
                let start = Instant::now();
                let deadline = start + duration;
                let _ = worker_deadline.set(deadline);
                let mut next = start;
                let (mut captured, mut dropped) = (0u64, 0u64);
                loop {
                    // The user's stop flag ends the worker too: its sender drop is what wakes the writer.
                    if Instant::now() >= deadline
                        || stop.load(Ordering::Relaxed)
                        || pipeline_stop.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    while let Ok(used) = return_rx.try_recv() {
                        source.recycle(used);
                    }
                    if let Some(guard) = PermitGuard::take(&worker_permits) {
                        let Some(frame) = source.next_frame_until(grab_stop)? else {
                            break;
                        };
                        captured += 1;
                        if stop.load(Ordering::Relaxed) || pipeline_stop.load(Ordering::Relaxed) {
                            // Sampling ended while this frame was being grabbed: hand its
                            // buffer back instead of sending a frame the writer discards.
                            source.recycle(frame);
                            break;
                        }
                        // The held permit guarantees the slot is free, so try_send cannot be Full.
                        match tx.try_send(frame) {
                            Ok(()) => guard.disarm(),
                            Err(TrySendError::Full(frame)) => {
                                // Unreachable while the permit invariant holds (see above), and
                                // counted like the stop-raced discards: `captured` without
                                // `written`, but never as a `dropped` tick, which counts only
                                // ticks skipped without capturing.
                                source.recycle(frame);
                            }
                            Err(TrySendError::Disconnected(_)) => break,
                        }
                    } else {
                        // The writer still owns the slot: drop this tick without capture work.
                        dropped += 1;
                    }
                    next += period;
                    let now = Instant::now();
                    if next > now {
                        let wake = next.min(deadline);
                        while !pipeline_stop.load(Ordering::Relaxed)
                            && !stop.load(Ordering::Relaxed)
                        {
                            let remaining = wake.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                break;
                            }
                            thread::park_timeout(remaining);
                        }
                    } else {
                        // Capture ran late: skip the ticks already missed instead of bursting to catch up.
                        // Ticks at or after the deadline are not scheduled frames of this recording,
                        // so a long grab's overshoot must not inflate `dropped`.
                        while next <= now && next < deadline {
                            next += period;
                            dropped += 1;
                        }
                    }
                }
                Ok((captured, dropped))
            });

            let mut written = 0u64;
            let mut truncated = false;
            let mut write_error = None;
            // Exit paths for the queued frame (channel capacity one, so at most one):
            // deadline, source end or worker exit drops the sender and `recv` below
            // still yields that frame first, so it is written and counted before the
            // disconnect `Err` ends the loop -- also when the deadline already passed
            // but the grab completed before it (`captured_at < deadline`, flushed
            // below). Only a straddler (`captured_at >= deadline`) is aborted by
            // `write_frame` before its first chunk.
            // `stop` (top of loop, after `recv`, or mid-`write_frame`) discards it
            // uncounted by design; after a truncated
            // frame a queued successor must also be discarded, since writing it
            // would start at the wrong offset in a mid-frame sink. Frames before a
            // truncated frame were already written and counted in earlier iterations.
            // A write error likewise discards the queued successor: the sink failed.
            // The writer loop runs on this (scope) thread, so a panic in the sink's
            // `write` would unwind through `thread::scope`, propagate out of `run`
            // and skip the caller's `Result` handling (dropping the encoder stdin
            // without finishing it). Catch it here so the joins below still run
            // and the panic surfaces as an `Err` like a write failure.
            let writer_panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    // No poll: the worker owns the only sender and drops it when the stop flag, the deadline
                    // or a finished source ends it, so this blocking receive wakes exactly once per event.
                    let Ok(frame) = rx.recv() else {
                        break;
                    };
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    // The slot is free as soon as the writer takes the frame; hand the permit back
                    // before writing so one frame can be captured while this one is being encoded.
                    permits.fetch_add(1, Ordering::SeqCst);
                    // The worker publishes its deadline before capturing the first frame, so a
                    // frame received here always has one; `None` (unreachable) means no abort.
                    let frame_deadline = shared_deadline.get().copied();
                    // Flush decision, once at frame start: a frame grabbed before the
                    // deadline but received after it is written in full (deadline
                    // lifted for this frame only; stop and the stall bound in
                    // `write_frame` still apply). A frame started before the deadline
                    // keeps it, so a mid-write deadline still aborts; a straddler
                    // (`captured_at >= deadline`) keeps it too and aborts pre-chunk.
                    let write_deadline = match frame_deadline {
                        Some(deadline)
                            if frame.captured_at < deadline && Instant::now() >= deadline =>
                        {
                            None
                        }
                        other => other,
                    };
                    match write_frame(sink, &frame.rgba, stop, write_deadline) {
                        // Stop or the recording deadline landed mid-frame: drop the frame
                        // uncounted and unrecycled, matching the stop break above; the worker
                        // exits on the same flag/deadline. Only bytes of this frame that
                        // already reached the sink leave it mid-frame, so flag `truncated`
                        // only when the abort came after a successful chunk; an abort before
                        // the first chunk wrote nothing and the sink is still reusable.
                        Ok((false, bytes_written)) => {
                            truncated = bytes_written > 0;
                            break;
                        }
                        Ok((true, _)) => {}
                        Err(e) => {
                            write_error = Some(format!("encoder write failed: {e}"));
                            break;
                        }
                    }
                    written += 1;
                    // Encoding is done with the pixels. Never block here: a full return channel drops
                    // the buffer instead of retaining it in an unbounded queue or stranding shutdown
                    // behind a stuck worker, and a disconnected channel means the worker already
                    // exited. Dropping only loses buffer reuse, never a written frame.
                    let _ = return_tx.try_send(frame);
                }
            }))
            .is_err();
            pipeline_stop.store(true, Ordering::Relaxed);
            drop(rx);
            worker.thread().unpark();
            // Joining the forwarder first waits at most its 50ms poll cap. Its
            // `Err` is deliberately ignored: the body is only atomic loads/stores and
            // a bounded park, and the unconditional `grab_stop` store below covers a
            // forwarder that died before its final store, so the worker join cannot
            // block on a grab that polls it. Every exit above (write error, stop,
            // deadline, source end, writer panic caught above) sets `pipeline_stop`
            // before this join; any other unwind sets both flags via the guard,
            // which drops before the scope's own join.
            let _ = forwarder.join();
            grab_stop.store(true, Ordering::Relaxed);
            let worker_result = worker
                .join()
                .map_err(|_| "capture worker panicked".to_owned())?;
            if writer_panicked {
                return Err("encoder writer panicked".to_owned());
            }
            if let Some(error) = write_error {
                return Err(error);
            }
            let (captured, dropped) = worker_result?;
            Ok(Stats {
                captured,
                written,
                dropped,
                truncated,
            })
        })
    }));
    match scoped {
        Ok(result) => result,
        Err(payload) => Err(if let Some(message) = payload.downcast_ref::<String>() {
            recording_panic_error(message)
        } else if let Some(message) = payload.downcast_ref::<&str>() {
            recording_panic_error(message)
        } else {
            "recording thread panicked".to_owned()
        }),
    }
}

/// An encoder that stops consuming a frame must not strand the capture worker on a full pipe.
pub struct EncoderInput(ChildStdin);

impl EncoderInput {
    pub fn new(stdin: ChildStdin) -> io::Result<Self> {
        let flags = fcntl_getfl(&stdin)?;
        fcntl_setfl(&stdin, flags | OFlags::NONBLOCK)?;
        Ok(Self(stdin))
    }
}

impl Write for EncoderInput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }

    /// Same bounds as the recording path, which shares `write_frame`: five seconds without
    /// progress fails with `TimedOut`, however long steady progress takes. No stall loop lives
    /// here, so the two routes to the pipe cannot drift.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let never_stopped = AtomicBool::new(false);
        write_frame(self, bytes, &never_stopped, None).map(|_| ())
    }
}

impl FrameSink for EncoderInput {
    /// Waits in `poll(POLLOUT)` for at most `timeout`. Returns early on `EINTR` as well,
    /// so the caller re-checks its stop, deadline and stall bounds. A reader that hung up
    /// (`POLLERR`, `POLLHUP`) or a dead descriptor (`POLLNVAL`) is reported here as
    /// `BrokenPipe`: such a pipe never drains, so it must not look writable and make the
    /// caller poll again.
    fn wait_writable(&mut self, timeout: Duration) -> io::Result<()> {
        let timeout = Timespec {
            tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(timeout.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&self.0, PollFlags::OUT)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) => {
                if fds[0]
                    .revents()
                    .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "encoder pipe closed",
                    ));
                }
                Ok(())
            }
            Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// After EOF allow the encoder to flush, but kill and reap it on failure or a stalled exit.
pub fn finish_encoder(child: &mut Child, flush: bool) -> io::Result<ExitStatus> {
    if flush {
        let deadline = Instant::now() + Duration::from_secs(10);
        // ffmpeg's flush is usually quick; widen the exit probe so a slow one
        // does not cost forty wakeups a second for the whole deadline.
        let mut pause = Duration::from_millis(25);
        let pidfd = child_wait::pidfd(child);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    child_wait::park(pidfd.as_ref(), pause);
                    pause = (pause * 2).min(Duration::from_millis(100));
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        }
    }
    let _ = child.kill();
    let status = child.wait()?;
    if flush {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "ffmpeg did not finish",
        ))
    } else {
        Ok(status)
    }
}

/// Grabs `rect` from the X11 root window on the worker's own connection.
pub struct X11Frames {
    grabber: capture::Grabber,
    rect: Rect,
}

impl FrameSource for X11Frames {
    fn next_frame(&mut self) -> Result<Image, String> {
        self.grabber.grab(self.rect)
    }

    fn next_frame_until(&mut self, stop: &AtomicBool) -> Result<Option<Image>, String> {
        // The trait default grabs unconditionally; honour a stop requested before
        // this tick so sampling ends at close instead of after one more full grab.
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        self.grabber.grab(self.rect).map(Some)
    }

    fn recycle(&mut self, image: Image) {
        self.grabber.recycle(image);
    }
}

/// Opens the worker's own X connection when the worker starts.
pub fn x11_frames(rect: Rect) -> impl FnOnce() -> Result<X11Frames, String> + Send {
    move || {
        Ok(X11Frames {
            grabber: capture::connect_grabber()?,
            rect,
        })
    }
}

/// The X11 root is only an option in the absence of screencopy, not after a geometry mismatch.
fn check_screencopy_rect((width, height): (u32, u32), rect: Rect) -> Result<(), String> {
    if rect.w > 0
        && rect.h > 0
        && rect.x >= 0
        && rect.y >= 0
        && i64::from(rect.x) + i64::from(rect.w) <= i64::from(width)
        && i64::from(rect.y) + i64::from(rect.h) <= i64::from(height)
    {
        Ok(())
    } else {
        Err("recording region is outside the screencopy output".into())
    }
}

/// Repeated full-output screencopy on the same connection that approved the recording probe.
pub struct ScreencopyFrames {
    rect: Rect,
    size: (u32, u32),
    output: usize,
    session: crate::wayland::Screencopy,
}

impl FrameSource for ScreencopyFrames {
    fn next_frame(&mut self) -> Result<Image, String> {
        self.next_frame_until(&AtomicBool::new(false))?
            .ok_or_else(|| "Wayland screencopy cancelled".into())
    }

    fn next_frame_until(&mut self, stop: &AtomicBool) -> Result<Option<Image>, String> {
        // Screencopy completion is observed here, at return; restamp so the
        // writer's deadline flush decision uses grab-completion time, not the
        // timestamp the session happened to set at buffer construction.
        Ok(self
            .session
            .capture_region_until(stop, self.output, self.rect, self.size)?
            // The session reports a per-frame failure inside the option: surface it as the
            // frame error instead of treating it as "no frame".
            .transpose()?
            .map(|mut image| {
                image.captured_at = Instant::now();
                image
            }))
    }

    fn recycle(&mut self, image: Image) {
        self.session.recycle(image);
    }
}

/// Repeated joined screencopy for a region that spans several outputs: each frame joins the part of
/// every touched output, on the connection that approved the probe.
pub struct JoinedFrames {
    canvas: Grid,
    touched: Vec<(usize, Grid)>,
    session: crate::wayland::Screencopy,
}

impl FrameSource for JoinedFrames {
    fn next_frame(&mut self) -> Result<Image, String> {
        self.next_frame_until(&AtomicBool::new(false))?
            .ok_or_else(|| "Wayland screencopy cancelled".into())
    }

    fn next_frame_until(&mut self, stop: &AtomicBool) -> Result<Option<Image>, String> {
        // As in `ScreencopyFrames`: restamp at grab completion, not at the session's buffer time.
        Ok(self
            .session
            .capture_joined_until(stop, self.canvas, &self.touched)?
            .map(|mut image| {
                image.captured_at = Instant::now();
                image
            }))
    }

    fn recycle(&mut self, image: Image) {
        self.session.recycle(image);
    }
}

/// Either backend, resolved on the capture worker.
pub enum Source {
    X11(X11Frames),
    Screencopy(ScreencopyFrames),
    Joined(JoinedFrames),
}

impl FrameSource for Source {
    fn next_frame(&mut self) -> Result<Image, String> {
        match self {
            Self::X11(source) => source.next_frame(),
            Self::Screencopy(source) => source.next_frame(),
            Self::Joined(source) => source.next_frame(),
        }
    }

    fn next_frame_until(&mut self, stop: &AtomicBool) -> Result<Option<Image>, String> {
        match self {
            Self::X11(source) => source.next_frame_until(stop),
            Self::Screencopy(source) => source.next_frame_until(stop),
            Self::Joined(source) => source.next_frame_until(stop),
        }
    }

    fn recycle(&mut self, image: Image) {
        match self {
            Self::X11(source) => source.recycle(image),
            Self::Screencopy(source) => source.recycle(image),
            Self::Joined(source) => source.recycle(image),
        }
    }
}

/// Transfers the approved Wayland source or opens an X11 connection on the capture worker. `rect`
/// is in pixels of the probe's frame: one output's frame reads that output, a region across
/// several outputs joins their parts into each frame.
pub fn frames(
    rect: Rect,
    probe: Option<crate::wayland::Probe>,
) -> Result<impl FnOnce() -> Result<Source, String> + Send, String> {
    if let Some(probe) = &probe {
        check_screencopy_rect(probe.grid.px, rect)?;
        // The joined canvas maps the whole region onto `rect`, so `rect` must start at the origin.
        if probe.outputs.len() > 1 && (rect.x, rect.y) != (0, 0) {
            return Err("joined recording frames must start at the frame origin".into());
        }
    }
    Ok(move || match probe {
        None => x11_frames(rect)().map(Source::X11),
        Some(probe) => Ok(if probe.outputs.len() == 1 {
            Source::Screencopy(ScreencopyFrames {
                rect,
                size: probe.grid.px,
                output: probe.outputs[0].0,
                session: probe.session,
            })
        } else {
            Source::Joined(JoinedFrames {
                canvas: Grid {
                    rect: probe.region,
                    px: (rect.w, rect.h),
                },
                touched: probe.outputs,
                session: probe.session,
            })
        }),
    })
}

/// Exact user-facing diagnostic for a missing ffmpeg binary.
pub fn ffmpeg_missing_message() -> &'static str {
    "screen recording needs ffmpeg on PATH (not found); screenshots work without it"
}

/// Maps a real `ffmpeg` spawn failure to the degrade message. There is no `ffmpeg -version`
/// preflight: the spawn itself is the availability check, and screenshots never need ffmpeg.
pub fn ffmpeg_spawn_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => ffmpeg_missing_message().to_owned(),
        _ => format!("ffmpeg unavailable: {error}"),
    }
}

/// ffmpeg arguments that read raw RGBA from stdin and encode to `ext`. The caller appends the output path.
pub fn encoder_args(
    ext: &str,
    fps: u32,
    size: (u32, u32),
    audio: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend([
        "-video_size".into(),
        format!("{}x{}", size.0, size.1),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "-".into(),
    ]);
    match audio {
        Some(source) => args.extend(["-f", "pulse", "-i", source, "-shortest"].map(str::to_owned)),
        None => args.push("-an".into()),
    }
    match ext {
        "mp4" => args.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
            ]
            .map(str::to_owned),
        ),
        "webm" => args.extend(
            [
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
            ]
            .map(str::to_owned),
        ),
        "gif" => args.extend(
            [
                "-filter_complex",
                "[0:v]split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=new=1",
            ]
            .map(str::to_owned),
        ),
        other => return Err(format!("unsupported recording format: {other}")),
    }
    Ok(args)
}

/// Enough for ffmpeg's final messages; older output is dropped.
const TAIL_BYTES: usize = 4096;
/// Longest failure cause quoted from ffmpeg, in characters.
const CAUSE_CHARS: usize = 160;

/// Keeps the last `TAIL_BYTES` of ffmpeg's stderr, so a failed recording can name its cause.
#[derive(Debug, Default)]
pub struct StderrTail {
    bytes: VecDeque<u8>,
}

impl StderrTail {
    pub fn push(&mut self, chunk: &[u8]) {
        let chunk = &chunk[chunk.len().saturating_sub(TAIL_BYTES)..];
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(TAIL_BYTES);
        self.bytes.drain(..overflow);
        self.bytes.extend(chunk);
    }

    /// The last line naming an error, else the last line. Carriage returns end a line too, since
    /// ffmpeg rewrites its progress line in place. Control characters are removed and the result
    /// is capped at `CAUSE_CHARS` characters.
    pub fn last_error_line(&self) -> Option<String> {
        let bytes: Vec<u8> = self.bytes.iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let line = lines
            .iter()
            .rev()
            .copied()
            .find(|line| names_error(line))
            .or_else(|| lines.last().copied())?;
        let cause: String = line
            .chars()
            .filter(|c| !c.is_control())
            .take(CAUSE_CHARS)
            .collect();
        let cause = cause.trim();
        (!cause.is_empty()).then(|| cause.to_owned())
    }
}

fn names_error(line: &str) -> bool {
    let lower = line.to_lowercase();
    ["error", "no space", "invalid", "failed", "not found"]
        .iter()
        .any(|word| lower.contains(word))
}

#[cfg(test)]
mod stderr_tail_tests {
    use super::*;

    #[test]
    fn tail_keeps_only_the_last_bytes() {
        let mut tail = StderrTail::default();
        let mut chunk = vec![b'a'; 4000];
        chunk.extend(vec![b'b'; 1000]);
        tail.push(&chunk);
        assert_eq!(tail.bytes.len(), TAIL_BYTES);
        assert_eq!(tail.bytes.iter().filter(|&&b| b == b'b').count(), 1000);
        // Many small chunks keep the same final window as one large chunk.
        let mut split = StderrTail::default();
        for piece in chunk.chunks(7) {
            split.push(piece);
        }
        assert!(split.bytes.iter().eq(tail.bytes.iter()));
    }

    #[test]
    fn error_line_is_found_past_progress_output() {
        let mut tail = StderrTail::default();
        tail.push(b"frame=1\n[out] No space left on device\n");
        assert_eq!(
            tail.last_error_line().as_deref(),
            Some("[out] No space left on device")
        );
        let mut progress = StderrTail::default();
        progress.push(b"frame=1 fps=0\rframe=2 fps=0\rframe=3\n");
        assert_eq!(progress.last_error_line().as_deref(), Some("frame=3"));
    }

    #[test]
    fn empty_or_blank_output_has_no_cause() {
        assert_eq!(StderrTail::default().last_error_line(), None);
        let mut blank = StderrTail::default();
        blank.push(b"\n\r\n  \n");
        assert_eq!(blank.last_error_line(), None);
    }

    #[test]
    fn control_characters_go_and_length_is_capped_by_characters() {
        let mut tail = StderrTail::default();
        let text = format!("warning\u{7}\u{1b}{}", "é".repeat(300));
        tail.push(text.as_bytes());
        let cause = tail.last_error_line().expect("a cause");
        assert_eq!(cause.chars().count(), CAUSE_CHARS);
        assert!(cause.chars().all(|c| !c.is_control()), "{cause:?}");
        assert!(cause.starts_with("warningé"), "{cause:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame `n` has its counter in the first byte, so writer order is observable.
    struct Counter {
        next: u8,
        pause: Duration,
    }

    impl FrameSource for Counter {
        fn next_frame(&mut self) -> Result<Image, String> {
            thread::sleep(self.pause);
            let value = self.next;
            self.next = self.next.wrapping_add(1);
            Ok(Image {
                width: 1,
                height: 1,
                rgba: vec![value, 0, 0, 255],
                captured_at: Instant::now(),
            })
        }
    }

    fn counter(pause: Duration) -> impl FnOnce() -> Result<Counter, String> {
        move || Ok(Counter { next: 0, pause })
    }

    /// Writer that records frame counters and can be made slow.
    struct Recorder {
        seen: Vec<u8>,
        pause: Duration,
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            thread::sleep(self.pause);
            self.seen.push(buf[0]);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl FrameSink for Recorder {}
    impl FrameSink for Vec<u8> {}

    /// Pipe that reports `WouldBlock` for its first `blocked` writes. Each wait sleeps for its full
    /// timeout, as a real `poll` on a full pipe would, and is recorded.
    struct Pipe {
        blocked: u32,
        accepted: usize,
        waits: Vec<Duration>,
    }

    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.blocked > 0 {
                self.blocked -= 1;
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            self.accepted += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl FrameSink for Pipe {
        fn wait_writable(&mut self, timeout: Duration) -> std::io::Result<()> {
            self.waits.push(timeout);
            thread::sleep(timeout);
            Ok(())
        }
    }

    #[test]
    fn full_pipe_waits_in_wait_writable_capped_per_wakeup() {
        let mut pipe = Pipe {
            blocked: 3,
            accepted: 0,
            waits: Vec::new(),
        };
        let stop = AtomicBool::new(false);
        let result = write_frame(&mut pipe, &[7u8; 10], &stop, None).expect("write");
        assert_eq!(result, (true, 10));
        assert_eq!(pipe.accepted, 10);
        assert_eq!(pipe.waits.len(), 3, "{:?}", pipe.waits);
        assert!(
            pipe.waits.iter().all(|wait| *wait <= WRITABLE_WAIT_CAP),
            "{:?}",
            pipe.waits
        );
    }

    #[test]
    fn writable_wait_never_outlasts_the_recording_deadline() {
        let mut pipe = Pipe {
            blocked: u32::MAX,
            accepted: 0,
            waits: Vec::new(),
        };
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let deadline = started + Duration::from_millis(20);
        let result = write_frame(&mut pipe, &[7u8; 10], &stop, Some(deadline)).expect("write");
        assert_eq!(result, (false, 0));
        assert_eq!(pipe.accepted, 0);
        assert_ne!(pipe.waits.len(), 0);
        assert!(
            pipe.waits
                .iter()
                .all(|wait| *wait <= Duration::from_millis(20)),
            "{:?}",
            pipe.waits
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn frame_period_is_fixed_and_never_zero() {
        assert_eq!(frame_period(30), Duration::from_nanos(33_333_333));
        assert_eq!(frame_period(0), Duration::from_secs(1));
        assert_eq!(frame_period(u32::MAX), Duration::from_nanos(1));
    }

    #[test]
    fn recording_rejects_rects_outside_the_probed_output() {
        let probe = (100, 50);
        let inside = Rect {
            x: 10,
            y: 5,
            w: 20,
            h: 10,
        };
        assert!(check_screencopy_rect(probe, inside).is_ok());
        for rect in [
            Rect { x: 90, ..inside },
            Rect { x: -1, ..inside },
            Rect { w: 0, ..inside },
        ] {
            assert!(check_screencopy_rect(probe, rect).is_err());
        }
    }

    /// Source that counts frames handed back after encoding.
    struct Recycling {
        next: u8,
        recycled: Arc<AtomicUsize>,
    }

    impl FrameSource for Recycling {
        fn next_frame(&mut self) -> Result<Image, String> {
            thread::sleep(Duration::from_millis(5));
            let value = self.next;
            self.next = self.next.wrapping_add(1);
            Ok(Image {
                width: 1,
                height: 1,
                rgba: vec![value, 0, 0, 255],
                captured_at: Instant::now(),
            })
        }

        fn recycle(&mut self, image: Image) {
            assert_eq!(image.rgba.len(), 4);
            self.recycled.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn encoded_frames_are_returned_to_the_source_for_reuse() {
        let recycled = Arc::new(AtomicUsize::new(0));
        let make = {
            let recycled = Arc::clone(&recycled);
            move || Ok(Recycling { next: 0, recycled })
        };
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let duration = Duration::from_millis(150);
        let stats = run(make, &mut sink, 100, duration, &stop).expect("recording");
        let returned = recycled.load(Ordering::SeqCst) as u64;
        assert!(stats.written >= 3, "{stats:?}");
        assert!(returned >= 1, "no frame was recycled: {stats:?}");
        assert!(returned <= stats.written, "{returned} > {stats:?}");
    }

    #[test]
    fn fast_writer_receives_every_frame_in_capture_order() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::from_millis(5)),
            &mut sink,
            100,
            Duration::from_millis(150),
            &stop,
        )
        .expect("recording");
        assert!(stats.written >= 5, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert_eq!(stats.written as usize, sink.seen.len());
        assert!(
            sink.seen.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "out of order: {:?}",
            sink.seen
        );
    }

    #[test]
    fn slow_writer_drops_ticks_without_wasting_captures() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::from_millis(40),
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::ZERO),
            &mut sink,
            200,
            Duration::from_millis(400),
            &stop,
        )
        .expect("recording");
        assert!(stats.dropped > 0, "{stats:?}");
        assert!(stats.dropped > stats.captured, "{stats:?}");
        // A capture only happens when the slot is free, so none is grabbed just to be discarded.
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert!(
            stats.written < 80,
            "400 ms at 200 fps is 80 ticks: {stats:?}"
        );
        assert!(
            sink.seen.windows(2).all(|w| w[1] == w[0].wrapping_add(1)),
            "captures must be contiguous when none are wasted: {:?}",
            sink.seen
        );
    }

    #[test]
    fn no_capture_is_attempted_while_the_slot_is_full() {
        // The wall has room for 20 captures; 300 ms at 200 fps is 60 ticks, all of which the
        // old capture-then-send loop would spend even though the slow writer rejects most.
        struct Limited {
            left: std::cell::Cell<u8>,
        }
        impl FrameSource for Limited {
            fn next_frame(&mut self) -> Result<Image, String> {
                let left = self.left.get();
                assert!(left > 0, "capture attempted while the writer slot was full");
                self.left.set(left - 1);
                Ok(Image {
                    width: 1,
                    height: 1,
                    rgba: vec![left, 0, 0, 255],
                    captured_at: Instant::now(),
                })
            }
        }
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::from_millis(30),
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            || {
                Ok(Limited {
                    left: std::cell::Cell::new(20),
                })
            },
            &mut sink,
            200,
            Duration::from_millis(300),
            &stop,
        )
        .expect("recording");
        assert!(stats.captured <= 20, "{stats:?}");
        assert!(stats.dropped > 0, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
    }

    #[test]
    fn final_frame_is_flushed_when_recording_ends() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let stats = run(
            counter(Duration::ZERO),
            &mut sink,
            50,
            Duration::from_millis(100),
            &stop,
        )
        .expect("recording");
        assert!(stats.written >= 3, "{stats:?}");
        assert_eq!(stats.captured, stats.written, "{stats:?}");
        assert_eq!(stats.written as usize, sink.seen.len());
    }

    #[test]
    fn stop_set_mid_recording_ends_it_by_disconnect() {
        struct StopAfter<'a> {
            stop: &'a AtomicBool,
            left: u8,
        }
        impl FrameSource for StopAfter<'_> {
            fn next_frame(&mut self) -> Result<Image, String> {
                self.left -= 1;
                if self.left == 0 {
                    self.stop.store(true, Ordering::Relaxed);
                }
                Ok(Image {
                    width: 1,
                    height: 1,
                    rgba: vec![self.left, 0, 0, 255],
                    captured_at: Instant::now(),
                })
            }
        }
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let stats = run(
            || {
                Ok(StopAfter {
                    stop: &stop,
                    left: 3,
                })
            },
            &mut sink,
            100,
            Duration::from_secs(30),
            &stop,
        )
        .expect("recording");
        assert!(started.elapsed() < Duration::from_secs(5), "{stats:?}");
        assert!(stats.written >= 1 && stats.written <= 3, "{stats:?}");
        assert_eq!(stats.written as usize, sink.seen.len());
    }

    #[test]
    fn stop_flag_ends_recording_before_the_first_frame() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(true);
        let stats = run(
            || -> Result<Counter, String> { panic!("must not open a cancelled source") },
            &mut sink,
            30,
            Duration::from_secs(10),
            &stop,
        )
        .expect("stop");
        assert_eq!(stats, Stats::default());
        assert_eq!(sink.seen, []);
    }

    #[test]
    fn user_stop_cancels_a_capture_in_flight() {
        struct Pending<'a>(&'a AtomicBool);
        impl FrameSource for Pending<'_> {
            fn next_frame(&mut self) -> Result<Image, String> {
                panic!("expected a cancellable capture");
            }

            fn next_frame_until(
                &mut self,
                cancelled: &AtomicBool,
            ) -> Result<Option<Image>, String> {
                self.0.store(true, Ordering::Relaxed);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !cancelled.load(Ordering::Relaxed) {
                    if Instant::now() >= deadline {
                        return Err("capture was never cancelled".into());
                    }
                    thread::park_timeout(Duration::from_millis(25));
                }
                Ok(None)
            }
        }
        let stop = AtomicBool::new(false);
        let stats = run(
            || Ok(Pending(&stop)),
            &mut Vec::<u8>::new(),
            1,
            Duration::from_secs(30),
            &stop,
        )
        .unwrap();
        assert_eq!(stats, Stats::default());
    }

    #[test]
    fn duration_bounds_the_recording() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        run(
            counter(Duration::ZERO),
            &mut sink,
            60,
            Duration::from_millis(100),
            &stop,
        )
        .expect("recording");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn source_failure_is_reported_not_swallowed() {
        struct Broken;
        impl FrameSource for Broken {
            fn next_frame(&mut self) -> Result<Image, String> {
                Err("capture rectangle offscreen".into())
            }
        }
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let error = run(|| Ok(Broken), &mut sink, 30, Duration::from_secs(5), &stop).unwrap_err();
        assert_eq!(error, "capture rectangle offscreen");
    }

    #[test]
    fn factory_failure_is_reported() {
        let mut sink = Recorder {
            seen: Vec::new(),
            pause: Duration::ZERO,
        };
        let stop = AtomicBool::new(false);
        let error = run(
            || Err::<Counter, _>("no X connection".to_owned()),
            &mut sink,
            30,
            Duration::from_secs(5),
            &stop,
        )
        .unwrap_err();
        assert_eq!(error, "no X connection");
    }

    #[test]
    fn writer_failure_stops_capture_promptly() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("pipe closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl FrameSink for Full {}
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let error = run(
            counter(Duration::from_millis(2)),
            &mut Full,
            100,
            Duration::from_secs(30),
            &stop,
        )
        .unwrap_err();
        assert!(error.contains("pipe closed"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn mp4_webm_and_gif_use_their_codecs() {
        let mp4 = encoder_args("mp4", 30, (1920, 1080), None)
            .unwrap()
            .join(" ");
        assert!(
            mp4.contains("-video_size 1920x1080")
                && mp4.contains("libx264")
                && mp4.contains("yuv420p")
        );
        assert!(
            mp4.ends_with("-an -c:v libx264 -preset ultrafast -crf 20 -pix_fmt yuv420p"),
            "{mp4}"
        );
        let webm = encoder_args("webm", 30, (640, 480), None)
            .unwrap()
            .join(" ");
        assert!(webm.contains("libvpx-vp9") && webm.contains("realtime"));
        let gif = encoder_args("gif", 15, (640, 480), None).unwrap().join(" ");
        assert!(gif.contains("palettegen=stats_mode=single") && gif.contains("paletteuse=new=1"));
        assert!(gif.contains("-framerate 15"));
        assert!(!gif.contains("libx264"));
    }

    #[test]
    fn audio_source_is_opt_in_and_stops_with_video() {
        let off = encoder_args("mp4", 30, (64, 64), None).unwrap();
        assert!(off.contains(&"-an".to_owned()));
        let on = encoder_args("mp4", 30, (64, 64), Some("alsa_output.monitor")).unwrap();
        assert!(!on.contains(&"-an".to_owned()));
        assert!(on.windows(2).any(|w| w == ["-i", "alsa_output.monitor"]));
        assert!(on.contains(&"-shortest".to_owned()));
    }

    #[test]
    fn unknown_format_is_rejected_before_encoding() {
        assert!(encoder_args("avi", 30, (64, 64), None).is_err());
    }

    #[test]
    fn permit_guard_restores_on_full_disconnect_and_panic() {
        let permits = Arc::new(AtomicUsize::new(1));
        // Disconnected-style early break: the guard drops while still armed.
        {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            assert_eq!(permits.load(Ordering::SeqCst), 0);
        }
        assert_eq!(permits.load(Ordering::SeqCst), 1);
        // Full-style path uses the same restore.
        {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
        }
        assert_eq!(permits.load(Ordering::SeqCst), 1);
        // Successful send leaves the slot with the writer until it receives the frame.
        {
            let Some(guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            guard.disarm();
        }
        assert_eq!(permits.load(Ordering::SeqCst), 0);
        // A panic in next_frame unwinds through the armed guard and restores the slot.
        permits.store(1, Ordering::SeqCst);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(_guard) = PermitGuard::take(&permits) else {
                panic!("free slot expected");
            };
            panic!("capture failed");
        }));
        assert!(result.is_err());
        assert_eq!(permits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_ffmpeg_spawn_error_keeps_the_exact_degrade_message() {
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "ffmpeg");
        assert_eq!(
            ffmpeg_spawn_error(&missing),
            "screen recording needs ffmpeg on PATH (not found); screenshots work without it"
        );
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "ffmpeg");
        assert!(ffmpeg_spawn_error(&denied).starts_with("ffmpeg unavailable:"));
    }
}
