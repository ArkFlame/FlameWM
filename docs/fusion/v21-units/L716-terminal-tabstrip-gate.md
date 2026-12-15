V21-OPEN
# L716 terminal tab strip projection gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: tab strip projection each frame: gate on a changed (titles,active) compare using an existing field; one fix.

## Evidence before edit
- `crates/flamewm-terminal/src/app/tabs.rs:179-199`: `TabBarCache` retains `active` and the displayed `titles`.
- `crates/flamewm-terminal/src/app/tabs.rs:432-459`: `titles_match` compares current displayed titles against cached titles; `bar_is_current` also gates on active index and other layout inputs.
- `crates/flamewm-terminal/src/app/tabs.rs:553-565`: `tab_bar_cached` rebuilds only when `bar_is_current` reports a changed input.
- `crates/flamewm-terminal/src/app/grid.rs:190-203`: each frame asks for the cached bar row; unchanged row allocation is retained.
- `crates/flamewm-terminal/src/app.rs:477-483,512-531`: output batches compare and record each pane title; background output requests repaint only when displayed title changes.
- Reference search: no matching vendor terminal source found under `.vendor/**`; no reference precedent used.

## Status
- Status: partial; no production edit. The requested changed-(titles,active) cache gate already exists in current source, so replacing or duplicating it would not be a root-cause fix.
- Files changed: this unit file only — recorded source evidence and disposition.
- Blockers: none; the exact requested behavior is already implemented. Source-only brief prohibits runtime/build verification.
- Next worst source-confirmed problem: `bar_is_current` calls `titles_match` on every frame, which inspects every tab title; determine whether this per-frame O(tab-count) work is material before changing the invalidation contract.
- Future acceptance observations (not tests): with many tabs and stable titles/active tab, repeated frames retain the same tab-bar row without rebuilding it; title or active-tab changes update the visible labels and row.
