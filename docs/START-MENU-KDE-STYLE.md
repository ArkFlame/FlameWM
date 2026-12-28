# Start menu: KDE Application Menu (kicker) style

The Start menu is a narrow category rail with a flyout app column, modelled on KDE Plasma's
Application Menu (kicker).

## Ported kicker metrics

- Both category and application rows are 36 px high; icons are 20 px and vertically centered.
  The shared 8 px horizontal inset and 8 px icon/label gap give labels a 36 px start from
  the row edge. Category chevrons occupy the trailing 16 px and align to the right.
- The panels use a 4 px inter-surface gap, 5 px inner padding, 1 px outline, and 12 px outer
  radius. Row highlights share a 6 px radius and a 1 px transparent border inset.
- Flyout placement starts at the hovered row's top (panel outline + 5 px padding + row index
  times 36 px), flips to the opposite side when needed, and clamps within the output work area.
- Reference basis: `.vendor/plasma-desktop/applets/kicker/MenuRepresentation.qml:118-127`
  defines the sidebar's 2 px inner margin and `smallSpacing` sidebar-to-list margin
  (`:124`). `SideBarItem.qml:23-25` uses medium icons; `ItemListDelegate.qml:49-62` and
  `:103-116` use a doubled small-spacing icon/label gap and small icons/chevrons.
  `ItemListView.qml:129-133` sets zero list spacing and `:170-175` delegates highlights
  to Plasma's shared Highlight component. FlameWM maps those relative kicker metrics to
  20 px icons, 8 px row gap, 36 px rows, 4 px surface gap, and rounded highlights.

## Layout

- Two separate dark translucent popup panels, 255 px wide each, with a 4 px gap between
  them: the rail (`start-menu`, `ui/shell/start.html`) and the flyout
  (`start-flyout`, `ui/shell/start-flyout.html`). Each has its own rounded corners,
  1 px outline, translucent fill and compositor-owned popup backdrop
  (`apply_start_backdrop` -> `set_popup_backdrop` for both surfaces; see
  `docs/PERF_TECHNIQUES_2026-12-06.md`, "Popup translucency contract"). No new backdrop
  path was added.
- Rail rows (icon, bold label, right chevron) are computed from the installed catalog:
  Development, Games, Graphics, Internet, Multimedia, System and Utilities only while at least
  one application matches them, Favorites only with favorites, and Power / Session only when
  the session offers an action. Empty groups are hidden (as in KDE's Application Menu) and the
  rail height follows the visible rows. The selected category keeps a dark-red rounded
  highlight with a lighter outline; hover uses the same tokens in CSS.
- Hovering a category, or Right/Enter on the rail, opens the flyout beside the rail, top-aligned
  with the hovered row. It lists the category's apps (icon + bold label) in alphabetical order.
  Clicking an app launches it and closes the menu. Left/Escape returns to the rail; Escape on
  the closed rail closes the menu.
- Power / Session shows the session actions the session advertises: Lock, Log Out, Sleep
  (suspend), Hibernate, Restart, Shut Down. Each row is shown only when its `SessionCapabilities`
  flag is set (`lock`, `logout`, `suspend`, `hibernate`, `reboot`, `shutdown`). Switch User has no
  `SessionAction` or capability today, so it is not offered.
- Log Out, Restart and Shut Down ask first while `start.confirmSessionActions` is on (the
  default). The Power rows give way to a confirm strip that reuses the lock screen's wording: the
  prompt "Are you sure?", the action's button (Log Out, Restart or Shut Down) and Cancel. Enter or
  the button confirms; Cancel or Escape drops the question and the Power rows return. Lock, Sleep
  and Hibernate act at once. Changing the category, or closing Start, also drops the question.
  Turning the setting off performs these three actions at once, as before.
- The search field sits at the bottom of the rail. The All Programs / Back to categories row
  appears above it only when enabled.
- All Programs and search results stay in the flyout; the rail is never replaced.

## Two-surface design

- `start_flyout` is its own `SurfaceHandle` in `ShellSurfaces`, created next to `start`
  (`runtime/lifecycle.rs`) from `flamewm-start-flyout.rwr` (compiled from
  `ui/shell/start-flyout.html` by `build.rs`). Direct surface wiring is used instead of a
  new `PopupRole`: the rail keeps `PopupRole::Start` for its anchor and grab.
- Placement is pure geometry (`async_projection::start_flyout_rect`): the flyout's left edge
  is the rail's right edge + 4 px, its top is the rail's top + panel padding + the visible
  row index times 36 px (`start_menu_height`), clamped to the work area. When the right side
  has no room it flips to the rail's left. Height is exactly its rows (capped to the work
  area; the list scrolls inside).
- The flyout is shown only while a category (or Power / Session, search results or All
  Programs) is open; `sync_start_flyout` hides it when no category is open and
  `close_transients` hides BOTH surfaces on every Start close path (Escape, outside click,
  launching an app). A category switch unmaps the flyout before reprojecting, and it is only
  presented again once the projection matches the live category/view/query and the measured
  geometry is ready, so the previous category's rows are never shown for a frame.
- The rail owns the single Start pointer grab. Presses on the flyout arrive as an outside
  release on the rail, so the event router treats both surfaces as inside the Start group
  (`input_output` also maps flyout events to the opener's output). Moving the pointer from
  the rail onto the flyout never closes it.
- Keyboard focus stays on the rail surface; key events are routed to the shared Start model,
  so Right/Enter opens the flyout, Left/Escape returns, and Up/Down navigate the app rows.

## Adaptive size

Each surface is sized from its own content. The rail's intrinsic height comes from its CSS
(category rows + optional All Programs row + optional search field). The flyout projection
(`async_projection/start_view.rs`) sizes `start-flyout` from rows x row height, capped at
eight app rows (`flamewm_shell_core::start_menu::start_menu_height`). The popup measure
clamps each result to the work area, and both columns scroll inside when capped.

## Settings

| Key | Default | UI label |
| --- | --- | --- |
| `start.showAllProgramsButton` | `false` | All programs button |
| `start.startInAllPrograms` | `false` | Open in All programs |
| `start.showSearchBox` | `false` | Search box |
| `start.confirmSessionActions` | `true` | Confirm Log Out, Restart and Shut Down |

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
