# L112 shared-hub request: reuse unchanged Finder cache

## Scope

Parent-owned integration across `crates/flamewm-finder/src/lib.rs` and
`crates/flamewm-finder/src/watch.rs`, plus the index-owned
`crates/flamewm-finder/src/index.rs`. Do not add a timer or a separate index owner.

## Exact requested behavior

1. Extend the persisted index cache with a versioned directory-stamp section containing
   each visited directory path and its identity plus nanosecond modification time.
   Include roots and directories whether or not they contain indexed entries. Reject
   malformed, oversized, or unsupported cache versions as today.
2. Add an index-owned cache result/API that exposes the `Index` and directory stamps
   together. Validate every saved directory using symlink-safe metadata; a missing,
   replaced, inaccessible, or changed directory invalidates the cached snapshot. A
   directory excluded by the index's existing hidden/dependency rules remains excluded.
3. Before validating/reusing a cached snapshot, subscribe the existing watcher to all
   cached directories as well as roots. Then validate stamps and either publish the
   cached index or do the existing bounded walk, collecting directory stamps and
   subscribing each visited directory before reading it. Drain queued events before
   considering the cache current, so changes racing validation are applied.
4. Save the index and stamps atomically through the existing temp-file/rename path.
   Preserve current bounded entry/depth/time behavior, cancellation/lifetime (the
   worker exists only for the open Finder), docs/frecency behavior, and inotify overflow
   recovery. On overflow, rebuild and refresh the stamp set; never use a timer to refresh.
5. Update every caller of the cache and walk APIs in the assigned shared files in one
   coherent change. Do not add a crate edge or change the UI/search contract.

## Acceptance observations (not tests)

- Reopening with all recorded directory identities and mtimes unchanged does not walk
  the indexed tree.
- Create/remove/rename in a watched directory invalidates or updates the cache, and
  changes during validation are not lost.
- Removed/replaced directories, unsupported cache data, and overflow fall back to a
  bounded fresh walk; Finder-closed state performs no index work.
- Cached and freshly walked results retain current hidden-file, symlink, depth, cap,
  recent-document, and search behavior.

## Evidence

`lib.rs` currently loads the cache into shared state, then unconditionally invokes
`walk_watched`/`walk`; `watch.rs` watches roots before the walk and watches visited
directories, while overflow performs a fresh walk. These are the necessary integration
points beyond this unit's `index*.rs` ownership.
