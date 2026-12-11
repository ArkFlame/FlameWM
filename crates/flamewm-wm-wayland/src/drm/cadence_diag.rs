//! Env-gated cadence counters for the V14 "default path" trace (`FLAMEWM_CADENCE_DIAG=1`).
//!
//! Off by default: every entry point returns after one `OnceLock<bool>` load. The arithmetic lives in
//! [`Counters`] (pure, unit-tested); the free functions feed one process-wide instance from the DRM
//! loop. Output is one `eprintln!` summary line every [`SUMMARY_VBLANKS`] vblanks.
//!
//! Known limits: `queued_seq` is a single slot, so with several outputs in flight it tracks the last
//! queued one. A failed vblank retires one in-flight flip via [`on_failed`], as `Presented` does.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::state::FrameDecision;

/// Vblanks between summary lines.
pub(crate) const SUMMARY_VBLANKS: u64 = 300;

/// Outputs tracked for queue-gap spacing. An output past this index is counted but not spaced.
pub(crate) const OUTPUT_SLOTS: usize = 8;

/// `FLAMEWM_CADENCE_DIAG=1` turns the counters on. Read once per process.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_CADENCE_DIAG").is_ok_and(|value| value == "1"))
}

/// C1: vblank-sequence delta between queue and present, buckets `{1, 2, 3+}`. A zero delta is
/// impossible for a presented flip; it is counted with 1 rather than dropped.
pub(crate) fn seq_delta_bucket(delta: u32) -> usize {
    match delta {
        0 | 1 => 0,
        2 => 1,
        _ => 2,
    }
}

/// C2: `(render + fence wait) / period`, buckets `<0.5, <0.9, <1.0, <1.5, >=1.5`.
pub(crate) fn ratio_bucket(ratio: f64) -> usize {
    if ratio < 0.5 {
        0
    } else if ratio < 0.9 {
        1
    } else if ratio < 1.0 {
        2
    } else if ratio < 1.5 {
        3
    } else {
        4
    }
}

/// C3/C4: milliseconds since the last vblank, buckets `0-1, 1-4, 4-8, 8+`.
pub(crate) fn phase_bucket(ms: f64) -> usize {
    if ms < 1.0 {
        0
    } else if ms < 4.0 {
        1
    } else if ms < 8.0 {
        2
    } else {
        3
    }
}

/// C6: true when two queue calls on one output are at least 1.5 vblank periods apart
/// (`gap >= 1.5 * period`, integer form). An unknown (zero) period is never a gap.
pub(crate) fn is_double_gap(gap_us: u64, period_us: u64) -> bool {
    period_us > 0 && gap_us.saturating_mul(2) >= period_us.saturating_mul(3)
}

/// True when a queue lands at least one refresh period after the last vblank (`since >= period`).
/// An unknown (zero) period is never late.
pub(crate) fn is_late_queue(since_vblank_us: u64, period_us: u64) -> bool {
    period_us > 0 && since_vblank_us >= period_us
}

/// Whole microseconds of `duration`, saturating at `u64::MAX`.
pub(crate) fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// Pure counter set. `ZERO` is const so the global can start empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Counters {
    pub vblanks: u64,
    /// C1 `{1, 2, 3+}` vblank-sequence delta, queue to present.
    pub c1: [u64; 3],
    /// C2 `(X+Y)/P` ratio buckets, one entry per Draw.
    pub c2: [u64; 5],
    pub c2_draws: u64,
    /// C3 callback send phase since the last vblank.
    pub c3: [u64; 4],
    /// C3 surfaces that owed a callback and were suppressed by the covered throttle.
    pub c3_suppressed: u64,
    /// C4 commit-driven redraw request phase since the last vblank.
    pub c4: [u64; 4],
    pub c4_requests: u64,
    /// C4 requests that arrived while a frame was in flight.
    pub c4_queued: u64,
    /// C5 per output per paint pass: `[Draw, Deferred, CallbackOnly, Idle]`.
    pub c5: [u64; 4],
    /// Lost vblanks: no flip in flight when the vblank arrived, and the output was dirty or owed a retry.
    pub c4_lost: u64,
    /// Paint start to `queue_frame` latency in microseconds: last, max and count of the window.
    pub c5_qlat_last_us: u64,
    pub c5_qlat_max_us: u64,
    pub c5_qlat_n: u64,
    /// Queue calls on one output spaced at least 1.5 vblank periods apart.
    pub c6_gap2: u64,
    /// Queue calls at least one refresh period after the last vblank (queued too late for the next flip).
    pub late_queue: u64,
    /// Kernel vblank timestamp to handler time in microseconds: last and max of the window.
    pub c7_skew_last_us: u64,
    pub c7_skew_max_us: u64,
}

