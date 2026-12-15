V21-DONE
# L43-gaming-compositor

## Ownership
flamewm-wm-wayland composition/copy/backdrop paths (L34 overlaps; coordinate: you own backdrop/blur paths, L34 owns pacing/scanout).

## Mission
Find actual per-frame copies/backdrop work with a fullscreen/side-by-side game; remove redundant composition work without changing cadence or default flags.

## Handoff sections
9 (G02)

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-performance-proof`,
  `flamewm-reference-mining`, `no-adhoc-scripts`, and `lean-code`.
- Workspace version observed from `Cargo.toml`: 0.2.48, Rust 2024/MSRV 1.89. `scripts/version`
  was read but not executed because the source-only brief forbids Python.
- Current source inspected: `crates/flamewm-wm-wayland/src/render/mod.rs`,
  `render/dock_backdrop.rs`, `render/blur/pass.rs`, `render/blur/pyramid.rs`,
  `colour_pass.rs`, and `colour_filter.rs`.
- `refresh_dock_backdrops` unconditionally collected `scene::front_to_back` whenever glass was not
  flat, even when there were no Dock sites and no visible translucent Wayland windows. This built
  the full output scene on otherwise opaque frames without any backdrop consumer.
- The function now checks for a visible window backdrop consumer and skips both the full scene
  collection and the follow-up managed-window traversal when neither window nor Dock needs one.
  Existing scene order and capture behavior remain enabled when there is a consumer.
- Reference: `.vendor/gamescope/src/steamcompmgr.cpp`, color-management serial change near
  `paint_all` (line 3249 in the inspected checkout), preserves a fresh composite when its LUT
  changes even absent ordinary damage. No code was adapted; exact checkout revision is unknown.
  `.vendor/gamescope/LICENSE` identifies BSD 2-Clause (with a separately noted OpenColorIO section).

## Status

Partial: useful production source change landed, but no runtime cost or gaming-layout effect is
verified. Source review identified and removed scene collection when no backdrop consumer exists.
Nothing was compiled or tested. `V21-DONE` marks landed code, not performance proof.

### Files changed

- `crates/flamewm-wm-wayland/src/render/dock_backdrop.rs` — bypass full scene collection and the
  managed backdrop scan when no Dock or visible translucent window can consume it.
- `docs/fusion/v21-units/L43-gaming-compositor.md` — records implementation evidence, limits, and
  future observations.
- `.agents/runtime/L43-gaming-compositor.route.json` — records the routed skills, paths, and
  prohibited verification blockers.

### Blockers

- Exact CPU/copy reduction is unmeasured; source shape alone is not a performance claim.
- Full fullscreen and side-by-side presentation paths were not traced end-to-end. Builds, tests,
  runtime and profiling are forbidden in this phase.
- Gamescope checkout revision is unavailable under the no-git constraint.

### Next worst problems found

- When Dock sites exist, `front_to_back` is still collected each refresh before cheap backdrop
  stamps; determine whether that traversal can safely be reused or avoided without stale scene order.
- Continue tracing fullscreen/side-by-side frame paths, blur invalidation, and cache teardown; do not
  infer savings from this no-consumer fast path alone.

### Future acceptance observations (not tests)

- Under identical visible cadence, compare fullscreen and side-by-side gaming paths for redundant
  offscreen captures, blur passes, texture copies, and scene rebuilds.
- With no Dock and only opaque windows, observe that backdrop refresh performs no full scene
  collection; with a translucent window or Dock, verify the required capture and invalidation remain.
- Verify that a static lower scene reuses its backdrop, while real lower-scene changes refresh it;
  overlays, widgets, alpha, output changes, and teardown remain correct.
- Keep frame pacing and default feature flags unchanged; make no gain claim without matched runtime
  evidence in an authorized phase.
