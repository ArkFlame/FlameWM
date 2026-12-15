V21-OPEN
# L737 settings sidebar Up/Down

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: verify Up/Down on the focused nav list changes page; add via existing page select only if navigation focus exists.

## Source evidence

- `crates/flamewm-settings/src/app_impl_1.rs:734-778`, `handle_key_event`: existing key handling gates display arrows on un-captured keyboard and `UiKeyPhase::Release`, but contains no settings-sidebar Up/Down navigation.
- `crates/flamewm-settings/src/app_impl_2.rs:978-1049`, `project_nav_search`: sidebar rows are filtered; it reads `focused_action()` and may redirect focus to the first matching `nav-<slug>` row. Therefore focus identity and visibility are part of the navigation contract.
- `crates/flamewm-settings/src/app_impl_3.rs:5-23`, `nav_index`: current settings page already maps to the sidebar row index.
- `crates/flamewm-settings/src/actions.rs:200-224`, `PAGE_NAMES` and `page`: existing page mapping covers non-Appearance pages; Appearance is handled separately.

## Status

Partial — V21-OPEN. No production files changed. The focused sidebar arrow-key gap is visible in `handle_key_event`, but a safe fix cannot be completed from the inspected path alone: `project_nav_search` shows filtered rows can redirect focus, and the current key handler does not establish that arrows should act on a focused navigation row or how moving among filtered rows should behave. Implementing page selection without verifying those focus semantics risks hijacking arrows from focused controls or selecting hidden rows. The source-only inspection did not confirm a safe, bounded change; leave open rather than invent behavior.

Next: inspect renderer/document focus semantics and settings navigation markup/action routing, then add Up/Down selection only when the focused action is a visible navigation row, preserving the existing Release phase and current filtering.

Next worst source-confirmed problem: focused navigation rows have no Up/Down handling in `handle_key_event`; verify renderer focus order and filtered-row behavior to resolve safely.

Future acceptance observations (not tests): with a navigation row focused, Up/Down selects the adjacent visible page and updates content/focus; boundary behavior is stable; filtered searches never focus hidden rows; arrows on sliders and other controls retain their existing behavior.
