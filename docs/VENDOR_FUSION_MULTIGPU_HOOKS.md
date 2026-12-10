# Vendor FUSION multi-GPU hooks

Owner: the dmabuf / multi-GPU slice. Companion to `docs/VENDOR_FUSION_MULTIGPU_AUDIT.md`.

Status: the functions below exist and are unit-tested (`cargo` not run in this slice, so
UNVERIFIED until a gate runs). Patches 1 and 2 are already applied in `drm/mod.rs` (the pool
renderer is built only when `state.pending_dmabufs` is non-empty). Installing the render-node
feedback needs `drm/outputs.rs` (not owned here): S3 install is owed. Hardware proof (S10) is owed.
Default single-GPU behaviour is unchanged: every new call site below either passes `None`, or sits
behind `#[cfg(feature = "multi-gpu")]`.

## What landed in the owned files

| Item | File | Notes |
| --- | --- | --- |
| `default_feedback_with_render_node` | `dmabuf.rs` | Anvil `udev.rs:735-746` shape: main tranche plus `Sampling` tranche. `None` equals `default_feedback`. |
| `init_with_render_node`, `refresh_feedback_with_render_node` | `dmabuf.rs` | `init` and `refresh_feedback` delegate with `None`. |
| `intersect_formats`, `scanout_tranche_formats` | `dmabuf.rs` | Anvil `udev.rs:724-733`: planes AND renderer, exact modifiers, RGB only. |
| `offload_feedback` | `dmabuf.rs` | Audit S3: main = render device, `Scanout` tranche on the output device. |
| `is_cross_device`, `buffer_device` | `dmabuf.rs` | Pure cross-device test. Feeds the cross-GPU counter in `settle_import`. |
| `settle_cross_gpu` | `dmabuf.rs`, multi-gpu only | `GpuPool::import_dmabuf` into a `MultiTexture` cache (`multi_caches`, fenced by the same epoch). On error returns the notifier for the Glow fallback. |
| `settle_pending_with_pool` | `dmabuf.rs`, multi-gpu only | Cross-GPU attempt first, then `settle_import`. `pool = None` is exactly `settle_pending`. |
| `RebuildBackoff` (2 s doubling to 30 s) | `render/multi_gpu.rs` | Pure, ungated, tested without a GPU. |
| `GpuRuntime::note_offload_failure(now)` | `render/multi_gpu.rs` | Backoff record plus `invalidate`. Replaces `invalidate()` on offload failure. |
| `GpuRuntime::note_offload_success()`, `may_rebuild(now)` | `render/multi_gpu.rs` | `refresh` now honours `may_rebuild`. |

Invalidation: `invalidate_cache()` clears `caches` and `multi_caches`, and bumps `epoch`. A late
import that was started before the bump is dropped by the epoch check.

## Patch 1: `drm/mod.rs` client-import settle (currently line 1088)

Replace

```rust
        crate::dmabuf::settle_pending(state, &mut self.renderer);
```

with

```rust
        #[cfg(feature = "multi-gpu")]
        {
            // Cross-GPU path first. The pool renderer borrows `self.gpu`, so it is dropped before
            // any other `self.gpu` call. A cross-import failure is logged by dmabuf and falls back to
            // Glow. It does not invalidate the pool: only failed offload frames feed the backoff.
            let mut pool = match self.gpu.offload_pair(self.primary_dev) {
                Some((render, output)) => match self.gpu.renderer(render, output, Fourcc::Argb8888) {
                    Some(Ok(renderer)) => Some(renderer),
                    _ => None,
                },
                None => None,
            };
            let _cross_failures = crate::dmabuf::settle_pending_with_pool(
                state,
                &mut self.renderer,
                pool.as_mut(),
            );
        }
        #[cfg(not(feature = "multi-gpu"))]
        crate::dmabuf::settle_pending(state, &mut self.renderer);
```

Check: `Fourcc` is already imported in `drm/mod.rs` (used at line 1803). `pool` must be declared
`let mut`. `offload_pair` takes `&self`, `renderer` takes `&mut self`, so the order above is required.

## Patch 2: `drm/mod.rs` offload failure (currently lines 1822-1825)

Replace

```rust
            if offload_failed {
                self.gpu.invalidate();
```

with

