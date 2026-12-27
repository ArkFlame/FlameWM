//! Rate-limited stderr reporting for failures that can repeat every tick or event.
//!
//! A key prints on its first occurrence, then at most once per [`WINDOW`]. A later print
//! reports how many repeats were suppressed, so a persistent failure stays visible without
//! flooding the log.
//!
//! Repeated failures take a thread-local fast path: a key cached as silent at the current
//! print epoch, and before its cached `silent_until` instant, is skipped without locking the
//! shared map. Each fast-path repeat is one relaxed add to the key's shared counter, which every
//! thread caches by reference, so the reported total stays exact across threads, including
//! threads that exit. Cooldown expiry is decided by time, so the first occurrence after the
//! window prints even when the key was silent before.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const WINDOW: Duration = Duration::from_secs(60);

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
    /// Last print of this key plus `WINDOW`. Before this instant the key stays silent.
    silent_until: Instant,
    suppressed: Arc<AtomicU64>,
}

thread_local! {
    static QUIET: RefCell<HashMap<&'static str, Cached>> = RefCell::new(HashMap::new());
}

/// Returns the key's shared suppressed counter (cached by the caller), the instant before which
/// the key stays silent, and `Some(n)` when this occurrence should print, with `n` repeats
/// suppressed since the last print; `None` when it is inside the window and must stay silent.
/// Every suppressed repeat is one add to the counter, so no repeat is lost whichever thread
/// observed it.
fn admit(key: &'static str, now: Instant) -> (Arc<AtomicU64>, Instant, Option<u64>) {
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
            (suppressed, now + WINDOW, Some(0))
        }
        Some(slot) if now.saturating_duration_since(slot.last) >= WINDOW => {
            let taken = slot.suppressed.swap(0, Ordering::Relaxed);
            slot.last = now;
            PRINT_EPOCH.fetch_add(1, Ordering::Relaxed);
            (Arc::clone(&slot.suppressed), now + WINDOW, Some(taken))
        }
        Some(slot) => {
            slot.suppressed.fetch_add(1, Ordering::Relaxed);
            (Arc::clone(&slot.suppressed), slot.last + WINDOW, None)
        }
    }
}

/// Fast-path wrapper. A repeat inside a cached silence takes no lock; it reads the caller's
/// clock once so that an expired cooldown is seen on the first occurrence after the window.
fn admit_cached(key: &'static str, now: Instant) -> Option<u64> {
    let epoch = PRINT_EPOCH.load(Ordering::Relaxed);
    let hit = QUIET.with(|quiet| match quiet.borrow().get(key) {
        Some(cached) if cached.epoch == epoch && now < cached.silent_until => {
            cached.suppressed.fetch_add(1, Ordering::Relaxed);
            true
        }
        _ => false,
    });
    if hit {
        return None;
    }
    let (suppressed, silent_until, result) = admit(key, now);
    // Loaded after `admit`: a print that raced in bumps the epoch and drops this entry at once.
    // `silent_until` is taken from the slot as this thread saw it, which is never later than the
    // true cooldown end, so a stale entry can only send a repeat to the slow path early.
    let epoch = PRINT_EPOCH.load(Ordering::Relaxed);
    QUIET.with(|quiet| {
        quiet.borrow_mut().insert(
            key,
            Cached {
                epoch,
                silent_until,
                suppressed,
            },
        );
    });
    result
}

/// Prints `message` to stderr subject to the per-`key` window.
pub fn emit(key: &'static str, message: std::fmt::Arguments<'_>) {
    let line = match admit_cached(key, Instant::now()) {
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
        assert_eq!(admit(key, base).2, Some(0));
        assert_eq!(admit(key, base + Duration::from_secs(1)).2, None);
        assert_eq!(admit(key, base + Duration::from_secs(2)).2, None);
        assert_eq!(admit(key, base + WINDOW).2, Some(2));
        assert_eq!(admit(key, base + WINDOW + Duration::from_secs(1)).2, None);
    }

    #[test]
    fn keys_are_independent() {
        let _guard = TEST_LOCK.lock().unwrap();
        let base = Instant::now();
        assert_eq!(admit("log-limit-test-a", base).2, Some(0));
        assert_eq!(admit("log-limit-test-b", base).2, Some(0));
    }

    #[test]
    fn cached_silence_repeats_take_no_lock_and_read_the_clock_once_each() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-fast-path";
        assert_eq!(admit_cached(key, clock.now()), Some(0));
        for _ in 0..10 {
            assert_eq!(admit_cached(key, clock.now()), None);
        }
        assert_eq!(clock.reads(), 11);
        assert_eq!(admit(key, clock.now()).2, None);
        clock.advance(WINDOW);
        assert_eq!(admit(key, clock.now()).2, Some(11));
    }

    #[test]
    fn cached_silence_expires_on_the_first_occurrence_after_the_window() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-expiry";
        assert_eq!(admit_cached(key, clock.now()), Some(0));
        for _ in 0..3 {
            assert_eq!(admit_cached(key, clock.now()), None);
        }
        clock.advance(WINDOW);
        assert_eq!(admit_cached(key, clock.now()), Some(3));
    }

    /// One key with an event every 30 s over five minutes prints at each window end (about every
    /// 60 s), not once per 64 occurrences.
    #[test]
    fn periodic_key_prints_at_each_window_end() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-30s-cadence";
        let mut printed_at = Vec::new();
        for step in 0..=10u64 {
            if admit_cached(key, clock.now()).is_some() {
                printed_at.push(step * 30);
            }
            clock.advance(Duration::from_secs(30));
        }
        assert_eq!(printed_at, vec![0, 60, 120, 180, 240, 300]);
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
                    admit_cached(key, clock.now())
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
        assert_eq!(admit(key, clock.now()).2, Some(3));
    }

    /// Repeats seen on short-lived threads (fast path, then thread exit) must all reach the
    /// next printed total; none may stay in a thread-local.
    #[test]
    fn suppressed_repeats_from_every_thread_are_reported() {
        let _guard = TEST_LOCK.lock().unwrap();
        let clock = TestClock::new(Instant::now());
        let key = "log-limit-test-sum-across-threads";
        assert_eq!(admit_cached(key, clock.now()), Some(0));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let clock = clock.clone();
                thread::spawn(move || {
                    for _ in 0..5 {
                        assert_eq!(admit_cached(key, clock.now()), None);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        clock.advance(WINDOW);
        assert_eq!(admit(key, clock.now()).2, Some(10));
    }
}
