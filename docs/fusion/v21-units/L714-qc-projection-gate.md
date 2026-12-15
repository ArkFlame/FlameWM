V21-DONE
# L714 quick-controls projection gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Evidence before edit

- `crates/flamewm-shell/src/projection/audio.rs:18-52, 80-87, 126-144, 191`: the thread-local `LAST_AUDIO_PROJECTION` digest skips an identical full projection, but any changed volume/mute/etc. digest reprojects all visible rows and unconditionally calls `text_ref` for each unchanged device label. The row label is derived from `row.label` plus the default marker.
- `crates/flamewm-shell/src/quick_controls/host/projection.rs:42-55`: the quick-controls audio surface calls `project_audio_full`; this projection is on the live update path.
- `crates/flamewm-ui-document/src/template.rs:178-196`: `text_ref` default merely allocates and forwards to `text`, so it does not provide compare-before-set.
- Owner is `flamewm-shell` projection; no architecture exception or crate edge is needed. `.vendor/cosmic-epoch/cosmic-settings-daemon/audio-client/src/lib.rs` is present, but is an audio client rather than a UI projection precedent; no reference mechanism was adopted.

## Mission
crates/flamewm-shell/src/quick_controls: per-update projection of unchanged slider labels or device names; add compare-before-set via an existing cache field; one fix.

## Completion

- Status: landed (source-only; uncompiled and untested).
- `crates/flamewm-shell/src/projection/audio.rs` — extend the existing last-projection cache with visible labels and skip unchanged row-label writes while still projecting changed slider state.
- `docs/fusion/v21-units/L714-qc-projection-gate.md` — record source evidence, implementation, constraints, and future acceptance.
- Blockers: compilation and runtime behavior remain unverified under the source-only ban.
- Next worst problems found: none pursued; bounded unit is one projection fix.
- Future acceptance observations: on a live audio popup, changing only volume or mute updates the slider/mute state while leaving unchanged device-name text untouched; changing a device name/default marker updates its label, and a new document receives its initial labels.
