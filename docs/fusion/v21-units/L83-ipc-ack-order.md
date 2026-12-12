V21-OPEN
# L83-ipc-ack-order

## Ownership
Sole writer: crates/flamewm-control-core/src/{dispatch*.rs,coalesce*.rs} (new files allowed; not mutations.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
IPC G04: coalesce repeated state-only updates (not ordered actions) with trailing delivery and acks preserved; bound the queue; add the coalescing helper and wire the sender path that currently floods (find with rg for send loops in control-core/dbus).

## Handoff sections
9 (G04)

## Evidence
