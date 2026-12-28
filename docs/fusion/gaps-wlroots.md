# Vendor scout: wlroots, sway, labwc vs FlameWM

Scope: `.vendor/wlroots` (efb9f03), `.vendor/sway` (c320345), `.vendor/labwc` (c6a55f3). All three are present locally.
Method: symbol names were located with `rg` on the vendor trees and cross-checked against `crates/flamewm-wm-wayland/src`
with `rg`. Smithay 0.7.0 (the pinned crate, from `~/.cargo/registry`) was read for the protocol modules it offers.
Only symbol and file locations were verified. Upstream function bodies were not read in full, so no behavioural
equivalence is claimed beyond what the names and grep hits show.

Status vocabulary follows docs/VENDOR_FUSION_CAMPAIGN.md. `EQUIV` = FlameWM has the mechanism by another route.
`PARTIAL` = some of it exists. `OPEN` = nothing found. `STAGED` = code written, not yet registered or wired.

## 1. Protocol globals

| Protocol | Upstream reference (file : symbol) | FlameWM today | Status |
|---|---|---|---|
| ext-idle-notify-v1 | wlroots `types/wlr_idle_notify_v1.c` : `wlr_idle_notifier_v1_create`, `..._notify_activity`, `..._set_inhibited`; labwc `src/idle.c` : `idle_manager_create`, `handle_idle_inhibitor_new` | none (grep: no idle_notify). Has idle-inhibit and DPMS timer only | STAGED: `protocols/idle_notify.rs`, hunk in `docs/fusion/hunks/idle_notify.md` |
| wp-content-type-v1 | wlroots `types/wlr_content_type_v1.c` : `wlr_content_type_manager_v1_create`; smithay 0.7 `wayland/content_type` | none | OPEN (smithay module exists; no FlameWM code yet) |
| wp-tearing-control-v1 | wlroots `types/wlr_tearing_control_v1.c` : `wlr_tearing_control_manager_v1_create`, `tearing_control_handle_set_presentation_hint`; sway `desktop/tearing.c` : `handle_new_tearing_hint`, `handle_tearing_controller_set_hint`; labwc `src/tearing.c` : `handle_tearing_new_object` | none (no "tearing" symbol in src) | OPEN |
| xdg-system-bell-v1 | wlroots `types/wlr_xdg_system_bell_v1.c`; smithay `wayland/xdg_system_bell.rs` | none | OPEN |
| xdg-dialog-v1 | wlroots `types/wlr_xdg_dialog_v1.c` | none | OPEN (not in smithay 0.7) |
| xdg-toplevel-icon-v1 | wlroots `types/wlr_xdg_toplevel_icon_v1.c`; smithay `wayland/xdg_toplevel_icon.rs` | none | OPEN |
| xdg-toplevel-tag-v1 | wlroots `types/wlr_xdg_toplevel_tag_v1.c`; smithay `wayland/xdg_toplevel_tag.rs` | none | OPEN |
| wlr-gamma-control-v1 | wlroots `types/wlr_gamma_control_v1.c` : `wlr_gamma_control_manager_v1_create`, `wlr_gamma_control_v1_apply`; wlr_scene.c `scene_output_state_attempt_gamma` | `protocols/gamma.rs` computes Night Shift ramps (math only); no global found by grep | PARTIAL (math present, protocol global missing) |
| wlr-output-management-v1 | wlroots `types/wlr_output_management_v1.c` : `wlr_output_manager_v1_create`, `manager_handle_create_configuration` | none | OPEN |
| wlr-foreign-toplevel-management-v1 | wlroots `types/wlr_foreign_toplevel_management_v1.c`; labwc `src/foreign-toplevel/foreign.c` : `foreign_toplevel_create` | ext-foreign-toplevel-list only (`handlers.rs` delegate_foreign_toplevel_list) | PARTIAL |
| ext-workspace-v1 | wlroots `types/wlr_ext_workspace_v1.c`; labwc `src/workspaces.c` | none | OPEN |
| ext-data-control-v1 / wlr-data-control-v1 | wlroots `types/wlr_ext_data_control_v1.c`, `wlr_data_control_v1.c` | none (primary-selection and clipboard only) | OPEN |
| text-input-v3 / input-method-v2 | wlroots `types/wlr_text_input_v3.c`, `wlr_input_method_v2.c`; sway `input/text_input.c`; labwc `src/input/ime.c` | text-input-v3 advertised (`init_text_input_protocols`); input-method-v2 advertised to unsandboxed, unlocked clients (`input/input_method.rs`), key pass-through through smithay patch 12. Code-complete, not yet run on a live fcitx5/IBus session | CODE-DONE, UNVERIFIED |
| virtual-keyboard-v1 / virtual-pointer-v1 | wlroots `types/wlr_virtual_keyboard_v1.c`, `wlr_virtual_pointer_v1.c` | none | OPEN |
| keyboard-shortcuts-inhibit-v1 | wlroots `types/wlr_keyboard_shortcuts_inhibit_v1.c` | none | OPEN (matters for VMs and games) |
| pointer-gestures-v1 / pointer-warp-v1 | wlroots `types/wlr_pointer_gestures_v1.c`, `wlr_pointer_warp_v1.c` | none | OPEN |
| alpha-modifier-v1 | wlroots `types/wlr_alpha_modifier_v1.c`; smithay `wayland/alpha_modifier` | none | OPEN |
| single-pixel-buffer-v1 | wlroots `types/wlr_single_pixel_buffer_v1.c`; smithay `wayland/single_pixel_buffer` | none | OPEN |
| color-management-v1 / color-representation-v1 | wlroots `types/wlr_color_management_v1.c`, `wlr_color_representation_v1.c` | none | OPEN |
| drm-lease-v1 | wlroots `types/wlr_drm_lease_v1.c`; smithay `wayland/drm_lease` | none | OPEN (VR use) |
| security-context-v1 | wlroots `types/wlr_security_context_v1.c`; smithay `wayland/security_context` | none | OPEN |
| ext-image-copy-capture-v1 | wlroots `types/wlr_ext_image_copy_capture_v1.c`; smithay `wayland/image_copy_capture` | wlr-screencopy only (`screencopy.rs`) | PARTIAL |
| ext-background-effect-v1 | wlroots `types/wlr_ext_background_effect_v1.c` | none | OPEN |
| fifo-v1 / commit-timing-v1 | smithay `wayland/fifo`, `wayland/commit_timing` (not in wlroots 0.19 types) | none (`render/mod.rs` hit is a test name only) | OPEN |
| xdg-foreign-v1/v2 | wlroots `types/wlr_xdg_foreign_v1.c`, `wlr_xdg_foreign_v2.c` | none | OPEN |
| export-dmabuf-v1 | wlroots `types/wlr_export_dmabuf_v1.c` | none (FlameWM has its own dmabuf frame-source crate) | OPEN (low value) |

