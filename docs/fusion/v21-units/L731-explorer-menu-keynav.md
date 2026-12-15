V21-DONE
# L731 explorer menu key escape and focus return

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
 crates/flamewm-explorer: after the keyboard-opened context menu (f61a37de0), verify arrow Up/Down/Enter/Escape navigate the menu items and Escape closes; add only missing key handling in the existing menu handler.

## Evidence

- `crates/flamewm-explorer/src/app/input.rs:426-461`: `key_inner` handled chooser keys but sent Up/Down/Enter to normal Explorer selection/open behavior while a context menu was open; Escape's normal path also cleared file selection.
- `crates/flamewm-explorer/src/app/projection.rs:441-469, 769-803`: menu offered-state and visible-slice projection already existed, but no focused menu item was retained or painted.
- `ui/explorer/explorer.html:250-276`: context menu rows use `menu-{item}` IDs and `explorer.menu.<item>` actions.
- `crates/flamewm-explorer/src/app/menus.rs:229-331`: `action_menu` is the existing command dispatcher.

## Completion

Status: landed.

Files changed:
- `crates/flamewm-explorer/src/main.rs`: added focused menu item state.
- `crates/flamewm-explorer/src/app/lifecycle.rs`: initializes the focused item state.
- `crates/flamewm-explorer/src/app/input.rs`: handles Up/Down/Enter/Escape while the context menu is active and initializes focus for keyboard-opened menus.
- `crates/flamewm-explorer/src/app/projection.rs`: navigates only offered items, scrolls focus into view, validates Enter targets, and paints keyboard focus.
- `docs/fusion/v21-units/L731-explorer-menu-keynav.md`: records evidence and delivery status.

Blockers: none for the source change. Nothing was compiled or tested, as required.

Next worst problems found: none investigated beyond this menu-keyboard path.

Future acceptance observations: open a row menu with Menu/Shift+F10; confirm focus starts on the first enabled item, Up/Down skip hidden/disabled actions and scroll the focused row into view, Enter invokes only that enabled action, and Escape closes without changing Explorer selection. Also confirm mouse-opened menus retain pointer hover behavior.
