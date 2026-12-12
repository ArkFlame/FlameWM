V21-DONE
# L51-start-app-list

## Ownership
flamewm-shell start menu app list (projection/start.rs, start_view.rs, app/launcher*, ui/shell/launcher.html + flamewm.css start rules). L04/start-ghost already removed CSS .start-category:hover; re-read.

## Mission
Same single-hover grammar for the APP list: dedupe fill/outline rules, stale row IDs after filter/scroll/category change, clear previous bounds on enter/leave/query/scroll, keyboard focus-visible distinct from hover, persistent selection only where semantic. Land the code.

## Handoff sections
8 (H09, R14)

## Evidence

- `crates/flamewm-shell/src/app/start_view.rs`: scroll-window reprojection reused slot IDs without
  resetting selection; scrolling could transfer the previous highlighted slot to a different app.
  Reset selection after the new window is projected so the existing delta pass clears the prior fill.
- `crates/flamewm-shell/src/app/start_view.rs`: same-slot hover returned early without checking
  which surface owned the previous fill. Include rail/flyout ownership in the no-op condition.
- `ui/shell/flamewm.css`: `.start-app:hover` duplicated the projected fill/outline. Removed the CSS
  hover paint; the projection is the sole fill owner and `:focus-visible` retains a distinct ring.
- `ui/shell/start.html` (active Start template, not `launcher.html`): app actions use reusable
  `start-app-slot-N` nodes, confirming row identity is slot-based and the active CSS is shared.
- L04/start-ghost already removed `.start-category:hover`; no category CSS hover rule remains.
- Source-only review completed. No build, tests, runtime launch, profiling, or Git commands run as
  required by the task constraints.

## Status

Landed. Changed files:
- `crates/flamewm-shell/src/app/start_view.rs` — invalidate stale row highlight on fresh open and
  scroll-window replacement; account for surface ownership in hover no-op.
- `ui/shell/flamewm.css` — remove duplicate app-row hover fill and preserve keyboard focus ring.
- `docs/fusion/v21-units/L51-start-app-list.md` — record source findings and completion status.

Blockers: none for source-only scope. Runtime behavior remains unverified.

Next worst source-confirmed problems: none identified within this unit's bounded review.

Future acceptance observations (not tests): scrolling across a highlighted slot must not leave the
new app highlighted; keyboard focus ring must remain visible independently of pointer fill.
