V21-DONE
# L855 calendar popup month keys

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell calendar popup: PageUp/PageDown change month, Home returns to today; add missing via existing dispatch.

## Evidence before edit
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:227-281` handles typed `__flamewm.ui.key` Press events by open popup kind; Calendar has no branch.
- `crates/flamewm-shell/src/calendar.rs:36-49` already applies `calendar.prev`, `calendar.next`, and `calendar.today`, including current-month/year reset.

## Status
- Landed: PageUp/PageDown dispatch existing previous/next calendar actions; Home dispatches today. Reprojection occurs only when calendar state changes.
- Files changed:
  - `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` — handle calendar navigation from typed key presses.
  - `docs/fusion/v21-units/L855-calendar-keys.md` — retain source evidence and delivery record.
- Blockers: None. No commands beyond source reads/edits; nothing compiled or tested, as required.
- Next worst source-confirmed problem: none assessed beyond this calendar-key scope.
- Future acceptance observations: with Calendar open, PageUp/PageDown change displayed month across year boundaries; Home selects today's date and displays its month; unrelated keys leave calendar state unchanged; verify on supported desktop backends when authorized.
