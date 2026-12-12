V21-OPEN
# L79-explorer-scroll-strips

## Ownership
Sole writer: crates/flamewm-explorer/src/app/{projection.rs,scroll*.rs,view*.rs} (not lib.rs, not thumbs.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Explorer E02: wheel/scrollbar scroll must project only newly exposed rows and move retained rows, not re-project the whole viewport; confirm by reading projection.rs row slot reuse, then land the incremental path (row identity keyed by path+size+mtime) and keep marquee and rubber-band exact.

## Handoff sections
9 (E01, E02)

## Evidence
