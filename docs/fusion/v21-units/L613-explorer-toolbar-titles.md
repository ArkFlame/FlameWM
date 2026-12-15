V21-DONE
# L613 explorer toolbar tooltips

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; no Alt+digit/WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui templates loaded by crates/flamewm-explorer (rg include_bytes / build.rs for the .rwr source html): check icon-only toolbar buttons (back, forward, up, refresh, view toggle, new tab) have title attributes; add missing literal titles in the template the build actually compiles.

## Evidence

- `crates/flamewm-explorer/src/main.rs:41` embeds generated `flamewm-explorer.rwr`; `crates/flamewm-explorer/build.rs:20-22,34-35,56-64` stages `ui/explorer/explorer.html` and compiles it into that embedded document.
- `ui/explorer/explorer.html:4-7` gives Back, Forward, Up, and Refresh only `aria-label`; none has `title`. Line 20 gives New tab only `aria-label`; it also lacks `title`.
- `ui/explorer/explorer.html:1-24` has no view-toggle control, and search for view/grid/list toolbar actions found none; no nonexistent control will be invented.
- `crates/flamewm-explorer/tests/icon_button_names.rs:13-38` confirms accessible-name coverage for these controls, not tooltip titles. Reference scan in `.vendor/**` found no relevant Explorer toolbar title precedent; no external/reference code used.

## Completion

- Status: landed.
- Files changed:
  - `ui/explorer/explorer.html` — added literal `title` attributes for Back, Forward, Up, Refresh, and New tab in the source HTML compiled by the Explorer build script.
  - `docs/fusion/v21-units/L613-explorer-toolbar-titles.md` — recorded source evidence and completion.
- Blockers: no view-toggle control exists in the active template; none was invented. No reference precedent was applicable.
- Next worst problems found: none within this narrowly scoped unit.
- Future acceptance observations (not tests): confirm the compiled Explorer document retains all five literal titles and that the renderer exposes them as tooltips; determine whether a view-toggle control is added by separate product work.
- Verification: source inspection only. Nothing was compiled or tested, as required.
