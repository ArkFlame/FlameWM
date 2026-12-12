# Start category hover: source-only status

## Root cause

The category rail had two independent background owners: the CSS
`.start-category:hover` rule painted a hover fill (`ui/shell/flamewm.css`, formerly
line 105), while `project_start` painted the active category's fill and border
(`crates/flamewm-shell/src/projection/start.rs:289-299`). The event router changes
the active category on category-row hover (`crates/flamewm-shell/src/event_router/route.rs:648-683`).
During that transition, the old projected category and the newly hovered CSS row
could both appear active. The old background is explicitly cleared by the
projection pass; no source evidence proved an independent retained-renderer damage
failure.

## Change

`ui/shell/flamewm.css`: removed the independent CSS hover fill/outline rule. The
projection remains the single owner of category highlight, so CSS cannot paint
a competing row. Hovering still routes through the existing category action and
projects the hovered category; its active-category fill remains while the
pointer enters the flyout.

## Scope and verification

- Only `ui/shell/flamewm.css` and this status report were changed.
- No new environment reads or crate edges.
- Static review only. No code was compiled; no tests were authored or run; no
  application was launched, as required by the source-only brief.
- Residual risk: retained-renderer stale-pixel behavior cannot be established
  from this CSS change without the explicitly forbidden runtime verification.
