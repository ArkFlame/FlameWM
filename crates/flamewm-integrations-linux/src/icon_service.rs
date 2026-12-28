//! Bounded background icon resolution with priority-aware admission.
//!
//! The service owns one shared generation-scoped [`IconLookupIndex`], one
//! shared result cache, exactly [`ICON_RESOLVE_CONCURRENCY`] workers, a
//! priority queue with pending-dedupe, and a wake FD signalled whenever a
//! result completes. Workers perform zero FS rescan: they fork from the
//! base resolver and share the immutable index + theme config with fresh
//! small private caches. No UI/X11 calls happen in workers.
//!
//! Cache/storage and resolver responsibilities live in sibling modules
//! [`cache`] and [`resolver`] (following the `icon_theme.rs` precedent); they
//! are re-exported here so every public path stays unchanged.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};

use crate::background;
use crate::icon_theme::IconLookupIndex;
use crate::icons::{IconError, IconKey, IconResolver, Rgba8Raster};
use crate::tracing;

mod cache;
pub use cache::*;
mod resolver;
pub use resolver::*;

/// Resolution urgency. Every accepted job completes with a result: a Low job
/// pushed out of a full queue completes with `IconError::QueueDisplaced`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconPriority {
    High,
    Low,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconJob {
    pub key: IconKey,
    pub priority: IconPriority,
}

#[derive(Clone, Debug)]
pub struct IconResult {
    pub key: Arc<IconKey>,
    pub result: Result<Rgba8Raster, IconError>,
    /// Worker completion envelope timestamp. `drain_ready`/`take_ready`
    /// record `icon.result.wake_to_apply` from this instant to apply.
    pub completed_at: std::time::Instant,
    /// Theme epoch the result was produced under (loaded before the lookup or
    /// before the resolve). `finish` refuses to cache an unresolved result whose
    /// epoch is older than the current one, so a job that straddled a theme swap
    /// cannot re-cache a stale error or fallback.
    theme_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSubmit {
    Enqueued,
    Coalesced,
    DroppedLow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSubmitError {
    HighQueueFull(IconJob),
    Stopped(IconJob),
}

/// Worker seam for deterministic service tests and alternate resolver setup.
pub trait IconResolve: Send + 'static {
    fn resolve(&mut self, key: &IconKey) -> Result<Rgba8Raster, IconError>;

    /// Adopts a refreshed theme index before the next resolve. Default is a
    /// no-op for resolvers without theme state.
    fn apply_theme(&mut self, _index: Arc<IconLookupIndex>) {}
}

impl IconResolve for IconResolver {
    fn resolve(&mut self, key: &IconKey) -> Result<Rgba8Raster, IconError> {
        self.prepare_key(key)
    }

    fn apply_theme(&mut self, index: Arc<IconLookupIndex>) {
        let generation = index.generation;
        self.set_shared_index(index);
        // Clears this worker's theme caches (generation-scoped entries).
        self.notify_theme_changed(generation);
    }
}

/// Exact worker count: one-time index build shared by all workers.
pub const ICON_RESOLVE_CONCURRENCY: usize = 20;
/// Bounded pending queue depth (HIGH retry ownership on full, LOW may drop).
pub const ICON_QUEUE_CAPACITY: usize = 256;

/// Clamp a requested worker count into 1..=20 (>20 clamps to 20).
#[must_use]
pub fn clamp_worker_count(requested: usize) -> usize {
    requested.clamp(1, ICON_RESOLVE_CONCURRENCY)
}

/// Priority icon service. Results are keyed only by [`IconKey`], never UI slots.
///
/// Owns one shared [`IconLookupIndex`], one shared result/raster cache
/// (workers resolve through the shared index and post results into the
/// shared result map), exactly [`ICON_RESOLVE_CONCURRENCY`] workers, a
/// priority queue with pending-dedupe, and a wake FD signalled on every
/// completed result. Workers perform no UI/X11 calls.
pub struct IconService<R = IconResolver> {
    worker_count: usize,
    queue_capacity: usize,
    shared: Arc<SharedQueue>,
    results: Option<Receiver<IconResult>>,
    workers: Vec<JoinHandle<()>>,
    resolver: std::marker::PhantomData<R>,
    /// One shared result cache (key -> resolved raster) fed by workers.
    result_cache: Arc<Mutex<ResultCache>>,
    /// Wake FD: worker writes one byte per completed result; drained by poller.
    wake_reader: Option<UnixStream>,
    submitted: Arc<AtomicU64>,
    completed: Arc<AtomicU64>,
    coalesced: Arc<AtomicU64>,
    dropped_low: Arc<AtomicU64>,
    /// Off-thread theme watch/rebuild owner (one thread, joined on drop).
    theme_rebuilder: ThemeRebuilder,
}

impl<R: IconResolve> IconService<R> {
    /// Starts `worker_count` resolver workers clamped to 1..=20
    /// (>20 clamps to 20). Queue capacity is clamped to 1..=256 and
    /// excludes active jobs.
    ///
    /// Workers share one generation-scoped index; pass the service index into
    /// each worker factory via [`IconService::shared_index`] when the worker
    /// resolver supports it (see `IconResolver::set_shared_index`).
    pub fn new<F>(worker_count: usize, queue_capacity: usize, factory: F) -> Self
    where
        F: Fn() -> R + Send + Sync + 'static,
    {
        Self::with_index(
            worker_count,
            queue_capacity,
            factory,
            Arc::new(empty_index()),
        )
    }

