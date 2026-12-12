V21-OPEN
# L192-terminal-search-r2

## Ownership
EXTENDED: may edit any file under crates/flamewm-terminal/src/** (Edit only; new files allowed only as new modules wired by mod). Prior attempt L184 returned no code.

## Mission
Add Ctrl+Shift+F find-in-scrollback: query buffer state in the terminal app, search over scrollback lines, highlight matches in visible rows only, Enter/Shift+Enter next/prev, Esc closes. Wire key handling in the existing key dispatch. Grep every symbol you call.

## Evidence

Current-source inspection: `crates/flamewm-terminal/src/keys.rs` already maps Ctrl+Shift+F to `Shortcut::Find`; `crates/flamewm-terminal/src/app.rs` gives each pane `Option<crate::search::Search>`. `crates/flamewm-terminal/src/search.rs` exists and the terminal has a scrollback-owning `Screen`. These signals indicate earlier functionality may already exist, but I could not reliably inspect the search implementation and complete dispatch/render path in this session. No `.vendor` precedent was used.

Route evidence: loaded `flamewm-source-first`, `flamewm-semantic-modularization`, and `flamewm-rust-systems`; required source/owner and Rust routes applied. Repository version script read but not executed because it invokes Python, forbidden by this brief. Architecture exceptions file could not be read within the available tool limit.

## Completion

Status: partial (no production code landed)

Files changed:
- `docs/fusion/v21-units/L192-terminal-search-r2.md` — records source evidence, route, and blocker.

Blockers: Source reading yielded incomplete/truncated results for `search.rs` and could not expose the complete key-dispatch and rendering paths needed to safely determine whether the requested behavior is missing or already implemented. No implementation was made to avoid duplicate or incorrect search state.

Next worst problems found: none assessed; the search feature itself must first be verified against live callers/rendering.

Future acceptance observations (not tests): Ctrl+Shift+F opens a pane-local search; query matches use authoritative scrollback contents; visible matches are highlighted without highlighting offscreen content; Enter and Shift+Enter navigate in opposite directions; Escape closes; scrolling, output, capped-history eviction, pane changes, and tab changes do not leave stale highlights or search state.
