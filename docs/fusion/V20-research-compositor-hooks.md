# V20 compositor hooks: partial source research

Status: BLOCKED / incomplete. This is source inspection, not runtime proof. The
requested complete seven-compositor comparison and exact integration hooks are
not established by the evidence below. No scheduler or snapshot exists merely
because it is proposed here. FlameWM workspace version: 0.2.47
(`Cargo.toml:6`). Vendor code is reference only.

## Evidence and classifications

The classifications describe the applicability of the inspected mechanism to
V20, not an assertion that V20 is implemented.

| Source and revision | Evidence and prerequisites | Classification and FlameWM applicability |
| --- | --- | --- |
| KWin `b5e89065b36546f0f815ae00214615c42d671877` | `src/scene/workspacescene.cpp:395` describes fullscreen scanout as one or more items covering the screen; `src/scene/scene.cpp:209,438,557` has scene and item scanout candidates. The cited workspace scene file is GPL-2.0-or-later. Candidate selection is not a proof of focus or actual presentation. | DEFERRED: independently use existing scene visibility, not copied code; exact backend eligibility and lifecycle still need tracing. |
| wlroots `efb9f030bec155eadbca6207b7345ee126728425` | `types/scene/wlr_scene.c:2498-2505` tries direct scanout only for one render-list entry, no color transform or gamma LUT, and no damage highlight; `scene_entry_try_direct_scanout` at 2111 applies further checks. Repository `LICENSE` is MIT. | DEFERRED: scanout can be a useful independent rendering result, but is neither required nor sufficient for focused fullscreen policy. Do not turn failure to scan out into invisibility. |
| Smithay, revision unknown: `.vendor/smithay-master` has no readable checkout HEAD | `src/backend/drm/compositor/mod.rs` contains DRM scanout buffer and compositor machinery; `Cargo.toml:5` specifies MIT. | DEFERRED: plane eligibility and visible-element results need full caller and backend inspection before use. |
| Gamescope `4c506b04cd1752271b0cd9ad53e959d7136e51f9` | `src/steamcompmgr.cpp` contains fullscreen handling; repository `LICENSE` is BSD-2-Clause. Exact focus, occlusion, power and scanout decision paths remain unverified. | DEFERRED. |
| COSMIC, revision unknown: `.vendor/cosmic-epoch/.git/HEAD` points to master; its revision was not established | `cosmic-comp/src/backend/kms/surface/mod.rs:1510` handles fullscreen render data; `cosmic-comp/Cargo.toml:4` is GPL-3.0-only. | DEFERRED: inspect the render and shell callers before characterizing behavior. No code copying. |
| Mutter, Hyprland | Web source retry below; both fetched from moving `main`, without a verified commit. | DEFERRED: useful mechanisms, not evidence of FlameWM behavior. |
| FlameWM Wayland | `src/xwayland_fullscreen.rs:classify` distinguishes explicit and inferred fullscreen intent; the source says the classifier itself has no caller in this build. `transition` is separate. `src/scene.rs:fullscreen_top_on` walks scene state for a DRM paint-path use. `src/state/focus.rs:set_focus` owns window focus; `src/session_lock.rs` has lock state and `lock` handling. | ALREADY PRESENT: individual facts and related mechanisms, not a complete V20 eligibility proof. Geometry or inferred intent alone is UNSAFE as proof of actual visible fullscreen. |
| FlameWM X11 | `src/wm/window_ops.rs:set_fullscreen` and `focus_with_stacking` are WM-side state transition hooks. `src/wm/client_state.rs:publish_window_state` publishes client state. `flamewm-render-x11/src/app/live_backdrop.rs:read_session_locked` reads the root lock property. | ALREADY PRESENT: independent state facts; UNSAFE to treat a renderer projection or a client fullscreen property as authoritative visibility. |
| FlameWM shell | `crates/flamewm-shell/src/game_mode.rs:focused_fullscreen` only checks a pair `(focused, fullscreen)`. | ALREADY PRESENT as a shell decision; UNSAFE for V20 boost because it does not establish mapped, visible, output-covered and powered state. |

## Proposed snapshot boundary, not yet an implemented API

The intended consumer should receive one generation-keyed
`WindowResourceSnapshot` or delta from the WM authority, not start an
independent per-window timer or perform a new occlusion traversal. Candidate
Wayland integration points are `state/focus.rs:set_focus`, fullscreen and
map/unmap transitions, scene visibility updates, output power/session activity,
and `session_lock.rs:lock` plus unlock. Candidate X11 integration points are
`wm/window_ops.rs:focus_with_stacking` and `set_fullscreen`, plus manage,
unmanage, workspace, stacking, output and lock transitions. These are
invalidation inputs, not a proven single emission point: the complete
transaction/flush callers and their ordering still need inspection. Do not
emit halfway through a transition.

Minimum proposed facts: generation and backend epoch; stable window identity
with lifetime generation; verified process identity including process start
time and ownership/ambiguity status; mapped/alive; keyboard-focused; workspace
and current-workspace visibility; fullscreen intent and its explicit/inferred
provenance; window and output geometry in a labelled common coordinate space;
output identity and powered/active state; visibility/occlusion as
visible/occluded/unknown from existing authoritative scene information;
session locked and VT/session active as true/false/unknown; destruction or
removal. Multi-output relationships require per-output coverage and power.
Direct-scanout eligibility, if surfaced at all, is a separate optional
rendering fact, not a policy substitute. Unknown evidence must not promote a
window. The exact representation, source, generation invalidation and delivery
contract remain unverified.

## Web retry: Mutter and Hyprland

