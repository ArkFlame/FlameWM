# L174 shared-owner request

Virtualised notification-center rows beyond the current fixed 5 groups x 3 items = 15 slots.
This is the distinct request from `L129-notification-center-rows.hub.md` (stable row keys and
incremental upsert); both must land together because the window projection reuses the keyed row
identity.

## Current source facts

- `crates/flamewm-shell/src/notification_center.rs:58-59` fixes `MAX_GROUP_SLOTS = 5` and
  `MAX_ITEM_SLOTS = 3`; `view()` (`:165-211`) drops every group past the fifth without counting it
  (`None => continue`, `:182-183`), so a sixth app is invisible with no overflow indicator.
- `nodes_with_focus()` (`:325-393`) writes one fixed slot set; `item_count`/`item_at`/`key_action`
  (`:397-439`) treat the 15 slots as the whole Tab order.
- `crates/flamewm-shell/src/notification_host.rs:860-929` reprojects the fixed slots on every
  history revision; `apply_center_command()` (`:737-805`) resolves a press against the last
  `center_view`, and `center_key()` (`:827-854`) moves focus without scrolling.
- `ui/shell/notification-center.html` declares the five groups and fifteen rows statically; the
  list is `data-scroll="nc-list"` and the runtime already retains its scroll state.
- Existing primitives, do not reinvent:
  - `crates/flamewm-ui-core/src/virtual_list.rs:7-93`: `VirtualListModel` with
    `visible_range()`, `ensure_row_visible()`, `ensure_key_visible()` and `visible_rows()`.
  - `crates/flamewm-ui-x11/src/surface_runtime.rs:577-640`: `scroll_offset()`,
    `apply_scroll_delta()` and `set_scroll_offset()`.
  - `crates/flamewm-task-manager/src/app.rs:12` and `crates/flamewm-shell/src/taskbar/status/network.rs:96`
    are working consumers of the same model.

## Requested change (one coherent slice)

1. In `notification_center.rs`, keep the complete ordered group list in `CenterView` (remove the
   silent fifth-group drop) and expose a flat display-order `Vec<CenterRow>` whose key is the
   history `seq` already carried by `CenterItem`. Group metadata (app name, mute, count) stays
   separate from row content so a count change does not rewrite rows.
2. Add a `CenterWindow` built from `VirtualListModel { row_count, row_height, viewport_height,
   scroll_offset }` (`viewport_height` = the list's 394 px, row height measured from the projected
   row style). `nodes_with_focus(view, window, focus)` fills the fixed template slots from
   `window.visible_rows()` only, and sets a top/bottom spacer height (or the document scroll
   extent) so scrollbar geometry matches the full content, not the 15 visible slots.
3. Extend `Command` with `ScrollBy { delta }` or reuse the runtime scroll delta: scroll events on
   `nc-list` must reach the host, update the window offset, and reproject once per coalesced tick.
   Do not rescan the provider per pixel; a window move only re-renders the visible slice.
4. `key_action()` focus moves call `ensure_row_visible()` and then `set_scroll_offset()` so Tab,
   Delete and Enter always act on a row that is actually visible; clamp the window before
   resolving a press so a slot cannot target a row that scrolled away since the last projection.
5. Template/projection additions: a `nc-groups-more` count for groups and items beyond the
   projection, `nc-clear` visible only when history is non-empty, and `aria-pressed` on the DND
   toggle. Keep all existing ids and positional action strings, or move to opaque `seq`-keyed
   action values as requested by the L129 hub.
6. Acceptance observations (not tests): with more than 20 notifications across more than five
   apps, scrolling reveals every row, the overflow count is truthful, Tab never focuses a hidden
   row, a press after scrolling resolves the visible row, and dismiss-all empties in one
   projection.

Do not edit the integration provider or the renderer to do this; the existing history revision,
`VirtualListModel`, and runtime scroll APIs are sufficient.
