V21-OPEN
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
- `render/dock_backdrop.rs` documents a cheap per-frame scene stamp intended to avoid rendering,
  readback, and blur on a static scene. `render/blur/pass.rs` documents held blur validity using
  source commit, size, and schedule. `render/mod.rs` identifies the compositor's colour-filter
  offscreen composite path. These establish possible investigation points, not proven redundant
  work in fullscreen or side-by-side gaming.
- Reference material recorded in source: `.vendor/vela-main/compositor/src/color.c` and KDE
  KWin colour-blindness effect, described by `colour_pass.rs` as precedent only. Exact revisions
  and license were not established in this task; no implementation was taken from either.

## Status

Partial; no production code was safely landed. The allowed source-only inspection established
candidate paths but did not prove an avoidable per-frame copy or backdrop operation for either
gaming layout. The backdrop implementation is too large to inspect in one read; this environment
denied full-file reads and the brief forbids the prescribed `ctx_execute` workaround. No
source-level cause was demonstrated strongly enough to justify an optimization.

### Files changed

- `docs/fusion/v21-units/L43-gaming-compositor.md` — records route, inspected source, evidence,
  limitation, and future observations.

### Blockers

- No source-confirmed redundant game composition work yet; fullscreen and side-by-side call paths
  were not traced end-to-end.
- No executed runtime/profiling evidence is allowed by the handoff; static inspection cannot make a
  performance claim.
- `.vendor` precedent revision/license were not verified.

### Next worst problems found

- Trace the actual fullscreen and side-by-side frame paths through backdrop capture, blur rerun
  decisions, and final composition; compare their source commits and texture/copy operations.
- Inspect blur capture invalidation and cache teardown with bounded source windows before proposing
  changes.

### Future acceptance observations (not tests)

- Under identical visible cadence, compare fullscreen and side-by-side gaming paths for redundant
  offscreen captures, blur passes, texture copies, and scene rebuilds.
- Verify that a static lower scene reuses its backdrop, while real lower-scene changes refresh it;
  overlays, widgets, alpha, output changes, and teardown remain correct.
- Keep frame pacing and default feature flags unchanged; make no gain claim without matched runtime
  evidence in an authorized phase.
