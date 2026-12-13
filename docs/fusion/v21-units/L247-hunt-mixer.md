V21-OPEN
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