    /// Starts the service around an existing shared lookup index.
    pub fn with_index<F>(
        worker_count: usize,
        queue_capacity: usize,
        factory: F,
        index: Arc<IconLookupIndex>,
    ) -> Self
    where
        F: Fn() -> R + Send + Sync + 'static,
    {
        let workers_n = clamp_worker_count(worker_count);
        let capacity = queue_capacity.clamp(1, ICON_QUEUE_CAPACITY);
        let shared = Arc::new(SharedQueue {
            queue: Mutex::new(Queue {
                high: VecDeque::new(),
                low: VecDeque::new(),
                displaced: VecDeque::new(),
                pending: HashSet::new(),
                capacity,
                stopped: false,
            }),
            ready: Condvar::new(),
            theme: Mutex::new(Arc::clone(&index)),
            theme_epoch: AtomicU64::new(0),
        });
        let (result_tx, results) = mpsc::sync_channel(capacity);
        let wake_pair: Option<(UnixStream, UnixStream)> = UnixStream::pair().ok();
        let (wake_reader, wake_writer_opt): (Option<UnixStream>, Option<UnixStream>) =
            match wake_pair {
                Some((reader, writer)) => (Some(reader), Some(writer)),
                None => (None, None),
            };
        if let (Some(reader), Some(writer)) = (wake_reader.as_ref(), wake_writer_opt.as_ref()) {
            let _ = reader.set_nonblocking(true);
            let _ = writer.set_nonblocking(true);
        }
        let wake_tx: Option<Arc<Mutex<UnixStream>>> = wake_writer_opt
            .as_ref()
            .and_then(|stream: &UnixStream| stream.try_clone().ok())
            .map(|stream| Arc::new(Mutex::new(stream)));
        let factory = Arc::new(factory);
        let result_cache = Arc::new(Mutex::new(ResultCache::default()));
        let submitted = Arc::new(AtomicU64::new(0));
        let completed = Arc::new(AtomicU64::new(0));
        let coalesced = Arc::new(AtomicU64::new(0));
        let dropped_low = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::new();
        for number in 0..workers_n {
            let shared = Arc::clone(&shared);
            let result_tx = result_tx.clone();
            let wake_tx = wake_tx.clone();
            let cache = Arc::clone(&result_cache);
            let completed = Arc::clone(&completed);
            let factory = Arc::clone(&factory);
            let builder = thread::Builder::new().name(format!("icon-resolver-{number}"));
            if let Some(handle) = spawn_background(builder, move || {
                background::lower_current_thread();
                worker_loop(shared, result_tx, wake_tx, cache, completed, move || {
                    factory()
                });
            }) {
                workers.push(handle);
            }
        }
        Self {
            worker_count: workers_n,
            queue_capacity: capacity,
            shared,
            results: Some(results),
            workers,
            resolver: std::marker::PhantomData,
            result_cache,
            wake_reader,
            submitted,
            completed,
            coalesced,
            dropped_low,
            theme_rebuilder: ThemeRebuilder::with_wake(wake_tx),
        }
    }

