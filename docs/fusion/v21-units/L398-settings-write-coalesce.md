V21-DONE
# L398 settings write debounce

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings/src: slider drags write the settings file once on release or after a trailing debounce, not per motion event; find the per-event write path and coalesce, keeping live preview.

## Evidence

- Current implementation inspected: `crates/flamewm-settings/src/app_impl_1.rs`
  (`handle_animation_speed_drag`, `handle_glass_slider_drag`, `write_drag_value`,
  `release_drag_write`, and writer acknowledgement/fallback); `lib.rs` owns the drag state.
- No `.vendor` precedent was used: this adapts the existing settings writer and acknowledgement
  path, rather than introducing a new mechanism.

## Status: landed

- `crates/flamewm-settings/src/app_impl_1.rs` — slider motion updates the local preview only;
  changed final values are sent once on release through the existing async writer/ack path.
- `crates/flamewm-settings/src/lib.rs` — removed the obsolete per-interval write marker.
- `crates/flamewm-settings/src/consts.rs` — scoped the legacy interval constant to existing
  source-level fixtures; it no longer controls production slider I/O.
- `docs/fusion/v21-units/L398-settings-write-coalesce.md` — recorded implementation evidence,
  limits, and future acceptance observations.
- No blockers.
- Next worst problem: not investigated beyond this unit's slider path.
- Future acceptance observations: during a long drag, motion keeps the thumb/value preview
  responsive with no settings writes; release dispatches one final write, and the displayed
  value remains stable until its acknowledgement or reflects the returned error.
- No compilation or tests were run, as required.
