V21-DONE
# L493 explorer new-folder key

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: if Ctrl+Shift+N (new folder) is not bound, bind it to the existing new-folder command path used by the toolbar/context menu; if bound pick Ctrl+L focus address bar; if bound too, record and stop.

## Evidence
- Route: `flamewm-source-first`; also loaded `no-adhoc-scripts`.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` (sections 3–12), `docs/ARCHITECTURE.md`, workspace version script, harness/routes, and agent README/contracts/jobs.
- Source: `app/input.rs::key_inner` already routes Ctrl+L to address editing and Ctrl+Shift+N was absent. `app/menus.rs::action_menu` owns the existing `newfolder` operation for local worker and remote paths, including busy/error handling. Added the shortcut after modal/edit handling in the ordinary Explorer key match.
- Reference scan: `.vendor/plasma-desktop` and `.vendor/cosmic-epoch` searched; no applicable shortcut implementation inspected. No reference behavior adopted; no revision/license claim.
- `scripts/version` not executed because its implementation invokes forbidden Python.

## Completion
- Status: landed (source-only; uncompiled/unverified).
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs`: bind Ctrl+Shift+N to the existing `newfolder` action.
  - `docs/fusion/v21-units/L493-explorer-new-folder-key.md`: record route evidence and completion.
- Blockers: none for source edit.
- Next worst problems found: none pursued; mission addressed.
- Future acceptance observations: Ctrl+Shift+N should create a folder through the same local/remote action path as the existing menu, respect busy/modal behavior, and preserve Ctrl+L address focus.
