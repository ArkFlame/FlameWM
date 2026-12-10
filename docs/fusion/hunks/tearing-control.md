# Hunks: wp_tearing_control_v1 and async page flip

Owner file (new, host-tested policy): `crates/flamewm-wm-wayland/src/protocols/tearing.rs`.
Nothing below is applied yet. No cargo was run for this unit; every hunk is unverified until the
scheduler gate runs after the last source edit.

## Facts this rests on

- Protocol: `wayland-protocols` 0.32.13, `wp::tearing_control::v1` is gated on the `staging` feature.
  `crates/flamewm-wm-wayland/Cargo.toml:91` already enables `staging`. Server types:
  `smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::{wp_tearing_control_manager_v1, wp_tearing_control_v1}`.
  Manager error: `tearing_control_exists` (value 0). Hint enum: `vsync` 0, `async` 1.
- Double buffering: `Cacheable` in `third_party/smithay/src/wayland/compositor/cache.rs:58`.
- Reference: mangowm `src/ext-protocol/tearing.c:53-91` (tearing only for the active fullscreen
  client on its output; hint honoured or forced); sway `desktop/tearing.c` (hint copied on `set_hint`);
  wlroots `types/wlr_tearing_control_v1.c:84-93` (hint latched on surface commit).
- Smithay gap: `third_party/smithay` `FrameFlags` (`src/backend/drm/compositor/mod.rs:1022`) has no
  tearing bit. `DrmCompositor` commits atomically without `DRM_MODE_PAGE_FLIP_ASYNC`. Async needs a
  smithay patch, recorded in `third_party/smithay/FLAMEWM-PATCH.md`.

## 1. `crates/flamewm-wm-wayland/src/protocols/mod.rs`

Add one line after `pub mod gamma;`:

```rust
pub mod tearing;
```

## 2. `crates/flamewm-wm-wayland/src/state/mod.rs`

Add fields to `State`:

```rust
/// Session tearing policy from config (`off` / `hinted` / `forced`). Default `Disabled`.
pub(crate) tearing_policy: crate::protocols::tearing::TearingPolicy,
/// Set once the DRM device reports async page-flip support and a test commit accepts it.
/// Cleared for the session when an async test commit fails with EINVAL.
pub(crate) async_flip_supported: bool,
/// Keeps the `wp_tearing_control_manager_v1` global alive.
pub(crate) tearing_global: Option<smithay::reexports::wayland_server::backend::GlobalId>,
```

Initialise them to `TearingPolicy::Disabled`, `false`, `None` in the constructor.

## 3. `crates/flamewm-wm-wayland/src/handlers.rs` (dispatch glue)

Imports:

```rust
use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, WpTearingControlV1},
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::with_states;
use crate::protocols::tearing::{hint_from_wire, TearingCachedState, TearingHint};
```

Global, next to the `ZwlrOutputPowerManagerV1` global at `handlers.rs:114`:

```rust
state.tearing_global = Some(
    dh.create_global::<State, WpTearingControlManagerV1, ()>(1, ()),
);
```

Manager and per-surface object:

```rust
impl GlobalDispatch<WpTearingControlManagerV1, ()> for State {
    fn bind(_: &mut State, _: &DisplayHandle, _: &Client, resource: New<WpTearingControlManagerV1>,
            _: &(), data_init: &mut DataInit<'_, State>) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, (), State> for State {
    fn request(_: &mut State, _: &Client, manager: &WpTearingControlManagerV1,
               request: wp_tearing_control_manager_v1::Request, _: &(),
               _: &DisplayHandle, data_init: &mut DataInit<'_, State>) {
        match request {
            wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } => {
                // One tearing object per surface. The live marker lives in the surface data map
                // and is removed in `destroyed` below. `TearingLive` is a unit newtype in this file's
                // companion code (add it to tearing.rs when this hunk lands).
                let fresh = with_states(&surface, |s| s.data_map.insert_if_missing_threadsafe(TearingLive::default));
                if !fresh {
                    manager.post_error(
                        wp_tearing_control_manager_v1::Error::TearingControlExists,
                        "surface already has a tearing control object",
                    );
                    return;
                }
                data_init.init(id, surface);
            }
            wp_tearing_control_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<WpTearingControlV1, WlSurface, State> for State {
    fn request(_: &mut State, _: &Client, _: &WpTearingControlV1,
               request: wp_tearing_control_v1::Request, surface: &WlSurface,
               _: &DisplayHandle, _: &mut DataInit<'_, State>) {
        let hint = match request {
            wp_tearing_control_v1::Request::SetPresentationHint { hint } => hint_from_wire(hint),
            wp_tearing_control_v1::Request::Destroy => TearingHint::Vsync,
            _ => return,
        };
        with_states(surface, |s| {
            let mut guard = s.cached_state.get::<TearingCachedState>();
            guard.pending().hint = hint;
        });
    }

    fn destroyed(_: &mut State, _: &Client, _: &WpTearingControlV1, surface: &WlSurface) {
        with_states(surface, |s| { s.data_map.remove::<TearingLive>(); });
    }
}

delegate-free: no `delegate_dispatch!` needed, the impls above are on `State`.
```

