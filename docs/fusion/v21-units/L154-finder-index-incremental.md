V21-OPEN
# L154-finder-index-incremental

## Ownership
May edit crates/flamewm-finder/src/index.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Finder index: reuse prior walk results across query edits, bounded memory, stop walking once enough ranked hits.

## Evidence
