//! Short-TTL listing cache. Keys are canonical URL strings. Mutations invalidate the target
//! and its parent so the UI never shows a stale directory after its own write.

use crate::entry::Entry;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 256;
/// Listings larger than this are served live and never retained, so 256 cached directories
/// cannot pin an unbounded amount of memory.
const MAX_CACHED_ENTRIES: usize = 10_000;
/// Cap on retained entry-string bytes (`name` plus `link_target`) across every cached
/// listing. Entry counts alone do not bound memory: names come from remote `ls` output
/// and the streaming list path imposes no per-field length limit, so a hostile server
/// could otherwise pin `MAX_ENTRIES * MAX_CACHED_ENTRIES` oversized strings. A single
/// listing over this cap is served live and never retained, like [`MAX_CACHED_ENTRIES`].
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;

/// Retained string bytes of one listing, saturating on overflow.
fn listing_bytes(pages: &[Arc<[Entry]>]) -> usize {
    pages.iter().flat_map(|p| p.iter()).fold(0usize, |acc, e| {
        acc.saturating_add(e.name.len())
            .saturating_add(e.link_target.as_ref().map_or(0, String::len))
    })
}

/// Streamed listing pages shared with the cache and replayed to the UI.
type ListingPages = Arc<Vec<Arc<[Entry]>>>;
/// Cached value: `(stored-at, listing pages, listing string bytes)`.
type CacheEntry = (Instant, ListingPages, usize);

/// Canonical spelling of a listing key. Trailing slashes are dropped from the path, so
/// `sftp://h/srv/` and `sftp://h/srv` share one entry and an invalidation of either spelling
/// reaches both. The root `/` and the empty home path keep distinct keys: only a path longer
/// than one slash is trimmed, and a trimmed `//` becomes `/`, never the home spelling.
fn canonical_key(key: &str) -> &str {
    let authority_start = key.find("://").map_or(0, |i| i + 3);
    let Some(offset) = key[authority_start..].find('/') else {
        return key;
    };
    let path_start = authority_start + offset;
    let trimmed = key[path_start..].trim_end_matches('/');
    if trimmed.is_empty() {
        &key[..=path_start]
    } else {
        &key[..path_start + trimmed.len()]
    }
}

pub struct ListCache {
    ttl: Duration,
    /// Pages are the exact `Arc<[Entry]>` chunks streamed to the UI, so replay clones only
    /// `Arc`s. The byte count keeps [`Self::cached_bytes`] exact without rescanning listings
    /// on eviction; the entry total is the sum of page lengths.
    map: HashMap<String, CacheEntry>,
    /// Sum of the byte counts in `map`; never exceeds [`MAX_CACHED_BYTES`].
    cached_bytes: usize,
    /// Bumped on every invalidation. A listing captured under an older generation is stale.
    generation: u64,
}

