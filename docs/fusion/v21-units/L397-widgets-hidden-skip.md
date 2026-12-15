V21-OPEN
# L397 widgets hidden skip

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop/src/widgets: widgets on a hidden/covered desktop must skip sampling and projection ticks; find the widget tick and gate on the existing desktop visibility/gaming state.

## Status
- Status: partial (no production defect found; left V21-OPEN as required).
- Files changed: none in production; this unit file records the source review outcome.
- Blockers: none; the requested suspend behavior is already implemented.
- Next worst problems found: no additional widget defect established within this bounded review.
- Future acceptance observations: verify covered/game-mode entry drops widget wake deadlines and suppresses sampling/sync; resume refreshes media, samples, arms, and syncs once. Exercise clock/date and sample-driven widgets on visible, covered, and game-mode transitions on X11 and Wayland.
- Functions read: `WidgetState::arm`, `WidgetState::sample`, `set_covered`, `set_game_mode_flag`, `apply_suspend_sources`, `set_obscured`, `poll`, and `sync_widgets`, plus their state and main-loop callers.
- Evidence: `sampling.rs` returns early while obscured in both `arm` and `sample`; `render.rs::sync_widgets` skips document writes while obscured; `lifecycle.rs` drops deadlines on suspend and performs immediate sample/arm/sync on resume. `main.rs` supplies visibility and game-mode facts and applies them.
- Verification: source inspection only; no builds, tests, runtime, or git commands run.
