V21-DONE
# L86-rfkill-resample

## Ownership
Sole writer: crates/flamewm-integrations-linux/src/rfkill*.rs (create if absent; wire in network_manager mod or lib.rs). Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Hardware radio block (rfkill) is read once; resample on NM WirelessHardwareEnabled change and on BlueZ owner change so the hardware-blocked sentence clears when the switch is released. Find where hardware block is parsed (rg WirelessHardwareEnabled) and add the resample trigger.

## Evidence
