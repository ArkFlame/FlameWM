//! Per-output cache of direct-scanout attempts the kernel refused. Pure: no DRM handles.
//!
//! A scanout frame whose atomic test commit is rejected, or whose buffer the kernel does not assign
//! to the primary plane, falls back to composition. Without a cache the next frame would offer the
//! same buffer on the same plane at the same geometry and be refused again, every frame. The key is `(surface, buffer, plane, geometry)`, where `buffer` is the
//! protocol id of the `wl_buffer` the surface currently holds. A refusal therefore pins one buffer:
//! a new buffer (client swapchain rotation or re-commit), another plane or a moved or resized
//! surface is a new attempt. A surface whose fresh buffers keep being refused is backed off: once
//! `MAX_FAILURES` refusals land within `FAILURE_WINDOW`, that surface is refused without a test
//! commit for a cooldown. Refused keys also expire, so a changed plane state can be retried.
//! The cache is cleared on modeset and hotplug (the output is rebuilt), because the kernel's answer
//! depends on them. A device-state reset after a refused scanout does NOT clear it: the refusal
//! expires within `FAILURE_WINDOW`, and keeping it stops the repeat pass from re-offering the buffer.

use std::time::{Duration, Instant};

/// Upper bound on remembered refusals and tracked surfaces per output. The oldest is dropped beyond it.
const CAPACITY: usize = 32;

/// Refusals on one surface within `FAILURE_WINDOW` that back the surface off.
const MAX_FAILURES: u8 = 3;

/// Window over which refusals on one surface are counted.
const FAILURE_WINDOW: Duration = Duration::from_secs(2);

/// One refused scanout candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScanoutKey {
    /// Protocol id of the surface offered for scanout.
    pub surface: u64,
    /// Protocol id of the `wl_buffer` the surface held when it was offered.
    pub buffer: u64,
    /// DRM plane index the buffer was offered on (0 is the primary plane).
    pub plane: u32,
    /// Output-local geometry `(x, y, w, h)` the buffer covers.
    pub geometry: (i32, i32, i32, i32),
}

/// Refusal count for one surface within the current failure window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceBudget {
    surface: u64,
    window_start: Instant,
    failures: u8,
    backed_off: bool,
}

/// Refused scanout candidates and per-surface retry budgets, oldest first.
#[derive(Debug, Default)]
pub(crate) struct FailedScanoutCache {
    refused: Vec<(ScanoutKey, Instant)>,
    budgets: Vec<SurfaceBudget>,
}

/// Budget to drop at capacity: the oldest surface that is not backed off, or the oldest one when every
/// tracked surface is backed off.
fn eviction_index(budgets: &[SurfaceBudget]) -> usize {
    budgets.iter().position(|b| !b.backed_off).unwrap_or(0)
}

impl FailedScanoutCache {
    /// Remembers that the kernel refused this candidate at `now`. Recording the same buffer twice
    /// keeps one entry and counts one failure. A new buffer on a surface counts toward its budget.
    pub(crate) fn record(&mut self, key: ScanoutKey, now: Instant) {
        self.refused
            .retain(|(_, at)| now.saturating_duration_since(*at) < FAILURE_WINDOW);
        if self.refused.iter().any(|(refused, _)| *refused == key) {
            return;
        }
        if self.refused.len() == CAPACITY {
            self.refused.remove(0);
        }
        self.refused.push((key, now));

        let index = match self.budgets.iter().position(|b| b.surface == key.surface) {
            Some(index) => index,
            None => {
                if self.budgets.len() == CAPACITY {
                    let evict = eviction_index(&self.budgets);
                    self.budgets.remove(evict);
                }
                self.budgets.push(SurfaceBudget {
                    surface: key.surface,
                    window_start: now,
                    failures: 0,
                    backed_off: false,
                });
                self.budgets.len() - 1
            }
        };
        let budget = &mut self.budgets[index];
        if now.saturating_duration_since(budget.window_start) >= FAILURE_WINDOW {
            budget.window_start = now;
            budget.failures = 0;
            budget.backed_off = false;
        }
        budget.failures = budget.failures.saturating_add(1);
        if budget.failures >= MAX_FAILURES {
            budget.backed_off = true;
            budget.window_start = now;
        }
    }

    /// Whether this candidate must not be offered to the kernel during the refusal cooldown.
    #[must_use]
    pub(crate) fn contains(&self, key: &ScanoutKey) -> bool {
        self.contains_at(key, Instant::now())
    }

    fn contains_at(&self, key: &ScanoutKey, now: Instant) -> bool {
        self.refused.iter().any(|(refused, at)| {
            refused == key && now.saturating_duration_since(*at) < FAILURE_WINDOW
        }) || self.budgets.iter().any(|b| {
            b.surface == key.surface
                && b.backed_off
                && now.saturating_duration_since(b.window_start) < FAILURE_WINDOW
        })
    }

