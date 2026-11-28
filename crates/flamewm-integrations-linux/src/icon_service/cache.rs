//! Bounded shared result cache and priority admission queue.
//!
//! Split from `icon_service.rs`: storage and admission are the cache
//! responsibility. Re-exported by the service facade so every public
//! `crate::icon_service::*` path stays unchanged. Bodies are moved verbatim.

use super::*;

/// Final shared result/raster cache bounds.
pub const RESULT_CACHE_ENTRIES: usize = 2048;
pub(super) const RESULT_CACHE_BYTES: usize = 512 * 1024 * 4;

pub(super) struct Queue {
    pub(super) high: VecDeque<Queued>,
    pub(super) low: VecDeque<Queued>,
    pub(super) pending: HashSet<Arc<IconKey>>,
    pub(super) capacity: usize,
    pub(super) stopped: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Queued {
    pub(super) key: Arc<IconKey>,
    pub(super) submitted_at: std::time::Instant,
}

impl Queue {
    pub(super) fn len(&self) -> usize {
        self.high.len() + self.low.len()
    }

    pub(super) fn submit(&mut self, job: IconJob) -> Result<IconSubmit, IconSubmitError> {
        if self.stopped {
            return Err(IconSubmitError::Stopped(job));
        }
        if self.pending.contains(&job.key) {
            return Ok(IconSubmit::Coalesced);
        }
        if self.len() == self.capacity {
            match job.priority {
                IconPriority::High => {
                    if let Some(replaced) = self.low.pop_front() {
                        self.pending.remove(&replaced.key);
                    } else {
                        return Err(IconSubmitError::HighQueueFull(job));
                    }
                }
                IconPriority::Low => return Ok(IconSubmit::DroppedLow),
            }
        }
        let priority = job.priority;
        let key = Arc::new(job.key);
        self.pending.insert(Arc::clone(&key));
        let queued = Queued {
            key,
            submitted_at: std::time::Instant::now(),
        };
        match priority {
            IconPriority::High => self.high.push_back(queued),
            IconPriority::Low => self.low.push_back(queued),
        }
        Ok(IconSubmit::Enqueued)
    }
}

pub(super) struct SharedQueue {
    pub(super) queue: Mutex<Queue>,
    pub(super) ready: Condvar,
    /// Current shared lookup index. Held only for an Arc clone/swap.
    pub(super) theme: Mutex<Arc<IconLookupIndex>>,
    /// Bumped after every `theme` swap. Workers compare it to their applied
    /// epoch before each resolve and adopt the new index when it differs.
    pub(super) theme_epoch: AtomicU64,
}

/// Shared result cache map plus the running sum of its [`result_memory`] costs,
/// kept in step on every insert and remove so eviction never rescans the map.
#[derive(Default)]
pub(super) struct ResultCache {
    pub(super) entries: HashMap<Arc<IconKey>, Result<Rgba8Raster, IconError>>,
    pub(super) bytes: usize,
}

impl ResultCache {
    pub(super) fn insert(&mut self, key: Arc<IconKey>, value: Result<Rgba8Raster, IconError>) {
        self.bytes += result_memory(&value);
        if let Some(replaced) = self.entries.insert(key, value) {
            self.bytes -= result_memory(&replaced);
        }
    }

