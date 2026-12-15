V21-DONE
# L247-hunt-mixer

## Ownership
May edit the Mixer/audio popup source under crates/flamewm-shell/src/taskbar/status/. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in mixer popup row/slider/tab handling. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; `lean-code` loaded.
- Read the current `crates/flamewm-shell/src/taskbar/status/audio.rs` in full,
  `status/mod.rs`, `flamewm-shell-core/src/status.rs`, `flamewm-ui-core/src/virtual_list.rs`,
  and `ui/shell/audio.html`. The popup source owns paging, tab ordering, identity-fenced actions,
  slider caps and a revision/generation-keyed visible-row cache. The template has four row slots.
- No `.vendor` Plasma audio reference was found by the bounded local lookup; no upstream reference
  was used. No source defect with a reliably demonstrated failing input was established, so no
  speculative production edit was made. The task's requirement to fix three concrete defects is
  therefore blocked rather than met.

## Completion

- Status: partial (no production changes landed).
- Files changed:
  - `docs/fusion/v21-units/L247-hunt-mixer.md` — records source evidence, blocker, and follow-up.
- Blocker: current evidence did not establish three concrete mixer defects; inventing changes or
  treating a hypothetical stale cache as a confirmed bug would violate the source-only defect-hunt
  contract.
- Next worst problems found: none confirmed; continue tracing popup row projection and the actual
  host action-routing callers before assigning a specific failing input.
- Future acceptance observations (not tests): exercise tab changes and scrolling with devices and
  streams appearing/disappearing; verify slider value/cap reconciliation when a device exceeds the
  configured cap; verify row actions continue to target the same stable endpoint/stream after
  reorder or removal.
- Nothing was compiled or tested, as required.

## Second pass (source-only defect hunt)

- Status: landed. Three source-confirmed fixes plus one hardening guard in the owned file; nothing
  compiled or tested.
- Files changed:
  - `crates/flamewm-shell/src/taskbar/status/audio.rs` — `VisibleRowsKey` memo identity and two
    "an increase must never decrease" guards.
- Defects fixed:
  1. `audio.rs:436` (pre-edit) `wheel_volume_request`: an upward wheel tick at a level above the cap
     sent `SetVolume(cap)`, lowering the volume. Failing input: default sink at 140%, `cap = 100`
     (raise-maximum just turned off), `up = true` -> `SetVolume(100)`. Fix: `up && current >= cap`
     returns `None`; down still clamps, matching the pinned 140 -> 100 behavior.
  2. `audio.rs:35` (pre-edit) `VISIBLE_ROWS_CACHE`: the key was `(audio.revision, server_generation)`
     only, omitting `generation`. Failing input: cache `(revision 1, server_generation 5)` for a
     snapshot with sink 1, then project a snapshot with `(revision 1, generation 2,
     server_generation 5)` and sink 2 -> the old sink 1 rows are returned. Fix: `generation` is part
     of `VisibleRowsKey`.
  3. Same memo: the key trusted `revision`, but `flamewm-control-wire` does not serialize
     `AudioSnapshot.revision` (its decoder builds the snapshot with `..AudioSnapshot::default()`),
     so wire-decoded snapshots keep revision 0 and every content change reused the cached rows.
     Failing input: two snapshots with revision 0, generation 0, server_generation 0 and different
     endpoint lists -> the first list is returned for both. Fix: `VisibleRowsKey::of` also hashes
     the tab and every row-defining field (endpoint id/kind/description/volume/mute/default; stream
     id/label candidates/volume/mute).
  4. Hardening: `boost_request` at a row level >= `MAX_VOLUME_PERCENT` used to clamp down and could
     send a decrease. It now returns `None`. The helper clamps snapshots to 150, but the function is
     public and takes a caller-built `RowSource`.
- Blockers: none for source edits; compilation and runtime acceptance are prohibited in this phase.
- Next worst problems found:
  - `flamewm-control-wire` drops `AudioSnapshot.revision` in both directions (`encode.rs` audio
    header and the `system.rs` decode constructor): add an `audioRevision` U64 field so revision
    consumers outside the shell invalidation path get a real revision. Not changed here: the
    protocol and its fixtures are shared-owner.
  - `SystemService::pulse_disconnected` and Wayland `mark_audio_unavailable` build
    `..AudioSnapshot::default()`, resetting `revision` to 0 instead of preserving the last
    revision; `server_generation` is bumped on disconnect, so identity is still distinguishable.
  - Pre-existing stale pinned tests from the landed L227 changes (recorded, not edited):
    `audio.rs::active_page_keeps_default_endpoint_and_stream_rows_reachable` expects
    `active_page == 1` and `slot_id(1) == "stream:9"` for four endpoints with the default fourth,
    but `AUDIO_SLOT_COUNT` is now 4, so the default is on page 0; and
    `quick_controls/host/audio_routing_tests.rs::wheel_scroll_moves_audio_rows_by_whole_rows_and_clamps_to_the_model`
    expects 84 px steps while `AUDIO_ROW_HEIGHT` is now 92. Exact future repair: update the
    assertions to the four-row/92 px model (page 0, steps 92/184), never the production constants.
  - `app/control.rs` still duplicates the audio row command match (its own cap, no boost arm), and
    `popover_view` pages the combined endpoint+stream list while the popup shows one tab at a time;
    both are outside this unit's ownership.
- Future acceptance observations (not tests): wheel up at 140% with a 100% cap sends nothing; a
  device/stream change that repeats a revision or carries the default revision repaints the new
  rows; boost at 150% sends nothing; input rows above 100% still paint with the per-row cap in the
  projection.
- Nothing was compiled or tested, as required.
