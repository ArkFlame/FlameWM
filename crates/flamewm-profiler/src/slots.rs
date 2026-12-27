//! Shared label-to-slot plumbing for the span, counter and gauge registries.
//!
//! Each registry is a fixed array of slots, and each slot holds one claimed `&'static str` label.
//! A label resolves to its slot index once per thread, so later lookups never take a lock.

use std::cell::RefCell;
use std::sync::{PoisonError, RwLock};
use std::thread::LocalKey;

use crate::read_label;

/// Name of the reserved bucket that absorbs labels arriving after a registry is full.
pub(crate) const OVERFLOW_LABEL: &str = "profiler.overflow";

/// Entries in each thread's label cache. A power of two, so the bucket is a mask.
const CACHE_LEN: usize = 64;

/// Per-thread cache of resolved `(label, slot)` pairs, direct-mapped by the label's address.
pub(crate) type LabelCache = RefCell<[Option<(&'static str, usize)>; CACHE_LEN]>;

/// Empty initial value for a [`LabelCache`] thread-local.
pub(crate) const EMPTY_LABEL_CACHE: [Option<(&'static str, usize)>; CACHE_LEN] = [None; CACHE_LEN];

/// Resolves `label` through this thread's `cache`, calling `resolve` only when the thread's bucket
/// for the label does not hold it. A lookup is one index and one compare. Entries match on pointer
/// and length: an equal label at another address costs one extra resolve, never a wrong slot, and
/// a bucket collision evicts the older entry, which costs one resolve on its next use.
pub(crate) fn cached_slot(
    cache: &'static LocalKey<LabelCache>,
    label: &'static str,
    resolve: fn(&'static str) -> usize,
) -> usize {
    let bucket = ((label.as_ptr() as usize) >> 4) & (CACHE_LEN - 1);
    match cache.with(|entries| entries.borrow()[bucket]) {
        Some((known, idx)) if known.as_ptr() == label.as_ptr() && known.len() == label.len() => idx,
        _ => {
            let idx = resolve(label);
            cache.with(|entries| entries.borrow_mut()[bucket] = Some((label, idx)));
            idx
        }
    }
}

/// Finds or claims the slot for `label` among `slots[..overflow]`. A label that is already claimed
/// resolves to its slot. Once those are full, the label resolves to `slots[overflow]`, which keeps
/// `overflow_label` as its name, so its numbers never land under a real label.
pub(crate) fn claim<T>(
    slots: &[T],
    label_of: fn(&T) -> &RwLock<Option<&'static str>>,
    overflow: usize,
    overflow_label: &'static str,
    label: &'static str,
) -> usize {
    let claimable = &slots[..overflow];
    if let Some(idx) = claimable
        .iter()
        .position(|slot| read_label(label_of(slot)) == Some(label))
    {
        return idx;
    }
    for (idx, slot) in claimable.iter().enumerate() {
        let mut guard = label_of(slot)
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let claimed = *guard;
        match claimed {
            None => {
                *guard = Some(label);
                return idx;
            }
            Some(existing) if existing == label => return idx,
            Some(_) => {}
        }
    }
    let mut guard = label_of(&slots[overflow])
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(overflow_label);
    }
    overflow
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slot {
        label: RwLock<Option<&'static str>>,
    }

    fn table(len: usize) -> Vec<Slot> {
        (0..len)
            .map(|_| Slot {
                label: RwLock::new(None),
            })
            .collect()
    }

    #[test]
    fn overflow_is_reserved_and_never_shared_with_a_real_label() {
        let slots = table(4);
        let label_of: fn(&Slot) -> &RwLock<Option<&'static str>> = |slot| &slot.label;
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "a"), 0);
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "b"), 1);
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "c"), 2);
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "d"), 3);
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "e"), 3);
        assert_eq!(read_label(&slots[3].label), Some(OVERFLOW_LABEL));
        assert_eq!(claim(&slots, label_of, 3, OVERFLOW_LABEL, "a"), 0);
        assert_eq!(read_label(&slots[2].label), Some("c"));
    }
}
