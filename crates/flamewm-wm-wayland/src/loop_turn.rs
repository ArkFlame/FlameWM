//! Wall and CPU time of one event-loop turn (poll wake to the end of the post-dispatch callback) and
//! the longest named step inside it. A turn that overran the frame budget is reported by the
//! slow-frame log, so a stall outside the paint path is attributed too. Steps are not meant to nest:
//! the longest one wins, so an outer guard would hide its inner ones.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// One finished loop turn. `step` is `("-", 0)` when no named step ran.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) struct Turn {
    pub(crate) total: Duration,
    /// Far below `total` means the loop blocked or was preempted.
    pub(crate) cpu: Duration,
    pub(crate) step: (&'static str, Duration),
}

thread_local! {
    static STARTED: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
    static STEP: Cell<(&'static str, Duration)> = const { Cell::new(("-", Duration::ZERO)) };
}

/// CPU time of the calling thread.
pub(crate) fn thread_cpu() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}

/// The poll returned and event handling starts.
pub(crate) fn begin() {
    STARTED.set(Some((Instant::now(), thread_cpu())));
    STEP.set(("-", Duration::ZERO));
}

/// Keeps `name` if it is the longest step of the turn so far.
pub(crate) fn record(name: &'static str, elapsed: Duration) {
    if elapsed > STEP.get().1 {
        STEP.set((name, elapsed));
    }
}

/// Times a step from this call until the returned guard is dropped.
pub(crate) fn timed(name: &'static str) -> Timed {
    Timed {
        name,
        started: Instant::now(),
    }
}

pub(crate) struct Timed {
    name: &'static str,
    started: Instant,
}

impl Drop for Timed {
    fn drop(&mut self) {
        record(self.name, self.started.elapsed());
    }
}

/// Closes the turn; `None` when no `begin` preceded it.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn end() -> Option<Turn> {
    let (started, cpu) = STARTED.take()?;
    Some(Turn {
        total: started.elapsed(),
        cpu: thread_cpu().saturating_sub(cpu),
        step: STEP.get(),
    })
}
