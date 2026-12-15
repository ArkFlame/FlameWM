V21-DONE
# L862 explorer status of drive free space

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Explorer status bar: if free space of the current folder's filesystem is cheaply available at navigation time (statvfs wrapper already in workspace: rg statvfs), show 'N free' once per navigation (not per paint).

## Evidence
- `crates/flamewm-explorer/src/app/projection.rs:194-202`: `cached_free` memoizes text by sampled byte count, but currently renders the suffix `left`.
- `crates/flamewm-explorer/src/app/projection.rs:706-712`: status strip reads the worker-backed sample and uses cached text; projection does not call `statvfs` directly.
- `crates/flamewm-explorer/src/app/places.rs:55-69`: `space_for` reads the cache and requests worker sampling when needed.
- `crates/flamewm-explorer/src/view.rs:258-343`: `fs_space` delegates to the existing rustix `statvfs` wrapper; `SpaceCache` limits duplicate requests and returns cached samples.
- `crates/flamewm-explorer/src/app/projection.rs`: `rg '#\\[cfg\\(test\\)\\]|#\\[test\\]|cached_free'` finds no test module or test asserting `cached_free` behavior.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-explorer/src/app/projection.rs`: label cached worker-sampled free space with the requested “free” wording.
  - `docs/fusion/v21-units/L862-explorer-free-space.md`: record source evidence and completion observations.
- Blockers: none for this source-only wording change.
- Next worst source-confirmed problem: `SpaceCache::request` refreshes the sample after its two-second TTL, although the brief requests one sample per navigation; existing `space_cache_tests` assert that TTL refresh behavior, so this pass left it unchanged.
- Future acceptance observations: navigate to a folder and confirm the status strip displays the human-readable available-space value followed by “free”; repaint without navigation and confirm it does not synchronously touch the filesystem.
- Nothing compiled or tested, as required.
