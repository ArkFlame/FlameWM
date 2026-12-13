V21-OPEN
# L259-hunt-shell-dock

## Ownership
May edit crates/flamewm-shell/src/app/dock.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in dock slot/hover/label paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: FlameWM source-first; Rust systems; semantic modularization; performance proof. Loaded the routed skills.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `docs/ARCHITECTURE_EXCEPTIONS.toml`, this unit, workspace agent contracts, and the complete current `crates/flamewm-shell/src/app/dock.rs`.
- Confirmed defect: `route_dock_reveal` called `refresh_dock_trash` for every `Hover` event with `inside=true`; `refresh_dock_trash` checks the Trash directory. Repeated pointer motion within the reveal strip therefore repeated filesystem work. Fixed to refresh on entry only (`crates/flamewm-shell/src/app/dock.rs`, formerly lines 1099–1105; inspect current source for exact line).
- Reference scan: `.vendor` search for dock yielded no relevant dock implementation; no precedent used.
- Constraints: task forbids all compilation, tests, runtime, profiling, Python, scripts and Git. None were run. Other two independently evidenced defects and their minimal fixes were not established; no speculative edits made.

## Completion

- Status: partial.
- Files changed:
  - `crates/flamewm-shell/src/app/dock.rs` — avoid repeating Trash-folder checks on every reveal-strip motion event.
  - `docs/fusion/v21-units/L259-hunt-shell-dock.md` — record evidence, blocker and future acceptance.
- Blockers: unit requested three concrete defects; only one was confirmed without guessing.
- Next worst problems: continue static tracing of slot identity/rebuild/re-hit and hover label lifecycle, requiring exact failing inputs before changing behavior.
- Future acceptance observations (not tests): while the pointer remains over the reveal strip, filesystem checks should occur only at entry, Trash state changes should appear after a later reveal, and hover/reveal/autohide behavior should remain responsive.
