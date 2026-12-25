//! S0 flip telemetry for `RENDER_PATH_V2` (`docs/fusion/RENDER_PATH_V2.md`, stage S0).
//!
//! Pure bookkeeping with no DRM or smithay types, so every rule runs in host tests. The vblank
//! handler in `events.rs` feeds one sample per kernel flip event per CRTC. Nothing is read or
//! recorded unless `FLAMEWM_FLIP_TRACE=1`: when the switch is off the handler pays one cached
//! bool check.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

/// Environment switch, read once per process.
pub const FLIP_TRACE_ENV: &str = "FLAMEWM_FLIP_TRACE";
/// Records kept per output. The ring overwrites the oldest record.
pub const RING_CAPACITY: usize = 256;
/// One summary line per this many flips on an output.
pub const SUMMARY_EVERY: u64 = 600;
/// Upper bounds in microseconds of `|interval - period|`. A final open bucket holds the rest.
pub const JITTER_BUCKETS_US: [u64; 6] = [50, 100, 250, 500, 1000, 2000];
/// Number of jitter buckets, including the open one.
pub const JITTER_BUCKET_COUNT: usize = JITTER_BUCKETS_US.len() + 1;
/// A sequence jump larger than this is treated as a counter reset (resume, mode change), not as
/// missed vblanks.
const SEQ_RESET_GAP: u32 = 1 << 20;

/// Whether flip tracing is on for this process.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var(FLIP_TRACE_ENV).as_deref() == Ok("1"))
}

/// Which path put the flip on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlipPath {
    Composition,
    Scanout,
}

/// One kernel flip event on one output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipRecord {
    pub seq: u32,
    /// Kernel vblank timestamp (monotonic).
    pub tv: Duration,
    /// Time since the previous record on this output. `None` for the first record.
    pub interval: Option<Duration>,
    /// Vblanks the sequence jumped over: sequence gap minus one.
    pub skipped: u32,
    /// Interval above 1.5 periods with no skipped vblank: the flip itself came late.
    pub late: bool,
    pub deferred: bool,
    pub path: FlipPath,
}

/// Classifies a flip against the previous one on the same output.
///
/// Returns `(interval, skipped_vblanks, late)`. A sequence gap of one is normal; each extra step
/// is a missed vblank. Gaps at or above `SEQ_RESET_GAP` are treated as a counter reset.
pub fn classify(
    prev: Option<(u32, Duration)>,
    seq: u32,
    tv: Duration,
    period: Duration,
) -> (Option<Duration>, u32, bool) {
    let Some((prev_seq, prev_tv)) = prev else {
        return (None, 0, false);
    };
    let gap = seq.wrapping_sub(prev_seq);
    let skipped = if gap == 0 || gap >= SEQ_RESET_GAP {
        0
    } else {
        gap - 1
    };
    let interval = tv.saturating_sub(prev_tv);
    let late = skipped == 0 && !period.is_zero() && interval * 2 > period * 3;
    (Some(interval), skipped, late)
}

/// Jitter bucket of one interval: index into `JITTER_BUCKETS_US`, or the open bucket.
pub fn jitter_bucket(interval: Duration, period: Duration) -> usize {
    let diff = interval.abs_diff(period).as_micros() as u64;
    JITTER_BUCKETS_US
        .iter()
        .position(|&bound| diff < bound)
        .unwrap_or(JITTER_BUCKETS_US.len())
}

/// Fixed-capacity ring of flip records, oldest overwritten first.
#[derive(Debug, Default)]
pub struct FlipRing {
    buf: Vec<FlipRecord>,
    next: usize,
}

impl FlipRing {
    pub fn push(&mut self, record: FlipRecord) {
        if self.buf.len() < RING_CAPACITY {
            self.buf.push(record);
        } else {
            self.buf[self.next] = record;
        }
        self.next = (self.next + 1) % RING_CAPACITY;
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Newest record, if any.
    pub fn latest(&self) -> Option<&FlipRecord> {
        let len = self.buf.len();
        if len == 0 {
            None
        } else {
            Some(&self.buf[(self.next + len - 1) % len])
        }
    }

    /// Records from oldest to newest.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn iter(&self) -> impl Iterator<Item = &FlipRecord> {
        let len = self.buf.len();
        let start = if len == RING_CAPACITY { self.next } else { 0 };
        (0..len).map(move |i| &self.buf[(start + i) % len])
    }
}

/// Counters for one output since tracing started.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FlipCounters {
    pub flips: u64,
    /// Sum of skipped vblanks across all records.
    pub missed_vblanks: u64,
    /// Records with at least one skipped vblank.
    pub seq_gaps: u64,
    pub late: u64,
    pub deferred: u64,
    pub composition: u64,
    pub scanout: u64,
}

/// Trace state for one CRTC.
#[derive(Debug)]
pub struct OutputTrace {
    label: String,
    period: Duration,
    ring: FlipRing,
    counters: FlipCounters,
    jitter: [u64; JITTER_BUCKET_COUNT],
    prev: Option<(u32, Duration)>,
}

