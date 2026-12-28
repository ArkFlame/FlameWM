//! Public span guards, points, counters, and memory gauges.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};

use crate::slots::{EMPTY_LABEL_CACHE, LabelCache, OVERFLOW_LABEL, cached_slot, claim};
use crate::span as registry;
use crate::{enabled, nearest_rank, now_cpu_ns, now_mono_ns};

/// RAII span guard returned by [`start`]. The span is recorded when it is dropped.
///
/// When `FLAMEWM_PROFILE` is off the guard is inert: construction and drop cost
/// one branch plus no clock reads, label lookups or thread-local access.
pub struct SpanGuard {
    idx: usize,
    start_wall: u64,
    start_cpu: u64,
    on_stack: bool,
    active: bool,
}

impl SpanGuard {
    pub(crate) fn begin(label: &'static str) -> Self {
        if !enabled() {
            return Self::inert();
        }
        Self::begin_at(registry::slot_for(label))
    }

    pub(crate) fn begin_at(idx: usize) -> Self {
        let start_cpu = now_cpu_ns();
        let start_wall = now_mono_ns();
        let on_stack = registry::push(idx, start_wall, start_cpu);
        Self {
            idx,
            start_wall,
            start_cpu,
            on_stack,
            active: true,
        }
    }

    const fn inert() -> Self {
        Self {
            idx: 0,
            start_wall: 0,
            start_cpu: 0,
            on_stack: false,
            active: false,
        }
    }
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let end_wall = now_mono_ns();
        let end_cpu = now_cpu_ns();
        let wall_inclusive = end_wall.saturating_sub(self.start_wall);
        // Thread CPU clock may be unavailable (0); fall back to wall so the
        // span stays measurable but never fabricates CPU time.
        let cpu_inclusive = if self.start_cpu == 0 || end_cpu == 0 {
            0
        } else {
            end_cpu.saturating_sub(self.start_cpu)
        };
        if self.on_stack {
            // Pop and attribute in one thread-local borrow instead of two.
            let (child_wall, child_cpu) =
                registry::pop_and_attribute(wall_inclusive, cpu_inclusive)
                    .map_or((0, 0), |(_, _, _, cw, cc)| (cw, cc));
            let wall_self = wall_inclusive.saturating_sub(child_wall);
            let cpu_self = cpu_inclusive.saturating_sub(child_cpu);
            registry::record(self.idx, wall_inclusive, wall_self, cpu_inclusive, cpu_self);
        } else {
            registry::record(
                self.idx,
                wall_inclusive,
                wall_inclusive,
                cpu_inclusive,
                cpu_inclusive,
            );
        }
    }
}

/// Start a timed span under a static label.
#[must_use]
pub fn start(label: &'static str) -> SpanGuard {
    SpanGuard::begin(label)
}

/// Reusable static-label timing point.
///
/// The registry slot is resolved once at construction, so each [`start`] skips
/// the static-label scan and its per-slot locks.
pub struct ProfilePoint {
    idx: usize,
}

impl ProfilePoint {
    /// Create a point bound to a static label.
    #[must_use]
    pub fn new(label: &'static str) -> Self {
        Self {
            idx: if enabled() {
                registry::slot_for(label)
            } else {
                0
            },
        }
    }

    /// Start one timed occurrence.
    #[must_use]
    pub fn start(&self) -> SpanGuard {
        if !enabled() {
            return SpanGuard::inert();
        }
        SpanGuard::begin_at(self.idx)
    }
}

// Opt-in phase-latency rings. Only the three named phases are retained; a
// disabled build pays one `enabled()` branch per record and holds no samples.
pub(crate) const PHASE_LABELS: [&str; 3] = ["input_dispatch", "dispatch_scene", "scene_flip"];
const PHASE_RING_CAP: usize = 512;

/// One report-window latency summary for a single phase.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PhaseSummary {
    pub(crate) label: &'static str,
    pub(crate) count: u64,
    pub(crate) max_ns: u64,
    pub(crate) p50_ns: u64,
    pub(crate) p95_ns: u64,
    pub(crate) p99_ns: u64,
}

