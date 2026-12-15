V21-OPEN
# L192-terminal-search-r2

## Ownership
EXTENDED: may edit any file under crates/flamewm-terminal/src/** (Edit only; new files allowed only as new modules wired by mod). Prior attempt L184 returned no code.

## Mission
Add Ctrl+Shift+F find-in-scrollback: query buffer state in the terminal app, search over scrollback lines, highlight matches in visible rows only, Enter/Shift+Enter next/prev, Esc closes. Wire key handling in the existing key dispatch. Grep every symbol you call.

## Evidence

Current-source inspection: the requested behavior is already implemented and wired:
- `crates/flamewm-terminal/src/keys.rs` maps Ctrl+Shift+F to `Shortcut::Find`.
- `crates/flamewm-terminal/src/app/keyboard.rs` opens pane-local search, edits the query, recomputes scrollback matches, navigates in both directions, closes on Escape, and reveals the current match.
- `crates/flamewm-terminal/src/search.rs` searches absolute screen lines, including scrollback, and provides stepping and view-offset logic.
- `crates/flamewm-terminal/src/app/overlay.rs` draws the find bar and visible match highlights, with cached paint inputs.
- `crates/flamewm-terminal/src/app/tests.rs` already specifies the core keyboard, match-count, navigation, and close behavior.

Source-confirmed residual issue: query matches are recomputed on edits (`app/keyboard.rs::find_edit`) but not on subsequent PTY output (`app.rs::apply_session_event`); output changes screen generation, invalidating paint but not the stored `Search.matches`. Thus open search results may be stale after new output or scrollback eviction. This is the next useful fix, but it requires carefully preserving the selected match as absolute line indices shift; no behavior change was made in this unit because the brief's requested feature itself is already present.

Reference-first check: `.vendor/` contains `terminator-master/`, but no reference was inspected or used; the active FlameWM implementation already supplied the relevant behavior, so no upstream mechanism was needed.

Route evidence: loaded `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Repository version script read but not executed because it invokes Python, forbidden by this brief. `docs/ARCHITECTURE_EXCEPTIONS.toml` read; no new crate edges or exception changes are involved.

## Completion

Status: partial (requested feature already exists; no production code landed)

Files changed:
- `docs/fusion/v21-units/L192-terminal-search-r2.md` — records current implementation, remaining stale-result issue, route, and source-only limit.

Blockers: No production change was warranted for the requested feature because it is already implemented. Source-only policy forbids compilation and tests, so behavior remains unverified dynamically.

Next worst problems found: keep open search results synchronized with PTY output and capped-history eviction, preserving the current match sensibly when absolute line indices shift.

Future acceptance observations (not tests): Ctrl+Shift+F opens a pane-local search; query matches use authoritative scrollback contents; visible matches are highlighted without highlighting offscreen content; Enter and Shift+Enter navigate in opposite directions; Escape closes; scrolling, output, capped-history eviction, pane changes, and tab changes do not leave stale highlights or search state.
