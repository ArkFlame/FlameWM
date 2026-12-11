# V19 Explorer rubber-band (marquee) selection

Status: PARTIAL. Source-only, not built or run. Coalescing is NOT implemented (see Open items).

## Current mechanism (read from source)

- `crates/flamewm-explorer/src/app/input.rs` `event()`: a `explorer.surface` press starts `rubber`
  and calls `Tab::band_begin(false)`. Each Motion clamps the pointer (`clamp_to_list`), stores the rect,
  and calls `Tab::band_update(rubber_rows(...))`. Release calls `band_release`. Right-click calls `band_cancel`.
- `crates/flamewm-explorer/src/lib.rs` `Tab::band_update`: keeps a `BandDrag { base, pre, applied }`.
  On a valid basis (same scroll, query, listing revision and selection size) it toggles only the symmetric
  difference of the old and new row spans. Otherwise it rewrites the window from `base`.
- `crates/flamewm-explorer/src/main.rs` event closure: `marquee_selected_slots()` is read before each
  rubber event. If `band_epoch` moved, `project_rubber_step` repaints only the rows whose selection flipped,
  the overlay, and the count when its size changed. An unchanged rect or band skips projection.
- Auto-scroll: none on the rubber path. The pointer is clamped to the list area. Wheel during a drag goes
  through the full projection path.

## Changed in this slice

- `lib.rs` `Tab::band_update`: an early return when the basis is valid and the desired rows equal the
  applied rows. It returns `false` with no `band_epoch` bump. It skips the `BandApplied` rebuild and the
  search-string clone that ran on every sub-row motion. Semantics are unchanged: the old path made no
  selection change on that branch and reported `changed == false`.

## Open items (outside this crate's paths)

1. Coalescing to one recompute and one projection per frame needs a controller change in
   `crates/flamewm-ui-x11/src/lib.rs`. `run_with_controller_events_role_with_presses_and_reactor_geometry`
   calls `on_event` synchronously for every X action. Nothing in the explorer can tell when a frame ends.
   Needed: drain all queued Motion actions in one reactor pass, or expose a frame-done hook, then deliver
   only the latest Motion per button state. The explorer side is then a pending-point field flushed once per
   frame, which is easy to add once that hook exists.
2. Damage union of old and new marquee rects: the overlay is one node moved with `position` and `size`.
   Union damage is the renderer's responsibility in `flamewm-render-x11`, not in the explorer.
3. Measurement: no build or frame capture was run. Before/after frame time needs the scoped perf test
   from `.agents/skills/scoped-perf-tests/SKILL.md`.
