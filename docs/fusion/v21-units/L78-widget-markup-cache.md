V21-OPEN
# L78-widget-markup-cache

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/sync.rs (read mod.rs/sampling.rs custom_needs cache for the pattern). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
L58 follow-up: sync_custom reparses markup via parse_markup and fit_lines each time custom content is redrawn: add a bounded parsed-markup cache per widget keyed by (widget id, template, size), invalidated on template edit, size change and removal; reuse unchanged text when sample values are equal.

## Handoff sections
9 (G01)

## Evidence
