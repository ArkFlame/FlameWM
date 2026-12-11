# V19 composed-present handoff

Status: blocked on a demonstrated live-path defect and ownership of its fix. This is
source inspection only; no build, test, or runtime measurement was performed.

## Current path

- `crates/flamewm-wm-wayland/src/drm/mod.rs:3331-3356` selects scanout
  eligibility, then `render_frame` and `queue_frame` at lines 3409-3416 and
  3541-3547 handle both direct and composited frames.
- `drm/outputs.rs:865-914` creates one `DrmCompositor` per output with a GBM
  allocator. The workspace uses `third_party/smithay` via the Cargo patch.
  Its compositor owns a swapchain (`third_party/smithay/src/backend/drm/compositor/mod.rs:1072`),
  acquires slots at line 1734, and marks slots submitted at lines 2451 and
  2497. Per-frame buffer allocation is not established by this source trace.
- The same compositor renders through `OutputDamageTracker` with buffer age
  at lines 2239-2244. For a continuing composited primary plane, lines
  2281-2308 convert render damage to plane damage clips. The atomic surface
  writes `FB_DAMAGE_CLIPS` when available
  (`third_party/smithay/src/backend/drm/surface/atomic.rs:1254-1256`).
  The transition from direct scanout deliberately damages the full output
  (`compositor/mod.rs:2318-2329`). Clip creation can fail and fall back to
  no clips; actual driver support and behavior remain unverified.
- `drm/scaling.rs` is an unwired pure policy module; `scale_path_for` in
  `drm/outputs.rs:1089` has no call sites. `drm/allocator.rs` contains
  allocation policy, not the live swapchain. Neither owns a live full-frame
  scale, transform, or gamma pass that can safely be skipped here.

## Hub action and gaps

The owner of `drm/mod.rs` should trace actual element construction, offload
and color paths before wiring any identity-pass decision. Preserve transforms,
filtering, synchronization, and damage across buffer reuse; invalidate cached
state on mode, output, renderer, and color changes. The compositor owner
should investigate clip creation failures and driver capability before changing
damage handling. A change to the compositor's internal swapchain or primary
plane clips requires ownership outside this worker's assigned Rust files.
No performance gain, full-frame blit, or per-frame allocation is claimed
without runtime evidence.
