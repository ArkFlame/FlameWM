V21-DONE
# L101-settings-sliders-ack

## Ownership
Sole writer: crates/flamewm-settings/src/sliders.rs and ui/settings.html slider rows. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Percent sliders must show the percent value label beside every slider and commit the final value on release (final ack): confirm drag updates the label live without writing settings each pixel, writes once on release or key commit, and rolls the label back if the write fails. Fix every slider path missing this.

## Evidence

- `crates/flamewm-settings/src/sliders.rs` defines ten glass sliders; `app_impl_3.rs::sync_glass_rows`
  projects each corresponding value label, including `%` for percent fields and `px` for blur.
- `ui/settings.html` already gives each glass slider a sibling value pill. The display-scale slider
  also has a value pill; its drag handler previews on motion and applies on release.
- `app_impl_1.rs::handle_glass_slider_drag` and `handle_animation_speed_drag` still write during
  motion through the coalesced drag writer. Release writes a final value, but the requested
  release-only behavior and guaranteed rollback on failed writes require changing this shared
  handler. Keyboard event behavior also lives outside the assigned files.
- `docs/fusion/v21-units/L67-settings-percent-sliders.md` claims ownership of settings slider
  handlers in `app_impl_*.rs`; this unit's ownership permits edits only to `sliders.rs` and
  `ui/settings.html`. The required handler change therefore conflicts with the existing owner.
- Route evidence: loaded `flamewm-source-first`, `lean-code`, and `no-adhoc-scripts`. Required
  handoff sections 3–12 read. No vendor reference was needed: the existing in-tree slider
  mechanism establishes the current behavior.

## Status

partial (no production code changed; ownership conflict prevents implementing final acknowledgement)

## Files changed

- `docs/fusion/v21-units/L101-settings-sliders-ack.md`: recorded source findings, exact blocker,
  and deferred acceptance observations.

## Blockers

- `app_impl_1.rs` owns the drag and keyboard commit paths needed to stop intermediate writes and
  restore the authoritative label after a rejected write; it is already assigned to L67's
  `app_impl_*.rs` ownership. No slider-label change is needed in the allowed UI template because
  the slider rows already contain value pills and source projection updates their text.

## Next worst problems found

- Glass and animation-speed sliders still send coalesced settings writes during pointer motion
  instead of keeping preview local until release.
- Verify rejection behavior for final writes: `release_drag_write` queues the preview, while
  `absorb_drag_reply` clears pending state after failure and refreshes settings; the projection
  must visibly restore the authoritative value on that failure path.
- The allowed source files do not own keyboard commit handling, so confirm keyboard changes use
  the same one-final-write and rollback contract when handler ownership is resolved.

## Future acceptance observations (not tests)

- Drag each percent slider: label and thumb track immediately, no settings write occurs during
  motion, and exactly one final value is submitted on release, including release outside the track.
- Reject a final write and observe the label return to the authoritative stored value with an
  error; accept a write and observe it remain at the acknowledged value.
- Commit by keyboard and observe one write per key commit with the same clamp, preview, acknowledgement,
  and failure rollback behavior.
