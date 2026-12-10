# GPU backend wire: hunks for flamewm-wm-wayland (NOT APPLIED)

Status: spec only. Nothing in `crates/flamewm-wm-wayland` is changed by this document. The contract
it consumes is `crates/flamewm-gpu-backend` (dependency-free, tested by reading; no cargo run yet).
Apply these hunks only after the gate admits a build, and after `Cargo.lock` gains the new package
entry (the gate regenerates it; it was not edited by hand).

## Constraints the wire must respect

1. **No behaviour change.** The Wayland compositor composites only through smithay's `GlowRenderer`.
   There is no CPU renderer on Wayland (`docs/GPU_BACKENDS.md` table, "Wayland renderer" row). So
   even when the selection says `active=cpu`, GL keeps drawing. The wire logs the selection and
   marks it `applied=false`. Nothing switches renderer until a CPU compositor path exists.
2. **Existing log line stays.** `scripts/perf/fixtures/matched-latency/*/compositor.log` parses
   `FLAMEWM_RENDER_ACCELERATION`. Keep that line byte-identical and add new lines beside it.
3. **Settings are already migrated.** `flamewm-platform/src/settings/render_backend_migrate.rs`
   rewrites `renderAcceleration=gpu` to `renderBackend=opengl` and resets the legacy key. The wire
   must not migrate a second time. `startup_settings()` returns the post-migration `ProductSettings`
   (`render_backend: String`, `render_acceleration: String`).
4. **Shared vocabulary.** `flamewm-api/src/render_backend.rs` already has `RenderBackend`,
   `RenderBackendStatus`, `FallbackReason` and `choose()`. The wire maps between them. It does not
   duplicate them. `choose()` stays for the settings surface until a follow-up hunk (H7) moves it.

## H1. `crates/flamewm-wm-wayland/Cargo.toml`

Insert after line 27 (`flamewm-frame-source = { path = "../flamewm-frame-source" }`):

```diff
 flamewm-frame-source = { path = "../flamewm-frame-source" }
+flamewm-gpu-backend = { path = "../flamewm-gpu-backend" }
```

## H2. New file `crates/flamewm-wm-wayland/src/render/backend_select.rs`

Glue only. Settings and env in, one `Selection` out. The GL probe reuses the `GL_RENDERER` query
already in `gl_probe.rs::log_gl_renderer`. Smithay names used: `ImportDma::dmabuf_formats` (verified
at `third_party/smithay/src/backend/renderer/mod.rs:618`), `GlowRenderer::with_context`,
`HasContext::get_parameter_i32`. `u32::from(DrmFourcc)` and `u64::from(DrmModifier)` are assumed from
drm-fourcc; the gate compile confirms them.

