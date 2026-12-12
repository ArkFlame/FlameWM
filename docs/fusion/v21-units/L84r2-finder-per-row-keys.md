V21-OPEN
# L84r2-finder-per-row-keys

## Ownership
Sole writer (EXTENDED, answers your hub request): crates/flamewm-finder/src/{lib.rs,paint.rs,state.rs,input.rs} (not search.rs). You may add the per-slot key field to Finder in lib.rs and initialize it; no other worker touches these files. Re-read before each edit.

## Mission
From L80: row projection is keyed by the whole visible window, so a selection move re-projects all eight visible rows. Give each visible slot its own key (result id + highlight ranges + selected flag), keep the previous per-slot keys, and project only slots whose key changed; selection move then touches exactly the old and new selected slots. Read how crates/flamewm-explorer/src/app/projection.rs reuses row slots for the pattern. Land code, wire the caller, set marker V21-DONE, list files, state nothing compiled.

## Evidence

## Status

Partial; useful per-slot code cannot be wired until the shared `Finder` state hub exists. No Rust source changed.

## Files

- `docs/fusion/v21-units/L84-finder-per-row-keys.hub.md` — exact narrow request for the required shared field and initialization.
- `docs/fusion/v21-units/L84-finder-per-row-keys.md` — status and blocker.

## Blocker

`Finder` is defined in `crates/flamewm-finder/src/lib.rs`, and its retained row cache is stored there (`rows_key`). Per-slot previous keys must survive separate calls to `paint_items`; no assigned source file provides viable persistent storage without a disconnected helper. The hub request above is required before implementation can continue.

## Next

After the hub adds the field and initialization, define slot keys from item identity, highlight ranges and selected state in the render owner, compare each visible slot with its prior key, project only changed slots, and invalidate/reset keys for non-file views. Selection-only movement should change only the former and new selected slot keys.

## Future acceptance

Statically verify key identity covers changed item contents/highlight ranges, per-slot invalidation and non-file transitions, and that selection-only changes update exactly two slots when both are visible. Later authorized validation should exercise result replacement, scrolling, query highlighting and selection movement. Nothing compiled; no tests run.