```rust
            if offload_failed {
                self.gpu.note_offload_failure(Instant::now());
```

Keep the existing `self.render_nodes.clear();` line after it.

Add, after the closing brace of the `if let Some((render, output)) = self.gpu.offload_pair(...)`
block (currently after line 1821, before the `if offload_failed` block):

```rust
            #[cfg(feature = "multi-gpu")]
            if offload_painted {
                self.gpu.note_offload_success();
            }
```

Do not put it inside the `Some(Ok(mut renderer))` arm: that arm still borrows `self.gpu`.
Verify that `offload_painted` is `mut` under the `multi-gpu` cfg (`drm/mod.rs:1794` and `:1796`
look like a shadowing pair; confirm the cfg on each before editing).

## Patch 3: `drm/outputs.rs` scanout format intersection (audit S4, lines 563-568)

Replace

```rust
    let scanout: Vec<Format> = d
        .formats
        .iter()
        .copied()
        .filter(|format| rung.allows(format.modifier))
        .collect();
```

with

```rust
    // Planes AND renderer must support a format, so every scanout hint keeps a composited fallback
    // (Anvil `udev.rs:724-733`). The rung filter still applies on top.
    let plane_formats: Vec<Format> = out
        .compositor
        .surface()
        .plane_info()
        .formats
        .iter()
        .copied()
        .collect();
    let renderer_formats: Vec<Format> = d.renderer.dmabuf_formats().into_iter().collect();
    let scanout: Vec<Format> =
        crate::dmabuf::scanout_tranche_formats(&plane_formats, &renderer_formats)
            .into_iter()
            .filter(|format| rung.allows(format.modifier))
            .collect();
```

Check the receiver before applying: `outputs.rs:424-426` calls `.plane_info()` on `surface`
inside `build_output`. Use the same expression that yields the `DrmSurface`, here assumed to be
`out.compositor.surface()`. If `DrmCompositor` does not expose it, take the surface from the
output's own record. Single-GPU impact: the rung's `d.formats` is already the renderer's set, so
the intersection only drops formats the planes cannot scan out, which the rung ladder already
filters. Verify on hardware before claiming no change.

The same `plane_formats` expression is also needed by a future offload install (audit S3). Do not
install `dmabuf::offload_feedback` until the `settle_pending_with_pool` hook above is live. Clients
would otherwise allocate on the render node with nothing to import them.

## Patch 4: `drm/init.rs` and `drm/resume.rs` (no patch yet)

`init.rs:160` (`crate::dmabuf::init(state, &mut renderer)`) and `resume.rs:109`
(`refresh_feedback(state, &renderer)`) keep the single-GPU feedback. When the render node is known,
replace with:

- `crate::dmabuf::init_with_render_node(state, &mut renderer, Some((render_dev, render_formats)))`
- `crate::dmabuf::refresh_feedback_with_render_node(state, &renderer, Some((render_dev, render_formats)))`

`render_dev` is the `dev_t` of the pool's render node (`GpuRuntime::selection()` gives the
`Offload { render, .. }` value). `render_formats` must come from a renderer on that node
(`GpuPool` does not expose one yet; adding a `render_formats(node)` accessor is part of this hook).

## Patch 5: `render/mod.rs` and `drm/device.rs`

No patch needed from this slice. `render/mod.rs:46-53` (`offload_scene_safe`) is audit S1 and
stays with its owner. `drm/device.rs` already exposes everything the pool needs.

## Not in this slice

- S1 (chrome on offload frames), S5 (copy format from output allocator, `drm/mod.rs:1803`),
  S6 (early import on commit, `handlers.rs`), S8 (display-only allocator/renderer split),
  S9 (device-lost detection inside the pool). Each still needs its owner.
- S10 (hardware proof): not runnable here.

## Verification still owed

1. `pk-build-scheduler.sh` gates (`fmt --check`, `test --offline`, `build --offline`) with the
   `multi-gpu` feature OFF and ON. Feature-ON gates must not use `--features` with `pumpkin`.
2. Unit tests in `dmabuf.rs` (`tests`) and `render/multi_gpu.rs` (`backoff_tests`) must pass in a
   default build. The `runtime_tests` module needs the feature.
3. Hardware frame and stderr evidence from the multi-GPU run, as audit S10 describes.