impl Counters {
    pub(crate) const ZERO: Self = Self {
        vblanks: 0,
        c1: [0; 3],
        c2: [0; 5],
        c2_draws: 0,
        c3: [0; 4],
        c3_suppressed: 0,
        c4: [0; 4],
        c4_requests: 0,
        c4_queued: 0,
        c5: [0; 4],
        c4_lost: 0,
        c5_qlat_last_us: 0,
        c5_qlat_max_us: 0,
        c5_qlat_n: 0,
        c6_gap2: 0,
        late_queue: 0,
        c7_skew_last_us: 0,
        c7_skew_max_us: 0,
    };

    /// Counts one vblank. Returns true when this vblank closes a summary window.
    pub(crate) fn record_vblank(&mut self) -> bool {
        self.vblanks += 1;
        self.vblanks.is_multiple_of(SUMMARY_VBLANKS)
    }

    pub(crate) fn record_present_delta(&mut self, delta: u32) {
        self.c1[seq_delta_bucket(delta)] += 1;
    }

    /// `render_ms` is X (paint), `fence_ms` is Y (bounded fence wait this pass), `period_ms` is P.
    /// A non-positive period has no meaningful ratio and is skipped.
    pub(crate) fn record_draw(&mut self, render_ms: f64, fence_ms: f64, period_ms: f64) {
        if period_ms <= 0.0 {
            return;
        }
        self.c2[ratio_bucket((render_ms + fence_ms) / period_ms)] += 1;
        self.c2_draws += 1;
    }

    pub(crate) fn record_callback_send(&mut self, phase_ms: f64) {
        self.c3[phase_bucket(phase_ms)] += 1;
    }

    pub(crate) fn record_suppressed(&mut self) {
        self.c3_suppressed += 1;
    }

    pub(crate) fn record_request(&mut self, phase_ms: f64, queued: bool) {
        self.c4[phase_bucket(phase_ms)] += 1;
        self.c4_requests += 1;
        if queued {
            self.c4_queued += 1;
        }
    }

    pub(crate) fn record_lost(&mut self) {
        self.c4_lost += 1;
    }

    pub(crate) fn record_queue_latency(&mut self, us: u64) {
        self.c5_qlat_last_us = us;
        self.c5_qlat_max_us = self.c5_qlat_max_us.max(us);
        self.c5_qlat_n += 1;
    }

    pub(crate) fn record_gap(&mut self, double: bool) {
        if double {
            self.c6_gap2 += 1;
        }
    }

    pub(crate) fn record_late_queue(&mut self) {
        self.late_queue += 1;
    }

    pub(crate) fn record_skew(&mut self, us: u64) {
        self.c7_skew_last_us = us;
        self.c7_skew_max_us = self.c7_skew_max_us.max(us);
    }

    pub(crate) fn record_plan(&mut self, decision: FrameDecision) {
        let slot = match decision {
            FrameDecision::Draw => 0,
            FrameDecision::Deferred => 1,
            FrameDecision::CallbackOnly => 2,
            FrameDecision::Idle => 3,
        };
        self.c5[slot] += 1;
    }

    /// One `flamewm-wayland:` line, same style as the other stats lines in `drm/mod.rs`.
    pub(crate) fn summary_line(&self) -> String {
        format!(
            "flamewm-wayland: cadence vblanks={} c1_delta[1,2,3+]={} \
             c2_ratio[<.5,<.9,<1,<1.5,>=1.5]={} c2_draws={} \
             c3_phase[0-1,1-4,4-8,8+]={} c3_suppressed={} \
             c4_phase[0-1,1-4,4-8,8+]={} c4_requests={} c4_queued={} \
             c5[draw,deferred,callback,idle]={} c4_lost={} \
             c5_qlat_last_us={} c5_qlat_max_us={} c5_qlat_n={} \
             c6_gap2={} late_queue={} c7_skew_last_us={} c7_skew_max_us={}",
            self.vblanks,
            list(&self.c1),
            list(&self.c2),
            self.c2_draws,
            list(&self.c3),
            self.c3_suppressed,
            list(&self.c4),
            self.c4_requests,
            self.c4_queued,
            list(&self.c5),
            self.c4_lost,
            self.c5_qlat_last_us,
            self.c5_qlat_max_us,
            self.c5_qlat_n,
            self.c6_gap2,
            self.late_queue,
            self.c7_skew_last_us,
            self.c7_skew_max_us,
        )
    }
}