impl ListCache {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            map: HashMap::new(),
            cached_bytes: 0,
            generation: 0,
        }
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Removes `key` if present, keeping [`Self::cached_bytes`] exact.
    fn remove(&mut self, key: &str) -> Option<CacheEntry> {
        let removed = self.map.remove(key)?;
        self.cached_bytes = self.cached_bytes.saturating_sub(removed.2);
        Some(removed)
    }

    pub fn get(&mut self, key: &str) -> Option<ListingPages> {
        let key = canonical_key(key);
        let (at, v, _) = self.map.get(key)?;
        if at.elapsed() > self.ttl {
            self.remove(key);
            return None;
        }
        Some(Arc::clone(v))
    }

    /// [`Self::get`] paired with the generation it was read at. Callers that replay the
    /// returned pages must keep the cache lock until the last page is sent: otherwise an
    /// [`Self::invalidate`] landing between the lookup and the replay would still replay
    /// the previous generation's pages. The two values are read under the same lock.
    pub fn get_for_replay(&mut self, key: &str) -> (Option<ListingPages>, u64) {
        (self.get(key), self.generation)
    }

    /// Test-support only: store a flat listing captured at `generation` as a single
    /// page, moving (not cloning) its `Entry`s into that page. Retained solely so the
    /// inline tests in this module compile unedited; it has no production callers.
    /// Production code must use [`Self::put_pages`] with the `Arc` pages already
    /// streamed to the UI.
    pub fn put(&mut self, key: String, entries: Vec<Entry>, generation: u64) {
        let pages = if entries.is_empty() {
            Vec::new()
        } else {
            vec![Arc::from(entries)]
        };
        self.put_pages(key, pages, generation);
    }

    /// Store streamed listing pages captured at `generation`; dropped if any
    /// invalidation happened since. Takes ownership of the page `Arc`s already sent
    /// to the UI, so caching costs zero `Entry` clones.
    pub fn put_pages(&mut self, key: String, pages: Vec<Arc<[Entry]>>, generation: u64) {
        let key = if canonical_key(&key).len() == key.len() {
            key
        } else {
            canonical_key(&key).to_owned()
        };
        let bytes = listing_bytes(&pages);
        let total: usize = pages.iter().map(|p| p.len()).sum();
        if generation != self.generation || total > MAX_CACHED_ENTRIES || bytes > MAX_CACHED_BYTES {
            return;
        }
        // Replacing a key frees its old bytes first, so it never triggers eviction.
        self.remove(&key);
        if self.map.len() >= MAX_ENTRIES || self.cached_bytes + bytes > MAX_CACHED_BYTES {
            // Reclaim expired listings before evicting any warm entry.
            let ttl = self.ttl;
            let expired: Vec<String> = self
                .map
                .iter()
                .filter(|(_, (at, _, _))| at.elapsed() > ttl)
                .map(|(k, _)| k.clone())
                .collect();
            for k in &expired {
                self.remove(k);
            }
        }
        while self.map.len() >= MAX_ENTRIES || self.cached_bytes + bytes > MAX_CACHED_BYTES {
            // Evict only the oldest listing instead of dropping every warm entry.
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, (at, _, _))| *at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.map
            .insert(key, (Instant::now(), Arc::new(pages), bytes));
    }

    pub fn invalidate(&mut self, key: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.remove(canonical_key(key));
    }

    /// Drops the listing at `key` and every cached listing beneath it. Keys are canonical URL
    /// strings, so a descendant of `…/dir` starts with `…/dir/`. Used after a rename or a recursive
    /// remove, which change whole subtrees at once.
    pub fn invalidate_tree(&mut self, key: &str) {
        self.generation = self.generation.wrapping_add(1);
        let key = canonical_key(key);
        let prefix = if key.ends_with('/') {
            key.to_owned()
        } else {
            format!("{key}/")
        };
        let doomed: Vec<String> = self
            .map
            .keys()
            .filter(|k| k.as_str() == key || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in &doomed {
            self.remove(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_and_invalidates() {
        let mut c = ListCache::new(Duration::from_millis(50));
        c.put("sftp://h:22/a".into(), Vec::new(), c.generation());
        assert!(c.get("sftp://h:22/a").is_some());
        c.invalidate("sftp://h:22/a");
        assert!(c.get("sftp://h:22/a").is_none());
        c.put("k".into(), Vec::new(), c.generation());
        std::thread::sleep(Duration::from_millis(70));
        assert!(c.get("k").is_none());
    }

    #[test]
    fn stale_generation_put_is_dropped() {
        let mut c = ListCache::new(Duration::from_secs(60));
        let started = c.generation();
        c.invalidate("other");
        c.put("k".into(), Vec::new(), started);
        assert!(
            c.get("k").is_none(),
            "listing started before invalidation must not cache"
        );
        c.put("k".into(), Vec::new(), c.generation());
        assert!(c.get("k").is_some());
    }

    #[test]
    fn oversized_listings_are_not_retained() {
        use crate::entry::Kind;
        let mut c = ListCache::new(Duration::from_secs(60));
        let big: Vec<Entry> = (0..=MAX_CACHED_ENTRIES)
            .map(|i| Entry {
                name: i.to_string(),
                kind: Kind::File,
                size: 0,
                mtime: 0,
                mode: 0o644,
                link_target: None,
            })
            .collect();
        c.put("big".into(), big, c.generation());
        assert!(c.get("big").is_none());
    }

    #[test]
    fn bounded_growth_never_exceeds_the_cap() {
        let mut c = ListCache::new(Duration::from_secs(60));
        for i in 0..(MAX_ENTRIES * 2 + 1) {
            let generation = c.generation();
            c.put(format!("sftp://h/dir/{i}"), Vec::new(), generation);
            assert!(
                c.map.len() <= MAX_ENTRIES,
                "cache grew to {} entries",
                c.map.len()
            );
        }
        assert_eq!(c.map.len(), MAX_ENTRIES);
    }

    #[test]
    fn trailing_slash_spellings_share_one_entry() {
        let mut c = ListCache::new(Duration::from_secs(60));
        c.put("sftp://h:22/srv/dir/".into(), Vec::new(), c.generation());
        assert!(c.get("sftp://h:22/srv/dir").is_some());
        c.invalidate("sftp://h:22/srv/dir");
        assert!(
            c.get("sftp://h:22/srv/dir/").is_none(),
            "invalidating the bare spelling must drop the slash spelling"
        );
        c.put("sftp://h:22/~/".into(), Vec::new(), c.generation());
        assert!(c.get("sftp://h:22/~").is_some());
    }

    #[test]
    fn root_and_home_keys_stay_distinct() {
        let mut c = ListCache::new(Duration::from_secs(60));
        c.put("sftp://h:22/".into(), Vec::new(), c.generation());
        assert!(c.get("sftp://h:22/").is_some());
        assert!(
            c.get("sftp://h:22").is_none(),
            "root and home are different listings"
        );
        assert!(c.get("sftp://h:22//").is_some());
    }

    #[test]
    fn tree_invalidation_drops_descendants_but_not_siblings() {
        let mut c = ListCache::new(Duration::from_secs(60));
        for k in [
            "sftp://h:22/a",
            "sftp://h:22/a/b",
            "sftp://h:22/a/b/c/",
            "sftp://h:22/ab",
            "sftp://h:22/~/a",
        ] {
            c.put(k.into(), Vec::new(), c.generation());
        }
        let before = c.generation();
        c.invalidate_tree("sftp://h:22/a/");
        assert!(
            c.generation() != before,
            "tree invalidation must bump the generation"
        );
        for gone in ["sftp://h:22/a", "sftp://h:22/a/b", "sftp://h:22/a/b/c"] {
            assert!(
                c.get(gone).is_none(),
                "{gone} is inside the invalidated tree"
            );
        }
        for kept in ["sftp://h:22/ab", "sftp://h:22/~/a"] {
            assert!(
                c.get(kept).is_some(),
                "{kept} is outside the invalidated tree"
            );
        }
    }

    #[test]
    fn tree_invalidation_drops_listings_captured_before_it() {
        let mut c = ListCache::new(Duration::from_secs(60));
        let started = c.generation();
        c.invalidate_tree("sftp://h:22/a");
        c.put("sftp://h:22/a/b".into(), Vec::new(), started);
        assert!(c.get("sftp://h:22/a/b").is_none());
    }
}
