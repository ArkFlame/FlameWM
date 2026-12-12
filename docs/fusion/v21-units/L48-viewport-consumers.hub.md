# L48 shared-hub patch request

Do not implement this request in the L48 worker's owned files; parent owns the shared quick-controls paths.

1. In `crates/flamewm-shell/src/quick_controls/host/snapshot.rs`, add a retained visible Wi-Fi AP path key alongside the existing `network_scroll_offset`. Keep row identity as the existing NetworkManager AP object `path`; do not use SSID, slot, or label.
2. In `helper_events.rs`, resolve the current filtered AP rows through `project_visible_rows` using the current snapshot/query/offset. On keyboard focus movement/activation, save the focused row's AP path as the retained key. On filter edits/clear, clear the key and reset offset to zero. After row focus changes, use a `VirtualListModel` over the filtered AP count (44px rows, 180px viewport) with `ensure_key_visible` and store the resulting clamped pixel offset. This must leave focus and action dispatch tied to the resolved AP path, not a stale slot.
3. In the system-snapshot replacement path in `tick.rs`, before replacing the snapshot, preserve the retained AP path. After replacement, reproject filtered AP rows against the new snapshot, resolve that exact path if it remains present, and call `ensure_key_visible`; always clamp `network_scroll_offset` to the new filtered content extent, including when the key disappeared or the AP list shrank. Do not force offset to zero for unrelated RSSI/status changes. If the retained key vanished, clear it and retain the clamped prior offset.
4. Ensure reprojection follows the existing Network popup path after any offset/focus adjustment. Do not create a second list model or alter backend authority.

Acceptance: an RSSI-only refresh preserves the same AP path at the same viewport position; reordered AP snapshots retain the keyed row; removal/shrink clamps without stale focus or out-of-range actions; keyboard navigation scrolls the focused AP into view and Enter activates its current path.