struct PhaseState {
    count: u64,
    max_ns: u64,
    next: usize,
    ring: [u64; PHASE_RING_CAP],
}

impl PhaseState {
    const fn new() -> Self {
        Self {
            count: 0,
            max_ns: 0,
            next: 0,
            ring: [0; PHASE_RING_CAP],
        }
    }

    fn record(&mut self, ns: u64) {
        self.count += 1;
        self.max_ns = self.max_ns.max(ns);
        self.ring[self.next] = ns;
        self.next = (self.next + 1) % PHASE_RING_CAP;
    }

    fn take(&mut self, label: &'static str) -> PhaseSummary {
        if self.count == 0 {
            return PhaseSummary {
                label,
                count: 0,
                max_ns: 0,
                p50_ns: 0,
                p95_ns: 0,
                p99_ns: 0,
            };
        }
        let mut samples = self.ring[..self.count.min(PHASE_RING_CAP as u64) as usize].to_vec();
        samples.sort_unstable();
        let summary = PhaseSummary {
            label,
            count: self.count,
            max_ns: self.max_ns,
            p50_ns: nearest_rank(&samples, 50),
            p95_ns: nearest_rank(&samples, 95),
            p99_ns: nearest_rank(&samples, 99),
        };
        self.count = 0;
        self.max_ns = 0;
        self.next = 0;
        summary
    }
}

const fn phase_states() -> [PhaseState; 3] {
    [PhaseState::new(), PhaseState::new(), PhaseState::new()]
}

static PHASES: Mutex<[PhaseState; 3]> = Mutex::new(phase_states());

fn phase_slot(label: &'static str) -> Option<usize> {
    PHASE_LABELS.iter().position(|known| *known == label)
}

/// Record one phase occurrence in nanoseconds. Static labels only; no-op
/// beyond one branch when profiling is off or the label is not a known phase.
pub fn record_phase(label: &'static str, elapsed_ns: u64) {
    if !enabled() {
        return;
    }
    if let Some(i) = phase_slot(label) {
        PHASES.lock().unwrap_or_else(PoisonError::into_inner)[i].record(elapsed_ns);
    }
}

/// Drain every non-empty phase ring for the report.
pub(crate) fn take_phase_summaries() -> Vec<PhaseSummary> {
    if !enabled() {
        return Vec::new();
    }
    PHASES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter_mut()
        .enumerate()
        .filter(|(_, state)| state.count > 0)
        .map(|(i, state)| state.take(PHASE_LABELS[i]))
        .collect()
}

const MAX_COUNTERS: usize = 128;

struct CounterSlot {
    label: RwLock<Option<&'static str>>,
    value: AtomicU64,
}

impl CounterSlot {
    const fn new() -> Self {
        Self {
            label: RwLock::new(None),
            value: AtomicU64::new(0),
        }
    }
}

macro_rules! counter_slots {
    ($($n:expr),*) => {
        [$( { let _ = $n; CounterSlot::new() } ),*]
    };
}

static COUNTERS: [CounterSlot; MAX_COUNTERS] = counter_slots!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73,
    74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97,
    98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116,
    117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127
);

thread_local! {
    /// Resolved counter label -> slot pairs for this thread, so rebinding a
    /// counter skips the 128-slot registry scan.
    static COUNTER_SLOTS: LabelCache = const { std::cell::RefCell::new(EMPTY_LABEL_CACHE) };
}

fn counter_slot(label: &'static str) -> usize {
    cached_slot(&COUNTER_SLOTS, label, resolve_counter_slot)
}

fn resolve_counter_slot(label: &'static str) -> usize {
    claim(
        &COUNTERS,
        |slot| &slot.label,
        MAX_COUNTERS - 1,
        OVERFLOW_LABEL,
        label,
    )
}

/// Monotonic event counter under a static label.
///
/// Inert when profiling is off: [`CounterPoint::new`] then skips the label lookup, and
/// [`CounterPoint::increment_by`] skips the atomic add.
pub struct CounterPoint {
    /// `None` when profiling is off, so the point never touches the shared registry.
    slot: Option<usize>,
}

