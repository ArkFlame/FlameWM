V21-OPEN
# L48-viewport-consumers

## Ownership
flamewm-ui/src/components/scroll_view.rs, flamewm-shell taskbar/status network+bluetooth list consumers, flamewm-task-manager row viewport (L29 edits app.rs; coordinate by re-reading before every edit). flamewm-ui-core/src/virtual_list.rs is DONE by L44: consume it, extend only if needed.

## Mission
The new VirtualListModel helpers (clamped_offset, ensure_row_visible, ensure_key_visible, visible_rows, contains_viewport_point) have NO callers. Wire them: (1) ScrollView component returns clamped offsets and uses visible_rows for paint AND hit-test; (2) Task Manager process table: keyboard selection ensure-visible by PID key, offset clamp on filter/resize/process exit; (3) Connections Wi-Fi list: retain scroll by row key across snapshot updates, clamp when list shrinks, keyboard ensure-visible. Update every existing caller you affect.

## Handoff sections
3, 6, 11 (U04, T01)

## Evidence
