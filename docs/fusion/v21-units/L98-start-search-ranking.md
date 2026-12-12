V21-OPEN
# L98-start-search-ranking

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs (search part) and crates/flamewm-shell-core/src/start*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Start menu search: ranking is by plain substring? Implement prefix > word-start > substring > fuzzy scoring for app names and keywords, stable tie-break by recent use then name, recompute only when the query string changes (memo last query + results).

## Evidence
