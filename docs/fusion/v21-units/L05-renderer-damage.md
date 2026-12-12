V21-OPEN
# L05-renderer-damage

## Ownership
Renderer + X11/XWayland/Wayland composition (crates/flamewm-render-*, flamewm-wm-x11 render/upload paths, flamewm-wm-wayland scene/damage/cache). Do not edit shell taskbar files (L04).

## Mission
P0 downstream: why the retained-region/damage path is not active or invalidated on hover; exact old/new damage strips through the real transport (verify XPutImage/SHM/Present/XDamage), no full-surface upload when retained base valid, per-output Wayland damage without scene rebuild, backdrop invalidation only for lower-scene damage overlapping sampled region. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor/terminal correctness. Never lose XDND wake or releases.

## Handoff sections
8, 9, 11 (H04-H07, G03)

## Evidence

### Source review (2026-12-12)

- Status: partial. No production source changed; assigned renderer paths already contain a substantial X11 retained-region implementation, and the available source evidence did not establish a safe root-cause fix to extend within this source-only pass.
- Read the X11 redraw path in `crates/flamewm-render-x11/src/app/render.rs:284-545`. It reuses cached paint commands when document revision, interaction, scroll fingerprint, and layout agree; interaction-only paint enables region planning. A stable unchanged paint returns `RedrawPlan::Skip` before presentation. Invalid retained state and failed region painting fall back to a full repaint; failed region painting also latches a subsequent full repaint.
- Damage plans are painted by `paint_regions` and have an explicit full-frame fallback. Region rendering resets `region_base_valid` before painting, and only successful submitted frames update the latch. This is conservative handling, not evidence that X11/XWayland transport uploads only changed pixels: the inspected redraw path does not establish the final native transport semantics.
- Architecture review did not establish a corresponding current Wayland renderer damage/cache call path. No claim is made about per-output damage or scene rebuild behavior.
- `.vendor` contains no available reference tree; no upstream mechanism was used or copied. Reference provenance therefore unresolved.
- Future acceptance observations: trace actual region requests through the native X11 present/upload transport; inspect current Wayland scene, output damage, and cache call sites; then compare old/new hover damage through complete composition, especially backdrop overlap, alpha/text, cursor, terminal and failure recovery. Runtime acceptance remains the handoff's X11 + Wayland rapid-crossing/stationary-pointer observation, checking ghosts, full layout/upload, cadence and matched CPU evidence.
- Next worst source-confirmed gap: no inspected call chain proves that `paint_regions` yields changed-pixel-only transport; Wayland per-output exact damage remains unverified from inspected source. No code change or test authored.

### Delivery

Status: partial; changed path: this report only, documenting source evidence and unresolved acceptance. Blockers: source inspection was insufficient to prove end-to-end transport behavior or a safe production fix. No compile, test, runtime, or benchmark was run.
