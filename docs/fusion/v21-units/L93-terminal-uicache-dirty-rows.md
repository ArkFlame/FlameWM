V21-OPEN
# L93-terminal-uicache-dirty-rows

## Ownership
Sole writer: crates/flamewm-terminal/src/ui.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
UiCache::project_rows walks every pool row per dirty frame. Read how the screen damage list reaches ui.rs (rg dirty|damage in crates/flamewm-terminal/src) and make project_rows visit only dirty rows, skipping rows whose handle and slot are unchanged; full walk only on resize/scroll/theme change.

## Evidence
