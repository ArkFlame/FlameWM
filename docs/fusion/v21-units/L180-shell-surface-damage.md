V21-OPEN
# L180-shell-surface-damage

## Ownership
May edit crates/flamewm-shell/src/app/render*.rs, surface damage code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Shell surfaces: ensure every present passes exact damage rects; no full-surface damage for single-widget changes; cite file:line of any full damage and fix.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; Rust 2024 / MSRV 1.89 confirmed in `Cargo.toml:5-9`.
- Contract reviewed: `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`.
- Current owned source inventory: `crates/flamewm-shell/src/app/` contains app modules but no `render*.rs`; `rg` found no damage/present or `SurfaceDamage` path in this directory. Shell timer path `crates/flamewm-shell/src/app/timers.rs:317-326` explicitly calls `runtime.redraw_dirty()`, but does not calculate surface damage.
- Relevant renderer evidence is outside this unit's ownership: `crates/flamewm-render-x11/src/app/render.rs:447-463` selects interaction-region painting, while `:376-391` merges span changes into a bounding `PixelRegion`. `crates/flamewm-render-x11/src/app/damage_plan.rs:5-8` says the broader incremental path is opt-in/off by default because of stale-pixel and terminal regressions. No change made there.
- Reference search found no matching local `.vendor/**/Task.qml`; no upstream precedent used. `scripts/version` invokes Python, forbidden by this brief; workspace version was read from `Cargo.toml` as `0.2.48`.

## Status

Status: partial

Files changed:
- `docs/fusion/v21-units/L180-shell-surface-damage.md` — records source evidence, ownership blocker, and deferred acceptance observations.

Blockers:
- The unit's permitted source ownership (`crates/flamewm-shell/src/app/render*.rs`) has no matching files, and current shell app damage/present flow is delegated through `runtime.redraw_dirty()`. The code that selects and submits damage is in `flamewm-render-x11`, outside the permitted ownership. No useful production code could be safely landed without crossing that boundary.
- No build, test, formatter, app/session launch, or runtime validation was performed, as required.

Next worst source-confirmed problems:
- Review renderer-owned span damage aggregation in `crates/flamewm-render-x11/src/app/render.rs:376-391`: separate changed spans are combined into one bounding rectangle, which may repaint unchanged pixels between them. This belongs to the renderer owner, not this unit.
- Reconcile the default-off region policy in `crates/flamewm-render-x11/src/app/damage_plan.rs:5-8` with the interaction-only region path in `render.rs:412-463`; do not enable the broader path without preserving stale-pixel and terminal correctness.

Future acceptance observations (not tests):
- A production shell surface mutation should preserve exact old/new damage rectangles through `runtime.redraw_dirty()` to the owning presenter, with no full-surface damage for a single-widget change.
- Disjoint changed widgets should not cause damage to the unchanged surface area between them; fallback to full repaint must remain limited to invalid retained state or unsupported painting.
- Verify damage behavior on X11 and Wayland, including alpha/backdrop, stationary pointer hover, expose/repaint recovery, and terminal updates.
