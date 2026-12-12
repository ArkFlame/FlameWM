V21-OPEN
# L02-networkmanager-radio

## Ownership
NetworkManager integration + rfkill/airplane abstraction (find: flamewm-integrations-linux network/rfkill, taskbar status/network projection model side).

## Mission
Adapter-aware Wi-Fi model (device+AP object path identity, raw SSID, security), confirmed WirelessEnabled/hardware block state, bounded per-adapter RequestScan on open/refresh only, connect/disconnect/forget with secret agent, truthful airplane intent+restore of only radios this feature changed, service restart/hotplug invalidation. Expose DTOs for L01.

## Handoff sections
4, 11 (N01-N08)

## Evidence
