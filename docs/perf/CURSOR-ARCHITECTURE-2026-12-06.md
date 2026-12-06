# Pointer architecture (DRM tty backend), 2026-12-06

Scope: how the pointer image and the pointer position reach the panel on the native DRM/KMS session
(`crates/flamewm-wm-wayland/src/drm/*`), and what changed to keep motion cheap on a low-end iGPU.
Nested (winit) behaviour is unchanged except where noted.

## Verified versus not verified

Verified here: the unit tests (`cargo test -p flamewm-wm-wayland --features drm --bin flamewm-wayland`:
631 pass; without the feature: 572 pass), the compile of both feature sets, and the smithay 0.7.0 source
for the plane-assignment rules quoted below.

Not verified here: any behaviour on the real Coradir (Bay Trail) panel. This machine has DRM nodes but
no `vkms` module (`/sys/module/vkms` is absent), and a live DRM session would take DRM master of the
user's display, so no frame was produced through the DRM path. Whether the i915 on the Bay Trail exposes a
usable cursor plane, and whether its atomic cursor moves are as cheap as the smithay path assumes, is
open until the `FLAMEWM-WAYLAND-POINTER` line is read on that machine.

## Ownership

| Concern | Owner | Where |
| --- | --- | --- |
| Client pointer image (`wl_pointer.set_cursor`, `wp_cursor_shape_v1`, XWayland) | smithay seat, delivered to `SeatHandler::cursor_image` | `handlers.rs` (`client_cursor_status`) |
| Effective image (decoration resize cursor wins over the client image) | `State::refresh_cursor_status` | `state/redraw.rs` (`cursor_status`) |
| Theme, size, named images, client cursor surface elements | `cursor::Cursors` | `cursor.rs` |
| Pointer path (hardware or software) and its element kind | `cursor::Cursors::decide_path`, once, from the first output | `cursor.rs`, `drm/outputs.rs` |
| Render flags for the path | `drm::frame_flags` | `drm/mod.rs` |
| Pending relative motion (accumulated between frames) | `drm::input::MotionBatch`, one per backend | `drm/input.rs`, `drm/mod.rs` |
| Frame planning (idle, draw, deferred behind a flip) | `state::frame_pacing` | `state/frame_pacing.rs` |
| Counters for the one-second report | `pointer_stats` | `pointer_stats.rs`, printed by `profile.rs` |

## Data flow

```
libinput PointerMotion ──► MotionBatch.push (sum of deltas, no scene work)
        │                  request_cursor_paint ──► wake ──► idle ──► render_all
        ▼
render_all ──► Drm::paint
                 ├─ plan every output (frame_pacing::plan_frame)
                 │    Idle ──► return (batch stays pending, nothing painted)
                 │    Deferred (flip in flight) ──► return (batch stays pending for the vblank)
                 │    Draw ▼
                 ├─ apply pending batch once: pointer move, focus, client wl_pointer.motion (1 per frame)
                 ├─ cursor elements rebuilt at the newest pointer position (Kind from the path)
                 ├─ scene: CursorOnly reuses the cached window/decoration/backdrop list,
                 │         Full rebuilds it (only when scene_dirty)
                 └─ draw_pass ──► render_frame(frame_flags(path)) ──► queue_frame (atomic commit)
                                    hardware: Kind::Cursor element goes to the cursor plane when smithay
                                              accepts it (fits the DRM cursor size, plane free, transform ok)
                                    software or rejected element: composed into the primary plane,
                                              damage tracked with the scene (old and new cursor rects)
vblank ──► render_all ──► the same path for the deferred batch (one motion, one frame per vblank)
```

## Which path is used when

| Condition | Path | Reason logged at startup |
| --- | --- | --- |
| first output has a cursor plane, `FLAMEWM_CURSOR` unset | hardware | `cursor-plane` |
| first output has no cursor plane | software | `no-cursor-plane` |
| `FLAMEWM_CURSOR=software` | software | `env-override` |
| `FLAMEWM_CURSOR=hardware`, plane present | hardware | `env-override` |
| `FLAMEWM_CURSOR=hardware`, no plane | hardware request, composed by smithay | `env-override-no-cursor-plane` |
| any other value | as if unset | |

