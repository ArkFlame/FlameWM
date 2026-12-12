V21-OPEN
# L101-settings-sliders-ack

## Ownership
Sole writer: crates/flamewm-settings/src/sliders.rs and ui/settings.html slider rows. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Percent sliders must show the percent value label beside every slider and commit the final value on release (final ack): confirm drag updates the label live without writing settings each pixel, writes once on release or key commit, and rolls the label back if the write fails. Fix every slider path missing this.

## Evidence
