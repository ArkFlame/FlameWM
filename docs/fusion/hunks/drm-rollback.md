# Hunk: wire `drm::rollback` (not yet applied)

File owner of the wiring: `crates/flamewm-wm-wayland/src/drm/mod.rs` (shared, owned by another
agent). This hunk is recorded, not applied. The new module is `crates/flamewm-wm-wayland/src/drm/rollback.rs`
and is pure: no DRM handles, no I/O, generic over the mode type `M`.

## Answers to the vendor questions

- wlroots `backend/drm/atomic.c`: `drm_atomic_connector_rollback_commit` (lines 464-476) discards
  the pending blobs and fds, and `drm_atomic_connector_apply_commit` promotes them only after
  success. `atomic_device_commit` (lines 705-709) applies state only when `ok && !test_only`,
  otherwise rolls back. `rollback_blob` (lines 320-326) skips the destroy when the pending blob
  equals the current one.
- Test-only commit before modeset: yes, it already exists in smithay.
  `DrmSurface::test_state` (`.vendor/smithay-master/src/backend/drm/surface/atomic.rs:694-736`)
  issues `TEST_ONLY`, plus `ALLOW_MODESET` when a modeset is planned. `DrmCompositor::test_state`
  (`.vendor/smithay-master/src/backend/drm/compositor/mod.rs:663-681`) restores the previous plane
  state when the test fails. The current `drm/mod.rs` has no explicit connector-level probe,
  so `Attempt::test_first` is the place to add one.

## Policy implemented

| Event | Call | Result |
| --- | --- | --- |
| Next state planned | `begin(ConnectorState { mode, vrr, powered })` | `Attempt { test_first }`; `test_first` is true when the mode differs from last-good or there is no last-good |
| TEST_ONLY probe fails | `test_failed()` | pending dropped, last-good unchanged |
| Real commit succeeds | `commit_succeeded()` | pending promoted to last-good |
| Real commit fails | `commit_failed()` | `Restore { to, changed }`; `to` is last-good only when a field diverged |
| Retry exhausted | `abandon()` | pending dropped, returns last-good unconditionally |

## Call-site contract for the wiring owner

1. Add one line next to `pub(crate) mod sync;` (line 157 of `drm/mod.rs`):
   `pub(crate) mod rollback;`
2. Replace the field `last_good_mode: Option<DrmMode>` (line 715-716, currently `#[allow(dead_code)]`)
   with `rollback: rollback::Rollback<DrmMode>`. The field can then drop its `allow(dead_code)`.
   `DrmMode` must be `Clone + PartialEq`. This is not verified here (no cargo allowed); check the
   `drm` crate's `control::Mode` derives before wiring.
3. Replace the init `last_good_mode: None` in `drm/outputs.rs:818` with `rollback: rollback::Rollback::new()`.
4. Line 2132 (`out.last_good_mode = Some(out.compositor.current_mode())` after a presented flip):
   build `ConnectorState { mode: out.compositor.current_mode(), vrr: out.vrr_enabled, powered: true }`,
   call `begin` and then `commit_succeeded()`. Keep the `current_mode()` read, since it is the mode
   the flip actually completed in.
5. Line 955-959 (retry exhausted): replace the `if let Some(mode) = out.last_good_mode` block with
   `if let Some(state) = out.rollback.abandon() { out.compositor.use_mode(state.mode) ... }`.
   The error text stays `render_retry_exhausted`.
6. Before a real modeset commit: if `attempt.test_first`, send the TEST_ONLY probe first through the
   compositor's `test_state` path. On probe failure call `test_failed()`. On real commit failure
   call `commit_failed()` and re-apply only `restore.changed` fields: `mode` via `use_mode`,
   `vrr` via `use_vrr`, `powered` via the DPMS setter.

## Verification status

Not run. The repo rule for this job forbids cargo, so `rollback.rs` is self-reviewed only (twice),
not compiled. The unit tests in the file cover: first attempt, success promotion, test-first
rules, mode/VRR/power restore, equal-to-last-good no-op, test-probe failure, abandon and sequences.
They must be run by the wiring owner with the normal gate.
