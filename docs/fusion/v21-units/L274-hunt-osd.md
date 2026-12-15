V21-DONE
# L274-hunt-osd

## Ownership
May edit crates/flamewm-shell/src/osd.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-shell/src/osd.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: source-first defect hunt in `crates/flamewm-shell/src/osd.rs`; read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3-12, `docs/ARCHITECTURE.md`, this unit, the complete current OSD source (1086 lines), its callers (`crates/flamewm-shell/src/app/timers.rs::tick_osd`, `app/control.rs::active_output_target`), `ui/shell/osd.html`, `settings_projection/project.rs`, `settings_projection/glass.rs`, and the earlier OSD units (L68, L76, L76r2) as history only. Workspace version 0.2.48 from `Cargo.toml`; `scripts/version` was not run because it invokes python3.
- No vendor precedent was needed: every defect is a local invariant (X11 extent, card freshness, index range), not window-manager policy.
- Defect 1, `crates/flamewm-shell/src/osd.rs:209` (`OsdState::observe`): a volume-cap change with an unchanged sink reading returns false and still replaces the stored level, so a card that is already visible keeps the track scale of the old cap. Failing input: a visible volume card at 120 percent with cap 150 (fill 103 of 129); lowering the cap to 100 repaints nothing, so the card keeps 103 while the new full track is 129. Fixed in `OsdController::observe:354-370` with `level_card_visible`: the visible level card is repainted when only `max` moved, and the hold deadline is deliberately not re-armed (a cap change is not a new reading).
- Defect 2, `crates/flamewm-shell/src/osd.rs:126-133` (`device_size`): the `as u32` cast turns a rounded axis into zero for a tiny or non-finite scale. Failing input: `device_size(0.01)` returned `(2, 0)`, and the zero height reached `move_resize` as a zero-height X window (protocol `BadValue`). Each axis is now at least one pixel. Reachability: the controller passes the scale returned by `apply_output_scale`, which sanitizes to 0.5 through 4.0, so this is an API-boundary edge rather than a live path today.
- Defect 3, `crates/flamewm-shell/src/osd.rs:581-583` (`workspace_label_from_name`): `index + 1` is unchecked. Failing input: `workspace_label(usize::MAX, &[])` panics in a checked build and prints "Workspace 0" after a release wrap. Now `saturating_add(1)`.

## Completion

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-shell/src/osd.rs` - repaint a visible level card when the volume cap moves, keep device extents at least one pixel, and saturate the workspace display number.
  - `docs/fusion/v21-units/L274-hunt-osd.md` - record the three defect and failing-input pairs and the completion state.
- Blockers: the source-only contract forbids cargo and rustc build, check, test, clippy and any run, so nothing was compiled or tested. `python3` was not run.
- Next worst problems found:
  1. `Stage::Fade` paints no opacity (the shell has no per-surface opacity API), so `FADE` only delays the hide, and `expire` anchors the fade deadline at `now`, so a late wake keeps the card visible up to `FADE` past the documented hold plus fade total.
  2. A failed level paint keeps the new level in `OsdState::last` (recorded before the fallible document write), so the card can show the old value until its hold deadline hides it; a retry would need error state that does not re-arm the deadline.
  3. `OsdController::expire` clears the deadline before the fallible `hide`/`destroy`; a failed hide leaves a visible card with no retry (the V19 residual).
- Future acceptance observations (not tests): with a volume card visible, toggling "raise maximum" rescales the fill without extending the hold; an odd or non-finite output scale never produces a zero-width X window; a workspace index at the top of the range still renders a label.
