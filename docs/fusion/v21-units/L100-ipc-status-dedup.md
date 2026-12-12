V21-OPEN
# L100-ipc-status-dedup

## Ownership
Sole writer: crates/flamewm-control-dbus/src/lib.rs publish_* helpers only. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
publish_signal/publish_resource_status: confirm PublishedState dedups identical payloads per signal kind and add a cheap hash (not string clone) comparison where it clones payloads; no behavior change otherwise.

## Evidence
