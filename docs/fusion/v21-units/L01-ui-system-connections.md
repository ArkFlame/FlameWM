V21-OPEN
# L01-ui-system-connections

## Ownership
Shared UI components/tokens/templates (find them: crates/flamewm-shell quick_controls, crates/flamewm-render-*, ui/**, templates) and the Connections popup shell UI. New files allowed.

## Mission
Build reusable compact PopupHeader/Tabs/IconButton/SwitchRow/RangeRow/ListRow/SectionLabel/InlineStatus/ScrollViewport using the existing document/compiler/renderer (audit supported layout features first). Then the unified Connections popup (Wi-Fi | Bluetooth tabs), reachable from both network and Bluetooth tray icons on the right tab, search, refresh, radio toggles, airplane row bound to the backend DTOs the NM/BlueZ owners expose. Negotiate DTOs by reading their unit files.

## Handoff sections
3, 4, 5

## Evidence
