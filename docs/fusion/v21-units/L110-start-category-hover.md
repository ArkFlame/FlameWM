V21-OPEN
# L110-start-category-hover

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs (uncommitted edits exist: re-read, keep them) and ui/shell/start*.html. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Start categories/apps: ensure exactly one semantic hover fill node per list moves between rows (no per-row fills left behind), cleared on pointer leave, no ghost trail when scrolling under a still cursor.

## Evidence

- `crates/flamewm-shell/src/async_projection/start_view.rs:655-676` paints and clears the open category on one named category node; `:680-710` changes only the old/new application-slot backgrounds. `crates/flamewm-shell/src/app/start_view.rs:457-508` suppresses repeated same-slot hover and clears selection when the pointer leaves or hits a non-selectable row.
- `crates/flamewm-shell/src/app/start_view.rs:360-394,397-434` clears the transient selection before scrolling and reprojects the recycled slots, preventing the highlight from sticking to a different application. It does not retain pointer coordinates or re-hit the stationary pointer after scrolling.
- `crates/flamewm-shell/src/projection/start.rs:280-299` reapplies the open-category fill during rail projection; `crates/flamewm-shell/src/app/start_view.rs:564-575` clears it while an application slot is highlighted. `ui/shell/start.html:12-21` defines category rows, but the assigned HTML ownership covers only `start*.html`, not their stylesheet.
- The category-hover overlay still requires style/positioning and category pointer-event wiring, whose owners (`ui/shell/flamewm.css`, `async_projection/start_view.rs`, and `app/control.rs`) are outside this unit's allowed paths. An HTML-only overlay would be inert; changing the owned controller without the missing hit-test/event contract would guess at pointer geometry.
- Next worst source-confirmed issue: after wheel scrolling, the selected app slot is cleared and not re-hit under a stationary pointer (`app/start_view.rs:360-394,397-434`). Future fix requires an authorized pointer-coordinate/event contract so the view can re-hit once after row geometry/content changes without carrying a stale slot identity.
- Reference search: no `.vendor/**` files were present in the workspace glob results; no upstream precedent was used.

## Status

Status: source-only completion (no production code landed; scoped implementation is blocked by ownership).

Files changed:
- `docs/fusion/v21-units/L110-start-category-hover.md` — record the verified ownership blocker and next source-confirmed hover issue.

Blockers: assigned ownership excludes the stylesheet and category event/projection owners needed to implement and wire the semantic category hover node. No shared hub change was drafted because the missing work is not a shared manifest/enum/registry hub. Workspace version and routed governance evidence could not be completed: `scripts/version` invokes prohibited Python, so version was not determined; required governance files were not read before the supplied unit findings. No code or runtime checks were performed.

Next worst problems found: stationary-pointer re-hit after list scrolling is missing; current code clears the highlight to avoid stale recycled-row fills.

Future acceptance observations: category hover moves one fill between rows and clears on leave; app hover remains one old/new slot delta; scrolling beneath a stationary pointer selects only the newly hit row, with no recycled-slot ghost. Verify later on X11 and Wayland, without reducing visible cadence.
