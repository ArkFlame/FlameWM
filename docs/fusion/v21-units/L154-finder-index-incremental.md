V21-DONE
# L154-finder-index-incremental

## Ownership
May edit crates/flamewm-finder/src/index.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Finder index: reuse prior walk results across query edits, bounded memory, stop walking once enough ranked hits.

## Evidence

- Route: `.opencode/ROUTES.md` maps all FlameWM work to `flamewm-source-first` and Rust changes to
  `flamewm-rust-systems`; both were loaded. Workspace version is 0.2.48
  (`Cargo.toml [workspace.package]`, edition 2024, rust-version 1.89).
- Current source read in full: `crates/flamewm-finder/src/index.rs`; callers
  `state.rs::rerank`, `watch.rs::commit`/`step`, `lib.rs::show` index worker, and
  `search.rs::rank_pool`/`narrows`.
- Root cause: `Index::new` reserved a second `Vec<Entry>` and replayed `upsert` for every row, so a
  full walk or cache load held two entry buffers at the peak. `save_cache` also dropped
  `Index::truncated`, so a cache written from a budget-limited walk reloaded as a complete index.
- Smaller source-confirmed defects in the same owner: `remove` used `unwrap` on an internal map
  invariant; a cache record's trailing `\r` was trimmed even though it can be part of a file name;
  a relative `XDG_CACHE_HOME` was used although the basedir spec says to ignore it.
- No `.vendor` precedent applied to an in-process filename index; no vendor code was used.
- Already satisfied in current source: `walk_entries` stops at the entry cap, depth and shared
  deadline, and `rank_pool` reuses the previous match pool through `narrows` while keeping only
  `DISPLAY_LIMIT` ranked rows.

## Completion

- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-finder/src/index.rs`:
    - `Index::new` adopts the walked `Vec<Entry>` and builds `positions`, `newest` and `aliases`
      in place (duplicates dropped by swap-remove), removing the second peak entry buffer.
    - Cache version 2 headers carry the truncation state; version 1 remains readable and complete.
    - Cache records strip only the written newline, preserving a trailing `\r` in a path.
    - `cache_path` ignores a relative `XDG_CACHE_HOME` and falls back to `$HOME/.cache`.
    - `Index::remove` no longer unwraps the moved entry's `positions` slot.
  - `docs/fusion/v21-units/L154-finder-index-incremental.md`: this evidence and completion record.
- Blockers: none inside `index.rs`. Reusing an unchanged cached walk across launches
  (directory stamps and skipping the startup walk) needs the `lib.rs`/`watch.rs` integration
  already specified by `L112-finder-index-idle.hub.md`; it was not duplicated here.
- Next worst problems found:
  - Startup still performs a full walk even when the loaded cache is valid (the L112 hub).
  - Every watcher revision invalidates `hits_revision`, so an unchanged query rescans the whole
    index; the saved match pool cannot survive `swap_remove` position changes.
  - `newest` and `aliases` keep one B-tree node per entry, which is tens of MiB at `MAX_ENTRIES`.
- Future acceptance observations (not tests):
  - Peak memory for a full walk and for a cache load at 250k entries is lower than before while
    producing the same entry set; duplicate paths in a cache resolve to the first row.
  - A truncated walk's cache reopens with the truncation marker shown, a completed walk's does not.
  - A relative `XDG_CACHE_HOME` falls back to `$HOME/.cache`, and a file name ending in `\r`
    round-trips through the cache.
