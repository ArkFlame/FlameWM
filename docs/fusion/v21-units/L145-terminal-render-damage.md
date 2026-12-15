V21-OPEN
# L145-terminal-render-damage

## Ownership
May edit crates/flamewm-terminal/src/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal: cursor blink and output bursts repaint only dirty rows; blink timer stops when unfocused or hidden.

## Evidence

- Route: terminal Rust source work; loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Workspace version is unavailable without executing `scripts/version`, which invokes prohibited Python.
- Current output damage path: `screen.rs:35-42,82-84,190-234` tracks dirty rows and `take_dirty_into`; `view.rs:245-455` rebuilds only dirty/cursor/selection rows and reuses row allocations; `app/grid.rs:257-332` updates pane rows and composes changed inputs. Scroll reuse rotates/rebuilds only exposed and edited rows (`view.rs:346-378`). No source-confirmed output-burst defect was found.
- Cursor state: `view.rs:133-135` draws continuously; `app/grid.rs:281-288` enables the cursor only for the focused pane. `screen.rs:1100-1101` explicitly does not retain DECSCUSR blink state. `app/keyboard.rs:83-94` handles focus loss, and `main.rs:281-286` already routes `FocusGained` and visibility changes. Therefore focus gain is not a shared-event blocker; terminal state currently has no blink phase/timer and the focus-gained arm is a no-op.
- Reference scan found cursor-blink references in `.vendor/icewm-git/src/yinputline.h`, `.vendor/icewm-master/src/yinputline.h`, `.vendor/flamewm-c-reference/src/yinputline.h`, and `.vendor/LingmoOS-main/shell/bc/Terminal/qmltermwidget/lib/TerminalDisplay.cpp`. No behavior was adopted, and no revision/license was established, so these are not implementation precedents.
- Constraints: the source-only brief forbids builds, tests, app/session launches, Python, and Git. No runtime evidence was produced. Adding phase/lifecycle state to `App` or `GridOptions` also requires updating struct-literal test fixtures in `app/tests.rs`/render tests; editing tests is expressly prohibited, so a wired change cannot be completed without violating the brief.

## Status

partial

## Files changed

- `docs/fusion/v21-units/L145-terminal-render-damage.md` — records source findings, the uncovered focus-event blocker, and deferred acceptance observations.

## Blockers

- No source code landed. A source-only implementation requires changing terminal state/render options and their struct-literal fixtures, but the brief forbids writing tests. The current `FocusGained` event exists, so a shared event-hub change is not needed. Parent can lift the no-test-edit constraint or assign an approach that avoids fixture changes before blink work is landed.

## Next worst problems found

- Cursor is continuously drawn rather than blinking; implement a visible/focused one-shot cursor wake and toggle the phase so only the cursor row is dirtied. Wire FocusLost/FocusGained and Visibility events already handled in `main.rs`.
- Output dirty-row damage and row reuse are already implemented in the current terminal path; no separate source-confirmed output-burst defect was found in this scan.

## Future acceptance observations (not tests)

- While focused and visible, cursor phase changes update only the prior/current cursor rows; output bursts continue to update only dirty rows. When focus is lost or the window is obscured, no blink wakeups occur; focus/visibility restoration resumes from a visible cursor without stale row damage.
- Verify cursor movement, child cursor visibility/shape changes, split panes, alternate screen, hidden tabs, and obscured/unobscured transitions after source-only restrictions are lifted.

## Final delivery

- Status: partial.
- Files changed: `docs/fusion/v21-units/L145-terminal-render-damage.md` — corrected stale focus-event evidence and recorded the test-fixture constraint and next action.
- Blockers: implementation would require editing test fixtures, forbidden by this brief.
- Next worst problems: cursor remains steady; output dirty-row rendering is already present.
- Future acceptance: retain the observations above; no tests were authored or run.
