V21-OPEN
# L145-terminal-render-damage

## Ownership
May edit crates/flamewm-terminal/src/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal: cursor blink and output bursts repaint only dirty rows; blink timer stops when unfocused or hidden.

## Evidence

- Route: terminal Rust source work; loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Workspace version is unavailable without executing `scripts/version`, which invokes prohibited Python.
- Current output damage path: `screen.rs:35-42,82-84,190-234` tracks dirty rows and `take_dirty_into`; `view.rs:245-455` rebuilds only dirty/cursor/selection rows and reuses row allocations; `app/grid.rs:252-301` updates pane rows and `302+` composes changed inputs. The scroll path explicitly rotates/rebuilds only newly exposed and edited rows (`view.rs:346-378`). Output bursts therefore already have dirty-row rendering; static source review found no missing change to land there.
- Cursor state: `view.rs:133-135` draws a cursor continuously when options allow it; `app/grid.rs:271-283` enables it for the focused pane. No blink phase/timer exists in terminal sources. `app/keyboard.rs:83-94` handles focus loss only to clear transient UI state; `main.rs:281` forwards `FocusLost`, while visibility handling at `main.rs:282-286` suppresses commits when obscured. There is no FocusGained controller event in the terminal callback to reliably resume a blink timer after focus returns; key/action-based inference would be incorrect for an idle focused terminal.
- Reference search: no matching terminal-specific source was found under `.vendor`; no upstream precedent was used.
- Constraints: source-only brief forbids builds, tests, app/session launches, Python and Git. No source code was changed; no runtime evidence or tests were produced.

## Status

partial

## Files changed

- `docs/fusion/v21-units/L145-terminal-render-damage.md` — records source findings, the uncovered focus-event blocker, and deferred acceptance observations.

## Blockers

- Correct cursor blinking needs a focus-gained notification so the timer can run only while focused and visible. The current terminal callback exposes focus loss but not focus gain; the shared controller event contract is outside this unit's ownership. Parent must provide that event or assign the shared event hub change before terminal timer work can be correctly wired.

## Next worst problems found

- Cursor is continuously drawn rather than blinking, and the focus lifecycle is not sufficient to safely schedule/resume a blink timer. Fix the shared focus event contract first, then add a visible/focused one-shot cursor wake that dirties only the cursor row.
- Output dirty-row damage and row reuse are already implemented in the current terminal path; no separate source-confirmed output-burst defect was found in this scan.

## Future acceptance observations (not tests)

- While focused and visible, cursor phase changes update only the prior/current cursor rows; output bursts continue to update only dirty rows. When focus is lost or the window is obscured, no blink wakeups occur; focus/visibility restoration resumes from a visible cursor without stale row damage.
- Verify cursor movement, child cursor visibility/shape changes, split panes, alternate screen, hidden tabs, and obscured/unobscured transitions after source-only restrictions are lifted.