Notes for this hunk:
- `TearingLive` is already in `tearing.rs`. `data_map.insert_if_missing_threadsafe` needs
  `Send + Sync + 'static`, which the unit struct meets.
- `destroyed` runs for the object, not the surface. A surface destroyed first clears nothing, and the
  object's `destroyed` still removes the marker. If smithay's `destroyed` signature differs, match
  the `Dispatch::destroyed` trait in `wayland-server` 0.31.
- The hint is applied on the surface's next `commit` by smithay's cache. No extra hook is needed.

## 4. Policy input in `crates/flamewm-wm-wayland/src/drm/mod.rs`

The frame path already decides `scanout` (`scanout_eligible`, `drm/mod.rs:1675`) and calls
`frame_flags(path, scanout)` (`drm/mod.rs:603`). Right after the scanout decision, build the query
and pick the flip mode:

```rust
use crate::protocols::tearing::{flip_mode, committed_hint, FlipMode, TearingQuery};

// `fullscreen_surface`: the surface `scanout_candidate` already picked as the topmost fullscreen
// buffer (`scene::fullscreen_top_on`, same arguments as `scanout_candidate` uses). Its type is
// the `WlSurface` that `with_states` takes.
let hint = fullscreen_surface
    .as_ref()
    .map(|surface| with_states(surface, committed_hint))
    .unwrap_or_default();
let query = TearingQuery {
    policy: state.tearing_policy,
    hint,
    fullscreen: fullscreen_surface.is_some(),
    unredirected: scanout,
    single_output: state.outputs.len() == 1,
    async_flip_supported: state.async_flip_supported,
};
let mode = flip_mode(query);
```

`with_states` returns the closure's value, so `committed_hint` (which takes `&SurfaceData`) is passed
directly. Confirm `state.outputs` is the enabled-output list the frame loop uses; if it counts
disabled heads, use the enabled count instead.

Then:
- `FlipMode::Async`: pass the async flag through the smithay patch (section 5) on `queue_frame`.
- Log each refusal reason (`refusal(query)`) into the existing presentation counters, the same way
  `scanout_eligible` reasons are counted, so the reason is visible in the perf loop.

## 5. Smithay patch (`third_party/smithay`, FLAMEWM-PATCH.md)

- Add `FrameFlags::ALLOW_TEARING` (next free bit, `1 << 5`) in `src/backend/drm/compositor/mod.rs:1022`.
- In the atomic commit path, when the frame carries `ALLOW_TEARING`, add
  `DRM_MODE_PAGE_FLIP_ASYNC` to the commit flags, and run the atomic test commit with the same flag
  first. On `EINVAL`, retry as vsync and report the failure to FlameWM so `async_flip_supported`
  is cleared.
- Capability probe: `drm::Device::get_driver_capability(DriverCapability::AsyncPageFlip)`. Confirm the
  exact variant name in the `drm` crate source before wiring (`rg -n AsyncPageFlip` under the crate
  registry). Not found in `third_party/smithay` at the time of this unit.

Restrictions to keep in mind: async flips apply only to the primary plane with an unchanged format,
modifier and size. Frames that switch scanout between fast and composited paths must fall back to
vsync for that one flip.

## 6. Config

Add `tearing = "off" | "hinted" | "forced"` (default `off`). Map `hinted` to `TearingPolicy::Hinted`
and `forced` to `TearingPolicy::Forced`. Config owner decides the file.

## Verification still owed

- Host tests in `protocols/tearing.rs` (policy and wire mapping): 14 tests, not yet executed. Run through
  `.agents/runtime/pk-build-scheduler.sh <workdir> test --offline` and quote the finish row.
- Real frame: a fullscreen game with `tearing = "hinted"` and a sample of the DRM flip log showing
  `FlipMode::Async`. Not captured.
