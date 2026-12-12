V21-DONE
# L36-audio-mixer-r3

## Ownership
flamewm-audio*, audio helper, quick_controls audio host, shell projection/audio.rs, mixer UI templates. Read L06 unit file and the git diff of projection/audio.rs first.

## Mission
FIRST STEP (mandatory): memoize visible_rows in taskbar/status/audio.rs keyed by a snapshot revision you add to the audio snapshot (flamewm-api audio DTO), then add per-device route/profile list + active profile to the helper snapshot end to end and render a profile picker row in the Devices tab per the reference HTML. Then demand-gated level meter. Land all of it.

## Handoff sections
5, 11 (A01-A04)

## Evidence

- Routes loaded: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`.
- Read `.agents/PROTOCOL.md`, `docs/fusion/v21-units/L06-audio-mixer.md`, V21 handoff sections 5 and 11, `docs/ARCHITECTURE.md`, and current audio API, Pulse controller, taskbar projection, helper and template source. Git state/diff inspection was explicitly prohibited.
- `.vendor` search found no local plasma-pa reference; no upstream reference used.
- Added revision-keyed visible-row memoization and revision propagation through `AudioSnapshot`/`PulseController`.
- Reference HTML inspected at `docs/fusion/V21-UI-REFERENCE.html:19`: Devices rows show a Routes/options affordance, but all values/actions are marked mock.
- Shared protocol and backend capability changes are recorded in `L36-audio-mixer-r3.hub.md`; current endpoint DTO has no route/profile metadata and template has no demand/meter control.
- No checks run, per brief.

## Status: partial

- `crates/flamewm-api/src/system.rs` — added audio snapshot revision.
- `crates/flamewm-integrations-core/src/pulse.rs` — advanced revision across connect, ready, restart and reconciled snapshots.
- `crates/flamewm-shell/src/taskbar/status/audio.rs` — memoized visible rows by revision, tab and scroll offset.
- `docs/fusion/v21-units/L36-audio-mixer-r3.hub.md` — specified shared protocol/backend/UI handoff.
- `docs/fusion/v21-units/L36-audio-mixer-r3.md` — recorded implementation, constraints, and acceptance observations.
- Blockers: helper protocol serialization is outside this unit's ownership; the current endpoint DTO/backend has no route/profile choices or level-meter demand capability.
- Next worst problems: revision is not yet serialized, so downstream snapshots can retain a default revision; then implement real per-device route/profile selection and demand-gated meters through existing owners.
- Remaining: serialize revision in the helper protocol, then implement per-device route/profile through helper and Devices UI, and demand-gated meter. Revision currently advances per accepted reconciliation, including equal content.
- Future acceptance observations: changed snapshots invalidate memoized rows; equal revision/tab/offset reuses rows; scroll or tab changes recompute; helper protocol preserves revision end to end.
