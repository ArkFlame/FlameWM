# Hunk: wire `drm::vrr` into the frame clock (not yet applied)

File owners: `crates/flamewm-wm-wayland/src/drm/mod.rs` and `drm/outputs.rs` (both shared, not
edited here). This hunk is recorded, not applied. New file: `crates/flamewm-wm-wayland/src/drm/vrr.rs`
(pure, self-tested, `#![allow(dead_code)]`, not registered).

Verification status: not compiled, not run. The repo rule for this job forbids cargo, so the
module is self-reviewed only. Run `scripts/` gates through the owner before relying on it.

## 1. Module line in `drm/mod.rs`

Add directly after the existing `mod frame_clock;` line (currently line 171):

```rust
mod vrr;
```

## 2. Replace `clock_mode` in `drm/mod.rs`

Current (lines 731-739) always returns `Fixed`. Replace the whole function with:

```rust
/// Flip clock mode for an output. VRR bounds when the connector is VRR capable and the CRTC has
/// VRR enabled; otherwise fixed on the current mode refresh (see `drm::vrr`).
fn clock_mode(output: &Output, inputs: vrr::VrrInputs) -> frame_clock::Mode {
    let _ = output;
    vrr::clock_mode(&inputs)
}
```

`sync_frame_clock` must then pass the inputs. Replace its first line:

```rust
fn sync_frame_clock(out: &mut OutputSurface) {
    let inputs = vrr_inputs(&out.output);
    out.frame_clock.set_mode(clock_mode(&out.output, inputs));
```

Keep the rest of `sync_frame_clock` unchanged (render budget bounds still use `interval_ns()`).

## 3. `vrr_inputs` gatherer (owner: `drm/outputs.rs`)

This function reads DRM and EDID. It must live where the connector and CRTC handles are
available. Required signature, to be added by the `outputs.rs` owner:

```rust
/// Reads the raw VRR inputs for one output. Missing properties are `None`, never an error.
pub(crate) fn vrr_inputs(output: &Output) -> vrr::VrrInputs
```

Field sources:

| Field | Source | Notes |
| --- | --- | --- |
| `connector_vrr_capable` | connector property `vrr_capable` | raw `u64`, `None` if the property is absent |
| `crtc_vrr_enabled` | CRTC property `VRR_ENABLED` | raw `u64`, `None` if absent |
| `mode_refresh_mhz` | `output.current_mode().refresh` as `u32` | 0 when unknown; `vrr` defaults to 60 Hz |
| `edid_hz` | parsed EDID monitor range (min, max) in whole Hz | `None` when the EDID has no range descriptor |

`outputs.rs` needs `use super::vrr;` added. That `use` line is part of its owner's hunk, not this one.

Not verified in this environment: the exact property names above are the DRM names the job
describes. Confirm them against the kernel `drm_connector.c` / `drm_crtc.c` sources and the
pinned smithay property accessors before wiring. The EDID range source is not defined by the
existing code and must be added by whoever parses EDID.

## 4. Test hook (no change to existing tests)

`drm::vrr` has its own `#[cfg(test)] mod tests`. Run it with the scheduler's test gate only after
the owner has added `mod vrr;`. Expected new tests: 14 in `vrr::tests`.
