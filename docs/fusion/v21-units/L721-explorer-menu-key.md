V21-DONE
# L721 explorer context menu keyboard

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: Menu key and Shift+F10 should open the context menu at the selected row; check existing handling (rg 'menu|context' app/input.rs); add the missing key mapping calling the same open function used by right-click with the selected row's position.

## Evidence before edit
- `crates/flamewm-explorer/src/app/input.rs:252-263` handles row right-click inline: select row if needed, set entry-menu state and use pointer coordinates.
- `crates/flamewm-explorer/src/app/input.rs:420-532` handles keyboard presses; existing hotkeys omit Menu and Shift+F10.
- `crates/flamewm-explorer/src/app/navigation.rs:95-108,286-299` maps visible rows and returns the selected path; `visible_index_of` provides its filtered index.
- `crates/flamewm-explorer/src/app/projection.rs:1013-1022` uses `list_top` and `ROW_HEIGHT` for visible row geometry.
- `crates/flamewm-explorer/src/lib.rs:69-73` defines DOM slot 0 as the glide buffer above the viewport; the keyboard lookup uses slots 1 through `visible_rows()`.
- Route: FlameWM source-first + Rust systems; lean-code and no-adhoc-scripts loaded. Source-only contract forbids builds/tests/git.

## Completion
- Status: landed (source-only; uncompiled and untested).
- `crates/flamewm-explorer/src/app/input.rs`: shared entry-menu opener used by right-click and keyboard; Menu keysym/identifier and Shift+F10 now anchor to the selected visible row.
- Blockers: none for source edit; no runtime/toolchain verification was permitted.
- Next worst problems found: none investigated beyond this assigned hot path.
- Future acceptance observations: with selected rows at the first and last visible positions, verify Menu and Shift+F10 open at that row; verify Menu on an unselected row matches right-click selection semantics; verify modal/editing key routing remains unchanged.
