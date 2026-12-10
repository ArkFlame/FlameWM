# async-fence hunk (RENDER_PATH_V2 S3): integrator wiring

Owner: drm/sync.rs, drm/fence_tracker.rs (new). Not wired yet: `#![allow(dead_code)]` stays until
the hooks below land. Nothing here is compiled or run by the author (no cargo in this unit).
Unit tests live in `drm/fence_tracker.rs` (`cargo test -p flamewm-wm-wayland fence_tracker`), to be
run by the integrator's gate.

## Files added or changed by this unit

| File | Action |
| --- | --- |
| `crates/flamewm-wm-wayland/src/drm/fence_tracker.rs` | new: pure `FenceTracker`, `FencePoll`, `Decision`, `classify_readiness`, `classify_errno`, host tests |
| `crates/flamewm-wm-wayland/src/drm/sync.rs` | added imports and `watch_render_fence` (calloop source for a sync_file fd); no existing behavior changed |
| `crates/flamewm-wm-wayland/src/drm/acquire.rs` | unchanged (device acquire retry, not part of S3) |

## Decision table (pure, tested)

| Input | Decision | Reset? |
| --- | --- | --- |
| fence readable for the current token | `Present` | no |
| readiness with error flag, or errno other than device-gone | `Errored` (frame dropped) | no |
| ENODEV, ENXIO, EIO, ESHUTDOWN from poll or export ioctl | `Lost` (generation bump) | yes, that output only |
| vblank seq < target | `Wait` | no |
| vblank seq >= target, retries left | `Retry { target: seq + 1 }` | no |
| vblank seq >= target, retries exhausted (`DEFAULT_MAX_LATE_RETRIES = 2`) | `Late` (frame dropped, previous image kept) | no |
| token from older generation, superseded frame, or nothing in flight | `Stale` | no |

## Hook lines for the integrator

1. `drm/mod.rs`: add `mod fence_tracker;` next to the existing `mod sync;` declaration.
2. `drm/outputs.rs` (owner: other agent): per output add
   `render_fence: fence_tracker::FenceTracker` initialised with
   `FenceTracker::new(fence_tracker::DEFAULT_MAX_LATE_RETRIES)`. On modeset, output removal or any
   reset path call `render_fence.cancel()`.
3. `drm/mod.rs` paint path (re-read at edit time; RENDER_PATH_V2 cites `frame_sync_wait` near
   `drm/sync.rs:171` and the commit builder near `drm/mod.rs:1905`): when `RenderPath::V2`:
   - `let token = output.render_fence.begin(frame_no, next_vblank_seq);`
   - export twice, one dup per consumer: `let fence = sync.get::<EGLFence>()`, then `fence.export()`
     for the watch fd. `EGLFence::export` (smithay 0.7.0, `backend/egl/fence.rs:123`) returns a new
     `OwnedFd` each call, so the commit-side fd and the watch-side fd are independent.
   - `sync::watch_render_fence(&loop_handle, watch_fd, move |state, poll| state.on_render_fence(output_key, token, poll))`
     and keep the returned `RegistrationToken` on the output.
   - Export `Err` or no `EGLFence`: use the legacy `frame_sync_wait` for this frame only.
4. `on_render_fence` (drm/mod.rs or the state module): call
   `output.render_fence.on_fence_event(token, poll)`; `Lost` -> reset this output only;
   `Errored` -> drop frame, next frame takes the legacy wait; `Present` -> see mode decision below.
5. `on_vblank` (drm/mod.rs, after the sequence is read): `render_fence.on_vblank(seq)`:
   `Retry` -> nothing to re-arm (the watch survives); `Late` -> `loop_handle.remove(token)` and
   keep the previous image; `Idle`/`Wait` -> nothing.
6. `Present` or `Errored` or `Lost` -> the source is already removed by its own `PostAction::Remove`;
   drop the stored `RegistrationToken` without calling `remove`.

## Mode decision the integrator must take (found while designing this unit)

`Late` means "do not flip this frame". An atomic commit that already carries `IN_FENCE_FD` cannot be
retracted: the kernel waits on the fence and flips whenever it signals, which can be after the
retry budget. So the two designs are not equivalent:

- Mode A (recommended, matches this tracker): commit only on `Present`, with no `IN_FENCE_FD`.
  The fence is already signaled when the commit is built, so the loop never blocks and `Late`
  really means "never commit". Cost: one calloop wake per frame instead of a kernel-owned wait.
- Mode B (S3 literal, `IN_FENCE_FD` on the commit): `Late` cannot cancel the commit. Use it only
  with the tracker's `Late` treated as "the flip will happen late, count it", not as a drop, or
  pair it with a timed `Retry` that never commits before the fence. Decide before wiring; do not
  mix the two.

RENDER_PATH_V2 S3 target "0 blocking waits" holds for both modes.

## Verify (integrator)

- `cargo test -p flamewm-wm-wayland fence_tracker` (host, pure). Expected: 12 tests pass.
- The atomic test with `IN_FENCE_FD` must pass on the target GPU before mode B is default.
- Capture count of `frame_sync_wait` non-zero-ms calls in a 60 s matched run (S3 metric).
