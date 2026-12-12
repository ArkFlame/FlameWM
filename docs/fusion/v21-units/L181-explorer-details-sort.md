V21-OPEN
# L181-explorer-details-sort

## Ownership
May edit crates/flamewm-explorer/src/** sort code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer sort by column: stable sort, folders first, natural numeric name order, sort indicator in header, resort only on change.

## Evidence

- `crates/flamewm-explorer/src/view.rs:51-81`: details sort comparator, stable slice sort, folder grouping and direction handling; now uses natural numeric ordering for Name.
- `crates/flamewm-explorer/src/lib.rs:119-131`: listing sort now uses the same natural ordering so streamed/default listings agree.
- `crates/flamewm-explorer/src/app/projection.rs:636-641`: active ascending/descending header indicators already projected for each column.
- `crates/flamewm-explorer/src/app/input.rs:303-306, 570-606` and `src/app/navigation.rs:110-113`: header actions change sort state; results are resorted only when current ordering differs.
- No `.vendor` precedent used.

## Status

Landed (source-only).

Changed files:
- `crates/flamewm-explorer/src/view.rs` — allocation-bounded numeric digit-run comparison for Name sorting.
- `crates/flamewm-explorer/src/lib.rs` — shared natural name order for listing sort.
- `docs/fusion/v21-units/L181-explorer-details-sort.md` — source evidence, status, future acceptance and handoff.

Blockers: compilation and behavioral verification were explicitly forbidden.

Next worst source-confirmed problems: no further sort-specific gap found in inspected callers; the existing Explorer path still needs future validation of stable ties, numeric runs, streaming/fact updates, and header direction.

Future acceptance observations (not tests): verify folder-first behavior in both directions, names such as `file2` before `file10`, long digit runs beyond machine integer width, equal numeric spellings, non-ASCII names, all column toggles, streamed listings, and no redundant sort after unchanged updates.