Present in FlameWM and matched upstream (EQUIV, not re-verified line by line): compositor, shm, linux-dmabuf,
drm-syncobj, xdg-shell, xdg-decoration, wlr-layer-shell, xdg-output, seat, data-device, primary-selection,
cursor-shape, idle-inhibit, xdg-activation, viewporter, fractional-scale, presentation-time, pointer-constraints,
relative-pointer, session-lock, xwayland-shell, wlr-output-power-management (`output_power.rs`), wlr-screencopy.

## 2. Mechanisms

| Mechanism | Upstream (file : symbol) | FlameWM equivalent | Status and note |
|---|---|---|---|
| Scene graph damage | wlroots `types/scene/wlr_scene.c` : `scene_output_damage` (439), `scene_damage_outputs` (467), `scene_output_handle_damage` (1792), `wlr_scene_buffer_set_buffer_with_damage` (1107); labwc `common/scene-helpers.c` | `scene.rs`, `render/backdrop.rs` and `render/backing_element.rs` `damage_since`, `clip.rs` `damage_since`, smithay `OutputDamageTracker` in `state/mod.rs` | PARTIAL. Per-element damage exists. No scene-node invalidation that propagates to every output the way `scene_damage_outputs` does was found. |
| Output commit (scene) | wlr_scene.c : `wlr_scene_output_commit` (2244), `wlr_scene_output_build_state` (2370); labwc `common/scene-helpers.c` : `lab_wlr_scene_output_commit` (99) | `drm/mod.rs` commit path, `drm/outputs.rs` `commit_power`, `output_power.rs` one-commit-in-flight rule | PARTIAL. Power commits are covered. The test-then-commit step (wlroots `wlr_output_test_state`, output.c 732) was not located in FlameWM. |
| Output commit (core) | wlroots `types/output/output.c` : `wlr_output_commit_state` (807), `wlr_output_test_state` (732), `wlr_output_schedule_frame` (862) | `drm/mod.rs`, `state/frame_pacing.rs` | EQUIV in spirit; not compared line by line. |
| Frame scheduling | wlr_scene.c : `scene_output_handle_needs_frame` (1810), `wlr_scene_output_send_frame_done` (2744); sway `desktop/output.c` : `handle_output_frame` (252); labwc `output.c` : `output_repaint_timer_handler` (270) | `state/frame_pacing.rs` `plan_frame` (25), `present_not_before` (43), `sync_wait_budget` (260); `drm/events.rs` `send_frame_callbacks` (702); `render/mod.rs` `send_frame_callbacks` (1879) | EQUIV (own pacing with a sync-wait budget). Not compared against upstream timing rules. |
| Tearing (async flip) | wlroots `output.c` line 633 (`tearing_page_flip` branch), `wlr_output.h` `tearing_page_flip`; sway `desktop/output.c` lines 297 and 302; labwc `output.c` : line 275 `output_get_tearing_allowance`, `common/scene-helpers.c` lines 124-140 (fallback when the tearing commit is refused); `rcxml.c` `set_tearing_mode` (1118) | none | OPEN. Needs a DRM async page-flip path, which is a DRM ownership decision. |
| Output layout | wlroots `types/wlr_output_layout.c` : `wlr_output_layout_add` (214), `wlr_output_layout_add_auto` (219), `wlr_output_layout_remove` (224) | `output_layout.rs` | EQUIV for geometry. Auto-placement semantics not compared. |
| Idle | labwc `src/idle.c` : `idle_manager_notify_activity` (87), `handle_idle_inhibitor_new` (47); sway `desktop/idle_inhibit_v1.c` : `sway_idle_inhibit_v1_user_inhibitor_register` (56), `sway_idle_inhibit_v1_application_inhibitor_for_view` (89) | `protocols/compat.rs` `InhibitSet`, `output_power.rs` idle timer, `drm/outputs.rs` `idle_timer_fired` (162), `process_input` in `input/keyboard.rs` | PARTIAL. Protocol idle-inhibit is EQUIV. Activity only comes from `process_input`. Per-view application inhibitors (sway) are missing. |
| Gamma ramp application | wlroots `types/scene/wlr_scene.c` `scene_output_state_attempt_gamma` (2267) | `protocols/gamma.rs` (math) | PARTIAL (see protocol table). |

## 3. Notes found while scouting (not fixed here)

* `process_input` calls `on_input_for_power` only under `#[cfg(feature = "drm")]`. The idle clock therefore does not
  see winit input at all. The idle-notify hunk places its call outside that gate.
* `protocols/compat.rs` `publish_idle_inhibition` feeds only the DPMS timer. The idle-notify hunk adds the second
  consumer.
* Activity is taken from keyboard-path `process_input` for every input type. Pointer motion is therefore counted too,
  which is correct for idle, but high-rate motion re-arms every idle-notify timer once per event. Measure before
  throttling (scoped perf test); a throttle must not drop the last event.

## 4. Implemented in this pass

* `crates/flamewm-wm-wayland/src/protocols/idle_notify.rs` (new file, not yet compiled, not yet wired).
* Registration hunks are in `docs/fusion/hunks/idle_notify.md`.

Not run: no cargo, fmt, clippy, test or build, per the task rules. Status is STAGED, not BUILT.
