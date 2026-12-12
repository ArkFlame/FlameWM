V21-OPEN
# L183-start-search-results-paint

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs, async_projection/start_view.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Start search typing: rows whose app+rank unchanged keep their nodes; only changed rows rewrite text/icon; cite file:line.

## Evidence

- `crates/flamewm-shell/src/async_projection/start_view.rs:332-368`: every typed-query projection rebuilds the result `ProgramRow` list and calls `project_app_window`.
- `crates/flamewm-shell/src/async_projection/start_view.rs:492-599`: `project_app_window` rewrites every visible label and invokes icon scheduling for every application slot; it has no prior-row identity input.
- `crates/flamewm-shell/src/app/start_view.rs:102-115`: production rail projection call; `start_icons_stale` is consumed immediately before this path at lines 59-64.
- Existing row nodes are fixed template slots, but unchanged app+rank cannot be recognized without persistent projection state. That state belongs on `ShellLoop` (`crates/flamewm-shell/src/app.rs:78,84,285`), outside this unit's ownership. Requested the exact hub change in `L183-start-search-results-paint.hub.md`; no production edit was safe within assigned paths.
- Reference inspected: `.vendor/plasma-desktop/applets/kickoff/KickoffListDelegate.qml:44-57,78-108` uses stable declarative row delegates bound to model properties, rather than imperative per-keystroke rewriting. Vendor revision was not established without git; no code copied. License header: GPL-2.0-or-later.

## Status

Status: partial

Files changed:
- `docs/fusion/v21-units/L183-start-search-results-paint.md` — records source findings, scope blocker, reference provenance limit, and deferred acceptance.
- `docs/fusion/v21-units/L183-start-search-results-paint.hub.md` — specifies the required shared `ShellLoop` cache/API integration.

Blockers: Persistent per-slot identity state requires the `ShellLoop` declaration and constructor in `crates/flamewm-shell/src/app.rs`, which is not an owned path; no production code was changed.

Next worst problems found: Once the shared cache exists, ensure the matching row's icon binding remains valid across async completion and invalidation, and clear cache entries on slot reuse, non-app rows, and icon epoch changes.

Future acceptance observations (not tests): During search typing, rows with identical absolute rank and app identity retain their node content and do not reschedule icon work; changed rank/app rows update their label/icon; cleared slots do not show stale content; icon invalidation still refreshes the same app. Validate later on both supported renderer backends.
