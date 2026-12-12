V21-OPEN
# L94-explorer-metadata-batch

## Ownership
Sole writer: crates/flamewm-explorer/src/app/metadata*.rs (create if absent) and crates/flamewm-explorer/src/lib.rs only for wiring. Re-read before each edit; land code, wire callers, never stop for permission or API discovery (read callers with rg). If a needed file is unowned by another unit you may edit it and record it.

## Mission
Explorer directory listing does stat per entry on the UI thread path? Find with rg 'metadata(' in crates/flamewm-explorer/src; move stat/mime to the existing worker or batch it (readdir DirEntry::metadata already cached on Linux), show names first and fill size/mtime when ready without re-sorting while the user scrolls.

## Evidence