    /// Queues a non-blocking theme watch check on the rebuild thread against
    /// the currently installed index. Returns `false` (no-op) when a check is
    /// already in flight or a finished index is still waiting in
    /// [`IconService::poll_theme_rebuild`]. Never performs stat or build I/O
    /// on the calling thread.
    #[allow(clippy::must_use_candidate)]
    pub fn request_theme_rebuild(&self) -> bool {
        self.theme_rebuilder.request(self.shared_index())
    }

    /// Queues an off-thread build of the index for `theme_names` (a resolved theme chain).
    /// Returns `false` while a job is in flight or a finished index is unpolled.
    #[allow(clippy::must_use_candidate)]
    pub fn request_theme_change(&self, theme_names: Vec<String>) -> bool {
        self.theme_rebuilder
            .request_theme(self.shared_index(), theme_names)
    }

    /// Non-blocking: returns the finished replacement index, if the rebuild
    /// thread produced one since the last poll. The caller installs it with
    /// [`IconService::install_theme_index`]. Returns `None` when the theme is
    /// unchanged or the check is still running.
    #[must_use]
    pub fn poll_theme_rebuild(&self) -> Option<Arc<IconLookupIndex>> {
        self.theme_rebuilder.take()
    }

    /// `true` when no theme watch check is queued or running.
    #[must_use]
    pub fn theme_rebuild_idle(&self) -> bool {
        self.theme_rebuilder.is_idle()
    }

    /// The current shared generation-scoped lookup index (Arc clone).
    #[must_use]
    pub fn shared_index(&self) -> Arc<IconLookupIndex> {
        self.shared.theme.lock().map_or_else(
            |poisoned| Arc::clone(&poisoned.into_inner()),
            |slot| Arc::clone(&slot),
        )
    }

    /// Generation of the current shared index; keys built for new requests
    /// should carry this value.
    #[must_use]
    pub fn theme_generation(&self) -> u64 {
        self.shared_index().generation
    }

    /// Installs `next` as the shared index for subsequent requests and returns
    /// its generation. O(1) on the caller: swaps an Arc under a short lock and
    /// bumps the epoch. Workers adopt it (set index + `notify_theme_changed`)
    /// right before their next resolve, so no worker is interrupted mid-job
    /// and no caller thread waits on a worker.
    pub fn install_theme_index(&self, next: Arc<IconLookupIndex>) -> u64 {
        let mut installed = false;
        let generation;
        {
            let mut slot = self
                .shared
                .theme
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A rebuild is based on a snapshot captured when it was queued.
            // Do not let a late result from that snapshot roll the service
            // back after a newer generation has already been installed.
            if next.generation > slot.generation {
                *slot = next;
                installed = true;
            }
            generation = slot.generation;
        }
        if installed {
            // Bump the epoch before purging: `finish` checks the epoch while
            // holding the cache lock, so a result that lands after the purge
            // sees the new epoch and is refused, and one that lands before the
            // purge is removed by it.
            self.shared.theme_epoch.fetch_add(1, Ordering::Release);
            // Negative and fallback results were decided against the old theme
            // tree; forget them so a newly installed icon is resolved again.
            self.result_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drop_unresolved();
        }
        generation
    }

    /// Live worker count (clamped 1..=20 at construction).
    #[must_use]
    pub fn worker_count(&self) -> usize {
        self.worker_count
    }

    /// Live queue capacity (clamped 1..=256 at construction).
    #[must_use]
    pub fn queue_capacity(&self) -> usize {
        self.queue_capacity
    }

    /// Live shared result cache length (bounded by [`RESULT_CACHE_ENTRIES`]).
    #[must_use]
    pub fn result_cache_len(&self) -> usize {
        self.result_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .len()
    }

    /// Live shared result cache byte total (bounded by `RESULT_CACHE_BYTES`).
    #[must_use]
    pub fn result_cache_bytes(&self) -> usize {
        self.result_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .bytes
    }

