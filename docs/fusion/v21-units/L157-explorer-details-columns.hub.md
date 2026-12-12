# L157 Explorer Details Columns — parent integration

The owning app-action callback is in
`crates/flamewm-explorer/src/main.rs`, outside this unit's authorized
`crates/flamewm-explorer/src/app/**` paths. A complete implementation cannot
be wired by this worker without editing that shared entry point.

Required parent-owned integration:

1. In the `UiControllerEvent::Action` arm, after `app.event(action)`, detect
   an active `app.col_drag` Motion and use a selective column projection
   instead of falling through to `app.project(document)`.
2. Add the selective projection implementation under
   `crates/flamewm-explorer/src/app/**`. It must update header divider/column
   geometry and visible row column geometry for the latest widths, while
   avoiding the normal full chrome/list projection. The normal row projection
   keys include widths, so explicitly preserve correct row state and visible
   geometry; do not leave `RowsKey`/written-slot caches claiming stale widths.
3. Keep the existing Release path in `app/scroll.rs::column_grip` as the sole
   preference save point. Do not write preferences on Motion.

Acceptance observation: pointer batches repaint only the header and visible
rows; clamping remains in `Widths::drag_divider`; persisted values match the
final widths after one release save. This is a source-only request, not a
request to run tests or builds.
