V21-DONE
# L715 settings page projection gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: per-update re-projection of unchanged labels on non-visible pages; skip when page not active only if a visibility/active page flag already exists; one fix.

Evidence before edit: `crates/flamewm-settings/src/app_impl_2.rs:1240` invokes
`sync_display_modes` unconditionally from `sync_nodes`; `app_impl_3.rs:848-882` rewrites mode
slot labels and pager state on each call. `app_impl_1.rs:1288-1308` handles page-only navigation
and `sync_page_visibility` at `1266-1285` already tracks active page visibility.

Status: landed (source-only; uncompiled and untested).

Files changed:
- `crates/flamewm-settings/src/app_impl_2.rs`: project display-mode labels and pager only while Displays is active.
- `crates/flamewm-settings/src/app_impl_1.rs`: re-project display modes on entering Displays via page-only navigation.

Blockers: no source blocker. Workspace version script was read but not run because it invokes prohibited Python.
Next worst source-confirmed problem: other unconditional projections in `sync_nodes` also rewrite hidden-page labels; scope and gate those individually with page-entry refreshes.

Future acceptance observations (not tests): hidden-page refreshes should issue no display-mode slot/pager writes; opening Displays should show current mode labels, overflow state and pending confirmation immediately; active Displays updates should continue reflecting changed modes.

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; route `All FlameWM work` plus Rust ownership/events. No vendor precedent consulted; change follows the existing active-page visibility authority.
