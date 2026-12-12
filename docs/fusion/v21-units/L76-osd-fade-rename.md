V21-OPEN
# L76-osd-fade-rename

## Ownership
Sole writer: crates/flamewm-shell/src/osd.rs. Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
L68 follow-ups: the OSD Stage::Fade only delays hide; paint real opacity ramp during FADE using the existing surface opacity/alpha API (reuse how other shell surfaces fade; read notification_host.rs) with one-shot timers only while fading and zero idle timers; recompute the workspace OSD label on rename while visible.

## Handoff sections
9 (G01)

## Evidence
