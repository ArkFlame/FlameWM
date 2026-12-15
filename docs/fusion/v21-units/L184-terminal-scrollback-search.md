V21-OPEN
# L184-terminal-scrollback-search

## Ownership
May edit crates/flamewm-terminal/src/app/** search code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal find-in-scrollback: Ctrl+Shift+F bar, incremental match highlight, next/prev, only visible rows repainted.

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, and `lean-code` loaded. Workspace Rust change route; no X11 WM ownership or new crate edge needed.
- Source review: `crates/flamewm-terminal/src/app/keyboard.rs:45-55, 179-287` routes Ctrl+Shift+F, edits query, steps matches, and reveals current results; `crates/flamewm-terminal/src/search.rs:8-14, 86-132` searches absolute screen lines and computes view offsets; `crates/flamewm-terminal/src/app/overlay.rs:244-385` paints visible match rows and find bar; `crates/flamewm-terminal/src/app/grid.rs:185-214` wires it into frame projection.
- The assigned feature is already present and wired in current source, including next/previous navigation and visible-row match painting. No source edits were justified; no relevant terminal reference was found by searching `.vendor` for terminal-named paths.
- Scope constraint: search results are recomputed only during find-bar query edits (`app/keyboard.rs:235-247`). `App::apply_session_event` applies PTY output at `app.rs:447-464`, outside this unit's permitted `app/**` ownership. Results may therefore go stale while new output arrives with the find bar open; owner expansion is required to repair this.
- No tests, builds, applications, or runtime checks were run, as required.
- Route skills loaded this session: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`.
- Current-source recheck confirmed `find` walks screen absolute lines into reusable buffers and
  the find bar's key path recomputes only after query edits. PTY output is applied in
  `app.rs::apply_session_event`, outside permitted ownership. Requested parent change is captured
  in `L184-terminal-scrollback-search.hub.md`.

## Status

partial — useful feature implementation already exists, but this unit landed no code and cannot set `V21-DONE`.

### Files changed

- `docs/fusion/v21-units/L184-terminal-scrollback-search.md` — records source evidence, route skills, remaining stale-result issue, and verification boundary.
- `docs/fusion/v21-units/L184-terminal-scrollback-search.hub.md` — exact parent-owned change request for refreshing open search after PTY output.

### Blockers

- None for documenting the existing feature. Refreshing matches on PTY output requires editing `crates/flamewm-terminal/src/app.rs`, which is outside the assigned ownership.

### Next worst problems found

- Refresh an open pane's search results when `SessionEvent::Output` changes its screen; preserve/clamp current match and keep the active match visible. Coordinate ownership of `app.rs` before implementation.
- No additional in-scope source change was justified: the existing matcher already reuses decoded/folded buffers across lines, and all search behavior is wired to the find bar and visible-row projection.

### Future acceptance observations (not tests)

- Ctrl+Shift+F opens the bar; typing/backspace updates matches; Enter/Shift+Enter navigate and wrap; Escape closes it.
- Matching scrollback and live-screen text is highlighted accurately, with the active match distinct, and only visible matched rows change.
- New PTY output while search remains open updates match count/highlights without stale indices or incorrect navigation.
- Case sensitivity toggle and wide-character cell columns remain consistent across updates.
