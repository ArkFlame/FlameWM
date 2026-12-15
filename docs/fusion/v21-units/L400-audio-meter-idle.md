V21-OPEN
# L400 audio meter idle

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Route evidence
- Loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`.
- Reason: source/call-path discovery and Rust audio event/lifecycle review.

## Status
V21-OPEN — source review found no peak meter, stream polling timer, or periodic audio snapshot polling defect in the assigned production paths. Pulse stream changes arrive through `Facility::SinkInput` subscription events and coalesced reconciliation, not a periodic poll. Shell audio projection is driven by changed snapshots; the only quick-control tick poll inspected is weather search. No production fix is applicable.

Production files/functions inspected:
- `crates/flamewm-integrations-linux/src/pulse.rs`: `PulseAdapter::connect`, `install_context_locked` (subscribes to SINK/SOURCE/SINK_INPUT/SERVER), `context_state_changed`, `arm`, `flush`, `mark_full`, `queue_target`; sink-input events queue incremental reconciliation, with no stream polling timer.
- `crates/flamewm-shell/src/quick_controls/host/tick.rs`: `tick_host` polls `weather_search` only; audio snapshots are reprojected only when `system_reprojection_needed` detects audio changes.
- `crates/flamewm-wm-x11/src/runtime/mod.rs`: startup `request_snapshot` and audio snapshot callback/wake plumbing.
- `crates/flamewm-wm-wayland/src/control/service.rs`: startup `request_snapshot`, callback queue and event-loop ping.
- `crates/flamewm-audio-helper/src/main.rs`: `AudioBackend::snapshot` and subscription callback publishing; request loop does not periodically poll audio.
- `crates/flamewm-audio-helper/src/session.rs`: `serve` handles incoming requests and idle exit; no recurring meter/stream request.
- `crates/flamewm-integrations-linux/src/audio_protocol.rs`: snapshot protocol carries stream volume/mute/identity, no peak meter fields.
- `ui/`: meter search found unrelated assistant usage meters only.

Changed paths: `docs/fusion/v21-units/L400-audio-meter-idle.md` (source evidence/status only).
Checks: none permitted; no compilation or tests.
Blockers/next: none identified in this mission; revisit if a peak-meter or periodic stream sampler is added to production.

## Mission
crates/flamewm-shell/src/quick_controls audio and integrations audio: peak meters / stream polling must stop when the mixer popup is closed. Find the polling timer and gate it on popup open.

## Current pass
- Status: partial; no applicable production defect found, so no production code changed.
- Files changed: `docs/fusion/v21-units/L400-audio-meter-idle.md` — reconciled the unit marker and recorded current hot-path evidence.
- Hot path reviewed this pass: `PulseAdapter::connect`, `install_context_locked`, `arm`, `flush`, and `end_pass` in `crates/flamewm-integrations-linux/src/pulse.rs`; `tick_host`, `system_reprojection_needed`, and `apply_system_snapshot` in `crates/flamewm-shell/src/quick_controls/host/tick.rs`; `AudioBackend::snapshot` and subscription callback publishing in `crates/flamewm-audio-helper/src/main.rs`; `serve` and `wait_until_ready` in `crates/flamewm-audio-helper/src/session.rs`; audio snapshot fields in `crates/flamewm-integrations-linux/src/audio_protocol.rs`.
- Finding: Pulse stream updates are subscription-driven and coalesced; popup ticks poll only weather search. Audio snapshots are reprojected only when changed and the open surface consumes audio state. No peak-meter field or meter request exists in the active protocol/UI paths, so there is no meter polling timer to gate.
- Checks: none permitted; nothing compiled or tested.
- Blockers: requested meter lifecycle has no existing meter implementation or polling path to modify. Revisit when a production meter or recurring stream sampler is introduced.
- Next worst problems found: none source-confirmed within this mission.
- Future acceptance observations (not tests): while mixer is closed, verify no meter sampling/request cadence exists; when open, verify any future meter sampler starts only on demand and reliably stops on close, replacement, shutdown, and service loss without reducing visible update cadence.
