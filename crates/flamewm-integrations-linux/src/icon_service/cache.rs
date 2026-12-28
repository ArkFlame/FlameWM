//! Bounded shared result cache and priority admission queue.
//!
//! Split from `icon_service.rs`: storage and admission are the cache
//! responsibility. Re-exported by the service facade so every public
//! `crate::icon_service::*` path stays unchanged. Bodies are moved verbatim.

use super::*;

use std::collections::BTreeMap;

/// Final shared result/raster cache bounds.
pub const RESULT_CACHE_ENTRIES: usize = 2048;
/// Byte budget for decoded RGBA rasters. The old 2 MiB budget held only about
/// eight 256 px icons, so every shell surface re-decoded its toolbar set after
/// each eviction. 16 MiB keeps a full 256 px icon set plus app grids resident
/// while staying bounded; it is shared by every entry of this service.
pub(super) const RESULT_CACHE_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct Queue {
    pub(super) high: VecDeque<Queued>,
    pub(super) low: VecDeque<Queued>,
    /// Low jobs pushed out of a full queue. Each still owes its requesters one
    /// result; workers deliver it (`QueueDisplaced`, or a raster cached since).
    pub(super) displaced: VecDeque<Arc<IconKey>>,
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
                        // The key stays pending until its answer is delivered, so a
                        // later request for it coalesces onto that answer.
                        self.displaced.push_back(replaced.key);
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
///
/// Eviction is least-recently-used: `order` maps a recency stamp to its key and
/// `stamp` maps a key back to its stamp. Hits (`get`) refresh recency, so an icon
/// drawn every frame is never the one evicted to make room for a cold app icon.
#[derive(Default)]
pub(super) struct ResultCache {
    pub(super) entries: HashMap<Arc<IconKey>, Result<Rgba8Raster, IconError>>,
    pub(super) bytes: usize,
    order: BTreeMap<u64, Arc<IconKey>>,
    stamp: HashMap<Arc<IconKey>, u64>,
    clock: u64,
}

impl ResultCache {
    /// Takes the key by value: the recency order keeps it, so no second `Arc` clone is needed.
    fn touch(&mut self, key: Arc<IconKey>) {
        self.clock += 1;
        if let Some(old) = self.stamp.insert(Arc::clone(&key), self.clock) {
            self.order.remove(&old);
        }
        self.order.insert(self.clock, key);
    }

    pub(super) fn insert(&mut self, key: Arc<IconKey>, value: Result<Rgba8Raster, IconError>) {
        self.bytes += result_memory(&value);
        if let Some(replaced) = self.entries.insert(Arc::clone(&key), value) {
            self.bytes -= result_memory(&replaced);
        }
        self.touch(key);
    }

    /// Returns a clone of the cached result and marks it most recently used.
    pub(super) fn get(&mut self, key: &IconKey) -> Option<Result<Rgba8Raster, IconError>> {
        let (shared_key, value) = self.entries.get_key_value(key)?;
        let shared_key = Arc::clone(shared_key);
        let value = value.clone();
        self.touch(shared_key);
        Some(value)
    }

    /// Evicts the least recently used entry. Returns `false` when empty.
    pub(super) fn evict_least_recent(&mut self) -> bool {
        let Some((_, key)) = self.order.pop_first() else {
            return false;
        };
        self.stamp.remove(&key);
        if let Some(removed) = self.entries.remove(&*key) {
            self.bytes -= result_memory(&removed);
        }
        true
    }

    /// Drops every entry that is not a plain theme hit (errors and packaged
    /// fallbacks). Called when a new theme generation is installed, so an icon
    /// that was missing or fell back before the theme change is looked up again
    /// and a newly installed theme icon replaces it.
    pub(super) fn drop_unresolved(&mut self) {
        let stale: Vec<Arc<IconKey>> = self
            .entries
            .iter()
            .filter(|(_, value)| !is_non_fallback(value))
            .map(|(key, _)| Arc::clone(key))
            .collect();
        for key in stale {
            if let Some(removed) = self.entries.remove(&*key) {
                self.bytes -= result_memory(&removed);
            }
            if let Some(stamp) = self.stamp.remove(&key) {
                self.order.remove(&stamp);
            }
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
    use crate::icons::{IconOrigin, RasterError};

    #[test]
    fn high_replaces_queued_low_but_full_high_queue_returns_job() {
        let mut queue = Queue {
            high: VecDeque::new(),
            low: VecDeque::new(),
            displaced: VecDeque::new(),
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
        assert_eq!(
            queue
                .displaced
                .iter()
                .map(|key| (**key).clone())
                .collect::<Vec<_>>(),
            vec![key("first")],
            "the displaced Low job is owed a result"
        );
        assert!(
            queue.pending.contains(&key("first")),
            "the displaced key stays pending until its result is delivered"
        );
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
                source: name.into(),
                width: 1,
                height: 1,
                pixels: vec![0; pixels].into(),
                origin: IconOrigin::PackagedFlame,
                fallback_reason: None,
            }),
            completed_at: Instant::now(),
            theme_epoch: 0,
        };
        // Large rasters: 128 x 256 KiB = 32 MiB offered to a 16 MiB budget.
        for index in 0..128 {
            service.finish(&finish_raster(format!("big-{index}"), 256 * 1024));
        }
        {
            let cache = service.result_cache.lock().expect("cache");
            assert!(cache.bytes <= RESULT_CACHE_BYTES, "byte bound honoured");
            assert!(cache.entries.len() < 128, "byte bound evicted entries");
            assert_eq!(
                cache.entries.len(),
                cache.stamp.len(),
                "recency index in step"
            );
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
    fn hot_entry_survives_cold_churn_because_hits_refresh_recency() {
        let service = IconService::new(1, 8, || FakeResolver(Arc::new(AtomicUsize::new(0))));
        let raster = |name: &str| IconResult {
            key: Arc::new(key(name)),
            result: Ok(Rgba8Raster {
                source: name.into(),
                width: 1,
                height: 1,
                pixels: vec![0; 256 * 1024].into(),
                origin: IconOrigin::PackagedFlame,
                fallback_reason: None,
            }),
            completed_at: Instant::now(),
            theme_epoch: 0,
        };
        service.finish(&raster("hot"));
        for index in 0..128 {
            // Touch the hot icon every frame while cold icons stream through.
            assert!(
                service.cached(&key("hot")).is_some(),
                "hot icon evicted at {index}"
            );
            service.finish(&raster(&format!("cold-{index}")));
        }
        assert!(
            service.cached(&key("hot")).is_some(),
            "hot icon survives churn"
        );
        assert!(
            service.cached(&key("cold-0")).is_none(),
            "oldest cold entry evicted"
        );
        let cache = service.result_cache.lock().expect("cache");
        assert!(cache.bytes <= RESULT_CACHE_BYTES, "byte bound honoured");
    }

    #[test]
    fn oversized_result_is_not_cached_and_byte_bound_stays_absolute() {
        let service = IconService::new(1, 8, || FakeResolver(Arc::new(AtomicUsize::new(0))));
        // One 2048x2048 RGBA raster (16 MiB + header cost) exceeds the result budget.
        let oversized = IconResult {
            key: Arc::new(key("oversized")),
            result: Ok(Rgba8Raster {
                source: "oversized".into(),
                width: 2048,
                height: 2048,
                pixels: vec![0; 2048 * 2048 * 4].into(),
                origin: IconOrigin::PackagedFlame,
                fallback_reason: None,
            }),
            completed_at: Instant::now(),
            theme_epoch: 0,
        };
        service.finish(&oversized);
        assert_eq!(service.result_cache_len(), 0, "oversized result not cached");
        assert_eq!(service.result_cache_bytes(), 0, "byte bound stays absolute");
    }

    #[test]
    fn drop_unresolved_keeps_successes_and_drops_errors_and_fallbacks() {
        let raster = |fallback: Option<RasterError>| Rgba8Raster {
            source: "icon".into(),
            width: 1,
            height: 1,
            pixels: vec![0; 4].into(),
            origin: IconOrigin::PackagedFlame,
            fallback_reason: fallback,
        };
        let mut cache = ResultCache::default();
        cache.insert(Arc::new(key("ok")), Ok(raster(None)));
        cache.insert(
            Arc::new(key("err")),
            Err(IconError::InvalidSize {
                logical: 0,
                physical: 0,
            }),
        );
        cache.insert(
            Arc::new(key("fallback")),
            Ok(raster(Some(RasterError::InvalidSize {
                logical: 1,
                physical: 1,
            }))),
        );
        assert_eq!(cache.bytes, (4 + 96) + 96 + (4 + 96));

        cache.drop_unresolved();

        assert_eq!(cache.entries.len(), 1, "only the plain theme hit survives");
        assert!(cache.entries.contains_key(&key("ok")));
        assert_eq!(cache.bytes, 4 + 96, "byte total follows the survivor");
        assert_eq!(cache.stamp.len(), 1, "recency index in step");
        assert_eq!(cache.order.len(), 1, "LRU order in step");
        // The survivor is still reachable through the LRU path, and nothing stale remains.
        assert!(cache.evict_least_recent());
        assert!(!cache.evict_least_recent(), "no stale LRU slot left");
        assert_eq!(cache.bytes, 0);
        assert_eq!(cache.entries.len(), 0);
    }
}
