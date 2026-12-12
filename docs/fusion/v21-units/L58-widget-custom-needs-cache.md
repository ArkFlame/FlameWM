V21-OPEN
# L58-widget-custom-needs-cache

## Ownership
crates/flamewm-desktop/src/widgets/** (you own it; L54 landed the uptime fix, re-read).

## Mission
Source-confirmed by L54: `custom_needs` reparses custom widget templates on the scheduler and sync paths. Cache the parsed needs (sample kinds required) keyed by the widget revision/template identity so unchanged widgets never reparse, invalidate on template/revision change and widget removal, bound the cache, and update every caller. Then scan the same crate for the next per-tick allocation/reparse and fix it.

## Handoff sections
9, 11 (G01)

## Evidence
