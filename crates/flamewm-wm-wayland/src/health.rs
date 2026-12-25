//! Periodic health line: paint time and painted area per output, plus resident memory.
//!
//! The event loop calls [`note_paint`] once per output that actually painted a frame. That is a
//! mutex lock and a vector push, never a clock read beyond the paint's own timing. The stall
//! watchdog thread calls [`emit_if_due`] about once a second; it prints one `FLAMEWM-HEALTH` line
//! at most every [`WINDOW`], and only when something was painted in that window.

use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::state::{SceneDamage, SceneRect};

/// Length of one health window.
pub const WINDOW: Duration = Duration::from_secs(30);
/// Most frame-time samples kept per window. Beyond this the window keeps counting paints but the
/// percentiles come from the first samples only, which the line reports as `samples=`.
pub const MAX_SAMPLES: usize = 8_192;

/// Paint totals for one output inside the current window.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OutputWindow {
    pub name: String,
    pub paints: u64,
    /// Sum of painted pixels over all paints.
    pub painted_px: u64,
    /// Sum of the output's full pixel area over all paints (for the percentage).
    pub full_px: u64,
}

/// Everything collected since the last emitted (or skipped) window.
#[derive(Debug, Default)]
struct Window {
    started: Option<Instant>,
    /// Paint durations in microseconds, capped at [`MAX_SAMPLES`].
    frame_us: Vec<u32>,
    frame_max_us: u32,
    paints: u64,
    outputs: Vec<OutputWindow>,
}

static WINDOW_STATE: Mutex<Window> = Mutex::new(Window {
    started: None,
    frame_us: Vec::new(),
    frame_max_us: 0,
    paints: 0,
    outputs: Vec::new(),
});

/// Pixels of `out` covered by the paint's scene damage. `None` and `Full` mean the whole output.
/// Rects are clipped to the output; the set's rects are disjoint, so their areas add.
pub fn painted_px(damage: Option<SceneDamage>, out: SceneRect) -> u64 {
    let full = area(out);
    match damage {
        None | Some(SceneDamage::Full) => full,
        Some(SceneDamage::Rect(rect)) => area(intersect(rect, out)),
        Some(SceneDamage::Rects(set)) => set
            .as_slice()
            .iter()
            .map(|rect| area(intersect(*rect, out)))
            .sum(),
    }
}

fn intersect(a: SceneRect, b: SceneRect) -> SceneRect {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0.saturating_add(a.2)).min(b.0.saturating_add(b.2));
    let y1 = (a.1.saturating_add(a.3)).min(b.1.saturating_add(b.3));
    (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

fn area(rect: SceneRect) -> u64 {
    u64::from(rect.2.max(0).unsigned_abs()) * u64::from(rect.3.max(0).unsigned_abs())
}

/// Nearest-rank percentile of an ascending slice. `None` when empty.
pub fn percentile(sorted: &[u32], pct: u32) -> Option<u32> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (sorted.len() * pct as usize).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

/// Records one painted frame of one output. `paint` is the CPU time of that output's paint.
pub fn note_paint(name: &str, paint: Duration, damage: Option<SceneDamage>, out: SceneRect) {
    let us = u32::try_from(paint.as_micros()).unwrap_or(u32::MAX);
    let px = painted_px(damage, out);
    let full = area(out);
    let Ok(mut window) = WINDOW_STATE.lock() else {
        return;
    };
    window.paints = window.paints.saturating_add(1);
    window.frame_max_us = window.frame_max_us.max(us);
    if window.frame_us.len() < MAX_SAMPLES {
        window.frame_us.push(us);
    }
    let slot = match window.outputs.iter().position(|o| o.name == name) {
        Some(index) => index,
        None => {
            window.outputs.push(OutputWindow {
                name: name.to_owned(),
                ..OutputWindow::default()
            });
            window.outputs.len() - 1
        }
    };
    let output = &mut window.outputs[slot];
    output.paints = output.paints.saturating_add(1);
    output.painted_px = output.painted_px.saturating_add(px);
    output.full_px = output.full_px.saturating_add(full);
}

/// Takes the window when it is due. Returns the line to print, or `None` when the window is not
/// yet due or nothing was painted in it. The window restarts whenever it is due.
pub fn emit_if_due(now: Instant) -> Option<String> {
    let mut taken = {
        let Ok(mut window) = WINDOW_STATE.lock() else {
            return None;
        };
        let started = *window.started.get_or_insert(now);
        if now.duration_since(started) < WINDOW {
            return None;
        }
        let mut taken = std::mem::take(&mut *window);
        window.started = Some(now);
        // Keep the sample buffer's capacity for the next window.
        window.frame_us = Vec::with_capacity(MAX_SAMPLES.min(1_024));
        taken
    };
    if taken.paints == 0 {
        return None;
    }
    taken.frame_us.sort_unstable();
    Some(format_line(&taken, now, rss_kib()))
}

/// Formats one window as the `FLAMEWM-HEALTH` line. Pure apart from its arguments.
fn format_line(window: &Window, now: Instant, rss_kib: Option<u64>) -> String {
    let seconds = window
        .started
        .map_or(0.0, |start| now.duration_since(start).as_secs_f64());
    let p50 = percentile(&window.frame_us, 50).unwrap_or(0);
    let p95 = percentile(&window.frame_us, 95).unwrap_or(0);
    let mut line = String::with_capacity(160);
    let _ = write!(
        line,
        "FLAMEWM-HEALTH window_s={seconds:.1} paints={} samples={} frame_ms_p50={:.2} frame_ms_p95={:.2} frame_ms_max={:.2} rss_kib={} outputs=",
        window.paints,
        window.frame_us.len(),
        f64::from(p50) / 1000.0,
        f64::from(p95) / 1000.0,
        f64::from(window.frame_max_us) / 1000.0,
        rss_kib.map_or_else(|| "unknown".to_owned(), |v| v.to_string()),
    );
    for (index, output) in window.outputs.iter().enumerate() {
        if index > 0 {
            line.push(';');
        }
        let avg_px = output.painted_px / output.paints.max(1);
        let pct = if output.full_px == 0 {
            0.0
        } else {
            output.painted_px as f64 * 100.0 / output.full_px as f64
        };
        let _ = write!(
            line,
            "{}:paints={},area_px_avg={},area_pct={:.1}",
            output.name, output.paints, avg_px, pct
        );
    }
    line
}

/// The first number of the line that starts with `key` (for example `VmRSS:`) in a
/// `/proc/.../status`-style text. `None` when the key is absent or not a number.
pub fn kib_field(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|value| value.split_whitespace().next()?.parse().ok())
}

