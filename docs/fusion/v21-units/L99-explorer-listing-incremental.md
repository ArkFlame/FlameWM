V21-OPEN
# L99-explorer-listing-incremental

## Ownership
Sole writer: crates/flamewm-explorer/src/watch.rs and crates/flamewm-explorer/src/app/listing*.rs (create if absent). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Explorer watch events: a single inotify create/delete currently relists the whole directory? Find with rg inotify|watch in crates/flamewm-explorer/src; apply incremental insert/remove/modify into the sorted listing (binary search by the active sort key), debounce bursts to one projection, keep selection by path.

## Evidence
