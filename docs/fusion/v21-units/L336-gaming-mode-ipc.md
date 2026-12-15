V21-OPEN
# L336 gaming mode ipc

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages, never change renderer damage semantics (no full-dirty on scroll), never rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-*/src/** gaming mode: entering/leaving gaming mode must go through the typed control request, be acknowledged with the new revision, and be reflected in the tray indicator; find any path that flips the flag locally without the ack and route it through the existing SystemAction/settings write.