fn list<const N: usize>(values: &[u64; N]) -> String {
    values
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Process-wide state. Mutated only from the DRM loop and the redraw request path.
struct Shared {
    counters: Counters,
    last_vblank: Option<Instant>,
    last_seq: Option<u32>,
    queued_seq: Option<u32>,
    in_flight: u32,
    /// Last `queue_frame` instant per output slot, for C6 spacing. Survives summary windows.
    last_queue: [Option<Instant>; OUTPUT_SLOTS],
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    counters: Counters::ZERO,
    last_vblank: None,
    last_seq: None,
    queued_seq: None,
    in_flight: 0,
    last_queue: [None; OUTPUT_SLOTS],
});

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let mut guard = SHARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

fn phase_ms(shared: &Shared) -> Option<f64> {
    shared
        .last_vblank
        .map(|at| at.elapsed().as_secs_f64() * 1000.0)
}

/// Called at the top of every vblank, before the flip state is applied. `lost` is evaluated only
/// when enabled and reports "no flip in flight and the output is dirty or owed a retry" (C4 lost).
/// Prints and resets the window when it closes.
pub(crate) fn on_vblank(seq: Option<u32>, lost: impl FnOnce() -> bool) {
    if !enabled() {
        return;
    }
    let summary = with(|shared| {
        shared.last_vblank = Some(Instant::now());
        if seq.is_some() {
            shared.last_seq = seq;
        }
        if lost() {
            shared.counters.record_lost();
        }
        if shared.counters.record_vblank() {
            let line = shared.counters.summary_line();
            shared.counters = Counters::ZERO;
            Some(line)
        } else {
            None
        }
    });
    if let Some(line) = summary {
        eprintln!("{line}");
    }
}

/// Called when an atomic commit is queued (C1 start). `started` is this pass's paint start (C5
/// latency), `slot` the output index for C6 spacing, `period` the output's refresh interval (read
/// only when enabled).
pub(crate) fn on_queued(slot: usize, started: Instant, period: impl FnOnce() -> Duration) {
    if !enabled() {
        return;
    }
    let period_us = micros(period());
    with(|shared| {
        let now = Instant::now();
        shared.queued_seq = shared.last_seq;
        shared.in_flight += 1;
        shared
            .counters
            .record_queue_latency(micros(now.saturating_duration_since(started)));
        if let Some(last_vblank) = shared.last_vblank {
            let since_vblank = micros(now.saturating_duration_since(last_vblank));
            if is_late_queue(since_vblank, period_us) {
                shared.counters.record_late_queue();
            }
        }
        if let Some(last) = shared.last_queue.get_mut(slot) {
            if let Some(prev) = last.replace(now) {
                let gap = micros(now.saturating_duration_since(prev));
                shared.counters.record_gap(is_double_gap(gap, period_us));
            }
        }
    });
}

/// C7: handler time minus the kernel's `CLOCK_MONOTONIC` vblank stamp. `kernel` is `None` for a
/// realtime-stamped or missing timestamp, which is not counted. Read only when enabled.
pub(crate) fn note_kernel_stamp(kernel: impl FnOnce() -> Option<Duration>) {
    if !enabled() {
        return;
    }
    let Some(kernel) = kernel() else {
        return;
    };
    let now: Duration = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
        .now()
        .into();
    with(|shared| {
        shared
            .counters
            .record_skew(micros(now.saturating_sub(kernel)))
    });
}

/// Called when a queued flip is presented at vblank `seq` (C1 end).
pub(crate) fn on_presented(seq: Option<u32>) {
    if !enabled() {
        return;
    }
    with(|shared| {
        retire_in_flight(shared);
        if let (Some(queued), Some(now)) = (shared.queued_seq.take(), seq) {
            shared
                .counters
                .record_present_delta(now.wrapping_sub(queued));
        }
    });
}

/// Called when a queued flip fails at vblank (`frame_submitted` error). It is no longer in flight,
/// so the count must drop even though no present delta is recorded.
pub(crate) fn on_failed() {
    if !enabled() {
        return;
    }
    with(retire_in_flight);
}

/// Retires one in-flight flip. Saturates at zero so a stray vblank cannot wrap the count.
fn retire_in_flight(shared: &mut Shared) {
    shared.in_flight = shared.in_flight.saturating_sub(1);
}

/// C2 per Draw. `fence_wait_ms` is this pass's bounded wait; `period` is read only when enabled.
pub(crate) fn record_draw(
    render: Duration,
    fence_wait_ms: u128,
    period: impl FnOnce() -> Duration,
) {
    if !enabled() {
        return;
    }
    let period_ms = period().as_secs_f64() * 1000.0;
    let render_ms = render.as_secs_f64() * 1000.0;
    let fence_ms = u64::try_from(fence_wait_ms).unwrap_or(u64::MAX) as f64;
    with(|shared| shared.counters.record_draw(render_ms, fence_ms, period_ms));
}