The decision is taken once per process, by the first output that comes up (`Cursors::decide_path`),
and logged once as `flamewm-wayland: cursor output=<name> path=<hardware|software> reason=<...>
cursor_planes=<n>`. Later outputs keep it. This matches the scope of the DRM backend, which drives one
primary output for the cursor and shows the same scene on further connectors.

Fallbacks inside a hardware decision are smithay's own, per element and per frame: an image larger
than the DRM cursor size (`DRM_CAP_CURSOR_WIDTH/HEIGHT`, read by `device.cursor_size()`), a plane
already claimed by another element, or a rejected atomic test sends the cursor to the primary plane
(`smithay-0.7.0/src/backend/drm/compositor/mod.rs`, `try_assign_cursor_plane`, which returns `None` for
`element.kind() != Kind::Cursor` and for elements larger than the cursor size).

## Motion: what changed

Before: every libinput report called `render_all`, which applied the pending batch to clients
(`on_motion`, `wl_pointer.motion`) before deciding whether a frame was due. A pointer moving at 1 kHz
therefore cost up to 1 kHz of client motion events and hit tests, even while a flip was in flight.

After: the batch is applied inside `Drm::paint`, after the plan says a frame is drawn. A motion that
arrives while a flip is in flight stays batched for the vblank. The request the batch itself makes is
consumed by the frame that already shows the new position, so it does not cost a second paint.
Clients get at most one `wl_pointer.motion` per drawn frame (one per vblank at most).

Button, key and axis events still flush the batch first (`must_flush_before`), so ordering is unchanged.

## Cursor image changes

Before: a shape change (`refresh_cursor_status`) and every commit of the client's cursor surface called
`request_redraw`, which marks the scene dirty and rebuilds every window element and the backdrop.

After: both call `request_cursor_paint`. The cursor elements are rebuilt on every paint anyway, so the
new image shows on the next cursor-only paint without a scene rebuild. A commit is treated as a cursor
commit only when the surface is the client's current pointer image (`is_client_cursor_surface`).

## Out-of-band plane moves (not implemented)

The user asked for the hardware cursor to move from the input handler, without waiting for a render.
That was not implemented, for a concrete reason. `DrmCompositor` owns the plane state of its
primary and cursor planes (`current_frame`, `pending_frame`, the atomic test in `render_frame`). A
cursor position written directly to the plane (legacy `drmModeMoveCursor` or a private atomic commit)
is invisible to that state, so the next compositor commit can carry a stale position or skip the
move. Doing it safely means owning the cursor plane outside `DrmCompositor`, which is a new
pipeline, not a change inside this path.

What is implemented instead is the closest correct behaviour: a motion is applied to the newest
position at the next paint, and at most one paint is drawn per vblank. On a hardware cursor the paint
is a cursor-only commit (the scene is reused). Expected, not verified: smithay reports no primary-plane
damage for a plane-only move, so the GPU does no scene work. The latency from input to the panel is then
bounded by one refresh period plus the libinput dispatch. KWin's out-of-band cursor handling
(`.vendor/kwin-master`, `DrmOutput`) was named in the brief and not read in this pass; it is the
reference for the next unit if the Coradir run shows the one-refresh latency matters.

## Software cursor cost

With the software path (or no plane), the cursor is a plain element in the primary plane, so the
damage tracker repaints the old and new cursor rectangles with the scene (buffer age on DRM comes
from `DrmCompositor`). A cursor-only paint reuses the cached window list, so it rebuilds only the
cursor element and renders the damaged rectangles. Not measured on hardware.

## Clients and the pointer across applications

