V21-OPEN
# L75-terminal-backlog-scan

## Ownership
Sole writer: crates/flamewm-terminal/src/wake.rs and crates/flamewm-terminal/src/ui.rs. Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
L66 follow-ups: OutputBacklog::fill drains the whole channel per wake with a linear per-tab scan per event: index tabs by id (small map or vec by slot) so fill is O(events); UiCache::project_rows walks every pool row per dirty frame: walk only dirty rows from the screen damage list and skip rows whose handle and slot are unchanged.

## Handoff sections
9 (P01, P02)

## Evidence
