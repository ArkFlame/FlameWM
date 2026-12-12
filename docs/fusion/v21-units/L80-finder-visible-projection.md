V21-OPEN
# L80-finder-visible-projection

## Ownership
Sole writer: crates/flamewm-finder/src/{state.rs,render*.rs,input.rs} (not search.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Finder E05: project only the visible result rows with retained row nodes; typing must not rebuild rows whose result and highlight are unchanged; selection move updates two rows only.

## Handoff sections
9 (E05)

## Evidence
