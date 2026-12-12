V21-OPEN
# L95-widget-clock-timers

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/mod.rs and widgets/timers*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
Desktop widgets: each widget arms its own periodic timer. Replace with one next-deadline timer across widgets (min over per-widget next-due), none while all widgets are hidden/occluded, clock widgets aligned to second/minute boundary.

## Evidence