/// C5: outcome of one paint pass, one entry per output.
pub(crate) fn record_plans(decisions: &[FrameDecision]) {
    if !enabled() {
        return;
    }
    with(|shared| {
        for &decision in decisions {
            shared.counters.record_plan(decision);
        }
    });
}

/// C3 at the start of a callback send. Phase is measured from the last vblank.
pub(crate) fn note_callback_send() {
    if !enabled() {
        return;
    }
    with(|shared| {
        if let Some(ms) = phase_ms(shared) {
            shared.counters.record_callback_send(ms);
        }
    });
}

/// C3 suppression, per toplevel. `owed_and_covered` is evaluated only when enabled.
pub(crate) fn note_throttled(owed_and_covered: impl FnOnce() -> bool) {
    if !enabled() {
        return;
    }
    if owed_and_covered() {
        with(|shared| shared.counters.record_suppressed());
    }
}

/// C4 at a commit-driven redraw request. `queued` is true when any output has a flip in flight.
pub(crate) fn record_request() {
    if !enabled() {
        return;
    }
    with(|shared| {
        let queued = shared.in_flight > 0;
        if let Some(ms) = phase_ms(shared) {
            shared.counters.record_request(ms, queued);
        } else {
            shared.counters.record_request(0.0, queued);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seq_delta_buckets_are_one_two_three_plus() {
        assert_eq!(seq_delta_bucket(1), 0);
        assert_eq!(seq_delta_bucket(2), 1);
        assert_eq!(seq_delta_bucket(3), 2);
        assert_eq!(seq_delta_bucket(9), 2);
        assert_eq!(seq_delta_bucket(0), 0);
    }

    #[test]
    fn ratio_buckets_match_thresholds() {
        assert_eq!(ratio_bucket(0.0), 0);
        assert_eq!(ratio_bucket(0.49), 0);
        assert_eq!(ratio_bucket(0.5), 1);
        assert_eq!(ratio_bucket(0.89), 1);
        assert_eq!(ratio_bucket(0.9), 2);
        assert_eq!(ratio_bucket(0.99), 2);
        assert_eq!(ratio_bucket(1.0), 3);
        assert_eq!(ratio_bucket(1.49), 3);
        assert_eq!(ratio_bucket(1.5), 4);
        assert_eq!(ratio_bucket(3.0), 4);
    }

    #[test]
    fn phase_buckets_match_thresholds() {
        assert_eq!(phase_bucket(0.0), 0);
        assert_eq!(phase_bucket(0.99), 0);
        assert_eq!(phase_bucket(1.0), 1);
        assert_eq!(phase_bucket(3.99), 1);
        assert_eq!(phase_bucket(4.0), 2);
        assert_eq!(phase_bucket(7.99), 2);
        assert_eq!(phase_bucket(8.0), 3);
    }

    #[test]
    fn draw_ratio_is_render_plus_fence_over_period() {
        let mut counters = Counters::ZERO;
        // (6 + 4) / 16.67 = 0.6 -> bucket 1
        counters.record_draw(6.0, 4.0, 16.67);
        // Non-positive period is skipped entirely.
        counters.record_draw(6.0, 4.0, 0.0);
        assert_eq!(counters.c2, [0, 1, 0, 0, 0]);
        assert_eq!(counters.c2_draws, 1);
    }

    #[test]
    fn vblank_window_closes_every_300() {
        let mut counters = Counters::ZERO;
        for _ in 0..299 {
            assert!(!counters.record_vblank());
        }
        assert!(counters.record_vblank());
        assert_eq!(counters.vblanks, 300);
    }

    #[test]
    fn summary_line_formats_every_counter() {
        let counters = Counters {
            vblanks: 300,
            c1: [1, 2, 3],
            c2: [0, 1, 2, 3, 4],
            c2_draws: 10,
            c3: [5, 6, 7, 8],
            c3_suppressed: 9,
            c4: [1, 0, 0, 2],
            c4_requests: 3,
            c4_queued: 1,
            c5: [100, 20, 30, 40],
            c4_lost: 4,
            c5_qlat_last_us: 11,
            c5_qlat_max_us: 12,
            c5_qlat_n: 13,
            c6_gap2: 14,
            late_queue: 17,
            c7_skew_last_us: 15,
            c7_skew_max_us: 16,
            ..Counters::ZERO
        };
        assert_eq!(
            counters.summary_line(),
            "flamewm-wayland: cadence vblanks=300 c1_delta[1,2,3+]=1,2,3 \
             c2_ratio[<.5,<.9,<1,<1.5,>=1.5]=0,1,2,3,4 c2_draws=10 \
             c3_phase[0-1,1-4,4-8,8+]=5,6,7,8 c3_suppressed=9 \
             c4_phase[0-1,1-4,4-8,8+]=1,0,0,2 c4_requests=3 c4_queued=1 \
             c5[draw,deferred,callback,idle]=100,20,30,40 c4_lost=4 \
             c5_qlat_last_us=11 c5_qlat_max_us=12 c5_qlat_n=13 \
             c6_gap2=14 late_queue=17 c7_skew_last_us=15 c7_skew_max_us=16"
        );
    }

    #[test]
    fn double_gap_is_one_and_a_half_periods_or_more() {
        // 1.5 * 16000 us = 24000 us.
        assert!(is_double_gap(24_000, 16_000));
        assert!(is_double_gap(48_000, 16_000));
        assert!(!is_double_gap(23_999, 16_000));
        assert!(!is_double_gap(16_000, 16_000));
        // Unknown period is never a gap.
        assert!(!is_double_gap(u64::MAX, 0));
    }

    #[test]
    fn window_fields_reset_and_track_max_and_last() {
        let mut counters = Counters::ZERO;
        counters.record_lost();
        counters.record_queue_latency(900);
        counters.record_queue_latency(400);
        counters.record_gap(true);
        counters.record_gap(false);
        counters.record_skew(70);
        counters.record_skew(30);
        assert_eq!(counters.c4_lost, 1);
        assert_eq!(
            (counters.c5_qlat_last_us, counters.c5_qlat_max_us),
            (400, 900)
        );
        assert_eq!(counters.c5_qlat_n, 2);
        assert_eq!(counters.c6_gap2, 1);
        assert_eq!(
            (counters.c7_skew_last_us, counters.c7_skew_max_us),
            (30, 70)
        );
    }

    #[test]
    fn late_queue_is_one_period_or_more_after_vblank() {
        // Exactly one period after the vblank is late.
        assert!(is_late_queue(16_000, 16_000));
        assert!(is_late_queue(20_000, 16_000));
        assert!(!is_late_queue(15_999, 16_000));
        // Unknown period is never late.
        assert!(!is_late_queue(u64::MAX, 0));
    }

    #[test]
    fn late_queue_counter_counts_each_record() {
        let mut counters = Counters::ZERO;
        counters.record_late_queue();
        counters.record_late_queue();
        assert_eq!(counters.late_queue, 2);
    }

    #[test]
    fn micros_saturates_instead_of_wrapping() {
        assert_eq!(micros(Duration::from_millis(3)), 3_000);
        assert_eq!(micros(Duration::MAX), u64::MAX);
    }

    #[test]
    fn plan_decisions_count_into_their_slot() {
        let mut counters = Counters::ZERO;
        for decision in [
            FrameDecision::Draw,
            FrameDecision::Deferred,
            FrameDecision::CallbackOnly,
            FrameDecision::Idle,
            FrameDecision::Draw,
        ] {
            counters.record_plan(decision);
        }
        assert_eq!(counters.c5, [2, 1, 1, 1]);
    }

    #[test]
    fn failed_flip_retires_in_flight_and_saturates() {
        let mut shared = Shared {
            counters: Counters::ZERO,
            last_vblank: None,
            last_seq: None,
            queued_seq: None,
            in_flight: 2,
            last_queue: [None; OUTPUT_SLOTS],
        };
        retire_in_flight(&mut shared);
        assert_eq!(shared.in_flight, 1);
        retire_in_flight(&mut shared);
        retire_in_flight(&mut shared);
        assert_eq!(shared.in_flight, 0);
    }

    #[test]
    fn present_delta_and_request_recorded() {
        let mut counters = Counters::ZERO;
        counters.record_present_delta(1);
        counters.record_present_delta(2);
        counters.record_request(0.5, true);
        counters.record_request(9.0, false);
        counters.record_callback_send(2.0);
        counters.record_suppressed();
        assert_eq!(counters.c1, [1, 1, 0]);
        assert_eq!(counters.c4, [1, 0, 0, 1]);
        assert_eq!(counters.c4_requests, 2);
        assert_eq!(counters.c4_queued, 1);
        assert_eq!(counters.c3, [0, 1, 0, 0]);
        assert_eq!(counters.c3_suppressed, 1);
    }
}
