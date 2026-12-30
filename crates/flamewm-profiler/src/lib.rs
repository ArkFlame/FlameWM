//! `FlameWM` profiler: static-label CPU/span/counter/memory aggregation.
//!
//! Frozen seams (R01-R06): no product instrumentation lives here. Product
//! crates opt in later through [`start`], [`ProfilePoint`], [`CounterPoint`],
//! and [`MemoryGauge`]. Steady-state span paths perform no allocation, spawn
//! no thread, and accept only `&'static str` labels.

mod instruments;
mod memory_stats;
mod present_interval;
mod process;
mod report;
mod slots;
mod span;
mod stats;

pub(crate) use instruments::take_phase_summaries;
pub use instruments::{CounterPoint, ProfilePoint, SpanGuard, record_phase, start};
pub use memory_stats::{MemoryGauge, SmapsSummary, parse_smaps_text};
pub use present_interval::record_present;
pub use process::{cpu_percent, smaps_rollup_kb, vmrss_fallback_kb};
pub use report::report_window;
pub use span::record_elapsed;
pub use stats::{SpanAgg, by_highest_count, by_highest_total, by_slowest_single};

use std::sync::{OnceLock, PoisonError, RwLock};

/// Label claimed by a registry slot. A poisoned lock still yields the label: slots only ever
/// move from empty to claimed, so the stored value is valid after a panic elsewhere.
pub(crate) fn read_label(label: &RwLock<Option<&'static str>>) -> Option<&'static str> {
    *label.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn clock_ns(id: rustix::time::ClockId) -> u64 {
    let ts = rustix::time::clock_gettime(id);
    (ts.tv_sec.max(0) as u64) * 1_000_000_000 + (ts.tv_nsec.max(0) as u64)
}

pub(crate) fn now_cpu_ns() -> u64 {
    clock_ns(rustix::time::ClockId::ThreadCPUTime)
}

pub(crate) fn now_mono_ns() -> u64 {
    clock_ns(rustix::time::ClockId::Monotonic)
}

/// Milliseconds since the UNIX epoch (`CLOCK_REALTIME`). A report is rendered when its
/// window closes, so this is the window's END instant, matching the compositor tick
/// convention where `epoch_ms=` stamps the end of a one-second window.
pub(crate) fn now_epoch_ms() -> u64 {
    clock_ns(rustix::time::ClockId::Realtime) / 1_000_000
}

/// Nearest-rank percentile over a sorted slice. Shared by the present-interval
/// and phase-latency rings so both use the same definition; empty means no
/// sample, so all percentiles are zero.
pub(crate) fn nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() * pct).div_ceil(100).max(1);
    sorted[rank - 1]
}

struct Config {
    pub(crate) enabled: bool,
    pub(crate) interval_secs: u64,
    pub(crate) top: usize,
}

pub(crate) fn config() -> &'static Config {
    static CFG: OnceLock<Config> = OnceLock::new();
    CFG.get_or_init(|| {
        // `FLAMEWM_PROFILE_COMPOSE` turns on the same spans for a one-second composition dump, so a
        // single variable both records and exposes the window instead of asking the user to set two.
        let enabled = std::env::var("FLAMEWM_PROFILE").is_ok_and(|v| v == "1")
            || std::env::var("FLAMEWM_PROFILE_COMPOSE").is_ok_and(|v| v == "1");
        let interval_secs: u64 = std::env::var("FLAMEWM_PROFILE_INTERVAL")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        // Scoped one-second workloads opt in to a short report window with
        // FLAMEWM_PROFILE_FAST_INTERVAL=1. Without it the long-running floor is
        // unchanged, so a background session cannot produce a flood of reports.
        let fast_interval = std::env::var("FLAMEWM_PROFILE_FAST_INTERVAL").is_ok_and(|v| v == "1");
        let interval_secs = if fast_interval {
            interval_secs.max(1)
        } else {
            interval_secs.max(10)
        };
        let top = std::env::var("FLAMEWM_PROFILE_TOP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8);
        Config {
            enabled,
            interval_secs,
            top,
        }
    })
}

/// Returns true when `FLAMEWM_PROFILE=1` is set.
#[must_use]
pub fn enabled() -> bool {
    config().enabled
}

/// Declare the owning process name once (first call wins). Used for the
/// `<process>.profile.log` filename under `FLAMEWM_PROFILE_DIR`.
pub fn init_process(name: &'static str) {
    report::set_process_override(name);
}

/// Report cadence in seconds from `FLAMEWM_PROFILE_INTERVAL` (floor 10s,
/// default 60s). Exposed so wm/desktop/shell reactor timers honor the same
/// interval the profiler labels with instead of hardcoding 60s.
#[must_use]
pub fn profile_interval_secs() -> u64 {
    config().interval_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_ms_tracks_std_realtime() {
        let std_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_millis() as u64;
        let ours = now_epoch_ms();
        assert!(
            ours.abs_diff(std_ms) < 2_000,
            "now_epoch_ms={ours} std_realtime_ms={std_ms}"
        );
    }

    #[test]
    fn thread_cpu_clock_does_not_advance_while_sleeping() {
        let cpu_start = now_cpu_ns();
        let mono_start = now_mono_ns();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mono_delta = now_mono_ns() - mono_start;
        let cpu_delta = now_cpu_ns() - cpu_start;
        assert!(
            mono_delta >= 50_000_000,
            "monotonic advanced {mono_delta} ns"
        );
        assert!(
            cpu_delta < 25_000_000,
            "thread CPU clock advanced {cpu_delta} ns during sleep"
        );
    }
}

#[cfg(test)]
mod bench_profiler;
