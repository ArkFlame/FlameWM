# V19 Start menu ghost: source analysis

## Finding (source only, not built or run)

Two Start visuals coexisted on the same frame:

- The open category's rail fill: `projection/start.rs` `project_start` paints `start-category-<name>`
  with accent 0x66 background and 0x99 border whenever the category owns the flyout. That paint ignores
  the pointer and the keyboard, so it stayed lit while an app row held the highlight.
- The app-row highlight: `async_projection/start_view.rs` `project_start_highlight_delta` paints the
  `start-app-slot-N` row with accent 0x38 fill and 0x80 border.

Hover itself is correct: category hover is CSS `.start-category:hover` on the rail, app hover is
`hover_start_slot`, leaves clear both through the renderer's `LEAVE_NOTIFY` path. The stale visual
was the projected open-category fill, not a missed leave.

## Fix

- `async_projection/start_view.rs`: new `project_open_category_fill(document, category, lit)`
  paints or clears the open category node.
- `app/start_view.rs` `project_start_selection`: lights the open category only when no app row is
  highlighted, the rail is not in search mode and the view is Categories. Keyboard highlight and
  pointer hover both suppress it; clearing the highlight (pointer leave, category hover, Left) restores it.
- `projection/start.rs` `project_start` still paints the open category on full projection. It ends with
  `project_start_selection`, which applies the rule above in the same call, so the final state is correct.

## Gaps

- Not built or tested (source-only session). Needs `cargo test` for `flamewm-shell` and a visual check.
- `.start-app:hover` (CSS) and the projected row highlight can still both paint on one app row. The
  projected background overrides CSS hover on app rows, so this is likely invisible, but not verified.
- Category CSS hover on the open category row stacks with its lit fill on that row. Same row, not a ghost.

This is source evidence, not a runtime diagnosis. No build, test, or runtime
verification was permitted.

## State and style paths

- `ui/shell/start.html:12-31` defines the category buttons and search-result
  slots; `ui/shell/start-flyout.html:12-19` defines the separate flyout slots.
  Both use `ui/shell/flamewm.css:104-105,118-119`: transparent base styles
  and independent `:hover` fills and outlines.
- `crates/flamewm-shell/src/event_router/route.rs:632-666` resets the row
  selection on category hover, then dispatches the category. The control
  handler stores `start_category` and resets the selection at
  `crates/flamewm-shell/src/app/control.rs:268-282`.
  `crates/flamewm-shell/src/projection/start.rs:280-299` independently paints
  that category whenever it is visible, the query is empty, and the view is
  Categories. This is an open-category marker, not a pointer-hover flag; it
  remains painted when a flyout row is highlighted.
- `crates/flamewm-shell-core/src/selection.rs:7-19,36-70` stores exactly one
  row owner, `Keyboard(index)` or `Hover(index)`. Arrow navigation reaches
  `step` through `crates/flamewm-shell/src/event_router/route.rs:449-481`
  and `crates/flamewm-shell/src/app/start_view.rs:218-265`; pointer hover
  reaches `hover` through `route.rs:571-580` and `start_view.rs:441-471`.
  This state does not suppress the renderer's separate CSS `:hover` state.
- `crates/flamewm-shell/src/app/start_view.rs:486-536` tracks the previous
  row and its surface, clearing the old surface on a search/flyout transfer.
  `crates/flamewm-shell/src/async_projection/start_view.rs:624-684` paints
  row background and border overrides; deselection writes a *transparent
  background override* and clears only the border override. It does not remove
  the background override. A `previous == next` delta does nothing.
- The renderer stores the entire literal color, including alpha, in
  `crates/flamewm-render-core/src/model/style/runtime.rs:31-62`; clearing
  removes that field at `:45-58,213-218`. Interaction style is chosen first,
  then runtime background, border, and opacity overrides are applied at
  `:465-514`. Therefore clearing an override can reveal CSS hover again; a
  transparent override is not equivalent to clearing it. No evidence above
  proves that an independent opacity override is currently set on these
  rows, or that a stale compositor surface causes the reported artifact.

## Precise proposed edit

1. Remove the two Start-specific `:hover` rules in
   `ui/shell/flamewm.css:105,119`; keep the transparent base rules. Let the
   existing selection projection, rather than CSS pointer state, own both
   hover and keyboard row visuals. Do not remove hover rules for other widgets.
2. Add a category-highlight boolean to `project_start` in
   `crates/flamewm-shell/src/projection/start.rs:265-299` and thread it through
   the rail projection callers. Gate its `selected` condition with that boolean.
   In `ShellLoop`, make the boolean false whenever
   `start_selection.highlighted()` is present, and true when the selection is
   empty and the current category is open. Reproject the rail category styles
   whenever `project_start_selection` changes the row highlight, including
   pointer leave, scrolling, view/query changes, and cross-surface transfers.
   Keep `start_category` itself intact: it still determines flyout content and
   placement. This prevents the persistent category marker and row outline
   being active simultaneously without closing the flyout.
3. In both full and delta row projection functions at
   `crates/flamewm-shell/src/async_projection/start_view.rs:624-684`, replace
   the deselected transparent `background` write with `background_clear`, and
   retain `border_clear`; selected rows still write their existing alpha-bearing
   colors. On a surface transfer clear the old row before painting the new one,
   as `start_view.rs:521-534` already attempts. If this feature introduces
   per-node opacity overrides, clear them too rather than leaving an alpha
   override behind; the current `UiDocumentAccess` interface at
   `crates/flamewm-ui-document/src/template.rs:258-266` exposes opacity setting
   but no opacity-clear operation, so add a real clear operation if needed,
   rather than assuming `opacity(1.0)` removes an override.
4. Add projection and interaction regressions for category-to-row, keyboard
   to pointer and pointer to keyboard, same-index ownership change, row leave,
   scroll, query/flyout transfer, and closing/reopening. Inspect effective
   styles and override removal, including alpha, on both documents; verify
   visually at runtime separately. These checks were not run in this task.
