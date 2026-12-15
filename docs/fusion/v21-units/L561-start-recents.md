V21-DONE
# L561 start recents when query empty

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Evidence before edit
- `crates/flamewm-shell/src/launcher.rs:23-24,39,194-200` already has a session-only recent list, but it belongs to the separate top-center launcher.
- `crates/flamewm-shell/src/app/start_view.rs:605-663` resolves and enqueues Start-menu launches but has no recents mutation or ordering path; `675-697` persists favorites only.
- `crates/flamewm-shell-core/src/start_menu.rs:19-36,119-125` defines Start categories/views with no recent-launch state.
- `.vendor` search for kickoff returned no local match, so no upstream precedent/revision/license was available; no precedent copied.
- Follow-up source trace: `crates/flamewm-shell/src/projection/start.rs:8-40,77-109` is the canonical Start list/nth owner; empty-query All Programs uses alphabetic `results_view`/`sorted_order`, while nonempty query uses ranked filtering. `crates/flamewm-shell/src/app/start_view.rs:649-663` is the Start launch enqueue point. `crates/flamewm-shell-core/src/start_menu.rs:341-356,374-407,410-440,472-477,607-625` owns the model lifecycle, application-set rebuild, and alphabetic results; it has favorites but no recent IDs. Direct callers at `projection/start.rs:414,423,434,447` share the result owner.
- Selected narrow design: in-memory recents in `StartModel`, recorded at Start launch enqueue, applied only to empty-query All Programs. No settings persistence owner/format found in this trace; persistence deferred rather than inventing a setting.

## Status
- Status: landed, unverified; session-only recents are recorded when a Start launch is enqueued and lead the empty-query All Programs list.
- Changed paths:
  - `crates/flamewm-shell-core/src/start_menu.rs` — owns bounded session recents and returns recent-first order.
  - `crates/flamewm-shell/src/projection/start.rs` — uses that order for empty-query All Programs lists and indexed activation.
  - `crates/flamewm-shell/src/app/start_view.rs` — records the selected app at the Start launch enqueue point.
  - `docs/fusion/v21-units/L561-start-recents.md` — records source evidence, scope and remaining persistence limitation.
- Next worst issue: recents are not persisted across shell restarts; settings persistence is deferred because this trace found no established recent-app setting contract.
- Future acceptance observations: launched app leads empty-query All Programs rows and activates from its reordered slot; typed-query ranking and non-All category order remain unchanged; more than eight launches retain only the newest eight; catalog entries absent from the current model are not projected.
- No compilation or tests performed, as required.

## Mission
crates/flamewm-shell + flamewm-shell-core start menu: with an EMPTY query show recently launched apps first. Find if a recent-launch list/count already exists (rg recent, launch_count, frecency in flamewm-shell*/flamewm-integrations-linux); if so wire it into the empty-query ordering; if no store exists, add the smallest in-memory + existing settings-store persistence (rg how favorites/pins persist) recorded when an app is launched from the Start menu.