| Client | Path into this compositor | Status |
| --- | --- | --- |
| Wayland clients | `wl_pointer.set_cursor` surface, or `wp_cursor_shape_v1` (delegated by smithay in `protocols/compat.rs`), both reach `cursor_image` | surface commits repaint the cursor only; shape changes repaint the cursor only |
| XWayland (X11 apps) | XWayland's own cursor surface through `wl_pointer.set_cursor` (Xwayland is C code; not read here) | same path as Wayland clients; not run here |
| Theme and size | `XCURSOR_THEME`, `XCURSOR_SIZE` exported from the saved session theme (`cursor::export_session_theme`) before XWayland starts | shared by compositor-drawn and client-drawn cursors |
| Decoration resize cursors | `State::decor_cursor` overrides the client image while hovered | unchanged |
| Session lock | `session_lock.rs` sets the default named cursor and refreshes the status | cursor-only repaint |
| Per-output scale | `State::output_scale()` of the primary output | other connectors reuse it; not per-output |
| Hidden or unmapped client cursor | `CursorImageStatus::Hidden` returns no elements; a dead surface falls back to the default icon | unchanged |

Gaps that were not closed in this pass: per-output cursor scale on multi-monitor setups, and the
hotspot-only commit (a commit without a new buffer does not repaint; the next pointer motion does).

## Counters

`FLAMEWM_PROFILE_COMPOSE=1` prints one line per second:

```
FLAMEWM-WAYLAND-POINTER tick=N window=1000ms cursor=hardware|software motion_events_s=… motion_applied_s=…
  motion_per_frame=… paints_cursor_only_s=… paints_full_scene_s=… frames_queued_s=… cursor_plane_moves_s=…
```

| Field | Meaning |
| --- | --- |
| `motion_events_s` | libinput pointer reports accumulated per second |
| `motion_applied_s` | batches applied (client motion sent) per second; one per drawn frame |
| `motion_per_frame` | reports folded into one applied motion (the coalescing ratio) |
| `paints_cursor_only_s` | paints that reused the cached scene (motion, cursor image change) |
| `paints_full_scene_s` | paints that rebuilt the scene (window or desktop change, or a grab) |
| `frames_queued_s` | frames handed to KMS |
| `cursor_plane_moves_s` | frames queued from a cursor-only paint; on the hardware path these are plane moves |

Motion-driven scene rebuilds are the `paints_full_scene_s` that follow a motion. A split by cause is not
recorded; a motion that changes a titlebar hover or starts a grab still rebuilds the scene and shows up
there.

## Decision table (pure functions, unit tested)

| Input | Function | Result |
| --- | --- | --- |
| cursor plane present, no override | `cursor::choose_cursor_path` | hardware, `cursor-plane` |
| no cursor plane | `cursor::choose_cursor_path` | software, `no-cursor-plane` |
| override `software` / `hardware`, any case or spaces | `cursor::choose_cursor_path` | override wins |
| hardware kind | `cursor::scanout_kind` | `Kind::Cursor` |
| software kind | `cursor::scanout_kind` | `Kind::Unspecified` |
| hardware flags | `drm::frame_flags` | contains `ALLOW_CURSOR_PLANE_SCANOUT` |
| software flags | `drm::frame_flags` | same flags minus `ALLOW_CURSOR_PLANE_SCANOUT` |
| first output decides | `Cursors::decide_path` | decision once, `None` after |
| motion while a flip is in flight | `state::plan_frame` | `Deferred`, batch kept |
| motion with no flip in flight | `state::plan_frame` | `Draw`, batch applied in the paint |
| cached scene and no scene change | `state::scene_build` | `CursorOnly` |

## Next units

1. Run the DRM session on the Coradir with `FLAMEWM_PROFILE_COMPOSE=1` and read the `cursor=` field
   and the `reason=` in the startup log. Confirm which path the panel uses.
2. If the hardware path reports one cursor-only queued frame per motion at 60 Hz, the cursor is on the
   plane and the cost is the atomic commit only. If `paints_full_scene_s` is non-zero during pure
   motion, find the cause (it should be a grab or a titlebar hover).
3. Out-of-band cursor plane moves, ported from `.vendor/kwin-master` `DrmOutput` cursor handling, only
   if step 2 shows the one-refresh latency is a problem.
