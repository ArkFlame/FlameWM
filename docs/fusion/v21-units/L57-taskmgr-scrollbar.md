V21-OPEN
# L57-taskmgr-scrollbar

## Ownership
ui/ task-manager template + CSS, flamewm-task-manager scroll/event geometry, flamewm-ui/src/components/scroll_view.rs (L48 consumes it; re-read). Read docs/fusion/v21-units/L29-settings-taskmgr-r2.hub.md and APPLY it yourself.

## Mission
Land the bounded process-table viewport end to end: fixed header, scrollbar thumb with drag, wheel, PageUp/Down/Home/End, clamped offset using flamewm-ui-core VirtualListModel (clamped_offset, ensure_row_visible), visible-rows-only row nodes, geometry and hit-test clipped to the viewport. Read the UI reference HTML (Task Manager panel) first. Update every caller.

## Handoff sections
6, 11 (T01, T05)

## Evidence
