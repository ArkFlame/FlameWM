V21-OPEN
# L61-airplane-apply

## Ownership
You are AUTHORIZED to edit every shared file the proposal names: flamewm-api network/bluetooth DTOs, control wire enums/handlers (flamewm-control-core/dbus), flamewm-integrations-core/linux rfkill + network + bluetooth, flamewm-shell quick_controls protocol/host and projection. Other workers edit nearby files (L35 NM DTO, L22 BlueZ, L47 routing): re-read every file immediately before each edit, make the smallest coherent change, update every match/constructor you break.

## Mission
L52 returned BLOCKED and left docs/fusion/v21-units/L52-radio-airplane.hub.md and L52-radio-airplane.md. READ BOTH, then APPLY the hub's contract yourself end to end: a truthful local radio policy (airplane intent) that remembers only radios this feature turned off, restores them only if unchanged externally, shows partial failure, labels itself as local radio policy where no host API exists, never touches Ethernet/VPN, uses the existing rfkill/NM/BlueZ abstractions (no root shell commands). Wire DTO -> backend -> control action -> shell projection -> a single compact airplane row in the Connections popup per the UI reference HTML (docs/fusion/V21-UI-REFERENCE.html). No hub-only output.

## Handoff sections
4, 11 (N03, N04)

## Evidence
