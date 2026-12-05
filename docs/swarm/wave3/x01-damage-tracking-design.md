# x01 damage tracking and frame pacing: design

Scope: `crates/flamewm-wm-wayland` nested winit render path, with the tty path as the
reference implementation of the same rule. Reference: `.vendor/smithay-master`.

## Current structure (file:line)

| Where | Role |
| --- | --- |
| `state/frame_pacing.rs:6-34` | Typed `FrameDecision` / `plan_frame`: zero paints for an idle tty output. |
| `state/frame_pacing.rs:39-54` | `SceneBuild::CursorOnly` versus `Full`. |
| `state/redraw.rs:14-29` | `request_paint` (scene dirty) versus `request_cursor_paint` (repaint only). |
| `state/redraw.rs:129-169` | `WINIT_FRAME_INTERVAL` coalescing and the frame timestamp. |
| `render/gl_probe.rs:43-61` | Pure `buffer_age_probe_allowed` and `frame_age` (cursor-only age 1). |
| `render/mod.rs:773-815` | `render_frame`: the nested winit frame opportunity and its inline gate. |
| `render/mod.rs:817-1042` | `render_into`: element build, damage draw, submit, callbacks, scene cache. |
| `render/mod.rs:988-1020` | `state.damage.render_output(...)` and the no-op-motion age-0 fallback. |
| `render/mod.rs:1027` | `backend.submit(damage.as_deref())` on every paint. |
| `drm/mod.rs:334-337` | TTY path consumes `take_scene_dirty()` and `scene_build`. |

## Counted problems

1. The nested gate is one inline condition (`render/mod.rs:787-793`). The tty backend has a typed
   decision (`frame_pacing.rs:24`); the nested path has none, so the "zero frames when nothing
   changed" rule cannot be tested without a window system. One rule, two representations.
2. `render_into` recaptures the desktop backdrop and the dock backdrops on *every* nested paint
   (`render/mod.rs:835` and `:837`), two renderer passes before the damage decision is made, even
   for a cursor-only frame that reuses the cached scene (`:869-889`).
3. `backend.submit` is called once per paint (`render/mod.rs:1027`) unconditionally. Smithay's
   tracker reports `damage: None` when nothing is damaged (`.vendor/.../damage/mod.rs:365-368`),
   so an unchanged frame still performs a swap/present and drives callbacks.
4. Repeated pointer motion at the same pixel has no element damage; `render/mod.rs:1013-1019`
   re-renders with age 0, i.e. a full repaint for a frame whose pixels are identical.
5. Frame callbacks go out on every submitted frame (`render/mod.rs:1027` then `:1031`). An idle
   client is woken at the refresh rate even when its surface never changes.

Visual contract: every step must leave the presented pixels byte-identical. Steps may reduce *how
often* a frame is submitted, never what a submitted frame contains.

## Reference port (path + choice)

`.vendor/smithay-master/src/backend/renderer/damage/mod.rs`:

- `:326-371` `OutputDamageTracker::render_output(age, elements, clear)` returns
  `RenderOutputResult::skipped` when `self.damage` is empty (`:365-368`).
- `:742-761` an age with no matching old damage expands damage to the whole output; this is why
  age 0 is the safe fallback and age 1 with a proven swap is the damage-only path.
- `:435-469` `damage_output` can compute the same decision without rendering.

Choice: port the *semantic decision*, not the code. FlameWM keeps its own `state.damage`
`OutputDamageTracker` and its `Elem` render-element enum; step 2 adds a small pure predicate that
maps smithay's "damage empty" result to "no submit owed" instead of copying the tracker. No
`.vendor` file becomes a dependency or runtime input. No new dependency is introduced.

## Target design

One typed decision per backend, both pure and unit-tested:

- tty: `plan_frame` already decides `Idle` / `Draw` / `Deferred` from queue, dirty, callback and
  pause state. Keep it as the authority.
- nested: `NestedFrame` / `nested_frame(scene_dirty, dump_pending, locked, host_draws_pointer)`
  decides `Idle` / `Paint`. Step 1 introduces it; later steps add callback and damage inputs.
- The damage decision stays a property of smithay's tracker result, consumed through one typed
  predicate in `frame_pacing`, so no render-module local condition can bypass it.
- Scene rebuild and backdrop recapture happen only on `SceneBuild::Full`; a cursor-only paint
  reuses the cached element list and touches only cursor rectangles via age 1.
- A paint with no damage and no callback owed ends at the decision: no submit, no present, no
  callbacks. That is the "zero frames when nothing changed" state.

## Steps (each compiles alone)

### Step 1 — typed nested frame facade (implemented, UNBUILT)

- `state/frame_pacing.rs:257-281`: add `NestedFrame` and the pure `nested_frame` decision.
- `state/frame_pacing.rs:285-306`: add three tests covering idle, each owed input and a combination.
- `state/mod.rs:6`: re-export the new facade ungated so the nested path does not need the `drm`
  feature.
- `render/mod.rs:786-797`: `render_frame` calls the facade instead of the inline condition. The
  four inputs are identical, so behaviour and pixels are unchanged.

Compile check: all four items are private to the crate; no new dependency, no feature-gate change.
Rollback: revert those four hunks. No runtime state is introduced, so deletion is a complete undo.

### Step 2 — port smithay's empty-damage decision (planned)

Add `submit_needed` next to `frame_age` in `gl_probe.rs`, taking `result.damage.is_none()`, the
cursor-only fallback outcome and a "client callback owed" flag. Only call `backend.submit` when it
returns true. Keep the age-0 fallback for cursor-only no-op motion until step 4. Compile alone:
pure function plus one call site. Rollback: keep calling `submit` unconditionally.

### Step 3 — move backdrop recapture behind the full build (planned)

Use `frame_pacing::scene_build(cached, scene_dirty)` in `render_into` and guard the two
`refresh_*_backdrop` calls with `SceneBuild::Full`. Cursor-only frames then reuse cached pixels.
Compile alone: one new import and two guards. Rollback: remove the guards.

### Step 4 — retire the age-0 no-op cursor repaint (planned)

When smithay returns no damage on a cursor-only frame, skip the draw but still report full damage
to the swap, so the back buffer is never presented undrawn. Compile alone: one branch in
`render/mod.rs:1013-1019`. Rollback: restore the second `render_output` call.

### Step 5 — callback budget (planned)

Track outstanding frame callbacks per surface and pass `has_callback` into the nested decision,
mirroring `plan_frame`. Idle surfaces then get no callback and no frame. Compile alone: one field
and one argument. Rollback: pass `true` for `has_callback`.

## Verification status

Nothing in this design was built or tested. All edits are marked UNBUILT; the orchestrator runs
the build and tests after the batch lands.