Fetched 2026-12-11. The requested `web_fetch_exa` tool was not exposed in this
session; the URLs below were fetched and indexed directly instead. These are
moving branch URLs, not reproducible revision pins. File-level licence is
stated only where verified; no upstream code is copied into FlameWM.

### Mutter

- [`meta-window-actor.c`](https://gitlab.gnome.org/GNOME/mutter/-/raw/main/src/compositor/meta-window-actor.c):
  `update_is_effectively_visible` considers mapped clones, mapped and obscured
  surface counts, and actor mapping; it changes the window's suspend inhibition
  when the result changes. Its default `meta_window_actor_real_get_scanout_candidate`
  returns null and the public method dispatches to the subclass. This is not a
  verified fullscreen-unredirect path; that specific historical behavior remains
  untraced. The separately fetched
  [`meta-window-actor-x11.c`](https://gitlab.gnome.org/GNOME/mutter/-/raw/main/src/compositor/meta-window-actor-x11.c)
  is GPL-2.0-or-later per its header.
- [`meta-compositor-view-native.c`](https://gitlab.gnome.org/GNOME/mutter/-/raw/main/src/compositor/meta-compositor-view-native.c):
  `find_scanout_candidate` and `try_assign_next_scanout` gate and assign a
  surface to the stage view; an effectively obscured surface is rejected.
  This file's header says GPL-2.0-or-later. A candidate is a rendering
  optimization, not evidence of focus or a successful presentation.
- [`clutter-frame-clock.c`](https://gitlab.gnome.org/GNOME/mutter/-/raw/main/clutter/clutter/clutter-frame-clock.c):
  `clutter_frame_clock_schedule_update` schedules frame work;
  `clutter_frame_clock_inhibit` increments an inhibition count and the source
  dispatches the frame clock. This illustrates why a scheduler snapshot must
  not depend solely on a frame being rendered. File-specific licensing was not
  verified; the repository's
  [`COPYING`](https://gitlab.gnome.org/GNOME/mutter/-/raw/main/COPYING)
  contains GPL version 2 text and is not proof that every file has identical terms.

### Hyprland

- [`Compositor.cpp`](https://raw.githubusercontent.com/hyprwm/Hyprland/main/src/Compositor.cpp)
  initializes separate focus, workspace and window state owners; initialization
  alone does not establish event ordering.
- [`Window.cpp`](https://raw.githubusercontent.com/hyprwm/Hyprland/main/src/desktop/view/window/Window.cpp)
  connects backend map, unmap, commit and destroy events to window methods;
  unmap handles an existing fullscreen state. The initially requested
  `src/desktop/view/Window.cpp` URL returned 404; the nested path is current
  in the fetched branch.
- [`FullscreenHandler.cpp`](https://raw.githubusercontent.com/hyprwm/Hyprland/main/src/managers/fullscreen/handler/FullscreenHandler.cpp)
  sets true fullscreen to the monitor's logical box, while maximization uses
  the workspace work area. It also adjusts whether other windows may be above
  fullscreen; coverage alone is not an occlusion proof.
- [`Renderer.cpp`](https://raw.githubusercontent.com/hyprwm/Hyprland/main/src/render/Renderer.cpp)
  checks `canAttemptDirectScanoutFast`, attempts monitor scanout and returns on
  success; failure can leave scanout. Thus scanout is separate from fullscreen
  policy and must not determine visibility.
- The repository [`LICENSE`](https://raw.githubusercontent.com/hyprwm/Hyprland/main/LICENSE)
  is BSD-3-Clause; file-specific exceptions were not independently checked.
  These observations are DEFERRED reference material for an independent
  implementation, not a dependency or a completed FlameWM feature.

## Additional local documentary evidence

The handoff for this retry restricts local reads to docs. Therefore these are
prior documentary citations, not a fresh inspection of the cited source or proof
that line numbers still match this concurrently edited checkout:

| Fact | Existing documentary citation | Limit |
| --- | --- | --- |
| X11 initial and updated fullscreen state | `crates/flamewm-wm-x11/src/wm/manage.rs:183-197`, `wm/events.rs:1020-1032,1059-1100`, `wm/client_state.rs:60-74`, cited in `docs/fusion/V20-research-desktops-x11-power.md:21` | No mapping to a complete snapshot or settled batch. |
| X11 workspace visibility ordering | `crates/flamewm-wm-x11/src/wm/workspace.rs:17-19`, cited in `docs/X11-FREEZE-INVESTIGATION.md:184`: `apply_workspace_visibility` returns before server ungrab | Does not establish full focus, stacking or emission ordering. |
| Authority | `docs/ARCHITECTURE.md:26-39,52-63` assigns X11 state to the WM, not WebRender | Does not identify an output-power or occlusion source. |

No exact per-struct field list, authoritative visibility/power source, or single
settled event-batch emission boundary per backend can be established from
these citations. Inventing one would risk premature emission or unsafe
throttling. Until the current backend loops, asynchronous transitions and
struct definitions can be read, these remain explicitly **UNRESOLVED**, not
implemented or selected. Unknown visibility or power must not authorize a cap.

## Remaining research

Trace exact fullscreen coverage, visibility, focus, output power, lock/VT pause
and direct scanout decisions for each requested compositor, including callers,
revision and file-level licences. Trace FlameWM Wayland and X11 event-to-flush
paths, existing visibility and power sources, session-core integration, and
identity verification before selecting a single snapshot emission boundary.
Pin and recheck the fetched upstream revisions, complete Mutter unredirect and
licence tracing, and confirm Hyprland scanout prerequisites and file licences.
The docs-only restriction prevents the required fresh local source trace and
exact field/line list; a follow-up needs permission to read source. No build,
test, runtime observation, installation, or git command was run.
