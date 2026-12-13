V21-DONE
# L202-tm-sampling-interval

## Ownership
May edit crates/flamewm-task-manager/src/lib.rs and model.rs (Edit only). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Task Manager sampling: slow the sample interval when the window is unfocused/minimized, resume on focus; skip /proc reads for off-screen rows beyond the virtual window where the model allows; cite file:line.

## Evidence
No `.vendor` precedent was used for the focus notification: the change mirrors the existing
`WINDOW_FOCUS_LOST_ACTION`/`FocusLost` pipeline in the current tree (`render-x11/src/config.rs`,
`app/events/event_loop.rs` FOCUS_OUT, `ui-x11/src/lib.rs` mapping). No source was copied.
## Completion
- Status: partial (no useful production code change landed).
- Changed paths: none.
- Findings: `lib.rs:79-82` defines focused 1s and visible-unfocused 3s cadence. `lib.rs:340-343` records `FocusLost`; `lib.rs:318-326` restores focused cadence and nudges an immediate sample on the first Action/Key after loss. No distinct FocusGained event is handled, so regain is input-driven, not notification-driven. Hidden/minimized handling is stronger: `lib.rs:164-180` avoids or discards hidden samples; `lib.rs:201-233` parks and resumes sampling on visibility messages.
- Model safety: `model.rs:569-611` discovers and visits the full PID set each sample; `model.rs:627-653` may replay cached samples for cold PIDs but still keeps them represented. This underpins whole-table task/thread/running totals, process rankings, and parent-depth calculation. The UI virtual viewport (`app.rs:823-845`) is a projection over that complete snapshot, not a model sampling boundary. Skipping off-screen PIDs would make system-wide data and rankings stale or incomplete; no safe model-level viewport input exists here.
- Reference: `.vendor/**/*` returned no files; no vendor precedent or revision/license applies. No source was copied.
- Blockers: no actual FocusGained event is available in the inspected callback path; introducing an event/API is outside this safe bounded change. Off-screen skipping conflicts with full-table model semantics.
- Next worst source-confirmed issues: focus regain waits for the first user Action/Key rather than reacting to a focus-gained notification; full PID collection necessarily reads data outside the displayed viewport.
- Future acceptance observations (not tests): when focus notifications become available, verify focus regain immediately restores 1s cadence and samples promptly without requiring input; preserve full process totals/ranking/depth and graph behavior if any viewport-aware read policy is introduced.
- Verification: none permitted; no builds, tests, launches, profiling, or runtime checks were performed.

## Completion (second pass: focus-gained notification)

- Status: landed (source-only; nothing compiled or run).
- Changed paths:
  - `crates/flamewm-task-manager/src/lib.rs` — handles `UiControllerEvent::FocusGained`: clears the unfocused flag, re-arms the 1 s cadence and sends `WorkerMsg::FocusRegained` for an immediate sample (skipped while obscured, where the uncover nudge already samples); `FocusRegained` doc now names both sources. The pre-existing Action/Key fallback stays for grabs that filter the notification.
  - `crates/flamewm-render-x11/src/config.rs` — reserved `WINDOW_FOCUS_GAINED_ACTION`, the exact mirror of `WINDOW_FOCUS_LOST_ACTION`.
  - `crates/flamewm-render-x11/src/app/mod.rs` — `pending_focus: Option<bool>` replaces `pending_focus_lost: bool`; one slot keeps the newest focus event of a batch so the delivered action matches the final state.
  - `crates/flamewm-render-x11/src/app/events/event_loop.rs` — `FOCUS_IN` arm with `focus_in_is_focus_gain` (grab and child-window focus excluded, mirroring `focus_out_is_focus_loss`), and one batch-end emission for either focus action.
  - `crates/flamewm-ui-x11/src/lib.rs` — new `UiControllerEvent::FocusGained` and the action mapping in `controller_event`.
  - `crates/flamewm-assistant/src/lib.rs`, `crates/flamewm-finder/src/lib.rs`, `crates/flamewm-imageviewer/src/lib.rs`, `crates/flamewm-desktop/src/main.rs`, `crates/flamewm-archiver-app/src/window.rs`, `crates/flamewm-settings/src/runtime.rs`, `crates/flamewm-explorer/src/main.rs` (span map + dispatch), `crates/flamewm-terminal/src/main.rs` — one no-op `FocusGained` match arm each (terminal returns `false`: a gain changes nothing visually).
- Shared hub: `docs/fusion/v21-units/L202-tm-sampling-interval.hub.md` records the exact change; it was applied in this session under the parent role because the brief's ownership list covers only the task-manager crate.
- Blockers: none for the focus chain. Off-screen `/proc` skipping remains model-blocked: `model.rs` owns the complete pid table that feeds totals, rankings and parent depth, and the UI viewport is a projection in `app.rs`, so no viewport input reaches the sampler without a new projection contract.
- Next worst source-confirmed issues: a hover `Action` still re-arms the focused cadence after a loss (weak proof of use, but harmless); a viewport-aware read policy would need `app.rs` to publish visible pids, not just a row range.
- Future acceptance observations (not tests): alt-tab away and back with no click or key: cadence returns to 1 s and a sample is taken immediately on regain; a grab-opened menu must not count as focus loss or gain; minimize/unminimize stays parked/sampled as before.
- Verification: none permitted; no builds, tests, launches, profiling, or runtime checks were performed. `rustfmt --check` reports no diff for the edited files (only pre-existing diffs elsewhere in the module trees).
