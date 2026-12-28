//! Memory gauges and `/proc/self/smaps` parser.

use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::enabled;
use crate::slots::{EMPTY_LABEL_CACHE, LabelCache, OVERFLOW_LABEL, cached_slot, claim};

const MAX_GAUGES: usize = 32;

struct GaugeSlot {
    label: RwLock<Option<&'static str>>,
    current: AtomicU64,
    peak: AtomicU64,
}

impl GaugeSlot {
    const fn new() -> Self {
        Self {
            label: RwLock::new(None),
            current: AtomicU64::new(0),
            peak: AtomicU64::new(0),
        }
    }
}

macro_rules! gauge_slots {
    ($($n:expr),*) => {
        [$( { let _ = $n; GaugeSlot::new() } ),*]
    };
}

static GAUGES: [GaugeSlot; MAX_GAUGES] = gauge_slots!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31
);

thread_local! {
    /// Resolved gauge label -> slot pairs for this thread. Gauges are rebound
    /// from allocation-heavy paths, so the registry scan must not repeat.
    static GAUGE_SLOTS: LabelCache = const { std::cell::RefCell::new(EMPTY_LABEL_CACHE) };
}

fn gauge_slot(label: &'static str) -> usize {
    cached_slot(&GAUGE_SLOTS, label, resolve_gauge_slot)
}

fn resolve_gauge_slot(label: &'static str) -> usize {
    claim(
        &GAUGES,
        |slot| &slot.label,
        MAX_GAUGES - 1,
        OVERFLOW_LABEL,
        label,
    )
}

/// Current/peak memory gauge under a static label (bytes).
///
/// Inert when profiling is off: [`MemoryGauge::set`] stores nothing, and the readers return zero.
pub struct MemoryGauge {
    /// `None` when profiling is off, so the gauge never touches the shared registry.
    slot: Option<usize>,
}

impl MemoryGauge {
    /// Bind a gauge to a static label.
    #[must_use]
    pub fn new(label: &'static str) -> Self {
        if enabled() {
            Self::bind(label)
        } else {
            Self { slot: None }
        }
    }

    /// Bind a gauge whether or not profiling is on. [`MemoryGauge::new`] calls this when profiling
    /// is on; the profiler's own tests call it directly.
    pub(crate) fn bind(label: &'static str) -> Self {
        Self {
            slot: Some(gauge_slot(label)),
        }
    }

    /// Set the current value; peak tracks the maximum.
    pub fn set(&self, bytes: u64) {
        let Some(idx) = self.slot else {
            return;
        };
        let slot = &GAUGES[idx];
        slot.current.store(bytes, Ordering::Relaxed);
        // Peak only grows: skip the locked read-modify-write unless this value
        // can raise it (a racing maximum is still atomic).
        if bytes > slot.peak.load(Ordering::Relaxed) {
            let _ = slot.peak.fetch_max(bytes, Ordering::Relaxed);
        }
    }

    /// Read the current value. Zero when profiling is off.
    #[must_use]
    pub fn current(&self) -> u64 {
        self.slot
            .map_or(0, |idx| GAUGES[idx].current.load(Ordering::Relaxed))
    }

    /// Read the peak value. Zero when profiling is off.
    #[must_use]
    pub fn peak(&self) -> u64 {
        self.slot
            .map_or(0, |idx| GAUGES[idx].peak.load(Ordering::Relaxed))
    }
}

pub(crate) fn gauge_snapshot() -> Vec<(&'static str, u64, u64)> {
    let mut out = Vec::new();
    for slot in &GAUGES {
        if let Some(label) = crate::read_label(&slot.label) {
            let cur = slot.current.load(Ordering::Relaxed);
            let peak = slot.peak.load(Ordering::Relaxed);
            if cur > 0 || peak > 0 {
                out.push((label, cur, peak));
            }
        }
    }
    out
}

/// Parsed smaps rollup.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SmapsSummary {
    /// Sum of `Pss:` lines in KiB.
    pub pss_kb: u64,
    /// Sum of `Rss:` lines in KiB.
    pub rss_kb: u64,
    /// Sum of `Swap:` lines in KiB.
    pub swap_kb: u64,
}

/// Parse smaps-format text, summing Pss/Rss/Swap lines (values in kB).
#[must_use]
pub fn parse_smaps_text(text: &str) -> SmapsSummary {
    let mut out = SmapsSummary::default();
    for line in text.lines() {
        let line = line.trim_start();
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let value: u64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        match key {
            "Pss" => out.pss_kb = out.pss_kb.saturating_add(value),
            "Rss" => out.rss_kb = out.rss_kb.saturating_add(value),
            "Swap" => out.swap_kb = out.swap_kb.saturating_add(value),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauge_registration_tracks_current_and_peak_in_snapshot() {
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        let gauge = MemoryGauge::bind("t_gauge_current_peak");
        gauge.set(13);
        gauge.set(8);

        assert_eq!(gauge.current(), 8);
        assert_eq!(gauge.peak(), 13);
        assert!(gauge_snapshot().iter().any(|(label, current, peak)| {
            *label == "t_gauge_current_peak" && *current == 8 && *peak == 13
        }));
    }
}
