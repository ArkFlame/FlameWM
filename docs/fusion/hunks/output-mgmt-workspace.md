# Hunk: zwlr_output_management_v1 and ext_workspace_v1 registration

Owner of the hunk targets: flamewm-wm-wayland state and protocols owners. Written by the protocols owner.
Status: not compiled or run (no cargo under this task's rules). Pure layers written and self-reviewed twice.

## Why

`protocols/output_management.rs` and `protocols/ext_workspace.rs` hold the decisions only. They are
`lib`-target modules, so they cannot name the binary's `model::Rect` or `output_layout` (both are declared in
`main.rs`). They restate the small types and the scale policy; the wire adapter does the conversion.

## Edit A: protocols/mod.rs (registration of the two pure modules)

```rust
pub mod ext_workspace;
pub mod output_management;
```

`protocols/mod.rs` is shared with the security-context and idle-notify owner. Add the two lines in
alphabetical order when re-reading the file; do not overwrite the other owner's lines.

## Edit B: wire adapter (new file in the binary crate, e.g. `src/output_management_wire.rs`, or `state/`)

Bindings to use (both exist in the pinned crates; grep before use):

- `wayland_protocols_wlr::output_management::v1::server::{zwlr_output_manager_v1, zwlr_output_head_v1,
  zwlr_output_mode_v1, zwlr_output_configuration_v1, zwlr_output_configuration_head_v1}`. The crate has the
  `server` feature (Cargo.toml line 37).
- `smithay::reexports::wayland_protocols::ext::workspace::v1::server::{ext_workspace_manager_v1,
  ext_workspace_group_handle_v1, ext_workspace_handle_v1}`. Check the `staging` feature is on through smithay
  (lock_global.rs already reaches `ext::session_lock::v1::server` the same way).

Flow per protocol, mapped onto the pure layer:

| Wire event or request | Pure call |
| --- | --- |
| manager `create_configuration(serial)` | store `request_serial` on the configuration object |
| configuration `enable_head` / `disable_head` | push a `HeadRequest` with `enabled` set |
| configuration_head `set_mode` / `set_position` / `set_scale` (scale is fixed-point x256 on the wire, divide to percent) / `set_transform` | fill the `HeadRequest` fields; `Transform::from_wl` |
| configuration `apply` | `decide(state.output_serial, request_serial, &known, &plan)`; on `Succeeded(layout)` commit each rect to `state.output_rect`/`output_layout` and send `succeeded`; `Failed` sends `failed`; `Cancelled` sends `cancelled` |
| configuration `test` | same `decide`, but never commit; reply with the same outcome |
| any output add, remove, mode or enable change | `state.output_serial = next_serial(state.output_serial)`, rebuild the heads, send `done` with the new serial |

`KnownHead` is built from the live outputs: `modes` from the connector's advertised list (DRM) or the single
nested mode, `current_mode` from the active mode, `placement` from `output_layout` rect or `None` when disabled.
`Rect` conversion is field by field from `model::Rect`.

## Edit C: ext-workspace wiring

- On every `WindowModel` change of `workspace_count()` or `current_workspace()`, compute
  `let next = ext_workspace::view(model.workspace_count(), model.current_workspace());`, then
  `ext_workspace::delta(&previous, &next)`. Send `workspace` create/remove and `state` active on the changed
  handles only, then `done`. Keep `previous = next`.
- An `activate` request: `ext_workspace::activation_index(id, model.workspace_count())`; on `Some(index)` call
  `model.switch_workspace(index)` (already the model's entry point, returns `bool`), then `commit` path as above.
- Advertise one group (`workspace_group_handle`, `output_enter` for each live output). Capabilities: `activate`
  only; names are index based and read-only.

## Tests to run when cargo is allowed

- `cargo test -p flamewm-wm-wayland protocols::output_management` (scheduler form per AGENTS rules, not
  direct cargo for gates).
- `cargo test -p flamewm-wm-wayland protocols::ext_workspace`.

Tests cover: unknown or repeated head, unadvertised mode, zero-sized mode, scale range and 5% step,
rotation swapping axes, edge-touching accepted, overlap (including an unmentioned head), negative origin,
disabling every output, stale serial cancelling, serial wrap, and the ext-workspace grow, shrink, switch and
activation id rules.

## Gap-doc follow-up (not edited here)

`docs/fusion/gaps-wlroots.md` rows `wlr-output-management-v1` and `ext-workspace-v1` should move from OPEN to
STAGED once the wiring above lands. The owner of that doc makes that edit.
