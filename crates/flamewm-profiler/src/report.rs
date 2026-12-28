//! Report window: snapshot-and-reset aggregates, process header, file append.
//!
//! Profiler owns aggregate formatting and per-report file append via
//! `FLAMEWM_PROFILE_DIR` (`<process>.profile.log`). No per-span I/O, no
//! reporter thread, no dynamic labels.

use crate::memory_stats::gauge_snapshot;
use crate::process::{process_delta, smaps_rollup_kb, vmrss_fallback_kb};
use crate::stats::{by_highest_count, by_highest_total, by_slowest_single};
use std::ffi::OsStr;
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::OnceLock;

static PROCESS_OVERRIDE: OnceLock<&'static str> = OnceLock::new();

/// Set the owning process name once (first call wins). On the winning call,
/// truncate `$FLAMEWM_PROFILE_DIR/<process>.profile.log` once so each
/// process generation starts fresh; later calls in the same generation
/// never wipe appended windows. A restart is a new generation and
/// truncates again, keeping generations separated.
pub(crate) fn set_process_override(name: &'static str) {
    if PROCESS_OVERRIDE.set(name).is_ok() {
        truncate_profile_log_once(name);
    }
}

fn fmt_ms(ns: u64) -> String {
    format!("{:.2}ms", ns as f64 / 1_000_000.0)
}

fn process_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    if let Some(name) = PROCESS_OVERRIDE.get() {
        return name;
    }
    NAME.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().and_then(OsStr::to_str).map(str::to_owned))
            .unwrap_or_else(|| "flamewm".to_owned())
    })
    .as_str()
}

/// Sanitize to `[A-Za-z0-9_.-]`; empty becomes `flamewm`.
pub(crate) fn profile_filename(process: &str) -> String {
    let mut clean: String = process
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        clean.push_str("flamewm");
    }
    format!("{clean}.profile.log")
}

/// Effective row count for every report section. The configured value now takes
/// effect up to a bounded ceiling (the counter registry has 128 slots); the
/// default of 8 and the previous 1-row floor are unchanged.
pub(crate) fn effective_top(configured: usize) -> usize {
    configured.clamp(1, 32)
}

