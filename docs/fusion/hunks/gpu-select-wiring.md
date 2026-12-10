# Hunk: gpu_select wired into startup (`drm/init.rs`, `drm/device.rs`)

Status: code written, NOT COMPILED (no cargo run by worker, per brief). Tests added inline, unverified.

## What is wired

- `device::startup_decision(caps, output, preferred, api)` builds the render plan once. It returns
  `None` when the output card is not scanning out, which keeps the old "no connector" meaning.
- `device::render_api_preference()` reads `FLAMEWM_RENDER_API`. An unknown value is logged and treated as `auto`.
- `device::COMPILED_APIS` is GLES only: `vulkan: false`, `cpu: false`. No CPU raster renderer exists in this tree.
- `init.rs` logs one `flamewm-wayland: render_plan ...` line with render card, API, reason, note,
  per-output routes, `needs_copy` and `cpu_copies`. The old `gpu_selection` lines are removed.
- `choose_render_gpu` keeps its 3-argument signature (used by `render/multi_gpu.rs`), now implemented over `startup_decision`.
- Recovery ladder: a GLES renderer failure on the output card calls `device::recover_render(Failure::Api)`.
  A failed pool build calls `Failure::Card(render)`. Each logs `render_recover ...` with the new plan, or `exhausted=`.
  The caller keeps its existing error path.
- `gpu_select` is no longer `#![allow(dead_code)]`. `output_only` covers the no-capable-card case (`PlanReason::OutputOnly`).

## Hook lines (not done here, owners outside this brief)

- `drm/mod.rs` already has `mod gpu_select;` at line 170. Nothing else is needed there.
- Probes missing from `GpuCaps`: DMA-BUF export/import and Vulkan. Until they exist, `gpu_facts` derives both
  DMA-BUF flags from `render_node && !software`, and `apis.vulkan` is always false.
- `integrated` uses `GpuCaps::internal_panel` as a proxy. Add a real iGPU bit when one exists.
- Game-output routing: `OutputFacts.game` is always `false` at startup. Set it from the focused fullscreen output
  when game mode is known to the renderer (`startup_decision` needs a `game_output` argument for that).
- Outputs: `OutputFacts` has one entry per card, keyed by the card `dev_t` as the connector id. Use real connectors
  in `init.rs` once `scan_connectors` runs before the plan is made.
- `Failure::DmaBufCopy` is never constructed yet. The multi-GPU copy path must call
  `device::recover_render(&mut decision, Failure::DmaBufCopy { connector })` on a failed copy, then reroute it to CPU upload.
  Its `#[allow(dead_code)]` goes away then.
- Runtime failures after startup (surface/render errors) need the decision stored on `Drm` to be re-planned.
  Today it is kept only in `init_backend`, and the ladder runs at startup only.
- `RenderDecision::recover` keeps the last plan when the ladder is exhausted. Callers must treat the `Err` as final.

## Checks owed (integrator)

- `cargo test -p flamewm-wm-wayland --features multi-gpu` and without the feature, to confirm both builds.
- Confirm no `dead_code` warnings from `gpu_select` and `device::render_decision_tests`.