```rust
//! Backend selection for the compositor: settings and env in, one logged `Selection` out.
//! Spec: docs/fusion/hunks/gpu-backend-wire.md (H2). Applied state is `applied=false` until a CPU
//! compositor path exists; GL keeps drawing regardless.

use std::sync::OnceLock;

use flamewm_api::render_backend::{FallbackReason, RenderBackend, RenderBackendStatus};
use flamewm_gpu_backend::config::{self, EnvOverrides, Source, Stored};
use flamewm_gpu_backend::{
    BackendCapabilities, BackendKind, BackendSetting, DeviceInfo, DeviceKind, ExternalMemory,
    Feature, FeatureSet, FormatTable, Probe, ProbeError, Requirements, Selection, SyncSupport,
    Unusable, select,
};
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::reexports::glow::HasContext;

/// The request, resolved once at startup and read by the renderer-creation site.
static REQUEST: OnceLock<(BackendSetting, Source)> = OnceLock::new();

pub(crate) fn to_setting(backend: RenderBackend) -> BackendSetting {
    match backend {
        RenderBackend::Auto => BackendSetting::Auto,
        RenderBackend::Cpu => BackendSetting::Cpu,
        RenderBackend::OpenGl => BackendSetting::OpenGl,
        RenderBackend::Vulkan => BackendSetting::Vulkan,
    }
}

fn from_setting(setting: BackendSetting) -> RenderBackend {
    match setting {
        BackendSetting::Auto => RenderBackend::Auto,
        BackendSetting::Cpu => RenderBackend::Cpu,
        BackendSetting::OpenGl => RenderBackend::OpenGl,
        BackendSetting::Vulkan => RenderBackend::Vulkan,
    }
}

/// Resolves the request. A malformed stored value falls back to the rest of the stored settings,
/// as `flamewm_api::render_backend::choose` always did, and the message is returned for the log.
pub(crate) fn resolve_request(
    stored_backend: Option<&str>,
    stored_acceleration: Option<&str>,
) -> (BackendSetting, Source, Option<String>) {
    let flamewm_gpu = std::env::var("FLAMEWM_GPU").ok();
    let render_backend_env = std::env::var("FLAMEWM_RENDER_BACKEND").ok();
    let env = EnvOverrides {
        flamewm_gpu: flamewm_gpu.as_deref(),
        render_backend: render_backend_env.as_deref(),
    };
    let stored = Stored {
        render_backend: stored_backend,
        render_acceleration: stored_acceleration,
    };
    match config::resolve(stored, env) {
        Ok(resolved) => (resolved.setting, resolved.source, None),
        Err(error) => {
            let lenient = Stored {
                render_backend: None,
                render_acceleration: stored_acceleration,
            };
            let (setting, source) = config::resolve(lenient, env)
                .map_or((BackendSetting::Cpu, Source::Default), |r| (r.setting, r.source));
            (setting, source, Some(error.to_string()))
        }
    }
}

/// Stores the resolved request. Called once from `report_render_acceleration`.
pub(crate) fn store_request(setting: BackendSetting, source: Source) {
    let _ = REQUEST.set((setting, source));
}

/// The stored request, or CPU when nothing was stored.
pub(crate) fn request() -> (BackendSetting, Source) {
    REQUEST
        .get()
        .copied()
        .unwrap_or((BackendSetting::Cpu, Source::Default))
}

/// Probes the OpenGL backend on the renderer that was just created.
pub(crate) fn probe_gl(renderer: &mut GlowRenderer) -> Probe {
    let name = match renderer.with_context(|gl| unsafe {
        gl.get_parameter_string(smithay::reexports::glow::RENDERER)
    }) {
        Ok(name) => name,
        Err(error) => {
            return Probe::Failed(ProbeError::ContextFailed {
                detail: format!("{error:?}"),
            });
        }
    };
    let max_side = renderer
        .with_context(|gl| unsafe { gl.get_parameter_i32(smithay::reexports::glow::MAX_TEXTURE_SIZE) })
        .ok()
        .and_then(|side| u32::try_from(side).ok())
        .unwrap_or(0);
    let mut formats = FormatTable::new();
    for format in renderer.dmabuf_formats().iter() {
        formats.insert(u32::from(format.code), u64::from(format.modifier));
    }
    let importable = !formats.is_empty();
    Probe::Available(BackendCapabilities {
        kind: BackendKind::OpenGl,
        device: Some(DeviceInfo {
            name,
            vendor_id: 0,
            device_id: 0,
            kind: DeviceKind::Other,
        }),
        formats,
        features: FeatureSet::from_iter([Feature::Readback, Feature::Blit]),
        external_memory: ExternalMemory {
            dmabuf_import: importable,
            dmabuf_export: false,
            opaque_fd: false,
        },
        sync: SyncSupport::Implicit,
        max_texture_side: max_side,
    })
}

/// Runs the chain. Vulkan is not implemented in this build, so its probe reports that and the
/// chain moves to OpenGL, then CPU. The result is the same answer the old `choose()` gave, now
/// produced by the shared ranking.
pub(crate) fn select_backend(setting: BackendSetting, gl: Probe) -> Selection {
    let probes = [
        (
            BackendKind::Vulkan,
            Probe::Failed(ProbeError::NotImplemented),
        ),
        (BackendKind::OpenGl, gl),
    ];
    select(setting, &probes, &Requirements::compositor())
}

fn unusable_reason(reason: &Unusable) -> FallbackReason {
    match reason {
        Unusable::Probe(ProbeError::NotImplemented) => FallbackReason::NotBuilt,
        Unusable::Probe(ProbeError::LibraryMissing { library }) => {
            FallbackReason::LibraryMissing(library.clone())
        }
        Unusable::Probe(ProbeError::SoftwareRenderer { name }) => {
            FallbackReason::SoftwareDevice(name.clone())
        }
        other => FallbackReason::InitFailed(other.to_string()),
    }
}

/// The status published for the status line and the log.
pub(crate) fn status(selection: &Selection, forced_by_env: bool) -> RenderBackendStatus {
    let fallback = if forced_by_env {
        Some(FallbackReason::ForcedByEnv)
    } else if selection.fell_back() {
        Some(
            selection
                .attempts
                .iter()
                .find_map(|attempt| attempt.outcome.as_ref().err().map(unusable_reason))
                .unwrap_or_else(|| FallbackReason::InitFailed("no rejection recorded".to_owned())),
        )
    } else {
        None
    };
    RenderBackendStatus {
        requested: from_setting(selection.requested),
        active: match selection.active {
            BackendKind::Vulkan => RenderBackend::Vulkan,
            BackendKind::OpenGl => RenderBackend::OpenGl,
            BackendKind::Cpu => RenderBackend::Cpu,
        },
        device: if selection.active.is_gpu() {
            selection
                .capabilities
                .device
                .as_ref()
                .map(|device| device.name.clone())
        } else {
            None
        },
        fallback,
    }
}
```

