//! Drag-hover activation for taskbar entries.
//!
//! While a drag is held over a taskbar entry for [`HOVER_ACTIVATE_MS`], that entry activates.
//! This module is the pure timing core: it takes monotonic millisecond timestamps from the caller
//! and never reads a clock itself, so the rules are testable without a display.

/// Hold time before a hovered entry activates, in milliseconds.
pub const HOVER_ACTIVATE_MS: u64 = 1000;

/// Taskbar entry a drag hold can activate: a task slot (0-based) or a pager cell (1-based).
/// A pager cell activates by switching to the workspace it shows, never a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverEntry {
    Task(usize),
    Workspace(usize),
}

/// One pending hover: the entry under the pointer and when it was entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending<K> {
    key: K,
    since_ms: u64,
}

/// Tracks a single drag-hover over taskbar entries.
///
/// Rules:
/// - entering an entry starts its timer; moving to a different entry restarts the timer;
/// - leaving all entries, the drag ending or dropping, or Escape cancels the timer;
/// - [`DragHoverTimer::poll`] returns the entry exactly once when its hold reaches the threshold,
///   and the timer then stays idle until the pointer moves to another entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragHoverTimer<K> {
    pending: Option<Pending<K>>,
    fired: bool,
}

impl<K> Default for DragHoverTimer<K> {
    fn default() -> Self {
        Self {
            pending: None,
            fired: false,
        }
    }
}

impl<K: Copy + PartialEq> DragHoverTimer<K> {
    /// Pointer is over `entry` at `now_ms`. `None` means over no entry (the strip gap or outside).
    pub fn pointer_over(&mut self, entry: Option<K>, now_ms: u64) {
        match entry {
            None => self.cancel(),
            Some(key) => {
                if self.pending.is_some_and(|p| p.key == key) {
                    return;
                }
                self.pending = Some(Pending {
                    key,
                    since_ms: now_ms,
                });
                self.fired = false;
            }
        }
    }

    /// The drag ended, dropped, or was cancelled with Escape.
    pub fn cancel(&mut self) {
        self.pending = None;
        self.fired = false;
    }

    /// Returns the entry whose hold has reached [`HOVER_ACTIVATE_MS`], once per hold.
    pub fn poll(&mut self, now_ms: u64) -> Option<K> {
        let pending = self.pending?;
        if self.fired || now_ms.saturating_sub(pending.since_ms) < HOVER_ACTIVATE_MS {
            return None;
        }
        self.fired = true;
        Some(pending.key)
    }

    /// Entry currently under the hold, for the hover highlight.
    pub fn hovered(&self) -> Option<K> {
        self.pending.map(|p| p.key)
    }

    /// Hold progress in `0.0..=1.0` for the highlight fill.
    pub fn progress(&self, now_ms: u64) -> f32 {
        self.pending.map_or(0.0, |p| {
            let held = now_ms.saturating_sub(p.since_ms) as f32;
            (held / HOVER_ACTIVATE_MS as f32).clamp(0.0, 1.0)
        })
    }

    /// Milliseconds until the next poll would fire, for arming a reactor wake. `None` when idle.
    pub fn wait_ms(&self, now_ms: u64) -> Option<u64> {
        let pending = self.pending?;
        if self.fired {
            return None;
        }
        Some(HOVER_ACTIVATE_MS.saturating_sub(now_ms.saturating_sub(pending.since_ms)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_once_at_exactly_one_second() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(7u32), 100);
        assert_eq!(timer.poll(1099), None);
        assert_eq!(timer.poll(1100), Some(7));
        assert_eq!(timer.poll(1500), None, "fires only once per hold");
    }

    #[test]
    fn leaving_every_entry_cancels() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(1u32), 0);
        timer.pointer_over(None, 500);
        assert_eq!(timer.hovered(), None);
        assert_eq!(timer.poll(5000), None);
    }

    #[test]
    fn moving_between_entries_restarts_the_hold() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(1u32), 0);
        timer.pointer_over(Some(2u32), 900);
        assert_eq!(timer.poll(1000), None, "entry 1 timer must not carry over");
        assert_eq!(timer.poll(1900), Some(2));
    }

    #[test]
    fn staying_on_the_same_entry_keeps_the_original_start() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(3u32), 0);
        timer.pointer_over(Some(3u32), 600);
        assert_eq!(timer.poll(1000), Some(3));
    }

    #[test]
    fn cancel_on_drop_or_escape_prevents_activation() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(4u32), 0);
        timer.cancel();
        assert_eq!(timer.poll(2000), None);
        assert_eq!(timer.wait_ms(2000), None);
    }

    #[test]
    fn workspace_and_task_entries_are_separate_holds() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(HoverEntry::Workspace(2)), 0);
        timer.pointer_over(Some(HoverEntry::Task(1)), 500);
        assert_eq!(
            timer.poll(1000),
            None,
            "moving onto a task restarts the hold"
        );
        assert_eq!(timer.poll(1500), Some(HoverEntry::Task(1)));
        timer.pointer_over(Some(HoverEntry::Workspace(3)), 2000);
        assert_eq!(timer.poll(2999), None);
        assert_eq!(timer.poll(3000), Some(HoverEntry::Workspace(3)));
        assert_ne!(HoverEntry::Task(0), HoverEntry::Workspace(0));
    }

    #[test]
    fn progress_and_wait_track_the_hold() {
        let mut timer = DragHoverTimer::default();
        timer.pointer_over(Some(5u32), 1000);
        assert!((timer.progress(1250) - 0.25).abs() < 1e-6);
        assert!((timer.progress(3000) - 1.0).abs() < 1e-6);
        assert_eq!(timer.wait_ms(1400), Some(600));
    }
}
