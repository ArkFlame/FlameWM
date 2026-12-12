V21-DONE
# L34-renderer-gaming-r3

## Ownership
flamewm-wm-wayland gaming/pacing/scanout paths and flamewm-render-* resource lifetime (re-read L24 edits).

## Mission
G02/G03: avoid redundant compositor work with a game visible alongside widgets, safe direct-scanout eligibility only on true coverage, reuse textures/commands, bounded caches and teardown, no change to default pacing flags.

## Handoff sections
9, 11 (G02, G03)

## Evidence

### Source review and landed change (2026-12-12)

- Status: landed. One production fix in `crates/flamewm-wm-wayland/src/drm/mod.rs`
  (`scanout_candidate`, the `covers_output` fact).
- Problem: `covers_output` compared only `top.window.rect.w/h` with the output
  size. A fullscreen window of the output's size but offset from it (stale rect after a
  layout or hotplug edge, or a moved borderless-implied cover) passed the check, so
  `ALLOW_PRIMARY_PLANE_SCANOUT` could be granted while the buffer did not map 1:1 onto
  the CRTC. That either wastes an atomic test commit per frame or lets the plane place
  a buffer that does not cover the output.
- Fix: require exact rect equality (`top.window.rect == output_rect`), the same rule the
  borderless cover branch in `scanout_overlay_veto::scanout_candidate` and
  `scanout_hidden_layer::hidden_by_fullscreen` already use. A same-size offset window
  now falls back to composition (`partial_coverage`) instead of a doomed or wrong
  scanout. Default pacing flags and the opt-in gates are untouched.
- Read and found already fixed from earlier rounds (no change made): pending-frame gate
  and KWin-ported pacing arithmetic (`drm/pacing.rs`), vblank unwrap and grid
  (`drm/frame_clock.rs`), adaptive render budget (`drm/render_budget.rs`), fence
  lifecycle (`drm/fence_tracker.rs`, `drm/sync.rs`), failed-scanout cache and backoff
  (`drm/failed_scanout.rs`), dmabuf import cache bound/prune and per-output scanout
  feedback holds (`dmabuf.rs`), covered-layer/dock callback throttling
  (`drm/events.rs`, `handlers::surface_is_hidden`), offscreen and scene-buffer pooling
  (`render/mod.rs`), image pixmap/mask cache bounds (`app/images.rs`,
  `native/xresource.rs`).
- Traced and rejected as a bug: a pending screencopy for a disconnected output. It is
  not failed at disconnect, but the next paint of any other output fails it through
  `serve_screencopy_frame`, so it is not a permanent leak. Next worst candidate:
  `FeedbackState::output_names` is never pruned on output disconnect (bounded by
  distinct connector names, so low).
- No build, check, test, clippy, run, bench, profiling or runtime launch was executed.
  No test was authored or modified. Static review only: the edited expression uses the
  same `Rect` type and equality already used by the borderless scanout rule.

### Delivery

Status: landed (`covers_output` exact-coverage precheck). Files changed:
- `crates/flamewm-wm-wayland/src/drm/mod.rs` - direct-scanout precheck requires the
  fullscreen window rect to equal the output rect.

Blockers: none for this slice. UNVERIFIED by compilation or runtime, as required by
the source-only phase.

Next worst source-confirmed problems (not landed this pass):
- `FeedbackState::output_names` (dmabuf.rs) has no teardown on output disconnect.
- Covered `Overlay`-tier layers stay unthrottled while a cover hides them.
- The scene's containment cover rule (`scene.rs rect_covers_output`) and the scanout
  plane's exact rule differ by design; reconciling them needs runtime evidence that an
  oversize plane is accepted before relaxing exact coverage.

Future acceptance observations (not tests): with a game one pixel off its output and a
mapped Top panel, the frame must composite (no direct plane) and show no uncovered
strip; with an exact fullscreen game, direct scanout must still be requested and the
panel must not veto it. Rapid Alt+Tab and pointer motion must keep the same cadence.
