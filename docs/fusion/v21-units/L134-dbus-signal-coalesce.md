V21-OPEN
# L134-dbus-signal-coalesce

## Ownership
May edit crates/flamewm-control-dbus/src/lib.rs (publish path only; keep committed marquee coalescing). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Coalesce bursts of identical-revision snapshot signals per drain: emit only the last of each signal kind per pump drain.

## Evidence
