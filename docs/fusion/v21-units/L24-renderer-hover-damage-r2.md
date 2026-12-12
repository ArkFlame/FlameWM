V21-OPEN
# L24-renderer-hover-damage-r2

## Ownership
flamewm-render-*, flamewm-wm-x11 upload/damage paths, flamewm-wm-wayland scene/damage/cache, shell hover consumers if the trace needs them (re-read; L11 edits hover grammar). Read L05 and L04 unit files.

## Mission
P0 trace of bottom-right taskbar hover through input -> semantic state -> layout/paint/damage -> X11 upload/commit -> XWayland -> compositor from CURRENT source, find the exact cause of the full-panel/full-surface work, and fix it: exact old/new damage, retained base reuse, no scene rebuild or backdrop recapture on hover, trailing re-arm without dropping XDND/release wakes. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor correctness.

## Handoff sections
8, 9, 11 (H01-H08)

## Evidence

- Route: `flamewm-source-first`, `flamewm-x11-window-manager`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts` loaded. Read `scripts/version` but did not execute it because it invokes Python, forbidden by the task. Read `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/ARCHITECTURE.md`, and the V21 handoff.
- Current X11 path: `crates/flamewm-render-x11/src/app/render.rs` rebuilds cached paint commands when interaction changes and gates region planning on `self.region_paint || interaction_only`. It skips presentation when the planned command list is unchanged. Region paint requests are executed in `crates/flamewm-render-x11/src/app/render/paint_region.rs`; each `RegionOp::Copy` issues `XCopyArea` from backbuffer to window for that region and flushes after the operations. `present.rs::present_scene` uses a full-surface copy for ordinary full presentation. Thus source confirms region-sized X11 copies when the region path is selected, but not compositor-observed XWayland/Wayland damage.
- Existing safeguards: `render.rs` falls back to full painting and latches a subsequent full repaint on region-paint failure; `damage_plan.rs` documents region rendering as opt-in because Xft text clipping and stale-region regressions were observed. This source-only review does not establish that enabling it globally is safe for the taskbar hover scenario.
- Wayland scene/output damage and the bottom-right taskbar input-to-render chain were not fully traced. The assigned unit overlaps renderer ownership already assigned to `L05-renderer-damage`; no shared renderer change was made without isolating the exact failing path and coordinating ownership.
- Reference-first: no `.vendor` tree was available in the searched workspace paths. No upstream mechanism, revision, or license is claimed.
- Status: partial; no production code changed.
- Files changed: `docs/fusion/v21-units/L24-renderer-hover-damage-r2.md` — record source findings, limits, and future acceptance observations.
- Blockers: source-only restrictions prohibit runtime X11/XWayland/Wayland damage observation; the live source review does not establish the exact bottom-right hover cause or safe global region-path behavior. `L04-renderer-hover-damage-r2.md` and `L05-renderer-hover-damage-r2.md` named by this unit do not exist; corresponding live unit files are `L04-taskbar-hover.md` and `L05-renderer-damage.md`.
- Next worst problems found: trace whether taskbar hover actually reaches `interaction_only` and an eligible region plan; determine why region mode is not selected on that path; inspect Wayland per-output scene damage and wake/re-arm behavior; validate actual compositor damage only in a separately authorized runtime phase.
- Future acceptance observations (not tests): same-target hover results in no semantic update or presentation; hover transitions repaint only exact old/new damage through the selected transport; stationary pointer is re-hit after geometry changes; rapid X11 and Wayland crossings show no ghosting, full-surface upload, scene rebuild, stale backdrop, lost release, or lost XDND wake. Preserve visible cadence.
