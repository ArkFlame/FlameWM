# Start menu: KDE Kickoff-style layout

The Start menu is now a narrow category column with a flyout app column, modelled on KDE
Plasma's Kickoff menu.

## Layout

- One dark translucent panel, 255 px per column, using the existing Start glass material and
  the compositor-owned popup backdrop (`apply_start_backdrop` ->
  `set_popup_backdrop`; see `docs/PERF_TECHNIQUES_2026-12-06.md`, "Popup translucency
  contract"). No new backdrop path was added.
- Rail rows (icon, bold label, right chevron): Favorites (only with favorites), Development,
  Games, Graphics, Internet, Multimedia, System, Utilities, Power / Session (only when the
  session offers an action). The selected category keeps a dark-red rounded highlight with a
  lighter outline; hover uses the same tokens in CSS.
- Hovering a category, or Right/Enter on the rail, opens the flyout beside the rail, top-aligned
  with the hovered row. It lists the category's apps (icon + bold label) in alphabetical order.
  Clicking an app launches it and closes the menu. Left closes the flyout.
- Power / Session shows the session actions the capabilities allow: Lock, Log Out, Sleep
  (suspend), Restart, Shut Down. Switch User and Hibernate have no `SessionAction` or
  capability today, so they are not offered.
- The search field sits at the bottom of the rail. The All Programs / Back to categories row
  appears above it only when enabled.
- All Programs and search results stay in the flyout; the rail is never replaced.

## Adaptive size

The projection sizes `start-menu` and `start-content-pane` from content
(`async_projection/start_view.rs`): rows x row height, capped at eight app rows
(`flamewm_shell_core::start_menu::start_menu_height`). The popup measure clamps the result to
the work area, and both columns scroll inside when capped. The flyout is a second region of the
same X surface (not a second popup), so both columns share one material and one rounded shape;
the gap between them shows the same glass.

## Settings

| Key | Default | UI label |
| --- | --- | --- |
| `start.showAllProgramsButton` | `false` | All programs button |
| `start.startInAllPrograms` | `false` | Open in All programs |
| `start.showSearchBox` | `false` | Search box |

The typed schema lives in `flamewm-platform` (`ProductSettings` + `STABLE_SETTINGS`), the key
names in `flamewm_api::settings`, the labels in `ui/settings.html`, and the shell reads them in
`settings_projection::start`.

`start.showSearchBox = false` hides the field until the first printable keystroke; the query is
then shown in the field and the flyout lists the search results. Backspace/Escape clearing the
query hides the field again and restores the previous list (the categories, or All Programs).

## Kept behaviour

App launching, the per-row context menu, drag-to-taskbar, Favorites, wheel scrolling, the
virtual row window and the popup-session lease flow are unchanged. Hover reprojection is still
gated: `StartViewNote` now also keys on the view, and app-row hover only repaints the two
changed highlight rows.

## Known limits

- The search field is a projected label, not a native text input: typing is routed by the shell
  keyboard path, as before.
- Session rows in the Power flyout are pointer-activated; keyboard selection still walks the app
  rows only (unchanged from the old session block).
- `showAllProgramsByDefault` remains supported as a legacy alias for opening in All Programs.
