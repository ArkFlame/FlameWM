V21-DONE
# L722 task-manager context menu keyboard

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: Menu key / Shift+F10 opens the process context menu for the selected row; check and add via existing function.

## Evidence before edit
- `crates/flamewm-task-manager/src/app.rs:1143-1279`: `Application::key` handles keyboard events but has no Menu/Shift+F10 case; arrow navigation selects and reveals an identity.
- `crates/flamewm-task-manager/src/app.rs:397-400`: `reveal_key` brings a selected process into the visible viewport.
- `crates/flamewm-task-manager/src/app.rs:1087-1102`: row mouse context action selects a process and positions the existing `context` menu.
- `crates/flamewm-task-manager/src/app.rs:21-36`: row/menu geometry constants.
- `crates/flamewm-ui-x11/src/lib.rs:102-108`: key names and modifiers are exposed in `UiKeyEvent`.
- `.vendor/**/AbstractKickoffItemDelegate.qml`: requested reference absent from local vendor tree; no upstream precedent used.
- Version: `Cargo.toml:5-8` reports workspace `0.2.48`, Rust 2024, MSRV 1.89. No commands were run.

## Status
- Status: landed.
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs`: Menu/ContextMenu/Apps and Shift+F10 open the existing context menu for the current selected process, revealing it first and positioning the menu alongside its row.
  - `docs/fusion/v21-units/L722-tm-menu-key.md`: recorded source evidence, implementation, blockers, and future acceptance observations.
- Blockers: source-only scope prohibited compile/test/runtime validation; keyboard keysym delivery was verified only from the `UiKeyEvent` contract, not runtime.
- Next worst source-confirmed problem found: none investigated beyond this bounded keyboard path.
- Future acceptance observations (not tests): verify Menu and Shift+F10 open the menu for the selected row, including after scrolling/reordering; verify no menu opens without a valid selection, and confirm the menu remains within the window at viewport edges.
- Checks: none run, as explicitly prohibited.
