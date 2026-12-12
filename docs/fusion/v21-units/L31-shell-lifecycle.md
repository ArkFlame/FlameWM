V21-OPEN
# L31-shell-lifecycle

## Ownership
crates/flamewm-shell notifications, OSD, Alt+Tab thumbnails, calendar/clock widgets, tray/dock subscriptions (re-read before edits; L11 edits hover grammar, L04/L12 taskbar entries).

## Mission
Subscriptions not polling: remove periodic timers without a consumer, clock/calendar update only when the displayed value changes (date boundary, format), notification/OSD lifecycle lazy resources, Alt+Tab thumbnail capture only while visible and released after; no layout on stable status updates. Land real code per finding.

## Handoff sections
9, 11 (G01, G04, extras)

## Evidence
