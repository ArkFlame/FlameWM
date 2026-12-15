V21-DONE
# L755 desktop wallpaper reload gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission

Evidence before edit: `crates/flamewm-desktop/src/wallpaper_loader.rs:73-90` defines request identity using only path/fit/monitor/share, and `:201-207` constructs it; repeated settings requests therefore reuse the prior decode even if the same path's mtime changes. `crates/flamewm-desktop/src/main.rs:804-825` requests wallpaper when consumed settings change; `crates/flamewm-desktop/src/refresh.rs:187-208` passes selected image path through. The change is scoped to wallpaper request identity; no crate edge changes.

## Completion
- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-desktop/src/wallpaper_loader.rs` — include available file modification time in request identity so same-path edits are requested for decoding while unchanged files retain existing no-worker fast path.
  - `docs/fusion/v21-units/L755-wallpaper-reload-gate.md` — record source evidence, completion and deferred acceptance.
- Blockers: none for the bounded source change.
- Next worst source-confirmed problem: wallpaper request identity uses modification time only; replacement content preserving timestamp can still be treated as unchanged.
- Future acceptance observations (not tests): repeated settings snapshot for same path and unchanged mtime reuses the generation without worker decode; changed mtime on same path schedules a new worker request; missing/unreadable metadata preserves existing path-based dedup behavior; changed layout/fit still schedules the required recomposition.
- Reference evidence: no applicable wallpaper precedent was found in the local `.vendor` path.
crates/flamewm-desktop: wallpaper/background reload on settings change: skip decode when the path and mtime are unchanged if both are already available at the call site; one fix.
