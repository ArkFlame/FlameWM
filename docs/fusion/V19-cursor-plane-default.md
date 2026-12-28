# V19 cursor-plane default: can cursor-only motion skip the scene render?

Scope: source reading only. No build, test or cargo run. Nothing is flipped. The default stays
exactly as it is today: `FLAMEWM_CURSOR_PLANE_MOVE` is off unless set to `1`.

> **Status on `night/self-improve` (checked against source, 2026-12-27): default is still OFF.**
> `plane_move_enabled()` (`drm/cursor_plane.rs:298`) reads `FLAMEWM_CURSOR_PLANE_MOVE` and only
> `1`/`on`/`true` enable it; the unit test `plane_move_is_opt_in` pins that. The "bugs65t" section
> below describes a default-on change that is not in this branch's source. The gates it lists
> (`PlaneMoveGates`, `plane_move_failed`, `!paused`) are present, but the flip is not. Treat the
> "Applied in bugs65t" section as a proposal until that change lands with its tests. No tty or KMS
> run was done, so R1 to R6 are still open.

## Answer

Yes, the render-free plane move already exists and is correct in code. It is gated only by an
env opt-in. A default-on predicate is feasible with the guards below. It is a behaviour change
(today's default paints every cursor-only motion), so it is listed for user decision and is not
applied.

## How the pointer is drawn today (tty)

1. The path is chosen per output. `cursor.rs:137-149` `choose_cursor_path`, and
   `drm/cursor_plane.rs:84-117` `probe_verdict` / `path_for`. Hardware is the default when the
   output has a cursor plane that takes ARGB8888 with a non-zero cursor size. `FLAMEWM_CURSOR=software`
   always forces software. `Kind::Cursor` elements go to the plane in smithay when they fit.
   Otherwise smithay composes them into the primary plane.
2. Every pointer motion requests a frame. `state/redraw.rs:703-709` `request_pointer_motion_paint`
   calls `request_cursor_paint` when `pointer_motion_needs_frame` is true (`redraw.rs:757`), which is
   always on tty because `host_draws` is false there.
3. `request_cursor_paint` (`redraw.rs:428-459`) paces only resize, a dirty scene or a visible ring
   (`cursor_paint_paced`, `redraw.rs:764`). Plain cursor motion is unpaced, so each batch is one paint.
4. `drm/mod.rs:3001-3117` is the cursor-only routing inside `paint`:
   - `cursor_only = cached.is_some() && !scene_dirty` (3001).
   - `clear_ok` (3010-3014) requires no fast window, no snap ring, no marquee, and no marquee outputs.
   - Per output, `pointer_next.clipped_to(...)` (3021) makes an output the pointer never touches plan
     `Idle`. A hardware or software path switch is handled in `plan_path_switch`.
   - `plan_update` (3062) yields `PlaneMove`, `PlaneReload`, `PlaneHide` or `SoftwareDamage`.
   - A `PlaneMove` is written only if `plane_move_may_bypass` passes (3066-3078). That needs
     `plane_move_opt_in()`, Hardware path, identity transform, no frame queued, and no VRR change.
     `move_cursor_plane` (3099) then writes the CRTC position in one atomic commit.
   - On success, or on `Idle`, `frames.dirty` is cleared (3112-3117). Only when no callback or retry
     is owed.
5. `wanted = frames.dirty && queue_open && !paused` (`drm/mod.rs:3587`) decides whether the output is
   composed. So a cleared dirty flag means no `render_frame` and no `queue_frame` for that output.

The gap: `plane_move_opt_in()` (`cursor_plane.rs:294-298`) is false by default. With it off, a
`PlaneMove` plan falls to the render path (`plane_moved` stays false, dirty stays set). Every
cursor-only motion therefore composes a frame. This is the cost the V19 pointer audit reported.

## Compositor-side guards (already in smithay, read only)

`third_party/smithay/src/backend/drm/compositor/mod.rs:2548-2574` `move_cursor_plane` returns
`Ok(false)` and changes nothing unless all of these hold:
- atomic surface, active, no reset pending;
- no `next_frame`, `pending_frame` or `queued_frame`;
- no `commit_pending()`;
- the cursor plane is assigned in the current frame state (so a cursor that was composed into the
  primary plane is not moved);
- `Transform::Normal`, and the location differs from the current destination.

So a cursor that fell back to primary composition cannot be moved by mistake. The caller then takes
the render path. Failure logs once (`log_plane_move_error_once`).

## Gating conditions, existing and proposed

Existing, already in code and enforced by `plane_move_may_bypass` plus the caller:
- E1 `path == Hardware` (`cursor_plane.rs:311`), and the per-output verdict is `Hardware`
  (`drm/mod.rs:3032-3042`: an oversize image is software and never plans a move).
- E2 plan is `PlaneMove` (not reload, hide or software damage).
- E3 identity transform (`drm/mod.rs:3067`).
- E4 `!out.frames.queued` (flip in flight), and the compositor's own in-flight checks (E5 below).
- E5 `move_cursor_plane` preconditions above.
- E6 `!vrr_changing`.
- E7 cursor-only paint: cached scene, `!scene_dirty`, `clear_ok` (no ring, marquee, snap, fast window).
- E8 pointer lock: `plan_update` under `next.visible == false` never plans a move
  (`cursor_plane.rs` test `pointer_lock_motion_never_moves_or_damages_the_cursor`).

Proposed additions for a default-on predicate:
- P1 Explicit off switch: `FLAMEWM_CURSOR_PLANE_MOVE=0` disables it. Unset means default-on,
  `1` means on. This keeps a kill switch for drivers that misbehave.
- P2 `FLAMEWM_CURSOR != software` (the cursor path is hardware on this output, not overridden).
- P3 No software cursor on this output: `path_for` returned `Hardware` for it.
- P4 No screencopy cursor capture pending. A pending copy reads back the scene (`render/mod.rs:2441-2447`
  `readback_elements`). If a copy is queued, the plane move must not clear dirty, or the copy waits a
  frame. Reuse the pending-copy check the scanout veto uses (`drm/mod.rs:513-520`
  `screencopy_vetoes_output`). Simplest rule: any pending screencopy copy on any output disables the
  bypass for that pass.
- P5 Output not scaled: `output_scale() == 1.0` for the output, and `scale_milli == 1000` on the
  image. The code path handles scale (`output_local_origin`), but default-on should be conservative.
- P6 Output identity transform (already E3), and no rotation or flip.
- P7 Plane present and ARGB verdict (already E1).

Proposed predicate, to be implemented only after user decision:

```
fn plane_move_default_on(env: Option<&str>) -> bool // in cursor_plane.rs
  match env { Some("0") => false, Some("1") => true, _ => true }
// and in drm/mod.rs, per output, in addition to plane_move_may_bypass:
  plane_move_enabled
  && path == Hardware && verdict == Hardware
  && output_scale == 1.0 && identity transform
  && !pending_screencopy_any
  && !out.frames.queued && !vrr_changing
```

The env-only `plane_move_opt_in()` stays the entry point. Only its default value changes, so the
decision is one line plus the P4 and P5 guards in `drm/mod.rs`.

## Risks

- R1 Timing. `move_cursor_plane` commits outside the vblank cadence, so the pointer moves on the next
  atomic commit rather than on a flip. Driver-dependent; expect at most one-frame differences, not
  visual corruption. Not measured.
- R2 Driver quirks. Some drivers reject plane moves (`Ok(false)` or error). The fallback is the render
  path, so correctness holds, but a driver that accepts the commit and ignores it would show a stuck
  cursor. Needs a per-GPU check.
- R3 Frame callbacks. A plane move clears dirty only when no callback is owed (3113). A frame callback
  is still delivered on the next real frame. Client-visible timing could shift slightly.
- R4 Pixel identity. The plane position is computed by `output_local_origin` (scale 1 is identity).
  A render at a fractional origin could differ by a pixel. P5 removes this for scaled outputs.
- R5 Screencopy. Without P4 a pending copy could be starved for one cycle. P4 handles it.
- R6 Nothing here has been run. Pixel and frame-time claims need a capture on tty with the flag
  on and off, measured with the scoped perf method, before the default flips.

## Decision needed (user)

1. Approve default-on with P1 to P7, or keep opt-in.
2. Approve a measured A/B on tty (flag off vs on) for frame time and visual identity, through the
   capture lock. No default flip before that evidence.

## Not changed in this unit

- `drm/mod.rs`, `render/**`: read only.
- Default of `FLAMEWM_CURSOR_PLANE_MOVE`: unchanged (off).

## Applied in bugs65t

Why it was off: the gate came with the V14 wiring (`23dbc99f4`, `d7e4d80b0`), committed UNBUILT and
UNTESTED on hardware. The docs made the opt-in a decision for the user (this file). Nothing
measured the bypass on a real CRTC.

Audit against `.vendor/kwin-master` and smithay `move_cursor_plane`:
- KWin also refuses to commit while a page flip is pending (`drm_commit_thread.cpp`: "the commit would
  fail with EBUSY, wait until the pageflip is done"). Our `frame_in_flight` gate matches that.
- Smithay updates `current_frame` dst.loc on success, so the next full commit keeps the moved position.
  Smithay returns `Ok(false)` for every "not taken" case (transform, no plane config, equal location,
  `TestFailed`). `Err` is a real commit failure.
- Hotspot is inside `cursor::cursor_origin`, so the plane origin is the image top-left. Oversize images
  are software by `verdict_for_image` and never plan a move.

Defects fixed:
1. Screencopy: a pending copy waits for a render. A plane move cleared `dirty` and starved it. Now
   `screencopy_pending` blocks the bypass.
2. VT away: `paused` blocks the bypass, so no commit runs without DRM master.
3. Mixed scale: the plane takes the output scale, the image takes the global scale. A mismatch now
   renders instead (`scale_matches`).
4. Commit error: `Err` now sets `plane_move_failed` for that output (sticky, render path after that).
   It logs once process-wide (`log_plane_move_error_once`).
5. Resume: `cursor_snapshot` is reset when planes are re-evaluated. Without this, a plan of `Idle`
   could leave the pointer off the output until the next motion.

Checked, no change needed:
- Pointer motion alone does not rebuild the scene: `motion_needs_scene` is hover-button change only.
  Plain motion takes `MotionPaint::Pointer` (`input/pointer.rs`).
- Client cursor and shape changes are `PlaneReload`, which renders. Hide is `PlaneHide`, which renders.
- Rotation and flip (non-identity) render. Pointer lock hides the plane.

Open (not changed):
- Input latency: `state.motion` is applied only inside `Drm::paint` (`drm/input.rs`
  `apply_motion`). A pass that defers every output (a flip in flight) leaves the pointer position and
  `wl_pointer.motion` waiting for the vblank that clears it. Fixing this changes client event
  cadence and needs a measured A/B first.
- Untested: no tty, KMS or virtual-KMS run. Plane-move frame time and visual identity are still to be
  measured with the capture lock (R6).
