V21-OPEN
# L49-audio-revision-wire

## Ownership
helper audio protocol serialization (rg the audio snapshot encode/decode across flamewm-audio*, flamewm-shell quick_controls/host/{helper_events,snapshot,projection}.rs, flamewm-control-*), plus flamewm-shell/src/taskbar/status/audio.rs and projection/audio.rs. Read L36-audio-mixer-r3.md and its .hub.md first. You may edit any shared protocol file; re-read before edits.

## Mission
CORRECTNESS BLOCKER: L36 added `revision` to the audio snapshot (flamewm-api system.rs, pulse.rs) and memoized visible_rows in taskbar/status/audio.rs keyed by revision+tab+offset, but the helper protocol does not serialize the revision, so downstream snapshots keep a default revision and the memo would NEVER invalidate (stale mixer UI). Serialize/deserialize revision end to end (encode, decode, snapshot construction, every constructor/match/test fixture you break). If any path cannot carry a real revision, make the memo key fall back to a content hash/len+generation so it can never go stale. Then continue: per-device route/profile list + active profile through helper to Devices tab, demand-gated meter.

## Handoff sections
5, 11 (A01, A03, A04)

## Evidence
