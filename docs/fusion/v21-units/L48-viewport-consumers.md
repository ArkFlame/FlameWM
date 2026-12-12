V21-DONE
# L48-viewport-consumers

## Ownership
flamewm-ui/src/components/scroll_view.rs, flamewm-shell taskbar/status network+bluetooth list consumers, flamewm-task-manager row viewport (L29 edits app.rs; coordinate by re-reading before every edit). flamewm-ui-core/src/virtual_list.rs is DONE by L44: consume it, extend only if needed.

## Mission
The new VirtualListModel helpers (clamped_offset, ensure_row_visible, ensure_key_visible, visible_rows, contains_viewport_point) have NO callers. Wire them: (1) ScrollView component returns clamped offsets and uses visible_rows for paint AND hit-test; (2) Task Manager process table: keyboard selection ensure-visible by PID key, offset clamp on filter/resize/process exit; (3) Connections Wi-Fi list: retain scroll by row key across snapshot updates, clamp when list shrinks, keyboard ensure-visible. Update every existing caller you affect.

## Handoff sections
3, 6, 11 (U04, T01)

## Evidence

Status: partial.

Changed files:
- `crates/flamewm-ui/src/components/scroll_view.rs`: exposed clamped offset and visible row range from canonical viewport model; hit testing uses that visible range.
- `crates/flamewm-shell/src/taskbar/status/network.rs`: Wi-Fi row projection now uses the shared visible-row model.
- `crates/flamewm-task-manager/src/app.rs`: process viewport derives height from resized window, clamps through shared model, paints only its visible range, and reveals selected PID+start identity.

Source evidence: `crates/flamewm-shell/src/quick_controls/host/snapshot.rs` owns network scroll offset; `helper_events.rs` edits filter and keyboard row focus; `tick.rs` replaces snapshots. Shared changes are specified in `L48-viewport-consumers.hub.md`; the Bluetooth status consumer contains no device-list projection (`taskbar/status/bluetooth.rs`).

Reference: none used; no novel behavior was taken from `.vendor/**`.

Blockers: parent integration of the exact shared-hub request remains outstanding. Task Manager and UI source changes are not compiled or tested per source-only constraint.

Next source-confirmed problems: parent to apply the shared-hub request. Task Manager source uses `visible_rows` for row count and paint projection and clamps in `paint_table` after hit rebuilding; keyboard selection resolves PID+start and ensures visibility. The scrollbar still uses the cached row-count `viewport` for thumb geometry, while paint uses pixel-derived row count; reconcile these during later viewport integration if resize/fractional geometry exposes disagreement.

Future acceptance observations: reorder/refresh Wi-Fi AP snapshots without moving the keyed visible row; remove APs and shrink the list without a blank/out-of-range viewport; keyboard focus advances off-screen rows into view; Task Manager filter, resize, process exit, and sort preserve valid offset and reveal selected identity; pointer hit and paint agree at viewport boundaries.
