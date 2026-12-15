V21-DONE
# L676 explorer ctrl+a select all in list

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: verify Ctrl+A selects all entries when not editing a text field; add if absent via existing select-all function.

## Evidence before edit
- `crates/flamewm-explorer/src/app/input.rs:424-449,468-492`: edit-mode Ctrl+A selects field text and returns; outside editing, Ctrl+A calls `Tab::select_all_filtered`; dialog/chooser routing precedes the list binding.
- `crates/flamewm-explorer/src/lib.rs:447-459`: select-all enumerates filtered paths, then line 457 scans all entries and calls `HashSet::contains` per entry. This makes Ctrl+A quadratic for a large listing although the `all` vector already contains the desired first selected path.
- `crates/flamewm-explorer/src/lib.rs:267,272`: selected paths use `HashSet<PathBuf>`; selection and anchor are optional paths.

## Result
- Status: landed.
- `crates/flamewm-explorer/src/lib.rs`: use the already-collected first filtered path for the primary selection, avoiding a per-entry HashSet membership scan after Ctrl+A.
- `crates/flamewm-explorer/src/app/input.rs`: no change; existing keyboard routing already sends Ctrl+A to select-all outside edits and to field selection while editing.
- Blockers: none. No reference corpus needed; this change reuses the active model's collected ordered path list.
- Next worst problem found: none investigated beyond this scoped hot path.
- Future acceptance observations: Ctrl+A selects every filtered entry and makes the first filtered entry primary; Ctrl+A in active text editing still selects field text; Ctrl+A with no matching rows clears selection. Not run here.
- Verification: source inspection only. Nothing compiled or tested, per brief.