/// Render the counter section so retention of a configured TOP can be tested
/// without mutating process-global configuration.
fn render_counters(counters: &[(&'static str, u64)], top: usize) -> String {
    let mut out = String::from("COUNTERS:\n");
    for (label, value) in counters.iter().take(top) {
        out.push_str(&format!(" {label} value={value}\n"));
    }
    out
}

/// Render one window: snapshot-and-reset spans/counters, retain memory
/// peaks, prepend process CPU/memory header, append to
/// `$FLAMEWM_PROFILE_DIR/<process>.profile.log` when set.
/// Returns empty string when disabled or no samples exist.
#[must_use]
pub fn report_window() -> String {
    if !crate::enabled() {
        return String::new();
    }
    let top = effective_top(crate::config().top);
    let interval = crate::config().interval_secs;
    let spans = crate::stats::span_aggs_reset();
    let counters = crate::stats::counter_aggs_reset();
    let mut gauges = gauge_snapshot();
    gauges.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    let presents = crate::present_interval::take_present_interval();
    let phases = crate::take_phase_summaries();

    if spans.is_empty()
        && counters.is_empty()
        && gauges.is_empty()
        && presents.is_none()
        && phases.is_empty()
    {
        // Still advance the process-CPU baseline so the next window's delta
        // covers only its own interval.
        let _ = process_delta(interval.saturating_mul(1_000_000_000));
        return String::new();
    }

    let (proc_cpu_ns, proc_wall_ns, proc_pct) =
        process_delta(interval.saturating_mul(1_000_000_000));

    let mut out = String::from("FLAMEWM_PROFILE_SUMMARY\n");
    out.push_str(&format!(
        "PROCESS name={} cpu_total={} cpu_pct={:.1} window={} epoch_ms={}\n",
        process_name(),
        fmt_ms(proc_cpu_ns),
        proc_pct,
        fmt_ms(proc_wall_ns),
        crate::now_epoch_ms(),
    ));
    if let Some(smaps) = smaps_rollup_kb() {
        out.push_str(&format!(
            " smaps pss={}kB rss={}kB swap={}kB\n",
            smaps.pss_kb, smaps.rss_kb, smaps.swap_kb
        ));
    } else if let Some(rss) = vmrss_fallback_kb() {
        out.push_str(&format!(" status rss={rss}kB (smaps unreadable)\n"));
    }

    let slowest = by_slowest_single(spans.clone());
    out.push_str("SLOWEST_SINGLE:\n");
    for row in slowest.iter().take(top) {
        out.push_str(&format!(
            " {} count={} max_wall={} p95_wall={} total_wall={} self_wall={} max_cpu={} over16ms={}\n",
            row.label,
            row.calls,
            fmt_ms(row.max_wall),
            fmt_ms(row.p95_wall),
            fmt_ms(row.total_wall),
            fmt_ms(row.self_wall),
            fmt_ms(row.max_cpu),
            row.over_16ms
        ));
    }

    let highest = by_highest_total(spans.clone());
    out.push_str("HIGHEST_TOTAL:\n");
    for row in highest.iter().take(top) {
        out.push_str(&format!(
            " {} count={} total_wall={} self_wall={} total_cpu={} cpu_pct={:.1} max_wall={}\n",
            row.label,
            row.calls,
            fmt_ms(row.total_wall),
            fmt_ms(row.self_wall),
            fmt_ms(row.total_cpu),
            row.cpu_percent_one_core(proc_wall_ns.max(1)),
            fmt_ms(row.max_wall)
        ));
    }

    // Composition: each span's own wall time as a share of the measured window, so a one-second
    // compose tick reads as a split (which subsystem owns how much of the second) instead of
    // absolute milliseconds. Self wall, not inclusive: a turn that only starts a nested span must
    // not claim its child's time twice. The unspanned remainder is printed as `wait`, which is the
    // loop parked in `poll` and is the number an idle second is supposed to maximize.
    let window_ns = proc_wall_ns.max(1);
    let mut shares: Vec<(&'static str, u64)> = spans
        .iter()
        .filter(|row| row.self_wall > 0)
        .map(|row| (row.label, row.self_wall))
        .collect();
    shares.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let total_self_ns: u64 = shares.iter().map(|(_, ns)| *ns).sum();
    out.push_str("COMPOSITION:\n");
    for (label, self_wall) in shares.iter().take(top) {
        out.push_str(&format!(
            " {label} share={:.1}% self_wall={}\n",
            100.0 * (*self_wall as f64) / (window_ns as f64),
            fmt_ms(*self_wall)
        ));
    }
    // Clamp: a span that crosses the window boundary can make the rows outsum the window. The
    // residual never goes negative, and a fully spanned window reports `wait:0%`.
    let wait_ns = window_ns.saturating_sub(total_self_ns.min(window_ns));
    out.push_str(&format!(
        " wait share={:.1}% wall={}\n",
        100.0 * (wait_ns as f64) / (window_ns as f64),
        fmt_ms(wait_ns)
    ));

    let frequent = by_highest_count(spans);
    out.push_str("HIGHEST_CALL_COUNT:\n");
    for row in frequent.iter().take(top) {
        out.push_str(&format!(
            " {} count={} total_wall={} self_wall={}\n",
            row.label,
            row.calls,
            fmt_ms(row.total_wall),
            fmt_ms(row.self_wall)
        ));
    }

    if !counters.is_empty() {
        out.push_str(&render_counters(&counters, top));
    }

    if let Some(p) = presents {
        out.push_str("PRESENT_INTERVAL:\n");
        out.push_str(&format!(
            " present-interval count={} p50={} p95={} p99={} max={}\n",
            p.count,
            fmt_ms(p.p50_ns),
            fmt_ms(p.p95_ns),
            fmt_ms(p.p99_ns),
            fmt_ms(p.max_ns)
        ));
    }

    if !phases.is_empty() {
        out.push_str("PHASE_LATENCY:\n");
        for ph in phases {
            out.push_str(&format!(
                " {} count={} max={} p50={} p95={} p99={}\n",
                ph.label,
                ph.count,
                fmt_ms(ph.max_ns),
                fmt_ms(ph.p50_ns),
                fmt_ms(ph.p95_ns),
                fmt_ms(ph.p99_ns)
            ));
        }
    }

    out.push_str("MEMORY_TOP:\n");
    for (label, cur, peak) in gauges.iter().take(top) {
        out.push_str(&format!(" {label} current={cur}B peak={peak}B\n"));
    }

    out.push_str(&format!("INTERVAL_SECS={interval} TOP={top}\n"));

    append_to_profile_dir(&out);
    out
}

/// Largest per-process profile log. Reports append every interval, so a long session would otherwise
/// grow the file without bound; past this cap the log stops growing and the process keeps running.
const MAX_PROFILE_LOG_BYTES: u64 = 32 * 1024 * 1024;

fn append_to_profile_dir(text: &str) {
    let Some(dir) = std::env::var_os("FLAMEWM_PROFILE_DIR").filter(|d| !d.is_empty()) else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = dir.join(profile_filename(process_name()));
    let _ = append_capped(&path, text, MAX_PROFILE_LOG_BYTES);
}

/// Appends `text` unless the file already holds `cap` bytes or more. Returns whether it was written.
/// `O_NOFOLLOW`: a symlink planted at the log name fails the open instead of being appended through.
fn append_capped(path: &std::path::Path, text: &str, cap: u64) -> std::io::Result<bool> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    if file.metadata()?.len() >= cap {
        return Ok(false);
    }
    file.write_all(text.as_bytes())?;
    Ok(true)
}

/// Truncate the per-process profile log once per process generation.
/// Only the winning `init_process` call truncates; a fresh process
/// (restart) is a new generation and truncates again. `O_NOFOLLOW` keeps a planted symlink from
/// truncating its target (the profile dir may be shared, such as `/tmp`).
fn truncate_profile_log_once(name: &str) {
    let Some(dir) = std::env::var_os("FLAMEWM_PROFILE_DIR").filter(|d| !d.is_empty()) else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = dir.join(profile_filename(name));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_append_stops_growing_at_the_cap() {
        let dir = std::env::temp_dir().join(format!("flamewm-profile-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cap.profile.log");
        let _ = std::fs::remove_file(&path);

        assert!(append_capped(&path, "0123456789", 16).unwrap());
        assert!(append_capped(&path, "abcdef", 16).unwrap());
        // The file now holds 16 bytes, which is at the cap: the next report is dropped, not written.
        assert!(!append_capped(&path, "NEVER", 16).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "0123456789abcdef");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn append_refuses_a_symlinked_profile_log() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-profile-nofollow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.txt");
        std::fs::write(&target, "").unwrap();
        let link = dir.join("wm.profile.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(append_capped(&link, "NEVER", 1024).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn filename_sanitizes() {
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        assert_eq!(profile_filename("flamewm-wm"), "flamewm-wm.profile.log");
        assert_eq!(profile_filename("a/b c"), "a_b_c.profile.log");
        assert_eq!(profile_filename(""), "flamewm.profile.log");
    }

    #[test]
    fn configured_top_16_retains_sixteen_counters() {
        const LABELS: [&str; 16] = [
            "c00", "c01", "c02", "c03", "c04", "c05", "c06", "c07", "c08", "c09", "c10", "c11",
            "c12", "c13", "c14", "c15",
        ];
        let counters: Vec<(&'static str, u64)> =
            LABELS.iter().map(|&label| (label, 1_u64)).collect();
        let top = effective_top(16);
        assert_eq!(top, 16);
        let rendered = render_counters(&counters, top);
        assert_eq!(rendered.lines().count(), 17); // "COUNTERS:" plus 16 rows
        assert!(rendered.contains(" c15 value=1"));
        assert_eq!(effective_top(8), 8); // default unchanged
        assert_eq!(effective_top(0), 1); // floor unchanged
        assert_eq!(effective_top(usize::MAX), 32); // bounded ceiling
    }

    #[test]
    fn disabled_reports_nothing() {
        let _guard = crate::span::TEST_LOCK.lock().unwrap();
        // FLAMEWM_PROFILE is unset in test env; enabled() must be false and
        // report_window must not create files or drain state.
        if crate::enabled() {
            return;
        }
        assert_eq!(report_window(), "");
    }
}
