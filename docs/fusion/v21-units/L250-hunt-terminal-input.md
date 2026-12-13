V21-OPEN
# L250-hunt-terminal-input

## Ownership
May edit crates/flamewm-terminal/src/app/input.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal key encoding and selection. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` (sections 3–12), `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and `.agents/PROTOCOL.md`.

## Completion

- Status: partial (blocked; no production code landed).
- Files changed: none.
- Blockers: The owned path `crates/flamewm-terminal/src/app/input.rs` does not exist. Current terminal app files include `crates/flamewm-terminal/src/app/keyboard.rs` and `crates/flamewm-terminal/src/app/selection.rs`, but ownership explicitly permits edits only to `input.rs`; do not silently move the defect hunt into other files. `fd` was unavailable (`command not found`); `rg --files crates/flamewm-terminal` confirmed the owned path is absent. No useful terminal precedent was found in the scoped `.vendor` search.
- Next worst problems found: not assessed because the assigned input implementation is missing and the current app entry point exceeded the permitted one-read limit.
- Future acceptance observations (not tests): after the parent resolves ownership to an existing input implementation, identify three source-confirmed key-encoding/selection defects with concrete failing inputs; wire fixes within the assigned owner and record exact source anchors. Inspect the full current input data flow before claiming defects.
- Checks: none run, as required; nothing was compiled or tested. `scripts/version` is a Python-backed script and was not run under the no-Python restriction.
