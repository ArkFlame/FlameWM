V21-DONE
# L545 settings page-up-down sidebar

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: if Ctrl+Tab / Ctrl+PageDown cycles to the next settings page and is unbound, bind using the existing page selection action; respect keyboard_captured().

## Completion

- Status: landed (source-only; uncompiled and untested).
- Changed paths:
  - `crates/flamewm-settings/src/app_impl_1.rs`: Ctrl+Tab and Ctrl+PageDown on key release select the next page through `SettingsAction::Page`, wrap after About, and defer when `keyboard_captured()` is true.
- Blockers: none for the source change.
- Next worst problems found: not investigated beyond this assigned settings-page cycle.
- Future acceptance observations: verify both shortcuts advance each page and wrap to Appearance; verify captured text/hotkey inputs are unchanged; verify page-only projection updates navigation and page contents.
- Route evidence: loaded `flamewm-source-first` and `lean-code`; inspected `.opencode/ROUTES.md`, current key-event/action paths, `PAGE_NAMES`, and `keyboard_captured()`. Vendor search found no directly applicable settings-page cycle implementation; no vendor behavior was adopted.
- Checks: no checks run, as required by the source-only brief.
