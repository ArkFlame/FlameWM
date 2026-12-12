V21-OPEN
# L202-tm-sampling-interval

## Ownership
May edit crates/flamewm-task-manager/src/lib.rs and model.rs (Edit only). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Task Manager sampling: slow the sample interval when the window is unfocused/minimized, resume on focus; skip /proc reads for off-screen rows beyond the virtual window where the model allows; cite file:line.

## Evidence
 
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
