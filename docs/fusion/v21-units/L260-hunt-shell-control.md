V21-DONE
# L260-hunt-shell-control

## Ownership
May edit crates/flamewm-shell/src/app/control.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in shell control routing and tray/popup open paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; read `docs/fusion/V21-HANDOFF.md` sections 3–12, architecture, harness/routes, and `.agents` contracts. No vendor precedent was needed for these local control-flow defects.
- `crates/flamewm-shell/src/app/control.rs:281-309`: stale geometry or a rejected Start popup session previously mutated category/open/selection state before refusal; invalid geometry/session was the failing input. State now changes only after validation and popup-session acceptance.
- `crates/flamewm-shell/src/app/control.rs:451-470`: `open_context_menu` failure previously left `context_menu` and the task-overflow `aria-expanded` state set despite no popup; renderer refusal was the failing input. Failure now restores trigger state and clears the stored menu before returning the error.
- `crates/flamewm-shell/src/app/control.rs:580-590`: arbitrary `audio.<kind>.<slot>.<command>` strings previously routed as valid slot actions because the parsed kind was ignored; e.g. `audio.garbage.1.mute` was accepted. Routing now requires the established `slot` action namespace before resolving the visible row.
- Status: landed (source changes only; no compilation or tests permitted).
- Files changed:
  - `crates/flamewm-shell/src/app/control.rs` — make Start category state transactional, clear failed context-menu state, and validate audio action namespace.
  - `docs/fusion/v21-units/L260-hunt-shell-control.md` — record evidence and completion.
- Blockers: source-only contract forbids build/check/test; none for source edits.
- Next worst problems found: audio and network row actions still resolve numeric visible-row slots against the latest snapshot, so asynchronous list changes could retarget a queued action; stable identity needs coordinated producer/consumer contract changes outside this unit's ownership.
- Future acceptance observations: on invalid geometry or popup-session refusal, Start state remains unchanged; on renderer refusal, context-menu state and trigger expansion are cleared; malformed audio action namespaces are ignored while emitted `audio.slot.<n>.<command>` controls still route correctly. Verify later under an explicitly authorized verification phase.