    pub(super) fn remove(&mut self, key: &IconKey) {
        if let Some(removed) = self.entries.remove(key) {
            self.bytes -= result_memory(&removed);
        }
    }
}

pub(super) fn is_non_fallback(result: &Result<Rgba8Raster, IconError>) -> bool {
    result
        .as_ref()
        .is_ok_and(|raster| raster.fallback_reason.is_none())
}

pub(super) fn result_memory(result: &Result<Rgba8Raster, IconError>) -> usize {
    match result {
        Ok(raster) => raster.pixels.len() + 96,
        Err(_) => 96,
    }
}

/// Empty generation-0 index used when no theme state is provided yet.
pub(super) fn empty_index() -> IconLookupIndex {
    IconLookupIndex::new(
        Vec::new(),
        vec!["hicolor".to_owned()],
        HashMap::new(),
        HashMap::new(),
        0,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;
    use crate::icon_service::test_support::*;
    use crate::icons::IconOrigin;

    #[test]
    fn high_replaces_queued_low_but_full_high_queue_returns_job() {
        let mut queue = Queue {
            high: VecDeque::new(),
            low: VecDeque::new(),
            pending: HashSet::new(),
            capacity: 1,
            stopped: false,
        };
        assert_eq!(
            queue.submit(IconJob {
                key: key("first"),
                priority: IconPriority::Low
            }),
            Ok(IconSubmit::Enqueued)
        );
        let high = IconJob {
            key: key("high"),
            priority: IconPriority::High,
        };
        assert_eq!(queue.submit(high), Ok(IconSubmit::Enqueued));
        let required = IconJob {
            key: key("required"),
            priority: IconPriority::High,
        };
        assert_eq!(
            queue.submit(required.clone()),
            Err(IconSubmitError::HighQueueFull(required))
        );
        assert_eq!(
            queue.submit(IconJob {
                key: key("low"),
                priority: IconPriority::Low
            }),
            Ok(IconSubmit::DroppedLow)
        );
    }

    #[test]
    fn result_cache_eviction_honours_byte_and_entry_limits() {
        let service = IconService::new(1, 8, || FakeResolver(Arc::new(AtomicUsize::new(0))));
        let finish_raster = |name: String, pixels: usize| IconResult {
            key: Arc::new(key(&name)),
            result: Ok(Rgba8Raster {
                source: name,
                width: 1,
                height: 1,
                pixels: vec![0; pixels],
                origin: IconOrigin::PackagedFlame,
                fallback_reason: None,
            }),
            completed_at: Instant::now(),
        };
        // Large rasters: the byte bound binds before the entry bound.
        for index in 0..16 {
            service.finish(&finish_raster(format!("big-{index}"), 256 * 1024));
        }
        {
            let cache = service.result_cache.lock().expect("cache");
            assert!(cache.bytes <= RESULT_CACHE_BYTES, "byte bound honoured");
            assert!(cache.entries.len() < 16, "byte bound evicted entries");
            let recomputed: usize = cache.entries.values().map(result_memory).sum();
            assert_eq!(cache.bytes, recomputed, "running total matches map");
        }
        // Tiny rasters on a fresh service: the entry bound binds exactly.
        let small = IconService::new(1, 8, || FakeResolver(Arc::new(AtomicUsize::new(0))));
        for index in 0..(RESULT_CACHE_ENTRIES + 10) {
            small.finish(&finish_raster(format!("small-{index}"), 0));
        }
        assert_eq!(small.result_cache_len(), RESULT_CACHE_ENTRIES);
        let cache = small.result_cache.lock().expect("cache");
        let recomputed: usize = cache.entries.values().map(result_memory).sum();
        assert_eq!(cache.bytes, recomputed, "running total matches map");
    }

    #[test]
    fn oversized_result_is_not_cached_and_byte_bound_stays_absolute() {
        let service = IconService::new(1, 8, || FakeResolver(Arc::new(AtomicUsize::new(0))));
        // One 1024x1024 RGBA raster (4 MiB) exceeds the 2 MiB result budget.
        let oversized = IconResult {
            key: Arc::new(key("oversized")),
            result: Ok(Rgba8Raster {
                source: "oversized".into(),
                width: 1024,
                height: 1024,
                pixels: vec![0; 1024 * 1024 * 4],
                origin: IconOrigin::PackagedFlame,
                fallback_reason: None,
            }),
            completed_at: Instant::now(),
        };
        service.finish(&oversized);
        assert_eq!(service.result_cache_len(), 0, "oversized result not cached");
        assert_eq!(service.result_cache_bytes(), 0, "byte bound stays absolute");
    }
}
