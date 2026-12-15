V21-OPEN
# L523 task-manager tab number keys

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: if number keys 1..n switch tabs/views (CPU, Memory, Processes...) are unbound and the app has multiple views, bind them to the existing view-switch fn inside the non-search match.

## Evidence
- Route: `flamewm-source-first`, `flamewm-semantic-modularization`, and `flamewm-rust-systems` loaded; task scope is task-manager key handling.
- Read `docs/fusion/V21-HANDOFF.md` sections 3–12 and `docs/ARCHITECTURE.md`; no architecture exception or new dependency is implicated.
- Current source review: `Application::key` in `crates/flamewm-task-manager/src/app.rs` (lines 1133–1258) handles modal confirmation, search, sorting, and process navigation; `Application::paint` (544–559) renders a combined dashboard and process table. Grep found no view enum, view-switch function, or tab/view key routing in `crates/flamewm-task-manager/src`. The crate contains no HTML template or multiple view implementation. The proposed behavior has no existing destination/state to route to; adding artificial views or reassigning numeric keys would change scope and invent controls.
- `.vendor` contained no files; no upstream precedent was available or needed for this absent-feature check.

## Completion
- Status: partial (no production defect matching the conditional mission was present; unit remains open).
- Files changed: `docs/fusion/v21-units/L523-task-manager-view-keys.md` — recorded source evidence and the blocker.
- Blocker: the task manager currently presents one combined dashboard, not multiple CPU/Memory/Processes views; there is no existing view-switch function to call.
- Next worst problems found: none evaluated; stay within the assigned key-routing scope.
- Future acceptance observations (not tests): only bind number keys after genuine switchable views and an existing switch function are present; retain the confirmation-before-search-before-navigation precedence and leave numeric search input unaffected.
- Nothing was compiled or tested, as required.
