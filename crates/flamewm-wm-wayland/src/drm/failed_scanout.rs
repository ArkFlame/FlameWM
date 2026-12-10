//! Per-output cache of direct-scanout attempts the kernel refused. Pure: no DRM handles.
//!
//! A scanout frame whose atomic test commit is rejected falls back to composition. Without a cache
//! the next frame would offer the same buffer on the same plane at the same geometry and be refused
//! again, every frame. The key is `(buffer, plane, geometry)`: a new buffer, another plane or a moved
//! or resized surface is a new attempt. The cache is cleared on modeset and hotplug (the output is
//! rebuilt, or the device state is reset), because the kernel's answer depends on them.

/// Upper bound on remembered refusals per output. The oldest entry is dropped beyond it.
const CAPACITY: usize = 32;

/// One refused scanout candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScanoutKey {
    /// Identity of the scanned-out buffer (the surface's protocol id).
    pub buffer: u64,
    /// DRM plane index the buffer was offered on (0 is the primary plane).
    pub plane: u32,
    /// Output-local geometry `(x, y, w, h)` the buffer covers.
    pub geometry: (i32, i32, i32, i32),
}

/// Refused scanout candidates, oldest first.
#[derive(Debug, Default)]
pub(crate) struct FailedScanoutCache {
    entries: Vec<ScanoutKey>,
}

impl FailedScanoutCache {
    /// Remembers that the kernel refused this candidate. Recording it twice keeps one entry.
    pub(crate) fn record(&mut self, key: ScanoutKey) {
        if self.contains(&key) {
            return;
        }
        if self.entries.len() == CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push(key);
    }

    /// Whether this exact candidate was refused and nothing invalidated it since.
    #[must_use]
    pub(crate) fn contains(&self, key: &ScanoutKey) -> bool {
        self.entries.contains(key)
    }

    /// Forgets every refusal. Called on modeset and hotplug.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Number of remembered refusals.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(buffer: u64) -> ScanoutKey {
        ScanoutKey {
            buffer,
            plane: 0,
            geometry: (0, 0, 1920, 1080),
        }
    }

    #[test]
    fn a_refused_candidate_is_remembered_until_cleared() {
        let mut cache = FailedScanoutCache::default();
        cache.record(key(7));
        assert!(cache.contains(&key(7)));
        cache.clear();
        assert!(!cache.contains(&key(7)));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn a_new_buffer_plane_or_geometry_is_a_new_attempt() {
        let mut cache = FailedScanoutCache::default();
        cache.record(key(7));
        assert!(!cache.contains(&key(8)), "another buffer");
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
    fn duplicates_do_not_grow_the_cache() {
        let mut cache = FailedScanoutCache::default();
        cache.record(key(1));
        cache.record(key(1));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn capacity_drops_the_oldest_refusal() {
        let mut cache = FailedScanoutCache::default();
        for buffer in 0..=(CAPACITY as u64) {
            cache.record(key(buffer));
        }
        assert_eq!(cache.len(), CAPACITY);
        assert!(!cache.contains(&key(0)));
        assert!(cache.contains(&key(CAPACITY as u64)));
    }
}