impl CounterPoint {
    /// Bind a counter to a static label.
    #[must_use]
    pub fn new(label: &'static str) -> Self {
        if enabled() {
            Self::bind(label)
        } else {
            Self { slot: None }
        }
    }

    /// Bind a counter whether or not profiling is on. [`CounterPoint::new`] calls this when
    /// profiling is on; the profiler's own tests call it directly.
    pub(crate) fn bind(label: &'static str) -> Self {
        Self {
            slot: Some(counter_slot(label)),
        }
    }

    /// Increment by one.
    pub fn increment(&self) {
        self.increment_by(1);
    }

    /// Increment by `n`.
    pub fn increment_by(&self, n: u64) {
        if let Some(idx) = self.slot {
            COUNTERS[idx].value.fetch_add(n, Ordering::Relaxed);
        }
    }
}

pub(crate) fn counter_snapshot_and_reset() -> Vec<(&'static str, u64)> {
    let mut out = Vec::new();
    for slot in &COUNTERS {
        if let Some(label) = crate::read_label(&slot.label) {
            let v = slot.value.swap(0, Ordering::Relaxed);
            if v > 0 {
                out.push((label, v));
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn counter_reset_for_test() {
    for slot in &COUNTERS {
        slot.value.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_summary_uses_nearest_rank_percentiles() {
        let mut s = PhaseState::new();
        for i in 1..=20u64 {
            s.record(i * 10);
        }
        let sum = s.take(PHASE_LABELS[0]);
        assert_eq!(sum.label, "input_dispatch");
        assert_eq!(sum.count, 20);
        assert_eq!(sum.p50_ns, 100);
        assert_eq!(sum.p95_ns, 190);
        assert_eq!(sum.p99_ns, 200);
        assert_eq!(sum.max_ns, 200);
    }

    #[test]
    fn phase_take_resets_but_ring_wrap_keeps_true_max() {
        let mut s = PhaseState::new();
        s.record(9_000);
        for _ in 0..PHASE_RING_CAP {
            s.record(1);
        }
        let sum = s.take(PHASE_LABELS[2]);
        assert_eq!(sum.label, "scene_flip");
        assert_eq!(sum.count, PHASE_RING_CAP as u64 + 1);
        assert_eq!(sum.max_ns, 9_000);
        assert_eq!(sum.p99_ns, 1);
        assert_eq!(s.take(PHASE_LABELS[2]).count, 0);
    }

    #[test]
    fn only_known_phase_labels_have_slots() {
        assert_eq!(phase_slot("input_dispatch"), Some(0));
        assert_eq!(phase_slot("dispatch_scene"), Some(1));
        assert_eq!(phase_slot("scene_flip"), Some(2));
        assert_eq!(phase_slot("render"), None);
    }

    #[test]
    fn counter_reset_drains() {
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        counter_reset_for_test();
        let c = CounterPoint::bind("t_ctr_reset");
        c.increment_by(7);
        let rows = counter_snapshot_and_reset();
        assert!(rows.iter().any(|(l, v)| *l == "t_ctr_reset" && *v == 7));
        let rows2 = counter_snapshot_and_reset();
        assert!(!rows2.iter().any(|(l, _)| *l == "t_ctr_reset"));
    }

    #[test]
    fn new_is_inert_when_profiling_is_off() {
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        if enabled() {
            return;
        }
        let c = CounterPoint::new("t_ctr_inert");
        assert!(c.slot.is_none());
        c.increment_by(5);
        assert!(
            !counter_snapshot_and_reset()
                .iter()
                .any(|(l, _)| *l == "t_ctr_inert")
        );
    }

    #[test]
    fn concurrent_same_label_registration_shares_counter() {
        const THREADS: usize = 8;
        const INCREMENTS: usize = 100;
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        counter_reset_for_test();
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    let counter = CounterPoint::bind("t_ctr_concurrent_same_label");
                    for _ in 0..INCREMENTS {
                        counter.increment();
                    }
                });
            }
        });

        let rows = counter_snapshot_and_reset();
        assert_eq!(
            rows.iter()
                .filter(|(label, _)| *label == "t_ctr_concurrent_same_label")
                .map(|(_, value)| *value)
                .collect::<Vec<_>>(),
            [THREADS as u64 * INCREMENTS as u64]
        );
    }

    fn cap_ctr_label(i: usize) -> &'static str {
        match i {
            0 => "t_cap_ctr_00",
            1 => "t_cap_ctr_01",
            2 => "t_cap_ctr_02",
            3 => "t_cap_ctr_03",
            4 => "t_cap_ctr_04",
            5 => "t_cap_ctr_05",
            6 => "t_cap_ctr_06",
            7 => "t_cap_ctr_07",
            8 => "t_cap_ctr_08",
            9 => "t_cap_ctr_09",
            10 => "t_cap_ctr_10",
            11 => "t_cap_ctr_11",
            12 => "t_cap_ctr_12",
            13 => "t_cap_ctr_13",
            14 => "t_cap_ctr_14",
            15 => "t_cap_ctr_15",
            16 => "t_cap_ctr_16",
            17 => "t_cap_ctr_17",
            18 => "t_cap_ctr_18",
            19 => "t_cap_ctr_19",
            20 => "t_cap_ctr_20",
            21 => "t_cap_ctr_21",
            22 => "t_cap_ctr_22",
            23 => "t_cap_ctr_23",
            24 => "t_cap_ctr_24",
            25 => "t_cap_ctr_25",
            26 => "t_cap_ctr_26",
            27 => "t_cap_ctr_27",
            28 => "t_cap_ctr_28",
            29 => "t_cap_ctr_29",
            30 => "t_cap_ctr_30",
            31 => "t_cap_ctr_31",
            32 => "t_cap_ctr_32",
            33 => "t_cap_ctr_33",
            34 => "t_cap_ctr_34",
            35 => "t_cap_ctr_35",
            36 => "t_cap_ctr_36",
            37 => "t_cap_ctr_37",
            38 => "t_cap_ctr_38",
            39 => "t_cap_ctr_39",
            40 => "t_cap_ctr_40",
            41 => "t_cap_ctr_41",
            42 => "t_cap_ctr_42",
            43 => "t_cap_ctr_43",
            44 => "t_cap_ctr_44",
            45 => "t_cap_ctr_45",
            46 => "t_cap_ctr_46",
            47 => "t_cap_ctr_47",
            48 => "t_cap_ctr_48",
            49 => "t_cap_ctr_49",
            50 => "t_cap_ctr_50",
            51 => "t_cap_ctr_51",
            52 => "t_cap_ctr_52",
            53 => "t_cap_ctr_53",
            54 => "t_cap_ctr_54",
            55 => "t_cap_ctr_55",
            56 => "t_cap_ctr_56",
            57 => "t_cap_ctr_57",
            58 => "t_cap_ctr_58",
            59 => "t_cap_ctr_59",
            60 => "t_cap_ctr_60",
            61 => "t_cap_ctr_61",
            62 => "t_cap_ctr_62",
            63 => "t_cap_ctr_63",
            64 => "t_cap_ctr_64",
            65 => "t_cap_ctr_65",
            66 => "t_cap_ctr_66",
            67 => "t_cap_ctr_67",
            68 => "t_cap_ctr_68",
            69 => "t_cap_ctr_69",
            _ => unreachable!(),
        }
    }

    #[test]
    fn counters_hold_beyond_64_labels() {
        const N: usize = 70;
        const _: () = assert!(N > 64);
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        counter_reset_for_test();
        for i in 0..N {
            CounterPoint::bind(cap_ctr_label(i)).increment();
        }
        // Snapshot owner path: counter_snapshot_and_reset drains values.
        let rows = counter_snapshot_and_reset();
        assert!(rows.len() >= N, "rows={}", rows.len());
        for i in 0..N {
            let label = cap_ctr_label(i);
            assert!(rows.iter().any(|(l, _)| *l == label), "{label}");
        }
        // Labels 65..N (past the old 64 cap) stay distinct.
        assert!(rows.iter().any(|(l, _)| *l == "t_cap_ctr_64"));
        assert!(rows.iter().any(|(l, _)| *l == "t_cap_ctr_69"));
    }
}
