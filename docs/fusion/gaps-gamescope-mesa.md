# Gaps: gamescope, mesa, libdrm, libinput vs FlameWM DRM and input

Scope: `crates/flamewm-wm-wayland/src/drm/` and `src/input/`. Evidence is grep and Read only; no
cargo, fmt, clippy, test or build was run. Upstream paths are under `.vendor/`.

## Reference availability

| Upstream | Present | Note |
| --- | --- | --- |
| `.vendor/gamescope` | yes | full source |
| `.vendor/libdrm` | yes | `xf86drmMode.c`, `include/drm/drm_mode.h` |
| `.vendor/libinput` | yes | full source, `quirks/` present |
| `.vendor/mesa` | no | only `docs/` is in the checkout; no `src/vulkan/wsi`, `src/egl`, `src/gbm`. Mesa rows below are UNVERIFIED. Fix: `git clone --depth 1` into `.vendor/` |
| `.vendor/wlroots` | yes | used as the in-tree KMS/modifier/tearing reference |
| `third_party/smithay` | yes | the smithay tree the crate builds against (not `.vendor/smithay-master`) |

## Gap table

Status: COVERED (parity by reading), PARTIAL, GAP, DONE-HERE (implemented in this unit, not wired).

### DRM: planes, scanout, modifiers

| Upstream symbol | FlameWM location | Status | Gap |
| --- | --- | --- | --- |
| `gamescope/src/Backends/DRMBackend.cpp` commit path: `flags \|= DRM_MODE_PAGE_FLIP_ASYNC` when `async \|\| g_bForceAsyncFlips` (~L3309) | `drm/pacing.rs` `PresentationMode::Async`/`AdaptiveAsync` (L23-27, L157) | GAP | FlameWM schedules async frames but never sets the flip flag. `rg PAGE_FLIP_ASYNC` is empty in `crates/` and `third_party/smithay`. wlroots marks the same case with `drm.c:648 page_flip->async = flags & DRM_MODE_PAGE_FLIP_ASYNC` and checks caps at `drm.c:124,126` (`DRM_CAP_ASYNC_PAGE_FLIP`, `DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP`). Next: read smithay `DrmCompositor` commit flags. If smithay has no hook, use a raw `drmModeAtomicCommit` with the flag in `drm/outputs.rs`, after a cap probe. |
| `gamescope` `IsVRRActive`/`SupportsVRR` (DRMBackend.cpp L466-478) and `VRR_ENABLED` set (L1795) | `drm/mod.rs` `vrr_decision` (L483), `VrrSupport` (L115), cache (L696-699) | COVERED (grep-level) | none found at grep level; no line-by-line read. |
| `gamescope` DRMBackend.cpp L687-697: IN_FORMATS blob into `wlr_drm_format_set` | smithay `DrmCompositor` parses plane formats | COVERED (by smithay) | none. |
| `gamescope` DRMBackend.cpp L1910-1925: check format+modifier against the set, then "KMS requires all planes to have the same modifier" | `drm/outputs.rs` modifier handling (about 40 hits), `dmabuf.rs` | PARTIAL | the same-modifier-per-plane rule is not named in FlameWM. Check before a multi-plane import. |
| `wlroots/backend/drm/atomic.c:51` `atomic_commit` and `drm.c:1010` tearing branch | as above | reference | use as the model for the async-flip unit. |
| `libdrm/include/drm/drm_mode.h:1125` `DRM_MODE_PAGE_FLIP_ASYNC 0x02`; `xf86drmMode.c:286` `drmModeAddFB2WithModifiers` | none in crate (smithay wraps libdrm) | COVERED (indirect) | none; a raw flag needs a direct libdrm call, see the GAP row above. |
| `wlroots/render/egl.c:98,130` `get_egl_dmabuf_modifiers` | `dmabuf.rs` modifier negotiation | reference | compare the external-only handling against `egl.c:130`. |
| mesa `wsi_common_wayland.c` modifier and present-mode lists; `platform_wayland.c` dmabuf modifier query; `gbm.c` `gbm_bo_create_with_modifiers2` | none | UNVERIFIED | source absent in `.vendor/mesa`. Re-check after the clone. |