    /// Raw FD readable whenever a result completes (edge: drain `wake_drain`).
    #[must_use]
    pub fn wake_fd(&self) -> Option<RawFd> {
        self.wake_reader.as_ref().map(AsRawFd::as_raw_fd)
    }

    /// Non-blocking drain of pending wake bytes (call after `wake_fd` readable).
    pub fn wake_drain(&mut self) {
        if let Some(reader) = &mut self.wake_reader {
            let mut buf = [0_u8; 64];
            while reader.read(&mut buf).is_ok_and(|n| n > 0) {}
        }
    }

    /// Cached result for `key` from the single shared result cache.
    #[must_use]
    pub fn cached(&self, key: &IconKey) -> Option<Result<Rgba8Raster, IconError>> {
        // Takes the same lock as `finish`; a hit refreshes LRU recency.
        self.result_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
    }
}

impl<R: IconResolve> IconService<R> {
    /// Emits a 5000ms-cooldown service summary from existing counters.
    fn emit_service_summary(&self, context: &str) {
        let (submitted, completed, coalesced, dropped_low) = self.counters();
        let queue_len = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        flamewm_debug::emit(
            flamewm_debug::ICON_SERVICE_SUMMARY,
            flamewm_debug::ICON_SERVICE_SUMMARY_COOLDOWN,
            || {
                format!(
                    "{context} submitted={submitted} completed={completed} coalesced={coalesced} dropped_low={dropped_low} queue_len={queue_len}"
                )
            },
        );
    }

    /// `(submitted, completed, coalesced, dropped_low)` service counters.
    #[must_use]
    pub fn counters(&self) -> (u64, u64, u64, u64) {
        (
            self.submitted.load(Ordering::Relaxed),
            self.completed.load(Ordering::Relaxed),
            self.coalesced.load(Ordering::Relaxed),
            self.dropped_low.load(Ordering::Relaxed),
        )
    }

