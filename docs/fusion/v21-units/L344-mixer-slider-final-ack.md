V21-OPEN
# L344 mixer slider final ack

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/quick_controls/** audio: while dragging a volume slider send coalesced writes; on release send the final value once and keep the thumb at the user value until the backend snapshot acknowledges that value or an error arrives, then reconcile. Find the first place the thumb snaps back to a stale snapshot value mid-drag and fix with caller wiring.
