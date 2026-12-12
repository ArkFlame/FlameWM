V21-OPEN
# L84-finder-per-row-keys

## Ownership
Sole writer: crates/flamewm-finder/src/{state.rs,render*.rs,input.rs} (not search.rs). Re-read before each edit.

## Mission
From L80: row projection is keyed by the whole visible window, so a selection move re-projects all eight visible rows. Give each visible slot its own key (result id + highlight ranges + selected flag), keep the previous per-slot keys, and project only slots whose key changed; selection move then touches exactly the old and new selected slots. Read how crates/flamewm-explorer/src/app/projection.rs reuses row slots for the pattern. Land code, wire the caller, set marker V21-DONE, list files, state nothing compiled.

## Evidence
