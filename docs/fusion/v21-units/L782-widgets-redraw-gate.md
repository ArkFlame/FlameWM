V21-OPEN
# L782 widgets idle redraw

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop widgets: find redraw requested on every tick regardless of data change; add a changed-value gate using an existing previous-value field for one widget.

## Evidence

- `crates/flamewm-desktop/src/widgets/sampling.rs:142-176`: `sample()` refreshes values and exposes an O(1) `sample_key()` from the sample generation.
- `crates/flamewm-desktop/src/widgets/samples.rs:76-124,148-196`: `commit()` advances generation only when the drawn-value fingerprint changes; fingerprints include displayed values and graph points. Sampling always commits.
- `crates/flamewm-desktop/src/widgets/render.rs:139-232`: `sync_widgets()` returns without writes when the stored `SyncKey` matches, and the sample-only path synchronizes sample-reading slots only when sample inputs change.
- Route evidence: loaded `flamewm-source-first`, `lean-code`, and `no-adhoc-scripts`; required source, contract, architecture, harness, route, unit, and workspace-agent files were read. No vendor precedent was needed because no implementation change was justified.

## Status

- Status: partial; no production defect found in the inspected sample-to-document redraw path, so no production code was changed and this unit remains open.
- Files changed: this unit file — records source evidence and outcome.
- Blockers: none; assigned behavior is already gated by `Samples::commit()` and `sync_widgets()`.
- Next worst problems found: none established within this inspected path.
- Future acceptance observations (not tests): repeated samples with identical rendered values leave the generation unchanged and sync performs no document mutation; a changed displayed value or graph point advances generation and updates sample-reading slots.
- Hot-path functions read: `WidgetState::sample`, `WidgetState::sample_key`, `Samples::refresh`, `Samples::commit`, `Samples::drawn_fingerprint`, and `sync_widgets`.
- No builds, checks, tests, or runtime actions were performed, as required.