impl OutputTrace {
    pub fn new(label: &str, period: Duration) -> Self {
        Self {
            label: label.to_owned(),
            period,
            ring: FlipRing::default(),
            counters: FlipCounters::default(),
            jitter: [0; JITTER_BUCKET_COUNT],
            prev: None,
        }
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn ring(&self) -> &FlipRing {
        &self.ring
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn counters(&self) -> FlipCounters {
        self.counters
    }

    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn jitter(&self) -> [u64; JITTER_BUCKET_COUNT] {
        self.jitter
    }

    /// Records one flip. Returns the summary line when the flip count hits `SUMMARY_EVERY`.
    pub fn record(
        &mut self,
        seq: u32,
        tv: Duration,
        path: FlipPath,
        deferred: bool,
    ) -> Option<String> {
        let (interval, skipped, late) = classify(self.prev, seq, tv, self.period);
        self.prev = Some((seq, tv));
        if let Some(interval) = interval {
            self.jitter[jitter_bucket(interval, self.period)] += 1;
        }
        let record = FlipRecord {
            seq,
            tv,
            interval,
            skipped,
            late,
            deferred,
            path,
        };
        self.ring.push(record);

        let c = &mut self.counters;
        c.flips += 1;
        c.missed_vblanks += u64::from(skipped);
        if skipped > 0 {
            c.seq_gaps += 1;
        }
        c.late += u64::from(late);
        c.deferred += u64::from(deferred);
        match path {
            FlipPath::Composition => c.composition += 1,
            FlipPath::Scanout => c.scanout += 1,
        }

        (c.flips.is_multiple_of(SUMMARY_EVERY)).then(|| self.summary())
    }

    /// Share of each jitter bucket in percent. Sums to 100 when any interval was recorded.
    pub fn jitter_shares(&self) -> [f64; JITTER_BUCKET_COUNT] {
        shares(&self.jitter)
    }

    /// One composition line: shares, not absolute timings.
    pub fn summary(&self) -> String {
        let c = self.counters;
        let jitter = self
            .jitter_shares()
            .iter()
            .map(|s| format!("{s:.1}"))
            .collect::<Vec<_>>()
            .join("/");
        let seq = self.ring.latest().map_or(0, |r| r.seq);
        format!(
            "flip-trace out={} period_us={} flips={} last_seq={} missed_vblanks={} seq_gaps={} \
             late={:.1}% deferred={:.1}% composition={:.1}% scanout={:.1}% \
             jitter_us(<50/<100/<250/<500/<1000/<2000/>=2000)={jitter}",
            self.label,
            self.period.as_micros(),
            c.flips,
            seq,
            c.missed_vblanks,
            c.seq_gaps,
            pct(c.late, c.flips),
            pct(c.deferred, c.flips),
            pct(c.composition, c.flips),
            pct(c.scanout, c.flips),
        )
    }
}

/// Percent share of each count. All zero when the total is zero.
pub fn shares<const N: usize>(counts: &[u64; N]) -> [f64; N] {
    let total: u64 = counts.iter().sum();
    let mut out = [0.0; N];
    if total > 0 {
        for (o, &c) in out.iter_mut().zip(counts.iter()) {
            *o = c as f64 * 100.0 / total as f64;
        }
    }
    out
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

thread_local! {
    static TRACES: RefCell<HashMap<u32, OutputTrace>> = RefCell::new(HashMap::new());
}

/// Records one kernel flip event for a CRTC and logs the summary at cadence.
///
/// Callers check `enabled()` first so that the off path builds no labels or timestamps.
pub fn record_flip(
    crtc: u32,
    label: &str,
    period: Duration,
    seq: u32,
    tv: Duration,
    path: FlipPath,
    deferred: bool,
) {
    let line = TRACES.with(|traces| {
        let mut traces = traces.borrow_mut();
        let trace = traces
            .entry(crtc)
            .or_insert_with(|| OutputTrace::new(label, period));
        trace.period = period;
        trace.record(seq, tv, path, deferred)
    });
    if let Some(line) = line {
        flamewm_api::diag_eprintln!("flamewm-wayland: {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Duration = Duration::from_micros(16_667);

    fn rec(trace: &mut OutputTrace, seq: u32, us: u64) -> Option<String> {
        trace.record(seq, Duration::from_micros(us), FlipPath::Composition, false)
    }

    #[test]
    fn ring_wraps_keeping_newest_in_order() {
        let mut ring = FlipRing::default();
        assert!(ring.is_empty() && ring.latest().is_none());
        for seq in 0..(RING_CAPACITY as u32 + 44) {
            ring.push(FlipRecord {
                seq,
                tv: Duration::ZERO,
                interval: None,
                skipped: 0,
                late: false,
                deferred: false,
                path: FlipPath::Composition,
            });
        }
        assert_eq!(ring.len(), RING_CAPACITY);
        assert_eq!(ring.latest().unwrap().seq, RING_CAPACITY as u32 + 43);
        let seqs: Vec<u32> = ring.iter().map(|r| r.seq).collect();
        assert_eq!(seqs.first(), Some(&44));
        assert_eq!(seqs.last(), Some(&(RING_CAPACITY as u32 + 43)));
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1));
    }

    #[test]
    fn ring_partial_fill_iterates_from_start() {
        let mut ring = FlipRing::default();
        for seq in 0..3 {
            ring.push(FlipRecord {
                seq,
                tv: Duration::ZERO,
                interval: None,
                skipped: 0,
                late: false,
                deferred: false,
                path: FlipPath::Scanout,
            });
        }
        let seqs: Vec<u32> = ring.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
        assert_eq!(ring.latest().unwrap().seq, 2);
    }

    #[test]
    fn jitter_histogram_buckets_by_distance_from_period() {
        assert_eq!(jitter_bucket(P, P), 0);
        assert_eq!(jitter_bucket(P + Duration::from_micros(30), P), 0);
        assert_eq!(jitter_bucket(P + Duration::from_micros(120), P), 2);
        assert_eq!(
            jitter_bucket(P.checked_sub(Duration::from_micros(600)).unwrap(), P),
            4
        );
        assert_eq!(jitter_bucket(P + Duration::from_micros(5_000), P), 6);
    }

    #[test]
    fn missed_vblank_detected_from_sequence_gap() {
        let (interval, skipped, late) = classify(
            Some((10, Duration::ZERO)),
            13,
            Duration::from_micros(3 * 16_667),
            P,
        );
        assert_eq!(interval, Some(Duration::from_micros(3 * 16_667)));
        assert_eq!(skipped, 2);
        assert!(!late, "a skipped vblank is a miss, not a late flip");
    }

    #[test]
    fn consecutive_sequence_is_not_a_miss() {
        let (_, skipped, late) = classify(
            Some((10, Duration::ZERO)),
            11,
            Duration::from_micros(16_667),
            P,
        );
        assert_eq!((skipped, late), (0, false));
    }

    #[test]
    fn late_flip_without_skip_is_flagged() {
        let (_, skipped, late) = classify(
            Some((10, Duration::ZERO)),
            11,
            Duration::from_micros(26_667),
            P,
        );
        assert_eq!(skipped, 0);
        assert!(late);
    }

    #[test]
    fn sequence_wrap_and_reset_are_not_misses() {
        let wrap = classify(Some((u32::MAX, Duration::ZERO)), 0, P, P);
        assert_eq!(wrap.1, 0);
        let reset = classify(Some((100, Duration::ZERO)), 5, P, P);
        assert_eq!(reset.1, 0);
        assert_eq!(classify(None, 7, P, P), (None, 0, false));
    }

    #[test]
    fn counters_and_summary_shares_sum_to_hundred() {
        let mut trace = OutputTrace::new("DP-1", P);
        let mut summary = None;
        let mut t = 0u64;
        let mut seq = 0u32;
        for i in 0..SUMMARY_EVERY as u32 {
            // Every 7th flip skips one vblank; jitter alternates across buckets.
            seq += if i % 7 == 6 { 2 } else { 1 };
            t += if i % 7 == 6 {
                2 * 16_667
            } else {
                16_667 + (u64::from(i) % 9) * 40
            };
            let path = if i % 3 == 0 {
                FlipPath::Scanout
            } else {
                FlipPath::Composition
            };
            if let Some(line) = trace.record(seq, Duration::from_micros(t), path, i % 50 == 0) {
                summary = Some(line);
            }
        }
        let c = trace.counters();
        assert_eq!(c.flips, SUMMARY_EVERY);
        assert!(c.missed_vblanks > 0 && c.seq_gaps > 0);
        assert_eq!(c.composition + c.scanout, c.flips);
        let total: f64 = trace.jitter_shares().iter().sum();
        assert!((total - 100.0).abs() < 1e-9, "jitter shares sum to {total}");
        let line = summary.expect("summary at cadence");
        assert!(line.starts_with("flip-trace out=DP-1 period_us=16667 flips=600"));
    }

    #[test]
    fn summary_only_at_cadence_and_none_without_intervals() {
        let mut trace = OutputTrace::new("DP-1", P);
        assert!(rec(&mut trace, 1, 0).is_none());
        assert_eq!(trace.jitter(), [0; JITTER_BUCKET_COUNT]);
        assert_eq!(trace.jitter_shares(), [0.0; JITTER_BUCKET_COUNT]);
        let mut hits = 0;
        for i in 2..=(SUMMARY_EVERY as u32 * 2) {
            if rec(&mut trace, i, u64::from(i) * 16_667).is_some() {
                hits += 1;
            }
        }
        assert_eq!(hits, 2);
    }

    #[test]
    fn shares_of_empty_histogram_are_zero() {
        assert_eq!(shares(&[0u64; 3]), [0.0; 3]);
        assert_eq!(shares(&[1u64, 3]), [25.0, 75.0]);
    }
}
