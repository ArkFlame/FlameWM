V21-OPEN
# L694 terminal selection auto-copy option

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: check whether releasing a selection copies to the PRIMARY selection (X11 middle-click paste convention) and whether middle-click pastes PRIMARY; implement the missing half using the existing clipboard helper only if a primary/selection API already exists.

## Evidence

- `crates/flamewm-terminal/src/app/selection.rs:147-166`: `select_span` sets selection text and calls the existing `Clipboard::set_primary_text`; it skips empty selections.
- `crates/flamewm-terminal/src/app/selection.rs:258-269`: `paste_primary` calls `Clipboard::get_primary_text`, falling back to in-process selection text, then uses the existing paste path.
- `crates/flamewm-terminal/src/app/pointer.rs:313-315`: middle-button release invokes `paste_primary`.
- `crates/flamewm-terminal/src/app/pointer.rs:342-361`: completed drag selection publishes the final span through `select_span`; ordinary mouse release creates its span there too.
- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `flamewm-x11-window-manager`, `lean-code`, `no-adhoc-scripts`.
- No defect found in the requested behavior, so no production source was changed.

## Status

- Status: partial (requested behavior is already implemented; no source change warranted).
- Files changed: none.
- Blockers: none.
- Next worst problems found: none evaluated beyond this bounded selection/PRIMARY path.
- Future acceptance observations: verify selection-release publication to PRIMARY and middle-click insertion into the focused terminal pane with an isolated X11 runtime, including empty selection, unavailable clipboard, and mouse-reporting mode behavior.