Note for the implementer: `GlowRenderer::with_context` returns `Result<T, _>` (the existing
`log_gl_renderer` uses `.unwrap_or_else(|_| ...)`). Keep the `unsafe` block identical to that
function's pattern; the wm-wayland crate already contains `unsafe` for GL and `mallopt`.

## H3. `crates/flamewm-wm-wayland/src/render/mod.rs`

Add `pub(crate) mod backend_select;` with the other `mod` declarations at the top of the file. The
exact line position is the implementer's choice; the `mod` block is not reproduced here.

## H4. `crates/flamewm-wm-wayland/src/render/gl_probe.rs`

Replace lines 4-9 (the body of `is_software_renderer`). Keep line 3, the doc comment.

```diff
 /// True for Mesa's CPU rasterizers: GLES works but nothing is hardware accelerated.
-pub fn is_software_renderer(name: &str) -> bool {
-    let lower = name.to_ascii_lowercase();
-    ["llvmpipe", "softpipe", "swrast", "software rasterizer"]
-        .iter()
-        .any(|soft| lower.contains(soft))
-}
+pub fn is_software_renderer(name: &str) -> bool {
+    flamewm_gpu_backend::is_software_name(name)
+}
```

Behaviour change: the shared list adds `lavapipe` (a Vulkan CPU device). The existing
`renderer_class_tests.rs` assertions still pass; no GL renderer reports lavapipe.

## H5. `crates/flamewm-wm-wayland/src/main.rs`, `report_render_acceleration` (lines 239-247)

Replace the function. The `FLAMEWM_RENDER_ACCELERATION` line is kept unchanged.

