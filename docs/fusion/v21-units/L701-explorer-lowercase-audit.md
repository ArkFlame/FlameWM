V21-DONE
# L701 explorer lowercase-per-row allocation audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: find per-row or per-keystroke to_lowercase()/to_string()/format! allocations in sorting, filtering and search paths (rg 'to_lowercase|to_ascii_lowercase' crates/flamewm-explorer/src); fix the single hottest one with an allocation-free eq_ignore_ascii_case / cached lowercase field that already exists. One fix only.

## Evidence
- `crates/flamewm-explorer/src/view.rs:85-96`: `natural_name_order` allocates two Unicode lowercase `String`s on each comparator call whenever either name is non-ASCII.
- `crates/flamewm-explorer/src/lib.rs:114-125`: streamed directory listing calls `natural_name_order` during `sort_by`; `view.rs:51-63,65-80` also uses it for column sorting and sortedness checks. These are repeated comparator hot paths.
- `crates/flamewm-explorer/src/search.rs:116-157` and `app/navigation.rs:66-86`: search uses cached sort keys once per bounded hit; not the repeated per-comparison allocation targeted here.
- Route: `flamewm-source-first` and `flamewm-rust-systems`; source-only per handoff, no tests/builds permitted.

## Completion
- Status: landed (UNVERIFIED; compilation and tests prohibited).
- `crates/flamewm-explorer/src/view.rs`: changed natural name comparison to stream Unicode lowercase characters, avoiding two temporary lowercase strings per non-ASCII comparator call while retaining natural digit-run ordering.
- `docs/fusion/v21-units/L701-explorer-lowercase-audit.md`: recorded source evidence, route and completion.
- Blockers: no compilation or tests permitted by the source-only contract.
- Next worst source-confirmed problem: `mime.rs:315-324` lowercases both application names on every chooser sort comparison.
- Future acceptance observation: compare listing sort order for ASCII, Unicode case folds, mixed ASCII/Unicode, and natural numeric runs against prior semantics; verify allocation-free behavior and sortedness checks.