### Frame pacing and tearing policy

| Upstream symbol | FlameWM location | Status | Gap |
| --- | --- | --- | --- |
| `gamescope/src/steamcompmgr.cpp` L3584-3604: per-focus dynamic refresh target (`steamcompmgr_window_should_refresh_switch`, `HackTemporarySetDynamicRefresh`) | VRR is eligibility per output (`drm/mod.rs` L480-484) | GAP (design) | no content-driven refresh switch. Low priority: it is a feature, not a defect. |
| `gamescope/src/steamcompmgr.cpp` L9584 `GAMESCOPE_ALLOW_TEARING` atom | no X11 property read | GAP (low) | a per-window tearing opt-in. Needs the XWayland property path in `xwayland.rs`. |

### Input: libinput gestures, touch, tablet

| Upstream symbol | FlameWM location | Status | Gap |
| --- | --- | --- | --- |
| `libinput/src/evdev-mt-touchpad-gestures.c` `tp_gesture_post_events` (L2043) and `tp_gesture_handle_state_*` (L1576-1659) | `input/keyboard.rs` `process_input` `_ => {}` (about L141) | DONE-HERE, not wired | Every `GestureSwipe*`, `GesturePinch*`, `GestureHold*` event is dropped. The new `input/swipe.rs` classifies three- and four-finger swipes. Wiring is in `docs/fusion/hunks/input-swipe-wire.md`. |
| `libinput/src/libinput.c` `touch_notify_touch_down` (L2706), `evdev-fallback.c` L383 | `state/mod.rs` seat setup (L704-714) adds keyboard and pointer only | GAP | no `seat.add_touch()`, so touchscreens never reach clients. smithay `input/mod.rs:692 add_touch`. A shared-file unit: seat plus `TouchDown/Up/Motion/Frame/Cancel` arms. |
| `libinput/src/evdev-tablet.c` tool and proximity handling | `protocols/compat.rs` L134 `impl TabletSeatHandler for State {}` only | GAP | no `TabletManagerState::new` global, so tablet-v2 is not advertised. smithay `wayland/tablet_manager/mod.rs:115 new`. |
| smithay `wayland/pointer_gestures.rs:388` `PointerGesturesState::new` | not instantiated | GAP | `zwp_pointer_gestures_v1` is not advertised, so clients cannot receive swipe or pinch. Pair this with the wiring above. |
| `libinput/src/evdev-mt-touchpad.c` `tp_palm_detect` (L1073) | libinput default | COVERED (by libinput) | none; FlameWM does not override palm rejection. |
| `libinput/quirks/*.quirks`, `libinput/src/quirks.c` | `drm/input.rs` `apply_pointer_acceleration` (L280-301) only sets speed and profile | PARTIAL | no tap, natural-scroll or click-method settings are applied. The settings file has no keys for them, so a new setting is a contract change. |

## Recommended order

1. Wire `input/swipe.rs` (hunk file). Small, self-contained, gives gesture-driven WM actions.
2. Add `seat.add_touch()` and the touch arms. This is the largest user-visible gap.
3. Add `PointerGesturesState` and `TabletManagerState` globals with their `process_input` arms.
4. Add the async flip flag after reading smithay's commit path. Gate it behind a capability probe, and
   use `pacing.rs` `Async` only when the probe passes.
5. Mesa: clone `.vendor/mesa` source (shallow) and fill the UNVERIFIED rows.

## Verification status

- Static reading only. The new `swipe.rs` has 8 host tests, not run. It is not compiled, because
  `input/mod.rs` does not declare it yet.
- Nothing here claims a runtime or frame result.
