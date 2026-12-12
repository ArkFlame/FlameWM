V21-OPEN
# L21-nm-wifi-model-r2

## Ownership
flamewm-api system.rs NetworkSnapshot DTO, flamewm-integrations-core/linux network_manager/**, network_slot.rs, rfkill, shell network projection consumers. Read L02-networkmanager-radio.md and L02-networkmanager-radio.hub.md and APPLY the hub request yourself.

## Mission
Raw-byte SSID + NM device/AP object path + security identity end to end; hardware-block and adapter identity in the snapshot; profile matching by SSID+security; confirmed WirelessEnabled toggle; bounded per-adapter RequestScan on open/refresh; airplane intent/restore of only radios this feature changed; fix every consumer and match you break.

## Handoff sections
4, 11 (N01-N08)

## Evidence
