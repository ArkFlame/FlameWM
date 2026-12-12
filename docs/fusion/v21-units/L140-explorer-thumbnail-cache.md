V21-OPEN
# L140-explorer-thumbnail-cache

## Ownership
May edit crates/flamewm-explorer/src/**thumb*.rs and icon code. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer icons/thumbnails: LRU cache keyed by (path, mtime, size); decode off the UI thread; no re-decode on scroll back.

## Evidence
