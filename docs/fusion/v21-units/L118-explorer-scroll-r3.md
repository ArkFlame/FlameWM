V21-DONE
# L118-explorer-scroll-r3

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs only. MUST reuse flamewm_explorer::row_slot_index; add no new slot helper; do NOT rotate caches without moving nodes (a prior attempt was rejected for that). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Make scroll cheaper: when only origin changes, skip rows whose row_slot_index(origin,slot) item is identical to the previously written item for that DOM slot (track per-slot last written item index in a thread_local array, not rotated). Write only differing slots.

## Evidence

No `.vendor` precedent was used. Evidence is current source plus `docs/perf-loop/LOG-u64-explorer-scroll.md`
(the row pass was already the measured majority of a scroll second after the chrome fast path landed).

## Completion

- Status: landed (source-only; nothing was compiled or tested).
- Files changed:
  - `crates/flamewm-explorer/src/app/projection.rs` — added a never-rotated per-slot last-written
    item index and the row-pass inputs that produced it; a pass that only moved the window origin
    now keeps a slot's text, icon, fill and size while the slot still shows the same item, and
    `RowsKey` carries the app identity so written-slot state cannot leak between instances.
- Blockers: none for the source change; compilation, clippy, rustfmt and tests are forbidden in this
  phase.
- Next worst problems found:
  - A uniform origin shift changes every slot's item index, so the skip fires on repeat passes at a
    fixed origin (the settle frame after each glide, and worker wakes during a glide), not on the
    wheel notch itself. A per-notch win needs DOM node movement or entering-slot rebinding, which
    this unit forbids.
  - `project()` still re-runs the whole chrome projection on every non-glide wake. Extending the
    `CHROME_KEY` fast path is unsafe from `projection.rs` alone: `ExplorerTheme` has no equality and
    a settings snapshot changes theme fields beyond the four fills in the key without advancing
    `STATE_EPOCH`.
- Future acceptance observations (not tests): wheel a long folder and observe one content pass per
  gesture instead of two; the settle frame leaves rows at their rest positions; tab switch, rename,
  selection, drop target, search, resize and theme change still rewrite the affected rows; two
  `ExplorerApp` instances in one thread never reuse each other's written-slot state.
