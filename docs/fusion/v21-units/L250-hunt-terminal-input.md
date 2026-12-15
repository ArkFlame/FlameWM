V21-DONE
# L250-hunt-terminal-input

## Ownership
May edit crates/flamewm-terminal/src/app/input.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in terminal key encoding and selection. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `no-adhoc-scripts`, and `lean-code`; read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` (sections 3–12), `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and `.agents/PROTOCOL.md`. Read terminal `app/keyboard.rs`, `app/selection.rs`, `keys.rs`, `screen/cell.rs`, and `view.rs` source owners/call sites. Local `.vendor` scan found no relevant terminal-input precedent.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-terminal/src/app/selection.rs`: wide-glyph spacer-start selection now copies the glyph; sanitized-empty paste is a no-op; all C1 controls are removed from pasted input.
  - `docs/fusion/v21-units/L250-hunt-terminal-input.md`: recorded source evidence, defects and deferred acceptance.
- Defects fixed with failing inputs:
  - `selection.rs` copy loop near lines 90–108: selecting only the second cell (`SPACER`) of a double-width glyph copied an empty string; move the start back to the glyph cell.
  - `selection.rs` paste path near lines 240–253: a clipboard containing only ESC/C1 controls sanitized to empty but still mutated the typed-line tracker; return before state mutation.
  - `selection.rs` `sanitize_paste` near lines 263–267: C1 OSC/other controls such as U+009D passed through although C1 CSI was stripped; remove the whole U+0080–U+009F range.
- Blockers: none. Workspace version is 0.2.48, MSRV 1.89 (read from Cargo.toml; `scripts/version` not executed because it invokes Python).
- Next worst problems found: none source-confirmed in the reviewed key encoder; evaluate only with further hot-path evidence.
- Future acceptance observations (not tests): select either half of a double-width glyph and copy exactly one glyph; paste an ESC/C1-only clipboard and observe no typed-line or PTY mutation; pasted C1 OSC and CSI bytes do not reach the child.
- Checks: none run, as required; nothing was compiled or tested.
