V21-DONE
# L491 task-manager sort

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: confirm column header click and keyboard sort exist; if keyboard sort-direction toggle (e.g. key r reverses current sort) is missing, add it inside the non-search key match, consumed by the existing sort comparator.

Status: landed. Added the non-search `r` key to call the existing sort-selection path on the active column, which toggles direction and refreshes ordering while preserving selected process identity.

Files changed:
- `crates/flamewm-task-manager/src/app.rs` — route `r` through the existing `choose_sort` direction toggle.
- `docs/fusion/v21-units/L491-task-manager-sort-reverse.md` — record delivery and evidence.

Blockers: none. Nothing compiled or tested, as required.

Next worst problems found: no additional defect was established within this bounded sort interaction review.

Future acceptance observations: verify `r` reverses each active sort direction only outside search entry; confirm the header arrow and row order update together and selected PID+starttime remains selected/revealed after reordering.

Evidence: current owner and callers reviewed in `crates/flamewm-task-manager/src/app.rs` (`choose_sort`, `ensure_hits`, header label generation, `key`, and sort action dispatch); click routes are declared in `ui/task-manager/task-manager.html`; sort comparator is `ensure_hits` using `Sort` from `crates/flamewm-task-manager/src/sort.rs`. Existing task-manager contract source at `tools/test_flamewm_task_manager_contract.py` names the header actions. `.vendor/**` was searched for a relevant Plasma System Monitor sort implementation; none was found, so no vendor precedent was used.
