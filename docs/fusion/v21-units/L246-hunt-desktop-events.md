V21-OPEN
# L246-hunt-desktop-events

## Ownership
May edit crates/flamewm-desktop/src/events.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in desktop events. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first`, `flamewm-parallel-execution`, `flamewm-rust-systems`, `flamewm-reference-mining`; all loaded. Rust changes stay within the assigned desktop event path.
- Constraints/evidence: workspace version `0.2.48`, edition 2024, MSRV 1.89 from `Cargo.toml`; read `AGENTS.md`, handoff sections 3–12, architecture, exceptions, harness/routes, agent contracts/jobs. Could not execute `scripts/version` because its body invokes forbidden Python. `.vendor/**` search found no local references, so no upstream precedent could be mined.
- `crates/flamewm-desktop/src/events.rs:385-386` (before edit): a stale item-slot press after model shrink dismissed menus and cleared transient state before discovering the missing item. Moved the model lookup ahead of those mutations; failing input: a `desktop.item.N` press where `N` is no longer present.
- `crates/flamewm-desktop/src/events.rs:316-317` (before edit): a document-write failure applying the final rubber-selection rect returned before ending the gesture, retaining stale gesture state. Cleanup now ends the gesture and best-effort hides the overlay before returning the original error; failing input: release after a failed selection visual write.
- `crates/flamewm-desktop/src/events.rs:606-611` (before edit): zero-sized work-area bounds made the upper clamp bound less than the lower bound, which panics in `i32::clamp`. Upper bounds now never fall below the origin; failing input: pointer conversion on a zero-width or zero-height output work area.

## Completion

- Status: partial (three source-backed fixes landed; no further confirmed defect was safely established in the bounded event path).
- Files changed:
  - `crates/flamewm-desktop/src/events.rs` — guard stale item presses, clean failed rubber releases, and handle empty work areas without panicking.
  - `docs/fusion/v21-units/L246-hunt-desktop-events.md` — record evidence, blockers, and future acceptance observations.
- Blockers: source-only task forbids all compilation and testing; runtime behavior and formatter output remain unverified. Reference corpus was unavailable.
- Next worst problems found: no additional concrete defect established; investigate live caller sequencing for index-based item actions if source/runtime evidence permits.
- Future acceptance observations (not tests): invalidated item-slot presses leave existing menus/selection state unchanged; failed rubber-overlay writes do not leave an active gesture; empty work areas do not panic and pointer clamping remains within a valid coordinate.
