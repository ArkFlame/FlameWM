V21-OPEN
# L135-explorer-search-incremental

## Ownership
May edit crates/flamewm-explorer/src/search*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer search: narrow prior results when the query extends the previous one; cancel the stale scan on a new query.

## Evidence