```rust
/// Logs the saved backend request and keeps the legacy `FLAMEWM_RENDER_ACCELERATION` line for the
/// perf fixtures. The compositor composites through smithay's GL renderer, so the shared pixel
/// backends do not run here yet, and the selection is logged with `applied=false`.
fn report_render_acceleration() {
    let (stored_backend, stored_acceleration) =
        control::startup_settings().map_or((None, None), |settings| {
            (Some(settings.render_backend), Some(settings.render_acceleration))
        });
    let legacy = RenderAcceleration::from_setting(stored_acceleration.as_deref().unwrap_or("cpu"));
    eprintln!(
        "FLAMEWM_RENDER_ACCELERATION {} pixel-backends=x11-only",
        legacy.as_setting()
    );
    let (setting, source, config_error) = backend_select::resolve_request(
        stored_backend.as_deref(),
        stored_acceleration.as_deref(),
    );
    backend_select::store_request(setting, source);
    if let Some(error) = config_error {
        eprintln!("FLAMEWM_RENDER_BACKEND_CONFIG error=\"{error}\"");
    }
    eprintln!(
        "FLAMEWM_RENDER_BACKEND_REQUEST requested={} source={source:?} applied=false",
        setting.as_str()
    );
}
```

Add `use` for the module at the top of main.rs next to `use flamewm_render_core::RenderAcceleration;`
(line 146), or call it through `render::backend_select`, whichever matches the local module path.

## H6. Renderer creation sites: log the selection once

Sites: `crates/flamewm-wm-wayland/src/drm/init.rs:158` (`GlowRenderer::new(context)`) and the nested
winit path in `crates/flamewm-wm-wayland/src/backend.rs` (`init_from_attributes::<GlowRenderer>`,
around line 338). Immediately after a renderer is created successfully, add:

```rust
let (setting, source) = backend_select::request();
let selection = backend_select::select_backend(setting, backend_select::probe_gl(&mut renderer));
eprintln!("{} applied=false", selection.log_line());
```

The status for the settings surface is `backend_select::status(&selection, forced)`, where
`forced` is `source == Source::EnvGpu && setting == BackendSetting::Cpu`. It is not used in this
slice; the follow-up H7 publishes it.

`applied=false` is printed by the caller, because `log_line()` does not know whether it was applied.
The line then reads, for example:
`FLAMEWM_RENDER_BACKEND requested=auto active=opengl fallback=true device=NVIDIA_GeForce reasons=vulkan:not-implemented applied=false`

Do not gate the renderer on `selection.active` in this slice.

## H7. Follow-up (not written here): settings surface

`flamewm-api/src/render_backend.rs::choose()` still hardcodes `Auto -> Cpu` and `Vulkan -> OpenGl`.
Once H2 to H6 land, `choose()` and the selection can disagree about what `auto` means. The fix is to
have the settings status call `backend_select::status` instead of `choose()`. Its `reason` strings
must then come from `Selection::log_line()`. Do not change `choose()` before H2 to H6 are verified.

## Mapping reference

| Shared contract | `flamewm_api::render_backend` |
| --- | --- |
| `BackendSetting::{Auto,Cpu,OpenGl,Vulkan}` | `RenderBackend::{Auto,Cpu,OpenGl,Vulkan}` (1:1, `to_setting`) |
| `ProbeError::NotImplemented` | `FallbackReason::NotBuilt` |
| `ProbeError::LibraryMissing` | `FallbackReason::LibraryMissing` |
| `ProbeError::SoftwareRenderer` | `FallbackReason::SoftwareDevice` |
| `ProbeError::{NoDevice,NoDisplay,ContextFailed,MissingExtension,Driver,NotProbed}`, every `Shortfall` | `FallbackReason::InitFailed` |
| `Source::EnvGpu` with `cpu` | `FallbackReason::ForcedByEnv` |
| `ConfigError` | logged as `FLAMEWM_RENDER_BACKEND_CONFIG`, value falls back as `choose()` did |

## Verification to run once the gate admits a build

- `flamewm-gpu-backend` unit tests (the crate has tests in each module).
- `flamewm-wm-wayland` build with H1 to H6 applied: the log shows `applied=false` and GL draws
  unchanged. Screenshot compare against the pre-wire build (same frame, pixel diff reported as a
  number), per the plan's acceptance for V6.
- `FLAMEWM_RENDER_BACKEND=vulkan` on a machine with GL: the line shows `active=opengl` and
  `reasons=vulkan:not-implemented`. That is the acceptance case in `VENDOR_FUSION_VULKAN_PLAN.md` V6.
