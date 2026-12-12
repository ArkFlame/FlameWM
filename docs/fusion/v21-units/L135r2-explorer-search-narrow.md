V21-OPEN
# L135r2-explorer-search-narrow

## Ownership (EXTENDED)
You may edit crates/flamewm-explorer/src/app/navigation.rs, crates/flamewm-explorer/src/search*.rs and crates/flamewm-explorer/src/app/mod.rs for wiring. Re-read first.

## Mission
At navigation.rs:41-43 a new query discards all visible rows and restarts the root walk. When the new query extends the previous one (starts_with, same root), keep the prior hits filtered by the new query immediately and still run the walk only to add late matches; an unrelated query starts fresh; late batches from a stale query id are ignored.

## Evidence
