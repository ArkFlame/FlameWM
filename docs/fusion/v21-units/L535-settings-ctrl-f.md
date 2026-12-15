V21-DONE
# L535 settings ctrl-f focus search

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings/src/app_impl_1.rs: if Ctrl+F or '/' focuses the sidebar search and is unbound, bind it using the same fn the search-field click uses, only when keyboard_captured() is false.

## Evidence
- Current source: `app_impl_1.rs` `handle_key_event`, `keyboard_captured`, and `execute`; sidebar click routes through `SettingsAction::SearchFocus`, whose arm sets `nav_search_focused` and clears font-search focus.
- Existing key handling had Ctrl+Q but no Ctrl+F or slash route. The shortcut guard is after Escape/modal handling and checks `!keyboard_captured()`.
- Reference-first check: no matching settings/search/Kickoff source was found under `.vendor`; no vendor precedent used.
- Loaded route skills: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`.
- `scripts/version` was read, not executed because its implementation invokes forbidden Python.

## Completion
- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-settings/src/app_impl_1.rs` — Ctrl+F and unmodified `/` focus sidebar search through the existing search-focus action when keyboard input is not captured.
  - `docs/fusion/v21-units/L535-settings-ctrl-f.md` — recorded evidence, status, residual risk, and future acceptance observations.
- Blockers: compilation and all tests were prohibited by the brief.
- Next worst problems found: no additional defect confirmed in this pass; `nav_search_text` → `project_nav_search` is a candidate for later source tracing if search interaction cost is reported.
- Future acceptance observations: Ctrl+F and `/` place keyboard focus in sidebar search and accept typed text; an armed shortcut recorder or active text-entry field retains input; clicking the search field remains unchanged; shortcut invocation does not navigate until a search action does.
