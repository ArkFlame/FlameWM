V21-DONE
# L236-hunt-task-manager-app

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (Edit only; never delete). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in task-manager app.rs (virtual list math, menu placement, confirm flow, keyboard). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

Route evidence: FlameWM source-first, Rust systems, reference mining, and no-adhoc-scripts loaded; Rust 2024 / MSRV 1.89 from `Cargo.toml` (0.2.48). Read the V21 handoff, architecture, applicable agent contracts, and current `app.rs`. No architecture exception or shared-hub change was needed.

Reference check: `.vendor/plasma-desktop/applets/taskmanager/backend.cpp` contains KDE shell-task parent-process grouping, not the process monitor UI/model relevant to this task. No behavior was adopted; corpus revision and file license were not verified.

## Result

Status: landed (source-only; unverified).

Files changed:
- `crates/flamewm-task-manager/src/app.rs`: corrected CPU-card count label, bounded wheel scrolling to the rendered list, and validated nice-level actions against the actual menu choices.
- `docs/fusion/v21-units/L236-hunt-task-manager-app.md`: recorded scope, evidence, outcomes, and deferred acceptance.

Concrete defects fixed:
- `app.rs:645`: `snapshot.cores.len()` was labeled “threads”; any sampled CPU count was therefore misreported. It now says “logical CPUs.”
- `app.rs:1017-1019`: any nonzero wheel event at or below `LIST_TOP` scrolled, including pointer positions in the footer or below the task-manager window. Scrolling now requires the pointer to be inside the bounded rendered list interval.
- `app.rs:1108-1118`: a `tm.nice.<integer>` action accepted any parseable `i32`, although the menu exposes only `NICE_LEVELS`. An unsupported parseable priority could be sent to the worker; only listed levels are now dispatched and invalid levels report an error.

Next worst source-confirmed problem: the context menu has fixed `MENU_WIDTH`/`MENU_HEIGHT`; on windows smaller than those dimensions it cannot fit inside the surface. Consider a responsive menu size/placement in a separately scoped change.

Future acceptance observations (not tests): confirm CPU-card label against detected logical CPUs; wheel over footer/outside the list leaves scroll position unchanged while wheel within the list still moves it; only the five exposed priority values dispatch and unsupported values show an error; inspect context-menu containment on small windows.

Blockers: no compilation, tests, application launch, or runtime verification is permitted by the source-only brief. No route ledger/outbox packet was created because the assigned unit owns only `app.rs` plus this unit file and runtime metadata would exceed that scope.
