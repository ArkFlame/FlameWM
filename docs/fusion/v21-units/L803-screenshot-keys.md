V21-OPEN
# L803 screenshot tool escape and copy

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-screenshot: verify Escape cancels the selection and Ctrl+C copies the capture to the clipboard where a clipboard crate is already a dependency; wire what is missing only.

## Source evidence

- `crates/flamewm-screenshot/src/ui.rs:770-772`: region selection handles Escape by applying `SelectionEvent::Cancel`.
- `crates/flamewm-screenshot/src/region.rs`: selection state cancellation returns a completed `None` outcome; the caller reports it as `"cancelled"`.
- `crates/flamewm-screenshot/src/main.rs:487-519`: clipboard copying is selected by `Options.copy` only after a completed image reaches `save_capture`.
- `crates/flamewm-screenshot/src/ui.rs:1065-1089`: annotation key handling supports Escape, Enter, tool shortcuts and undo, but does not inspect modifier state or copy.
- `crates/flamewm-screenshot/src/main.rs:615-623`: annotation returns only an optional image; copy intent currently comes only from the CLI options.

## Status: partial

- Files changed: this unit record only; production code not changed.
- Blocker: Escape already cancels region selection. Ctrl+C is absent, and the current annotation API returns only `Option<Image>` while clipboard intent is consumed later by `save_capture`. Wiring Ctrl+C requires a cross-file behavior/API design (including preserving the original CLI copy option); the unit prohibits changing shared signatures and key semantics, and no safe implementation fits those constraints.
- Next worst problems found: annotation has no Ctrl+C path; region selector already has Escape cancellation.
- Future acceptance observations: Escape closes the selection overlay without saving or copying; Ctrl+C causes the selected capture to reach the existing PNG clipboard handoff; existing CLI `--copy` continues to save/copy as configured.
- Checks: none permitted or run. Workspace version is 0.2.48. Loaded routes: `flamewm-source-first`, `lean-code`, `no-adhoc-scripts`; relevant V21 handoff sections 3–12 reviewed.
