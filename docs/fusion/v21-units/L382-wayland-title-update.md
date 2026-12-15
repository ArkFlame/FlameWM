V21-DONE
# L382 wayland toplevel title update

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never discard error text, never change strings asserted by existing tests (rg tests first), update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-wayland: when a toplevel title/app_id changes, the taskbar projection must update the one button; find the title-change handler and verify it emits the existing window-changed event; wire if missing.

## Evidence

- `crates/flamewm-wm-wayland/src/handlers.rs`: `title_changed` and `app_id_changed` previously refreshed only the foreign-toplevel protocol handle. They now mark the control mirror dirty before that existing refresh.
- `crates/flamewm-wm-wayland/src/state/redraw.rs`: added metadata-only `request_mirror_sync`, which avoids requesting a compositor repaint.
- `crates/flamewm-wm-wayland/src/control/service.rs`: `after_dispatch` consumes the dirty marker and calls mirror sync; its comment now documents both redraw and metadata-only invalidation.
- `crates/flamewm-wm-wayland/src/control/mirror.rs` and `control/publish.rs`: mirror reads live title/app_id and publishes changed window snapshots; no new event type or registry is needed.
- No vendor precedent used; existing production call path supplied the required mechanism.

## Status

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-wm-wayland/src/handlers.rs`: title and app-id callbacks now request mirror synchronization.
  - `crates/flamewm-wm-wayland/src/state/redraw.rs`: added redraw-free mirror invalidation.
  - `crates/flamewm-wm-wayland/src/control/service.rs`: clarified mirror invalidation behavior.
  - `docs/fusion/v21-units/L382-wayland-title-update.md`: evidence and delivery record.
- Blockers: none identified by source inspection.
- Next worst source-confirmed problem: none in this narrow title/app-id update path; future work should verify the native taskbar button update on a live Wayland session.
- Future acceptance observations: change title only, app_id only, and both on a mapped Wayland toplevel; observe one `WindowsSnapshotChanged` update with the new metadata and no compositor repaint caused solely by metadata.
