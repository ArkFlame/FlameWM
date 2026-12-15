V21-DONE
# L301 terminal scrollback search

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal/src/**: Ctrl+Shift+F opens a compact search bar over the active pane; typing searches scrollback+screen (case-insensitive, substring), Enter/Shift+Enter next/prev match, Esc closes; highlight matches via the existing selection/attr render path; only dirty changed rows. Verify what already exists first (rg search, find) and finish the missing wiring.

## Evidence

- Current source already wired Ctrl+Shift+F, find-key editing/navigation, scrollback matching, match highlighting, and cached row projection through `keys.rs`, `app/keyboard.rs`, `search.rs`, `app/overlay.rs`, `app/grid.rs`, and `ui.rs`.
- Root cause: `App::apply_session_event` fed output into each screen but never recomputed an open pane's search results. New text therefore stayed absent from the result set, while scrollback eviction could leave obsolete absolute-line matches.
- Reference search: `.vendor` contained no relevant terminal-search implementation; the one terminal-related hit was `terminator-master/tests/test_terminal_popup_menu.py`, unrelated to scrollback search. No upstream behavior was used.

## Status

- Status: landed (source-only; no runtime verification).
- Files changed:
  - `crates/flamewm-terminal/src/app.rs` — recompute an open pane's matches after each PTY output batch and clamp the selected match index to the refreshed results.
  - `docs/fusion/v21-units/L301-terminal-scrollback-search.md` — record source evidence, result, and future acceptance observations.
- Blockers: none for this source change; compilation and runtime behavior remain unverified under the source-only contract.
- Next worst problems found: verify interaction when history eviction moves the currently selected match; the refreshed index is preserved by ordinal and clamped, not tracked by match identity.
- Future acceptance observations (not tests): with the bar open, new PTY output that adds/removes matches updates the count/highlights; Enter/Shift+Enter still navigate correctly; bounded-history eviction cannot highlight stale rows; unchanged rows remain unprojected.
