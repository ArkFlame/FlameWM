//! Per-second counters of the pointer path: motion in, motion applied, paints by kind and frames
//! queued. The one-second profiler tick (`profile::install_compose_dump`) prints them as
//! `FLAMEWM-WAYLAND-POINTER` and resets them, so each line is the rate for that second. A bump is
//! one relaxed atomic add, and only when that tick is installed: without a consumer nothing reads
//! the counts, so a bump is a single cached flag read and no read-modify-write on the motion path.

#![cfg_attr(not(feature = "drm"), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The counted events. Each names one step of the motion-to-frame chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A libinput relative motion report was accumulated (DRM) or a pointer move was made (nested).
    MotionIn = 0,
    /// Accumulated motion was applied to the scene and sent to clients: once per drawn frame.
    MotionApplied = 1,
    /// A paint that reused the cached scene and moved only the cursor elements.
    PaintCursorOnly = 2,
    /// A paint that rebuilt the whole scene (window, decoration and backdrop elements).
    PaintFullScene = 3,
    /// A frame handed to KMS (`queue_frame`). Cursor-only frames are the plane moves.
    FrameQueued = 4,
    /// A frame that was queued from a cursor-only paint.
    FrameQueuedCursorOnly = 5,
    /// A cursor-only paint while a snap ring is visible: the ring rode the cursor slice.
    RingCursorOnly = 6,
    /// A full scene paint while a snap ring is visible (kill switch, scrub, or a scene change).
    RingFullScene = 7,
    /// A pixel-only paint that rebuilt just the committing window's client elements over the cached scene.
    GameFastPaint = 8,
    /// A pixel-only paint the game fast path gave up to the once-per-second full scrub build.
    GameFastScrub = 9,
}

const EVENTS: usize = 10;

static COUNTS: [AtomicU64; EVENTS] = [const { AtomicU64::new(0) }; EVENTS];

/// Whether the compose tick that drains these counters is installed. Same condition as
/// `profile::install_compose_dump`, read once: the env var and the profiler switch do not change
/// while the process runs. Tests always count, so their assertions do not depend on the environment.
fn consumer_present() -> bool {
    static PRESENT: OnceLock<bool> = OnceLock::new();
    cfg!(test)
        || *PRESENT.get_or_init(|| {
            std::env::var("FLAMEWM_PROFILE_COMPOSE").is_ok_and(|value| value == "1")
                && flamewm_profiler::enabled()
        })
}

/// Adds one occurrence of `event` when a consumer reads the counts; otherwise nothing happens.
pub fn bump(event: Event) {
    if consumer_present() {
        COUNTS[event as usize].fetch_add(1, Ordering::Relaxed);
    }
}

/// The counts since the last call, reset to zero. Read once per second by the profiler tick.
pub fn take() -> Snapshot {
    let mut counts = [0_u64; EVENTS];
    for (slot, count) in COUNTS.iter().zip(counts.iter_mut()) {
        *count = slot.swap(0, Ordering::Relaxed);
    }
    Snapshot { counts }
}

/// One window of counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    counts: [u64; EVENTS],
}

impl Snapshot {
    /// The count of one event in this window.
    pub fn get(&self, event: Event) -> u64 {
        self.counts[event as usize]
    }

    /// One line for the profiler: the cursor path, then each counter for this window (per second).
    /// `motion_per_frame` is the average accumulated motions folded into one applied motion, which is
    /// the coalescing ratio the user asked for (`motion_in / motion_applied`).
    pub fn line(&self, tick: u64, cursor_path: &str) -> String {
        let motion_in = self.get(Event::MotionIn);
        let applied = self.get(Event::MotionApplied);
        let per_frame = if applied == 0 {
            0.0
        } else {
            motion_in as f64 / applied as f64
        };
        format!(
            "FLAMEWM-WAYLAND-POINTER tick={tick} window=1000ms cursor={cursor_path} \
             motion_events_s={motion_in} motion_applied_s={applied} \
             motion_per_frame={per_frame:.2} paints_cursor_only_s={} paints_full_scene_s={} \
             frames_queued_s={} cursor_plane_moves_s={} ring_cursor_only_s={} ring_full_scene_s={} \
             game_fast_paint_s={} game_fast_scrub_s={}",
            self.get(Event::PaintCursorOnly),
            self.get(Event::PaintFullScene),
            self.get(Event::FrameQueued),
            self.get(Event::FrameQueuedCursorOnly),
            self.get(Event::RingCursorOnly),
            self.get(Event::RingFullScene),
            self.get(Event::GameFastPaint),
            self.get(Event::GameFastScrub),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_returns_the_window_and_resets_it() {
        // The counters are process-wide, so this test drains first and then counts its own events.
        let _ = take();
        bump(Event::MotionIn);
        bump(Event::MotionIn);
        bump(Event::MotionApplied);
        let window = take();
        assert_eq!(window.get(Event::MotionIn), 2);
        assert_eq!(window.get(Event::MotionApplied), 1);
        assert_eq!(take().get(Event::MotionIn), 0);
    }

    #[test]
    fn line_reports_the_coalescing_ratio() {
        let mut snapshot = Snapshot::default();
        snapshot.counts[Event::MotionIn as usize] = 120;
        snapshot.counts[Event::MotionApplied as usize] = 60;
        let line = snapshot.line(7, "hardware");
        assert!(
            line.starts_with("FLAMEWM-WAYLAND-POINTER tick=7 "),
            "{line}"
        );
        assert!(line.contains("cursor=hardware"), "{line}");
        assert!(line.contains("motion_per_frame=2.00"), "{line}");
    }

    #[test]
    fn ratio_is_zero_when_nothing_was_applied() {
        let line = Snapshot::default().line(1, "software");
        assert!(line.contains("motion_per_frame=0.00"), "{line}");
    }
}