    /// Forgets every refusal and every backoff. Called on modeset and hotplug.
    #[allow(dead_code)] // no live caller since the device-reset path stopped clearing it; kept for modeset/hotplug
    pub(crate) fn clear(&mut self) {
        self.refused.clear();
        self.budgets.clear();
    }

    /// Number of remembered refused buffers.
    #[must_use]
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub(crate) fn len(&self) -> usize {
        self.refused.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_on(surface: u64, buffer: u64) -> ScanoutKey {
        ScanoutKey {
            surface,
            buffer,
            plane: 0,
            geometry: (0, 0, 1920, 1080),
        }
    }

    fn key(buffer: u64) -> ScanoutKey {
        key_on(1, buffer)
    }

    fn at(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn clear_forgets_a_refused_candidate() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(7), base);
        assert!(cache.contains(&key(7)));
        cache.clear();
        assert!(!cache.contains(&key(7)));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn a_new_buffer_is_retried_and_the_same_buffer_is_refused() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(7), base);
        assert!(cache.contains(&key(7)), "same buffer stays refused");
        assert!(
            !cache.contains(&key(8)),
            "a new buffer gets a fresh attempt"
        );
    }

    #[test]
    fn another_plane_or_geometry_is_a_new_attempt() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(7), base);
        assert!(
            !cache.contains(&ScanoutKey { plane: 1, ..key(7) }),
            "another plane"
        );
        assert!(
            !cache.contains(&ScanoutKey {
                geometry: (0, 0, 1280, 720),
                ..key(7)
            }),
            "another geometry"
        );
    }

    #[test]
    fn exhausted_budget_backs_the_surface_off_for_new_buffers() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(1), at(base, 0));
        cache.record(key(2), at(base, 300));
        assert!(
            !cache.contains(&key(3)),
            "two refusals are still within budget"
        );
        cache.record(key(3), at(base, 600));
        assert!(
            cache.contains(&key(4)),
            "third refusal in 2 s backs the surface off"
        );
        assert!(
            !cache.contains(&key_on(2, 4)),
            "other surfaces keep their budget"
        );
    }

    #[test]
    fn refusals_spread_beyond_the_window_do_not_back_off() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(1), at(base, 0));
        cache.record(key(2), at(base, 1_000));
        cache.record(key(3), at(base, 3_000));
        cache.record(key(4), at(base, 3_500));
        assert!(!cache.contains(&key(5)), "window restarted at 3 s");
        cache.record(key(5), at(base, 3_800));
        assert!(cache.contains(&key(6)), "three inside the new window");
    }

    #[test]
    fn capacity_evicts_an_unbacked_surface_before_a_backed_off_one() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        for buffer in 1..=3 {
            cache.record(key_on(1, buffer), at(base, buffer * 10));
        }
        assert!(cache.contains(&key_on(1, 99)), "surface 1 is backed off");
        for surface in 2..=CAPACITY as u64 {
            cache.record(key_on(surface, 1), base);
        }
        cache.record(key_on(CAPACITY as u64 + 1, 1), base);
        assert!(
            cache.budgets.iter().any(|b| b.surface == 1 && b.backed_off),
            "the backed-off surface survives eviction"
        );
        assert!(
            !cache.budgets.iter().any(|b| b.surface == 2),
            "the oldest unbacked surface is evicted"
        );
        assert!(cache.contains(&key_on(1, 99)), "the backoff still applies");
    }

    #[test]
    fn clear_lifts_the_backoff() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        for buffer in 1..=3 {
            cache.record(key(buffer), at(base, buffer * 10));
        }
        assert!(cache.contains(&key(9)));
        cache.clear();
        assert!(!cache.contains(&key(9)));
    }

    #[test]
    fn duplicates_do_not_grow_the_cache_or_the_budget() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        cache.record(key(1), base);
        cache.record(key(1), base);
        cache.record(key(1), base);
        assert_eq!(cache.len(), 1);
        assert!(!cache.contains(&key(2)), "one buffer is one failure");
    }

    #[test]
    fn capacity_drops_the_oldest_refusal() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        for buffer in 0..=(CAPACITY as u64) {
            cache.record(key_on(buffer, buffer), base);
        }
        assert_eq!(cache.len(), CAPACITY);
        assert!(!cache.contains(&key_on(0, 0)));
        assert!(cache.contains(&key_on(CAPACITY as u64, CAPACITY as u64)));
    }

    #[test]
    fn refused_keys_and_backoff_expire_and_can_be_retried() {
        let base = Instant::now();
        let mut cache = FailedScanoutCache::default();
        for buffer in 1..=3 {
            cache.record(key(buffer), at(base, buffer * 10));
        }
        assert!(cache.contains_at(&key(1), at(base, 2_000)));
        assert!(!cache.contains_at(&key(1), at(base, 2_030)));
        assert!(!cache.contains_at(&key(4), at(base, 2_030)));
        cache.record(key(1), at(base, 2_031));
        assert!(cache.contains_at(&key(1), at(base, 2_031)));
        assert!(!cache.contains_at(&key(4), at(base, 2_031)));
    }
}
