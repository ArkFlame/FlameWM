V21-DONE
# L174-notification-center

## Ownership
May edit crates/flamewm-shell/src/notifications/**, ui/shell/notification*.html. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Notification center: grouped by app, dismiss-all, per-item action buttons; list virtualised beyond 20 items.

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; L174 owns only the template here because the named production path does not exist. Workspace is 0.2.48, Rust 2024 / MSRV 1.89.
- Source read: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12, `docs/ARCHITECTURE.md`, `crates/flamewm-shell/src/notification_center.rs`, `ui/shell/notification-center.html`, `ui/shell/notification.html`, the center paths of `crates/flamewm-shell/src/notification_host.rs`, `crates/flamewm-ui-core/src/virtual_list.rs`, `crates/flamewm-ui-x11/src/surface_runtime.rs`, and the overlapping units L129/L77/L147.
- Ownership fact: `crates/flamewm-shell/src/notifications/**` (the assigned production path) does not exist. The implementation is `notification_center.rs` plus `notification_host.rs`; L129 owns the host and templates, L77 owns both files. Editing them from L174 would violate the one-owner rule, so the cross-owner change is recorded in `L174-notification-center.hub.md`.
- Reference search: `.vendor/**` notification matches (powerdevil, sddm, vela, ark) are unrelated to a notification-center row projection; no vendor precedent was used, so no revision/license provenance applies.

## Status

- Status: landed template-only source change; uncompiled and untested as required by the source-only brief.
- Files changed:
  - `ui/shell/notification-center.html` - hit targets raised to the 28 px compact-pointer minimum (group header, mute, item action, dismiss), the dismiss button placed inside its reserved 28 px gutter instead of 28 px outside the row, focus-ring color moved to the `--focus-ring` token, and paint-only hover/active/focus-visible states added to every centre control. No id, action string or document structure changed.
  - `docs/fusion/v21-units/L174-notification-center.hub.md` - exact requested virtualised-window contract for `notification_center.rs`, `notification_host.rs` and the template.
  - `docs/fusion/v21-units/L174-notification-center.md` - this record.
- Blockers: true virtualisation beyond 20 items needs the shared owners above; source-only phase forbids compiling or rendering the template to verify the visual changes.
- Next worst source-confirmed problems: (1) `notification_center.rs:182-183` silently drops groups past the fifth with no overflow count; (2) the center's Tab order covers only the 15 fixed slots and never scrolls the focused row into view; (3) `nc-clear` stays enabled with an empty history and the DND toggle exposes no `aria-pressed` state.
- Future acceptance observations (not tests): dismiss and action targets are comfortably clickable at 100% and fractional scale; hover/press/focus states are visually distinct and paint-only; the dismiss glyph sits inside the row rather than beyond its right edge; keyboard focus is visible on every centre button; scrolling beyond 20 notifications reveals every row and a press resolves the visible row.