/// `VmRSS` in KiB from a `/proc/self/status` text. `None` when absent.
pub fn parse_rss_kib(status: &str) -> Option<u64> {
    kib_field(status, "VmRSS:")
}

/// Resident set size of this process in KiB, read from `/proc/self/status`.
pub fn rss_kib() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| parse_rss_kib(&status))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: SceneRect = (0, 0, 1000, 500);

    #[test]
    fn unbounded_or_full_damage_covers_the_output() {
        assert_eq!(painted_px(None, OUT), 500_000);
        assert_eq!(painted_px(Some(SceneDamage::Full), OUT), 500_000);
    }

    #[test]
    fn rect_damage_is_clipped_to_the_output() {
        assert_eq!(
            painted_px(Some(SceneDamage::Rect((10, 10, 20, 30))), OUT),
            600
        );
        // Half of this rect lies left of the output.
        assert_eq!(
            painted_px(Some(SceneDamage::Rect((-50, 0, 100, 10))), OUT),
            500
        );
        assert_eq!(
            painted_px(Some(SceneDamage::Rect((2000, 0, 10, 10))), OUT),
            0
        );
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let samples = [1, 2, 3, 4];
        assert_eq!(percentile(&samples, 50), Some(2));
        assert_eq!(percentile(&samples, 95), Some(4));
        assert_eq!(percentile(&samples, 100), Some(4));
        assert_eq!(percentile(&[7], 50), Some(7));
        assert_eq!(percentile(&[], 50), None);
    }

    #[test]
    fn rss_is_parsed_in_kib() {
        let status = "Name:\tflamewm\nVmRSS:\t  123456 kB\nVmHWM:\t 1 kB\n";
        assert_eq!(parse_rss_kib(status), Some(123_456));
        assert_eq!(parse_rss_kib("Name:\tx\n"), None);
    }

    #[test]
    fn health_line_names_frame_time_and_area_per_output() {
        let start = Instant::now();
        let window = Window {
            started: Some(start),
            frame_us: vec![1_000, 2_000, 4_000],
            frame_max_us: 4_000,
            paints: 3,
            outputs: vec![OutputWindow {
                name: "DP-1".to_owned(),
                paints: 2,
                painted_px: 1_000,
                full_px: 1_000_000,
            }],
        };
        let line = format_line(&window, start + WINDOW, Some(2048));
        assert!(
            line.starts_with("FLAMEWM-HEALTH window_s=30.0 paints=3 samples=3"),
            "{line}"
        );
        assert!(line.contains("frame_ms_p50=2.00"), "{line}");
        assert!(line.contains("frame_ms_max=4.00"), "{line}");
        assert!(line.contains("rss_kib=2048"), "{line}");
        assert!(
            line.ends_with("DP-1:paints=2,area_px_avg=500,area_pct=0.1"),
            "{line}"
        );
    }
}
