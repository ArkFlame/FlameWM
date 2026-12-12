V21-OPEN
# L77-notification-lazy-center

## Ownership
Sole writer: crates/flamewm-shell/src/notification_host.rs (and notification_center.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
NotificationHost::connect eagerly creates and projects both toast and center surfaces; create the center lazily on first bell open and tear it down on close or after idle; keep toast behavior and ordering. Wire every caller that assumed the center exists.

## Handoff sections
9 (G01)

## Evidence
