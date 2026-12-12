V21-DONE
# L91-start-hover-ghost-audit

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs and ui/shell/flamewm.css start-menu rules. Re-read before each edit; land code; never stop for permission.

## Mission
Start menu hover: read FLAMEWM_V0.0.21_UI_REFERENCE.html start section, then audit that categories and apps each have exactly one semantic hover fill, no outline/ghost trail: clear previous hover bounds on enter, leave, query change, category change and scroll; keyboard focus ring separate from hover. Fix every path where hover state survives a row rebind (rg hover in start_view.rs and css :hover rules inside .start-*).

## Evidence

- `FLAMEWM_V0.0.21_UI_REFERENCE.html` has no Start-menu section: the only Start occurrence is
  the taskbar demo's Start button (`line 24`). The hover grammar was therefore audited from current
  source, not from the reference.
- `.vendor/plasma-desktop/applets/kickoff/AbstractKickoffItemDelegate.qml` (local snapshot,
  revision not recorded), SPDX `GPL-2.0-or-later`: pointer enter sets the list `currentIndex` and
  `activeFocus` (lines 203-232) and one `PlasmaExtras.Highlight` fill is gated on view active focus
  (lines 267-278). There is no separate hover outline; hover and keyboard share one item fill.
  FlameWM gap: our highlight pass paints a fill *and* a border for both inputs, so pointer hover
  carries a keyboard-style outline. Adaptation: keep the fill for both, ring only for keyboard
  (hub request B in `L91-start-hover-ghost-audit.hub.md`).
- `crates/flamewm-shell/src/app/start_view.rs` `open_start_surface`: a fresh session set
  `start_highlight = None` without clearing the slot that was painted in the previous session.
  The highlight pass clears a stale fill only through its delta from `start_highlight`, so the old
  fill survived the reopen on a rebound slot until some later hover triggered a full pass.
- `crates/flamewm-shell/src/app/start_view.rs` `project_start_window`: when the search branch
  delegated to `project_start`, the function returned before its post-projection selection reset,
  so a wheel/edge scroll while searching carried the highlight onto a different application.
- `crates/flamewm-shell/src/app/start_view.rs` `toggle_start_favorite` and
  `leave_empty_favorites_category`: favorites reorder rows and can switch the Favorites view to
  All, but the transient highlight was kept across the reprojection.
- `crates/flamewm-shell/src/app/start_view.rs` `apply_start_launch_outcomes` error path: the error
  row changes the flyout layout, and the highlight was kept across the full reprojection.
- `crates/flamewm-shell/src/async_projection/start_view.rs` `project_app_window` passes a 320 px
  viewport for an 8 x 36 px slot area; `VirtualListModel::visible_range` then reports 9 rows and
  clamps the offset at max scroll to `36N - 320`, so the painted window starts one row above the
  slot mapping used by hover and launch (hub request A).
- `ui/shell/flamewm.css`: `.start-view-toggle:hover` was declared twice with different owners
  (`--hover-fill` at the old line 108, `--accent-soft` at 380; the later wins). `--start-highlight`
  and `--start-highlight-outline` were defined but referenced nowhere. Session rows
  (`#start-group-power .start-app`) are not slot-highlighted by the projection and had no hover
  fill at all after the earlier `.start-app:hover` removal.

## Status

Landed (owned slice). Files changed:

- `crates/flamewm-shell/src/app/start_view.rs` - keep `start_highlight` across a fresh open so the
  selection pass clears it; reset the transient highlight on search-window reprojection, favorite
  toggle, Favorites-to-All category fallback (with the offset) and the Start launch-error
  reprojection.
- `ui/shell/flamewm.css` - remove the duplicate `.start-view-toggle:hover` owner and the unused
  `--start-highlight*` tokens; restore one hover fill for the non-slot session rows.

Blockers: the remaining shared-file fixes (viewport height, hover-only fill with a keyboard ring,
settings-snapshot rebind) are written exactly in `L91-start-hover-ghost-audit.hub.md` and need the
parent to apply them.

Next worst source-confirmed problems: (1) `project_app_window` viewport 320 vs 288 row-window
mismatch; (2) the highlight pass paints an outline for pointer hover; (3) the settings
full-reprojection path rebinds rows under a live highlight; (4) `project_start` and
`project_open_category_fill` are two sequential owners of the category fill, which works only
because the second pass always runs after the first.

Future acceptance observations (not tests): reopen Start after hovering a row and confirm no
residual fill on a rebound slot; wheel-scroll in search mode with a highlighted row; hover a row then
toggle its favorite; trigger a failed launch while a row is highlighted; scroll to the last Start
row and confirm the painted row matches the launched row; hover vs arrow-key highlight must differ
only by the keyboard ring.

No code was compiled; no tests were authored or run; no application was launched.
