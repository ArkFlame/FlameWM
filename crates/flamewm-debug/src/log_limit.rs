//! Rate-limited stderr reporting for failures that can repeat every tick or event.
//!
//! A key prints on its first occurrence, then at most once per [`WINDOW`]. A later print
//! reports how many repeats were suppressed, so a persistent failure stays visible without
//! flooding the log.
//!
//! Repeated failures take a thread-local fast path: a key cached as silent at the current
//! print epoch is skipped without locking the shared map or reading the clock. Each fast-path
//! repeat is one relaxed add to the key's shared counter, which every thread caches by
//! reference, so the reported total stays exact across threads, including threads that exit.
//! A bounded periodic recheck still observes cooldown expiry even when a key is silent forever.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const WINDOW: Duration = Duration::from_secs(60);

/// One slow-path recheck per this many fast-path repeats of a key on a thread bounds how long
/// an expired cooldown can stay hidden by the fast path. Counted per key, so a key is rechecked
/// even when the thread alternates between keys.
const REFRESH_EMITS: u64 = 64;

struct Slot {
    last: Instant,
    /// Repeats suppressed since the last print. Shared with every thread that caches this key.
    suppressed: Arc<AtomicU64>,
}

static SLOTS: Mutex<Option<HashMap<&'static str, Slot>>> = Mutex::new(None);

/// Bumped under `SLOTS` whenever a key prints. Any print invalidates every thread's
/// cached silence decision, which keeps suppression global rather than per-thread.
static PRINT_EPOCH: AtomicU64 = AtomicU64::new(0);

struct Cached {
    epoch: u64,
    /// Fast-path repeats of this key since its last slow path on this thread.
    fast_hits: Cell<u64>,
    suppressed: Arc<AtomicU64>,
}

thread_local! {
    static QUIET: RefCell<HashMap<&'static str, Cached>> = RefCell::new(HashMap::new());
}

/// Returns the key's shared suppressed counter (cached by the caller) and `Some(n)` when this
/// occurrence should print, with `n` repeats suppressed since the last print; `None` when it is
/// inside the window and must stay silent. Every suppressed repeat is one add to the counter, so
/// no repeat is lost whichever thread observed it.
fn admit(key: &'static str, now: Instant) -> (Arc<AtomicU64>, Option<u64>) {
    let mut guard = SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
    let map = guard.get_or_insert_with(HashMap::new);
    match map.get_mut(key) {
        None => {
            let suppressed = Arc::new(AtomicU64::new(0));
            map.insert(
                key,
                Slot {
                    last: now,
                    suppressed: Arc::clone(&suppressed),
                },
            );
            PRINT_EPOCH.fetch_add(1, Ordering::Relaxed);
            (suppressed, Some(0))
        }
        Some(slot) if now.saturating_duration_since(slot.last) >= WINDOW => {
            let taken = slot.suppressed.swap(0, Ordering::Relaxed);
            slot.last = now;
            PRINT_EPOCH.fetch_add(1, Ordering::Relaxed);
            (Arc::clone(&slot.suppressed), Some(taken))
        }
        Some(slot) => {
            slot.suppressed.fetch_add(1, Ordering::Relaxed);
            (Arc::clone(&slot.suppressed), None)
        }
    }
}

/// Fast-path wrapper. `now` is called only on a slow path, so a suppressed repeat does no
/// lock and no clock work. Every `REFRESH_EMITS`-th repeat of a key takes the slow path.
fn admit_cached(key: &'static str, now: impl FnOnce() -> Instant) -> Option<u64> {
    let epoch = PRINT_EPOCH.load(Ordering::Relaxed);
    let hit = QUIET.with(|quiet| match quiet.borrow().get(key) {
        Some(cached) if cached.epoch == epoch => {
            let hits = cached.fast_hits.get().wrapping_add(1);
            cached.fast_hits.set(hits);
            if hits.is_multiple_of(REFRESH_EMITS) {
                false
            } else {
                cached.suppressed.fetch_add(1, Ordering::Relaxed);
                true
            }
        }
        _ => false,
    });
    if hit {
        return None;
    }
    let (suppressed, result) = admit(key, now());
    let epoch = PRINT_EPOCH.load(Ordering::Relaxed);
    QUIET.with(|quiet| {
        quiet.borrow_mut().insert(
            key,
            Cached {
                epoch,
                fast_hits: Cell::new(0),
                suppressed,
            },
        );
    });
    result
}

