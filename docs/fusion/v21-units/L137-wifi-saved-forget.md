V21-OPEN
# L137-wifi-saved-forget

## Ownership
May edit crates/flamewm-shell/src/projection/network.rs, ui/shell/network.html, crates/flamewm-integrations-linux/src/network_manager/**, flamewm-api system.rs only for a new action. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wi-Fi Saved section: list saved profiles with a Forget action (NM Connection.Delete) and autoconnect toggle; route through SystemAction like SetAirplaneMode.

## Evidence
