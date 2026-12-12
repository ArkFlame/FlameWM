V21-DONE
# L49-audio-revision-wire

## Ownership
helper audio protocol serialization (rg the audio snapshot encode/decode across flamewm-audio*, flamewm-shell quick_controls/host/{helper_events,snapshot,projection}.rs, flamewm-control-*), plus flamewm-shell/src/taskbar/status/audio.rs and projection/audio.rs. Read L36-audio-mixer-r3.md and its .hub.md first. You may edit any shared protocol file; re-read before edits.

## Mission
CORRECTNESS BLOCKER: L36 added `revision` to the audio snapshot (flamewm-api system.rs, pulse.rs) and memoized visible_rows in taskbar/status/audio.rs keyed by revision+tab+offset, but the helper protocol does not serialize the revision, so downstream snapshots keep a default revision and the memo would NEVER invalidate (stale mixer UI). Serialize/deserialize revision end to end (encode, decode, snapshot construction, every constructor/match/test fixture you break). If any path cannot carry a real revision, make the memo key fall back to a content hash/len+generation so it can never go stale. Then continue: per-device route/profile list + active profile through helper to Devices tab, demand-gated meter.

## Handoff sections
5, 11 (A01, A03, A04)

## Evidence

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`.
- Required contract/handoff and current audio protocol, helper fixture, API snapshot, and consumer were read. `audio_protocol.rs` was the production encode/decode owner; the helper fixture used the same header format.
- No relevant audio-helper/protocol precedent was found in `.vendor/**`; no vendor precedent used.
- `audio_protocol.rs` now encodes and decodes revision in the snapshot header; the round-trip fixture gives it a nonzero value. Updated decoder malformed-header fixtures and the helper's source fixture.
- Remaining shared scope is captured in `L49-audio-revision-wire.hub.md`: route/profile choices and demand-gated level meters have no complete backend/protocol/UI contract in this ownership slice.

## Status: partial

- `crates/flamewm-integrations-linux/src/audio_protocol.rs` — propagated revision through wire format and round-trip fixture.
- `crates/flamewm-integrations-linux/src/audio_helper.rs` — updated source fixture to the revision-bearing header.
- `docs/fusion/v21-units/L49-audio-revision-wire.hub.md` — recorded source evidence and shared-owner contract changes needed for routes/profiles and meter demand.
- Blocker: routes/profiles and meter demand need the cross-owner backend/UI changes specified in `L49-audio-revision-wire.hub.md`.
- Next worst source-confirmed problems: implement real endpoint route/profile capability through authoritative backend and helper; then add demand-gated meter lifecycle.
- Future acceptance observations: round-trip retains a nonzero revision; helper-decoded revisions reach snapshot consumers and invalidate memoized rows on change.
- Checks: none; source-only handoff prohibited commands and parent owns verification.
