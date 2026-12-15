V21-DONE
# L326 notification center rows

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-shell/src/** notification center: per-row hover must repaint only the old and new row rect; the list must scroll via retained rows (no full rebuild per wheel tick). Find the first full rebuild on hover or scroll and replace with a targeted update with caller wiring.

## Status
- Landed: wheel scrolling now keeps the existing layout revision and translates the retained descendant row geometry by the actual clamped offset; damage stays bounded to the scroller viewport.
- Hover evidence: the notification template uses `:hover` paint styles, and X11 `redraw_if_dirty` routes interaction-only command diffs through separate old/new damage strips. No notification host projection occurs on hover.
- Root cause: `RuntimeDocument::apply_scroll_delta_in_viewport` called `touch_light`, incrementing `layout_revision`; `X11App::redraw` therefore missed its retained `LayoutKey` and recomputed layout on every wheel tick.
- Changed paths:
  - `crates/flamewm-render-core/src/model/document.rs`: add scroll-only revision invalidation that retains layout.
  - `crates/flamewm-render-core/src/model/interaction.rs`: use scroll-only invalidation for viewport-clipped wheel scroll.
  - `crates/flamewm-render-x11/src/app/input.rs`: keep test-facing scroll API and add retained-layout wheel path with clamped offset delta.
  - `crates/flamewm-render-x11/src/app/scroll.rs`: shift only descendants of the scroller in the cached layout.
  - `crates/flamewm-render-x11/src/app/events.rs`, `crates/flamewm-render-x11/src/app/events/event_loop.rs`: wire the retained path into Button4/5 handling.
- Evidence read: `notification_center::view`, `nodes_with_focus`, `NotificationHost::refresh_center`, notification template `.nc-list`/`:hover`, `apply_wheel_scroll`, `apply_scroll_delta_in_viewport`, `X11App::redraw_if_dirty`, and `X11App::redraw` layout-key reuse.
- Reference scan: no local `.vendor` files were available; no upstream behavior was copied.
- Blockers: source-only brief forbids compilation and tests; neither was run. Changes span shared render-core and X11 renderer owners and need parent integration review.
- Next worst problems found: scroll thumb updates still use `set_scroll_offset`/`touch_light` and can relayout per drag tick; keyboard focus reveal uses full-layout scroll and should be audited for retained translation.
- Future acceptance observations: wheel across the notification list changes only viewport pixels and retains row geometry without layout recompute; clamped top/bottom ticks do not move rows; nested scrollers preserve clipping; hover transitions repaint only old/new row bounds with no layout rebuild.
