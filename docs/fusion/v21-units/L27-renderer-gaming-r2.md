V21-DONE
# L27-renderer-gaming-r2

## Ownership
flamewm-wm-wayland gaming/pacing/scanout paths and flamewm-render-* resource lifetime (re-read L24 edits).

## Mission
G02/G03: avoid redundant compositor work with a game visible alongside widgets, safe direct-scanout eligibility only on true coverage, reuse textures/commands, bounded caches and teardown, no change to default pacing flags.

## Handoff sections
9, 11 (G02, G03)

## Evidence

### Source review and landed changes (2026-12-12)

- Route: source-first (read current source before editing), Rust ownership/lifetimes review, no ad-hoc
  scripts (`rg`/`sed`/Read/Edit only, no Python, no sleeps), lean-code (smallest root-cause fix).
  Read `AGENTS.md`, the V21 handoff sections 3-12, `docs/ARCHITECTURE.md`, this unit, and the prior
  rounds `L24-renderer-hover-damage-r2.md`, `L34-renderer-gaming-r3.md`, `L43-gaming-compositor.md`,
  `L96-gaming-idle-timer-audit.md`, `L113-gaming-mode-ipc.md`, `L142-wayland-idle-wake.md`,
  `L159-gaming-mode-gate.md`. Workspace version `0.2.48` from `Cargo.toml`; `scripts/version` not
  executed because it invokes Python, forbidden here.
- Current hot path traced: `drm/mod.rs::draw_pass` planned each drawn output, then called
  `scanout_candidate` and `scanout_key` one after the other. Both called
  `scene::fullscreen_top_on`, which walks the front-to-back scene until the first managed owner and,
  through `covering_fullscreen`, runs `xwayland_occlusion::update` (a managed-window scan plus two
  rebuilt thread-local vectors). Both also called `State::output_rect_on`. Nothing between the two
  calls mutates state, so the second walk and lookup were pure duplicate work per output per frame -
  exactly the per-frame composition overhead G02 targets.

- Defect 1 (landed, redundant per-frame work): `draw_pass` now computes the scene walk's
  `FullscreenTop` and the output rect once and passes them to both helpers.
  `scanout_candidate(state, output, top, output_rect)` and
  `scanout_key(state, top, output_rect)` keep every decision identical (same `top`, same rect); only
  the duplicate walk, XWayland occlusion refresh and output lookup are gone.
  File: `crates/flamewm-wm-wayland/src/drm/mod.rs` (`scanout_key`, `scanout_candidate`, `draw_pass`).

- Defect 1b (landed, dead layer walk): with no fullscreen candidate, `scanout_candidate` still
  locked and scanned every Top/Overlay layer of the output even though `scanout_eligible` stops at
  `not_fullscreen` and `frame_flags` grants the overlay bit only together with `scanout`. The walk
  now short-circuits to `(false, false, false)` when `top` is `None`. Frame flags are unchanged;
  the only observable difference is that the one-time `FLAMEWM_OVERLAY_SCANOUT` log no longer fires
  on a frame that has no scanout candidate. File: `crates/flamewm-wm-wayland/src/drm/mod.rs`.

- Defect 2 (landed, dead per-vblank scan): `drm/events.rs::send_frame_callbacks_with` computed
  `scene::covered_on_every_output(state)` on every vblank even though only a Dock or below-window
  entry reads it (the `unmanaged_x11` filter). The check walks every output's managed stack. It is
  now computed only when such an entry exists; with none, the value was unused, so behavior is
  unchanged. File: `crates/flamewm-wm-wayland/src/drm/events.rs`.

- Defect 3 (landed, duplicate output visit): `layer_outputs(primary, secondary)` chained the
  primary with every entry of `output_handles`, which the DRM producer fills from all driven
  outputs - the primary included. So each vblank locked and scanned the primary's layer map twice
  and answered its callbacks twice (the second send was a no-op). The secondary list is now
  filtered by handle identity (`Output: PartialEq` is `Arc::ptr_eq`). All three consumers are
  idempotent per output, and the existing `layer_callbacks_reach_secondary_outputs` test input
  (`[2, 3]` beside `1`) is unchanged. File: `crates/flamewm-wm-wayland/src/drm/events.rs`.
- Reference-first: `.vendor/smithay-master` (Smithay `0.7.0` per `Cargo.toml`; exact git revision not
  established in this source-only pass; MIT per `LICENSE.txt`), `src/output.rs:437-451` - `Output`
  equality/hash is inner-`Arc` identity, which is what makes the duplicate-visit filter exact.
  Nothing was copied; the active FlameWM code owns the change.
- No direct env read was added, no `x11rb` use, no new crate edge, no default pacing flag or opt-in
  gate changed. Nothing was compiled or tested: source-only. `rustfmt --check --edition 2024` (the
  permitted noncompiling formatter) exits 0 on both edited source files.

## Delivery

- Status: landed (source only; unverified by build or runtime).
- Files changed:
  - `crates/flamewm-wm-wayland/src/drm/mod.rs` - share one scene walk and output rect between scanout eligibility and the failed-scanout key; skip the layer-map walk when there is no fullscreen candidate.
  - `crates/flamewm-wm-wayland/src/drm/events.rs` - compute the every-output cover only for Dock/below entries; stop visiting the primary output twice per vblank.
  - `docs/fusion/v21-units/L27-renderer-gaming-r2.md` - this evidence and delivery record.
- Blockers: source-only contract forbids build/check/test/clippy/run/bench/profiling; correctness is static, no performance number is claimed.
- Next worst source-confirmed problems found:
  - `scene::covering_fullscreen` still calls `xwayland_occlusion::update` on every scene walk, and a paint walks the scene several times per output (scanout precheck, element build, backdrop and dock-backdrop hidden checks). A once-per-paint refresh (or a change-signature gate) would remove several managed-stack scans per frame, but it touches both the DRM and nested paths and needs care for unmanaged-entry changes.
  - `backdrop_hidden_by_cover` is evaluated from two render paths in the same paint and repeats the same full walk.
  - `FailedScanoutCache::contains` reads `Instant::now()` per drawn output although `draw_pass` already holds `now`; small, but the clock read and the 32-entry scans are on the per-frame path.
- Future acceptance observations (not tests): with a fullscreen game and a Top panel, scanout must be requested exactly as before; with a side-by-side game, per-frame scene walks must drop by one per drawn output; vblank callback delivery to secondary outputs and to the primary must stay single and ordered; a Dock under an every-output cover must still be throttled, and no callback may be lost when the primary is absent from `output_handles`; `rustfmt --check` stays clean.