/// Prints `message` to stderr subject to the per-`key` window.
pub fn emit(key: &'static str, message: std::fmt::Arguments<'_>) {
    let line = match admit_cached(key, Instant::now) {
        Some(0) => message.to_string(),
        Some(suppressed) => format!("{message} (+{suppressed} repeats suppressed)"),
        None => return,
    };
    // Best-effort: `eprintln!` panics when stderr is closed (EBADF), which would abort the WM from
    // a diagnostic. A failed write is dropped instead.
    let _ = writeln!(io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;

    // PRINT_EPOCH is process-global; serialize tests so an unrelated slow path cannot
    // invalidate a cache between assertions.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Clone)]
    struct TestClock {
        base: Instant,
        elapsed: Arc<AtomicU64>,
        reads: Arc<AtomicU64>,
    }

    impl TestClock {
        fn new(base: Instant) -> Self {
            Self {
                base,
                elapsed: Arc::new(AtomicU64::new(0)),
                reads: Arc::new(AtomicU64::new(0)),
            }
        }

        fn advance(&self, by: Duration) {
            self.elapsed
                .fetch_add(by.as_millis() as u64, Ordering::Relaxed);
        }

        fn now(&self) -> Instant {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.base + Duration::from_millis(self.elapsed.load(Ordering::Relaxed))
        }

        fn reads(&self) -> u64 {
            self.reads.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn repeats_inside_the_window_are_suppressed_then_counted() {
        let _guard = TEST_LOCK.lock().unwrap();
        let base = Instant::now();
        let key = "log-limit-test-window";
        assert_eq!(admit(key, base).1, Some(0));
        assert_eq!(admit(key, base + Duration::from_secs(1)).1, None);
        assert_eq!(admit(key, base + Duration::from_secs(2)).1, None);
        assert_eq!(admit(key, base + WINDOW).1, Some(2));
        assert_eq!(admit(key, base + WINDOW + Duration::from_secs(1)).1, None);
    }

    #[test]
    fn keys_are_independent() {
        let _guard = TEST_LOCK.lock().unwrap();
        let base = Instant::now();
        assert_eq!(admit("log-limit-test-a", base).1, Some(0));
        assert_eq!(admit("log-limit-test-b", base).1, Some(0));
    }

    #[test]
    fn fast_path_avoids_clock_for_repeated_suppressed_emits() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-fast-path";
        assert_eq!(admit_cached(key, || clock.now()), Some(0));
        assert_eq!(clock.reads(), 1);
        for _ in 1..REFRESH_EMITS {
            assert_eq!(admit_cached(key, || clock.now()), None);
        }
        assert_eq!(
            clock.reads(),
            1,
            "a fast-path repeat must not read the clock"
        );
        // The REFRESH_EMITS-th repeat is the periodic recheck, the only slow repeat.
        assert_eq!(admit_cached(key, || clock.now()), None);
        assert_eq!(
            clock.reads(),
            2,
            "the periodic recheck is the only slow repeat"
        );
        clock.advance(WINDOW);
        // The recheck restarts the count, so the expired cooldown is seen by the next recheck.
        for _ in 1..REFRESH_EMITS {
            assert_eq!(admit_cached(key, || clock.now()), None);
        }
        assert_eq!(
            admit_cached(key, || clock.now()),
            Some(2 * REFRESH_EMITS - 1)
        );
        assert_eq!(clock.reads(), 3);
    }

    /// A key is rechecked on its own repeat count, so alternating with another key cannot
    /// hide an expired cooldown.
    #[test]
    fn periodic_recheck_is_per_key_not_per_thread() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let (quiet, other) = ("log-limit-test-alt-quiet", "log-limit-test-alt-other");
        assert_eq!(admit_cached(quiet, || clock.now()), Some(0));
        assert_eq!(admit_cached(other, || clock.now()), Some(0));
        clock.advance(WINDOW);
        let mut printed = None;
        for _ in 0..REFRESH_EMITS {
            // Interleave a second key; the quiet key's own repeat count still reaches REFRESH_EMITS.
            let _ = admit_cached(other, || clock.now());
            if let Some(n) = admit_cached(quiet, || clock.now()) {
                printed = Some(n);
                break;
            }
        }
        assert!(
            printed.is_some(),
            "the quiet key must observe its expired cooldown"
        );
    }

    #[test]
    fn suppression_is_global_across_threads_and_cooldown_expires() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-cross-thread";
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let clock = clock.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    barrier.wait();
                    admit_cached(key, || clock.now())
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_some()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_none()).count(), 3);
        clock.advance(WINDOW);
        assert_eq!(admit(key, clock.now()).1, Some(3));
    }

    /// Repeats seen on short-lived threads (fast path, then thread exit) must all reach the
    /// next printed total; none may stay in a thread-local.
    #[test]
    fn suppressed_repeats_from_every_thread_are_reported() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-sum-across-threads";
        assert_eq!(admit_cached(key, || clock.now()), Some(0));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let clock = clock.clone();
                thread::spawn(move || {
                    for _ in 0..5 {
                        assert_eq!(admit_cached(key, || clock.now()), None);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        clock.advance(WINDOW);
        // The main thread's cache may still hold silence, so the printing call takes the slow path.
        assert_eq!(admit(key, clock.now()).1, Some(10));
    }
}