    /// Attempts non-blocking submission. A full high-priority queue returns
    /// ownership to caller; it is never silently dropped. A High job that
    /// displaces a queued Low job does not lose the Low job either: its
    /// requesters receive `Err(IconError::QueueDisplaced)` as a normal result.
    pub fn submit(&self, job: IconJob) -> Result<IconSubmit, IconSubmitError> {
        let submitted = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .submit(job);
        match &submitted {
            Ok(IconSubmit::Enqueued) => {
                note_icon_request();
                self.submitted.fetch_add(1, Ordering::Relaxed);
                self.shared.ready.notify_one();
            }
            Ok(IconSubmit::Coalesced) => {
                self.coalesced.fetch_add(1, Ordering::Relaxed);
            }
            Ok(IconSubmit::DroppedLow) => {
                self.dropped_low.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {}
        }
        submitted
    }

    /// Drains completed jobs and releases their dedupe keys for future work.
    /// `&mut self` because the result receiver is consumed through the
    /// service's own forward path; callers hold the service behind `Arc`
    /// and forward from a single owned task.
    pub fn drain_ready(&mut self) -> Vec<IconResult> {
        let mut ready = Vec::new();
        let Some(results) = &self.results else {
            return ready;
        };
        while let Ok(result) = results.try_recv() {
            // Wake-to-apply: worker completion envelope -> applied here.
            let wake_to_apply = result.completed_at.elapsed();
            flamewm_profiler::record_elapsed("icon.result.wake_to_apply", wake_to_apply);
            observe_icon_raster(is_non_fallback(&result.result));
            self.finish(&result);
            emit_apply(&result, wake_to_apply);
            ready.push(result);
        }
        self.emit_service_summary("drain");
        ready
    }

    /// Takes one completed icon job, releasing its dedupe key.
    pub fn take_ready(&mut self) -> Option<IconResult> {
        let result = self.results.as_ref()?.recv().ok()?;
        let wake_to_apply = result.completed_at.elapsed();
        flamewm_profiler::record_elapsed("icon.result.wake_to_apply", wake_to_apply);
        observe_icon_raster(is_non_fallback(&result.result));
        self.finish(&result);
        emit_apply(&result, wake_to_apply);
        self.emit_service_summary("take");
        Some(result)
    }

    fn finish(&self, result: &IconResult) {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .remove(&result.key);
        // A displaced job never ran: its answer releases requesters but is not
        // a resolution, so it is never cached (a later request runs for real).
        if matches!(result.result, Err(IconError::QueueDisplaced)) {
            return;
        }
        let mut cache = self
            .result_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // An unresolved result from before the current theme epoch was
        // decided against a replaced theme tree: hand it back, don't cache it.
        if !is_non_fallback(&result.result)
            && result.theme_epoch < self.shared.theme_epoch.load(Ordering::Acquire)
        {
            return;
        }
        // Final shared result cache: bounded by entries and bytes.
        let cost = result_memory(&result.result);
        // A single decoded result larger than the whole budget is handed
        // back to the caller but never retained, so the bound is absolute.
        if cost > RESULT_CACHE_BYTES {
            return;
        }
        // Least recently used first (see `ResultCache`), not HashMap order.
        while (cache.entries.len() >= RESULT_CACHE_ENTRIES
            || cache.bytes + cost > RESULT_CACHE_BYTES)
            && cache.evict_least_recent()
        {}
        cache.insert(result.key.clone(), result.result.clone());
    }
}

impl<R> Drop for IconService<R> {
    fn drop(&mut self) {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = true;
        self.shared.ready.notify_all();
        // Wake blocked result sends before waiting for worker termination.
        self.results.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// Process-wide origin for the first-icon milestone: the first icon request.
static FIRST_ICON_REQUEST: OnceLock<std::time::Instant> = OnceLock::new();
/// Set once per process when the first non-fallback raster is observed.
static FIRST_NON_FALLBACK_RECORDED: AtomicBool = AtomicBool::new(false);

/// Profiler label for the one-shot time-to-first-non-fallback-icon milestone.
pub const FIRST_RASTER_LABEL: &str = "icon.first_raster";

/// Marks the first icon request of this process (first call wins).
pub fn note_icon_request() {
    let _ = FIRST_ICON_REQUEST.get_or_init(std::time::Instant::now);
}

/// Pure once-only milestone: returns the elapsed time from `origin` to `now`
/// on the first call with `non_fallback == true`, and `None` afterwards.
pub fn first_non_fallback_elapsed(
    origin: std::time::Instant,
    now: std::time::Instant,
    non_fallback: bool,
    recorded: &AtomicBool,
) -> Option<std::time::Duration> {
    if !non_fallback {
        return None;
    }
    recorded
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()?;
    Some(now.saturating_duration_since(origin))
}

/// Records the one-per-process first-non-fallback-icon event through the
/// profiler. Shared by the service and the shell icon loader.
pub fn observe_icon_raster(non_fallback: bool) {
    let Some(origin) = FIRST_ICON_REQUEST.get() else {
        return;
    };
    if let Some(elapsed) = first_non_fallback_elapsed(
        *origin,
        std::time::Instant::now(),
        non_fallback,
        &FIRST_NON_FALLBACK_RECORDED,
    ) {
        flamewm_profiler::record_elapsed(FIRST_RASTER_LABEL, elapsed);
    }
}

/// Per-icon apply summary at 5000ms cooldown from the finished result.
fn emit_apply(result: &IconResult, wake_to_apply: std::time::Duration) {
    let ok = result.result.is_ok();
    let fallback = result
        .result
        .as_ref()
        .ok()
        .and_then(|raster| raster.fallback_reason.as_ref());
    if let Some(reason) = fallback {
        flamewm_debug::emit(
            flamewm_debug::ICON_FALLBACK,
            flamewm_debug::ICON_FALLBACK_COOLDOWN,
            || format!("apply key={:?} reason={reason}", result.key),
        );
    }
    flamewm_debug::emit(
        flamewm_debug::ICON_APPLY_SUMMARY,
        flamewm_debug::ICON_APPLY_SUMMARY_COOLDOWN,
        || {
            format!(
                "key={:?} ok={ok} wake_to_apply_ms={:.3}",
                result.key,
                wake_to_apply.as_secs_f64() * 1000.0
            )
        },
    );
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::icons::{IconLookupPurpose, IconRequest, IconSize};

    pub(crate) struct FakeResolver(pub(crate) Arc<AtomicUsize>);

    impl IconResolve for FakeResolver {
        fn resolve(&mut self, _: &IconKey) -> Result<Rgba8Raster, IconError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(IconError::InvalidSize {
                logical: 0,
                physical: 0,
            })
        }
    }

    pub(crate) fn fake_service(workers: usize) -> (IconService<FakeResolver>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let service = IconService::new(workers, 8, {
            let calls = Arc::clone(&calls);
            move || FakeResolver(Arc::clone(&calls))
        });
        (service, calls)
    }

    pub(crate) fn key(name: &str) -> IconKey {
        IconKey::new(
            IconLookupPurpose::Application,
            IconRequest::name(name),
            IconSize::new(16, 16),
            1,
            1,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icon_service::test_support::*;
    use crate::icons::{IconLookupPurpose, IconRequest, IconSize};

    #[test]
    fn core_spawns_exactly_twenty_workers_with_index_built_once() {
        use crate::icon_theme::INDEX_BUILD_COUNT;
        use std::sync::atomic::Ordering;
        // One-build proof: hermetic empty data dirs keep the build cheap
        // (no live Breeze/hicolor tree walk). `INDEX_BUILD_COUNT` is
        // process-global and shared with parallel lib tests, so exact
        // absolute counts are racy; the race-free invariant is `Arc::ptr_eq`
        // (workers literally share the one built allocation, zero rebuilds
        // by construction: `from_shared_index`/`fork_worker` never call
        // `IconLookupIndex::build`). Single pass: no retry loop over full
        // index builds (that loop was the workspace-run CPU hog).
        let before = INDEX_BUILD_COUNT.load(Ordering::SeqCst);
        let base = IconResolver::new(
            std::path::PathBuf::from("/tmp"),
            vec!["hicolor".to_owned()],
            Vec::new(),
            9001,
        );
        assert!(
            INDEX_BUILD_COUNT.load(Ordering::SeqCst) - before >= 1,
            "base performs the one IconLookupIndex::build for its generation"
        );
        let shared = base.shared_index().clone();
        let workers: Vec<IconResolver> = (0..20)
            .map(|_| {
                IconResolver::from_shared_index(
                    std::path::PathBuf::from("/tmp"),
                    vec!["hicolor".to_owned()],
                    Vec::new(),
                    9001,
                    Arc::clone(&shared),
                )
            })
            .collect();
        assert_eq!(workers.len(), 20, "exactly 20 forked workers");
        for worker in &workers {
            assert!(
                Arc::ptr_eq(worker.shared_index(), &shared),
                "fork shares the one built index with zero rebuilds"
            );
        }
        let base41 = Arc::new(base);
        let shared_index = Arc::clone(base41.shared_index());
        let mut service = IconService::with_index(
            20,
            256,
            move || base41.fork_worker(),
            Arc::clone(&shared_index),
        );
        assert!(
            Arc::ptr_eq(&service.shared_index(), &shared_index),
            "service shares the one built index with zero rebuilds"
        );
        assert_eq!(service.worker_count(), 20);
        assert_eq!(service.queue_capacity(), 256);
        // clamp: >20 clamps to 20, 0 clamps to 1; queue clamps to 256.
        assert_eq!(crate::icon_service::clamp_worker_count(99), 20);
        assert_eq!(crate::icon_service::clamp_worker_count(0), 1);
        assert_eq!(crate::icon_service::ICON_RESOLVE_CONCURRENCY, 20);
        assert_eq!(crate::icon_service::ICON_QUEUE_CAPACITY, 256);
        // 20 unique HIGH requests complete; duplicate coalesces in pending.
        for index in 0..20 {
            let job = IconJob {
                key: key(&format!("core-{index}")),
                priority: IconPriority::High,
            };
            assert_eq!(service.submit(job), Ok(IconSubmit::Enqueued));
        }
        assert_eq!(
            service.submit(IconJob {
                key: key("core-0"),
                priority: IconPriority::High,
            }),
            Ok(IconSubmit::Coalesced)
        );
        let mut got = 0;
        for _ in 0..20 {
            if service.take_ready().is_some() {
                got += 1;
            }
        }
        assert_eq!(got, 20, "20 unique requests complete");
        // Cache bounds: repeated misses never exceed final shared bounds.
        assert!(service.result_cache_len() <= crate::icon_service::RESULT_CACHE_ENTRIES);
        // Workers only call `IconResolve::resolve` -> `prepare_key`
        // (FS + decode); assert the worker fn has no UI/X11 surface calls.
        let worker = include_str!("icon_service/resolver.rs");
        assert!(!worker.contains("x11"), "no X11 in workers");
        assert!(!worker.contains("X11"), "no X11 in workers");
        assert!(!worker.contains("UiDocument"), "no UI in workers");
    }

    #[test]
    fn duplicate_key_resolves_once_and_result_has_no_target() {
        let (mut service, calls) = fake_service(2);
        let job = IconJob {
            key: key("same"),
            priority: IconPriority::High,
        };
        assert_eq!(service.submit(job.clone()), Ok(IconSubmit::Enqueued));
        assert_eq!(service.submit(job), Ok(IconSubmit::Coalesced));
        let result = service.take_ready().expect("one completed result");
        assert_eq!(*result.key, key("same"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn installed_theme_index_bumps_generation_and_old_generation_keys_miss() {
        let (mut service, _calls) = fake_service(1);
        assert_eq!(service.theme_generation(), 0);
        let next = Arc::new(IconLookupIndex::new(
            Vec::new(),
            vec!["hicolor".to_owned()],
            HashMap::new(),
            HashMap::new(),
            1,
        ));
        assert_eq!(service.install_theme_index(next), 1);
        assert_eq!(service.theme_generation(), 1);
        assert_eq!(service.shared_index().generation, 1);

        let old_key = IconKey::new(
            IconLookupPurpose::Application,
            IconRequest::name("app"),
            IconSize::new(16, 16),
            0,
            0,
        );
        let new_key = IconKey::new(
            IconLookupPurpose::Application,
            IconRequest::name("app"),
            IconSize::new(16, 16),
            service.theme_generation(),
            0,
        );
        assert_ne!(old_key, new_key, "generation is part of key identity");

        // A result completed under the old generation is cached under the old
        // key only; the new generation key misses it and must re-resolve.
        assert_eq!(
            service.submit(IconJob {
                key: old_key.clone(),
                priority: IconPriority::High,
            }),
            Ok(IconSubmit::Enqueued)
        );
        service.take_ready().expect("old-generation job completes");
        assert!(service.cached(&old_key).is_some());
        assert!(service.cached(&new_key).is_none());
    }

    #[test]
    fn late_theme_rebuild_result_cannot_replace_newer_installed_generation() {
        let (service, _calls) = fake_service(1);
        let index = |generation| {
            Arc::new(IconLookupIndex::new(
                Vec::new(),
                vec!["hicolor".to_owned()],
                HashMap::new(),
                HashMap::new(),
                generation,
            ))
        };

        assert_eq!(service.install_theme_index(index(8)), 8);
        // This models an asynchronous rebuild result based on a prior
        // generation arriving after a distinct newer refresh was installed.
        assert_eq!(service.install_theme_index(index(7)), 8);
        assert_eq!(service.theme_generation(), 8);
        assert_eq!(service.shared_index().generation, 8);
    }

    #[test]
    fn first_non_fallback_elapsed_fires_once_and_skips_fallbacks() {
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let origin = Instant::now();
        let recorded = AtomicBool::new(false);
        let fallback_at = origin + Duration::from_millis(5);
        assert_eq!(
            first_non_fallback_elapsed(origin, fallback_at, false, &recorded),
            None
        );
        let first_at = origin + Duration::from_millis(12);
        assert_eq!(
            first_non_fallback_elapsed(origin, first_at, true, &recorded),
            Some(Duration::from_millis(12))
        );
        let second_at = origin + Duration::from_millis(40);
        assert_eq!(
            first_non_fallback_elapsed(origin, second_at, true, &recorded),
            None
        );
    }

    #[test]
    fn poisoned_queue_lock_keeps_submit_and_worker_alive() {
        let (service, _calls) = fake_service(1);
        let shared = Arc::clone(&service.shared);
        let poisoner = thread::spawn(move || {
            let _guard = shared.queue.lock().expect("fresh queue lock");
            panic!("poison the icon queue");
        });
        assert!(poisoner.join().is_err());
        assert!(service.shared.queue.is_poisoned());
        assert_eq!(
            service.submit(IconJob {
                key: key("poisoned-queue"),
                priority: IconPriority::High,
            }),
            Ok(IconSubmit::Enqueued)
        );
    }

    #[test]
    fn poisoned_result_cache_lock_keeps_reads_and_finish_working() {
        let (mut service, _calls) = fake_service(1);
        let cache = Arc::clone(&service.result_cache);
        let poisoner = thread::spawn(move || {
            let _guard = cache.lock().expect("fresh result cache lock");
            panic!("poison the icon result cache");
        });
        assert!(poisoner.join().is_err());
        assert!(service.result_cache.is_poisoned());
        assert_eq!(service.result_cache_bytes(), 0);
        assert_eq!(
            service.submit(IconJob {
                key: key("poisoned-cache"),
                priority: IconPriority::High,
            }),
            Ok(IconSubmit::Enqueued)
        );
        service.take_ready().expect("job completes after poison");
        assert!(service.cached(&key("poisoned-cache")).is_some());
    }

    /// Parks the `busy` job inside `resolve` until released, so the test can shape the queue.
    struct GatedResolver {
        started: Arc<Mutex<mpsc::Sender<()>>>,
        gate: Arc<Mutex<Receiver<()>>>,
    }

    impl IconResolve for GatedResolver {
        fn resolve(&mut self, key: &IconKey) -> Result<Rgba8Raster, IconError> {
            if key.request == IconRequest::name("busy") {
                let _ = self.started.lock().expect("started lock").send(());
                let _ = self.gate.lock().expect("gate lock").recv();
            }
            Err(IconError::InvalidSize {
                logical: 0,
                physical: 0,
            })
        }
    }

    #[test]
    fn displaced_low_job_answers_and_a_coalesced_high_receives_that_answer() {
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let started = Arc::new(Mutex::new(started_tx));
        let gate = Arc::new(Mutex::new(gate_rx));
        // Capacity 1: the High job arriving while the Low job waits displaces it.
        let mut service = IconService::new(1, 1, move || GatedResolver {
            started: Arc::clone(&started),
            gate: Arc::clone(&gate),
        });
        let job = |name: &str, priority| IconJob {
            key: key(name),
            priority,
        };
        assert_eq!(
            service.submit(job("busy", IconPriority::High)),
            Ok(IconSubmit::Enqueued)
        );
        started_rx.recv().expect("the worker took the busy job");
        assert_eq!(
            service.submit(job("low", IconPriority::Low)),
            Ok(IconSubmit::Enqueued)
        );
        assert_eq!(
            service.submit(job("high", IconPriority::High)),
            Ok(IconSubmit::Enqueued),
            "the High job displaces the queued Low job"
        );
        assert_eq!(
            service.submit(job("low", IconPriority::High)),
            Ok(IconSubmit::Coalesced),
            "a request for the displaced key coalesces onto its pending answer"
        );
        gate_tx.send(()).expect("release the busy job");

        // Every accepted job answers exactly once: busy, the displaced Low, and High.
        let mut displaced_answers = 0;
        for _ in 0..3 {
            let done = service.take_ready().expect("every accepted job answers");
            if *done.key == key("low") {
                assert!(matches!(done.result, Err(IconError::QueueDisplaced)));
                displaced_answers += 1;
            }
        }
        assert_eq!(displaced_answers, 1);
        assert!(
            service.cached(&key("low")).is_none(),
            "a displaced answer is never cached"
        );
        assert_eq!(
            service.submit(job("low", IconPriority::Low)),
            Ok(IconSubmit::Enqueued),
            "the answered key is no longer pending"
        );
        assert!(service.take_ready().is_some());
    }
}
