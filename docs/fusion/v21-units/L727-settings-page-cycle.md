V21-DONE
# L727 settings page shortcut Ctrl+PageUp

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid return-type/signature changes). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete or reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; never touch flamewm-render-x11 or damage logic; no larger cache restructures. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: record whether keyboard page cycling exists; implement Ctrl+PageUp/PageDown via the existing page-select function with wrap only if plain and not special-casing individual pages.

## Evidence before edit
- Workspace is 0.2.48 (`Cargo.toml:5-8`), Rust 1.89.
- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, plus `lean-code` and `no-adhoc-scripts`.
- `crates/flamewm-settings/src/app_impl_1.rs:734-805` handles key events but has no Ctrl+PageUp/PageDown page-cycle path; navigation currently covers Ctrl+F, Escape, display keys, and focused controls.
- `crates/flamewm-settings/src/app_impl_3.rs:7-23` maps the selected page to `NAV_PAGES` row index.
- `crates/flamewm-settings/src/nav.rs:11-132` defines the canonical 19-row navigation order, including Appearance subtabs.
- `crates/flamewm-settings/src/actions.rs:410-470` parses `settings.page.<slug>` into the existing `AppearanceTab`/`Page` action variants.
- `crates/flamewm-settings/src/app_impl_1.rs:1540-1551` implements the existing page-select actions; `handle_action` routes page changes through `sync_page` at lines 232-244.
- `.vendor` search found only unrelated Ark archive settings code, not a keyboard page-cycle precedent; no vendor mechanism applied.

## Status
- Landed: Ctrl+PageUp/PageDown cycles the canonical navigation rows in both directions with wraparound, routes through the existing parsed page actions, and refreshes via `sync_page`. It is restricted to a lone Ctrl modifier and ignored while keyboard input is captured.
- Files changed:
  - `crates/flamewm-settings/src/app_impl_1.rs` — keyboard page cycling in the existing key-event handler.
  - `docs/fusion/v21-units/L727-settings-page-cycle.md` — source evidence and completion record.
- Blockers: none for source implementation. Nothing was compiled or tested, as required.
- Next worst source-confirmed problem: none investigated beyond this focused page-navigation unit.
- Future acceptance observations (not tests): verify previous/next behavior from every navigation row, wrap in both directions, keyboard-capture suppression, and refresh of Appearance subtabs and regular page content.
