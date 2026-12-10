# Hunk: wire `drm::edid` and `drm::backend_probe` (not yet applied)

File owner for these hunks: the drm integrator. `crates/flamewm-wm-wayland/src/drm/mod.rs` and
`drm/outputs.rs` are not edited by this unit. New files, both pure, both `#![allow(dead_code)]`,
neither registered:

- `crates/flamewm-wm-wayland/src/drm/edid.rs` (14 tests)
- `crates/flamewm-wm-wayland/src/drm/backend_probe.rs` (11 tests)

Verification status: not compiled, not run. The unit forbids cargo, rustfmt and any
scheduler gate, so both files are self-reviewed only. Run the scheduler gate
(`fmt --check`, `test --offline`, `build --offline`) after the registration below, and treat
the 25 new tests as unverified until that run exits 0 after the last edit.

## 1. Module lines in `drm/mod.rs`

Add next to the existing `mod vrr;` line (the vrr hunk places it after `mod frame_clock;`):

```rust
mod edid;
mod backend_probe;
```

Remove the `#![allow(dead_code)]` inner attribute from each file once a call site exists.

## 2. EDID source for `vrr_inputs` (owner: `drm/outputs.rs`)

`edid::vertical_range_hz` takes the raw EDID bytes and returns `Result<Option<(u32, u32)>, EdidError>`.
`VrrInputs::edid_hz` is `Option<(u32, u32)>`, so the call site collapses both layers:

```rust
let edid_hz = connector_edid_bytes(&card, connector)   // owner's helper, see below
    .and_then(|bytes| edid::vertical_range_hz(&bytes).ok().flatten());
```

Field source: the connector property named `EDID` (kernel name, a blob property). The owner reads
the blob id from the connector property set, then the blob bytes, through the DRM accessors already
used in `drm/outputs.rs`. Those accessor names are not confirmed here; check them in the file
before wiring. Any read failure, missing property or empty blob must produce `None`, never an
error, matching the `vrr_inputs` contract in `vrr-hooks.md`.

Decoded range: the EDID 1.4 display range limits descriptor (tag 0xFD) in the base block or, when
its checksum holds, a CTA-861 extension (tag 0x02). Offset flags add 255 Hz to min and/or max
(byte 4 bits 0 and 1). A zero minimum or maximum below minimum is ignored.

Not decoded: DisplayID-only panels. The DisplayID range data block tag and payload layout were not
verifiable in this checkout (`.vendor` has no DisplayID source), so `edid::vertical_range_hz`
returns `Ok(None)` for them and VRR stays fixed-rate for those panels. Add that decoder only after
checking the VESA DisplayID spec. The checked references are `.vendor/mate-desktop-master/libmate-desktop/edid-parse.c`
(tag 0xFD is a range descriptor) and `.vendor/gamescope/src/edid.cpp` (a real 0xFD descriptor:
45-90 Hz, used as the test fixture).

## 3. Backend selection call site (owner: `drm/init.rs` or `drm/device.rs`)

`backend_probe` decides one device's API from probed facts. Measure the facts after the GLES
renderer and any Vulkan probe have run, then select:

```rust
let request = match backend_probe::parse_request(std::env::var("FLAMEWM_RENDER_API").ok().as_deref()) {
    Ok(request) => request,
    Err(raw) => {
        eprintln!("flamewm-wayland: unknown FLAMEWM_RENDER_API={raw}; using auto");
        backend_probe::Request::Auto
    }
};
let caps = backend_probe::BackendCaps {
    vulkan: backend_probe::ApiCaps { compiled: cfg!(feature = "vulkan-drm"), usable: vulkan_usable },
    gles: backend_probe::ApiCaps { compiled: true, usable: gles_usable },
    cpu_permitted: allow_cpu,
};
match backend_probe::select(caps, request) {
    Ok(selection) => {
        if let Some(note) = selection.fallback_note() {
            eprintln!("flamewm-wayland: {note}");
        }
        // selection.backend -> render API for this device
    }
    Err(backend_probe::SelectError::NoUsableBackend) => { /* existing error path */ }
}
```

`vulkan_usable` is `false` until a real Vulkan probe exists (the Vulkan plan E003 is not
implemented). The `vulkan-drm` feature name is the one proposed in `vulkan-backend-plan.md`; if
that feature is not declared, `cfg!` is `false` and the module still compiles.

Overlap to decide before wiring: `drm/gpu_select.rs` already implements the same Vulkan, GLES, CPU
order, the same `FLAMEWM_RENDER_API` spellings, and fallback notes (`ApiNote::ForcedUnavailable`),
at card level. Choose one owner for the decision:

- Preferred: keep `gpu_select` as the planner and delete `backend_probe`, unless the per-device
  probe result needs a shape `GpuFacts.apis` cannot express.
- Otherwise: feed `backend_probe::select` output into `RenderPlan.api` and retire the duplicate
  parser, so there is one spelling table.

Do not wire both into the same decision.

## 4. Test hook

No change to existing tests. After the registration in section 1, `edid::tests` (14) and
`backend_probe::tests` (11) run under the scheduler's `test --offline` gate. Expected new tests: 25.
