V21-DONE
# L228-hunt-start-view

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in shell start_view.rs (query change, category switch, keyboard nav, scroll reset). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `no-adhoc-scripts`; V21 handoff sections 3–12 and the assigned ownership contract were read.
- Source reviewed: `crates/flamewm-shell/src/app/start_view.rs` (complete, lines 1–920); relevant selection and scroll helpers in `crates/flamewm-shell-core/src/selection.rs` and `crates/flamewm-shell/src/projection/start.rs`.
- Concrete defect fixed: `start_view.rs:234` (`move_start_selection`), input `delta == 0` with no current selection. The method previously iterated selectable rows and `ListSelection::step(0, count)` picked row zero, so a zero-direction navigation event unexpectedly highlighted the first application. It now returns without mutation.
- Concrete defect fixed: `start_view.rs:305` (`open_start_flyout`), input Right while the flyout is already open on a category with scroll offset 20 and a highlighted row. The reset at the old lines 305-306 ran unconditionally, so re-opening the same category jumped to the top and dropped the highlight. The reset now runs only when the category actually changes.
- Concrete defect fixed: `start_view.rs:617` (`launch_start_slot`), input two activations of the same app row before the first outcome arrives (key repeat on Return, or Return then a click). Both enqueued launches and the second `StartLaunchContext` replaced the first, so the first outcome was drained and dropped and the application started twice. The launch now refuses a second activation while a context still matches the current Start popup session.
- Concrete defect fixed: `start_view.rs:68` (`project_start`), input a settings reload that shrinks the Favorites list (30 -> 10 apps) while Start is open at scroll offset 20 with slot 3 highlighted. The offset clamped to 2 but the highlight stayed on slot 3, which after the window moved names a different application. A clamp that moves the window origin now clears the transient selection.
- Reference use: none from `.vendor/**` for these edits; behavior was derived from the current FlameWM source (`start.rs`, `start_menu.rs`, `control_actions.rs`, `start_session.rs`). No upstream precedent was copied.

## Status

Landed. Four concrete defects fixed in `start_view.rs` (the assignment asked for three): zero-delta
navigation, destructive re-open of an open flyout, duplicate in-flight launch, and stale highlight
after a scroll clamp. UNBUILT / UNTESTED: this pass was source-only by contract.

## Files changed

- `crates/flamewm-shell/src/app/start_view.rs`: zero-delta navigation is a no-op; Right on an already-open flyout keeps its scroll and highlight; a second activation while a launch is pending is refused; a scroll clamp that moves the window clears the transient selection.
- `docs/fusion/v21-units/L228-hunt-start-view.md`: record the fixed defects, blockers and remaining source findings.

## Blockers

- No compile, test, run, clippy or formatter command was allowed in this shared checkout, so none of the four fixes is verified beyond source review.

## Next worst problems found

- `hover_start_slot` counts the row list once, then `project_start_selection` counts it again on every pointer motion that changes rows, contradicting the "One count per pointer motion" comment. Pass the already-counted total into the selection projection.
- `project_start_window` repeats the same double count after every wheel tick: `scroll_start_list` counts, then `project_start_selection` counts again.
- `StartFlyoutNote::is_stale` is hardcoded `false`, so the pre-rewrite unmap branch in `project_start` (`start_view.rs:91`) is dead code and its comment still describes the old unmap-first behavior.
- `apply_start_launch_outcomes` drains the shared launch-outcome queue before checking for an active Start launch, so Launcher launch outcomes are silently discarded instead of being surfaced or filtered.

## Future acceptance observations (not tests)

- A zero-delta navigation request with no selection leaves the application rows unhighlighted; real up/down navigation still selects and moves among selectable rows.
- Right on an already-open flyout keeps the scroll offset and highlighted row; Right from the closed rail (`All`) still opens the first visible category at the top.
- Repeated Return or a click while a launch is pending produces one launch and one menu close on success; a new launch is accepted after the outcome arrives, and a stale context from a closed popup session does not block a reopened menu.
- After the Favorites list shrinks, the Start window clamps and no row stays highlighted on a rebound slot; an unchanged valid offset keeps its highlight.
