V21-OPEN
# L705 terminal title/dirty audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: look for per-frame allocation in tab title projection (format!/clone each frame) and gate it on a changed title compare; one fix.

## Evidence
- `crates/flamewm-terminal/src/app/grid.rs:192-203`: each frame calls `tab_bar_cached()` and only clones the cached `Row`.
- `crates/flamewm-terminal/src/app/tabs.rs:400-439`: `tab_title` owns/clones title text when constructing a bar; `title_is` and `titles_match` compare current projected titles without constructing/copying them.
- `crates/flamewm-terminal/src/app/tabs.rs:451-565`: `bar_is_current` gates rebuilding on bar inputs and displayed-title comparison; `tab_bar_cached` rebuilds only when that comparison fails.
- `crates/flamewm-terminal/src/app.rs:512-530`: pane titles are copied into the title-change cache only when their source value changes.

## Status
Status: partial — no production change. The requested changed-title gate is already present; frame title checking does not allocate. `tab_title` may clone/build titles only when a bar is rebuilt.
Files changed:
- `docs/fusion/v21-units/L705-terminal-title-alloc.md` — records source evidence and disposition.
Blockers: none; no source defect matching this unit was found.
Next worst problems found: none established within this narrow title-allocation audit.
Future acceptance observations (not tests): repeated unchanged frames should retain the cached bar row; an actual focused-shell title change should rebuild the displayed title, while changes beyond the 24-cell projection should not alter the rendered strip.
Functions read: `App::frame`, `App::tab_title`, `App::title_is`, `App::titles_match`, `App::bar_is_current`, `App::build_tab_bar`, `App::tab_bar`, `App::tab_bar_cached`, and `App::note_pane_title`.
