V21-OPEN
# L115-wifi-secret-flow

## Ownership
May edit crates/flamewm-shell/src/quick_controls/**, projection/network.rs, ui/shell/network.html, integrations-linux/src/network_manager/**. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Wi-Fi password flow: secret entry field masked, Show toggle, Connect disabled until WPA min length 8, error line on bad secret from NM state reason, cancel clears the typed secret from memory (zero the String) and the field.

## Evidence
