V21-DONE
# L864 finder history bound

You MAY and MUST edit the real production files named. Before editing: (1) read the whole function and its #[cfg(test)] module and confirm no existing test asserts the old behaviour (rg the fn name in tests; if one does, do NOT edit); (2) rg every helper you call and confirm it exists with that exact signature; (3) a handler for a key must return only for the keys it handles, never swallow others. No builds/tests/git. Max 30 changed lines, 2 files. No signature changes, rewording, ui/*.html edits, never touch flamewm-render-x11, ui/shell/flamewm.css, or quick_controls audio focus. Write file:line evidence BEFORE editing. If no safe gap record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: recent queries/history list bounded with a const and dedup; add bound at the push site if missing.

Evidence before edit: `crates/flamewm-finder/src/quick.rs:27-28,447-502` shows `Frecency` is
the launch-history map, bounded on load/save but not `record`; `HashMap::entry` deduplicates IDs
while repeated launches update their count and timestamp. `state.rs:217-231` is the production
record caller. No separate recent-query history or push site exists in `crates/flamewm-finder/src`.
`recent_docs.rs:10-11,64-72` is the local bounded/deduplicated recents precedent (200 unique
paths). No external vendor mechanism was needed.

## Completion

Status: landed.

Files changed:
- `crates/flamewm-finder/src/quick.rs`: bound the live frecency history at the existing insertion
  site, evicting the least-recent timestamp and breaking ties by desktop ID.
- `docs/fusion/v21-units/L864-finder-history-bound.md`: record source evidence and completion.

Blockers: a distinct recent-query history list does not exist; this change bounds the existing
deduplicated launch-history map that feeds finder application ranking.
Next worst problem found: none assessed beyond this bounded source scan.
Future acceptance observations (not tests): after more than 512 distinct application launches,
the in-memory table remains at most 512 IDs; the newest timestamp entries survive eviction and
the retained table still persists/reloads through the existing frecency file.
