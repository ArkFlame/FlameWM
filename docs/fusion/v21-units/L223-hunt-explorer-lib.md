V21-DONE
# L223-hunt-explorer-lib

## Ownership
May edit crates/flamewm-explorer/src/lib.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer lib.rs (sort, selection, field editing, Entry helpers). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts` loaded.
- Workspace version source: `Cargo.toml` says `0.2.48`; `scripts/version` was not run because it invokes prohibited Python.
- Read current source: `crates/flamewm-explorer/src/lib.rs` in full, `view.rs`, affected input/editing/address-bar callers, and existing fixture call sites. Read handoff sections 3–12, architecture, and architecture-exception header. No crate edge or dependency change.
- Reference scan: `.vendor/cosmic-epoch/cosmic-files/src/tab.rs:3504` inspected as the local reference prompted by `lib.rs`; its history behavior was unrelated to these fixes and was not applied. Reference revision/license were not verified; no precedent is claimed.

### Landed defects

1. `crates/flamewm-explorer/src/lib.rs:301-332, 909-914` — metadata fills previously triggered re-sort only when `directory` changed. For a `ColumnSort::Size` listing with two files and the first worker fill changing the first file from size 0 to size 20 while the second remains size 10, rows stayed in stale order. Metadata fill now reports changes to the active sort key (including directory grouping) and the Explorer re-sorts only when needed. The original one-argument `Tab::apply_facts` remains available for existing callers.
2. `crates/flamewm-explorer/src/lib.rs:1334-1342, 1350-1374` — `set_selected("abc", (2, usize::MAX))` retained an invalid selection and `insert` trusted the publicly mutable caret; with `caret = usize::MAX`, inserting `"x"` could overflow the caret. Selection endpoints are normalized/clamped, and editing clamps the caret before indexing/arithmetic.
3. `crates/flamewm-explorer/src/lib.rs:1031-1038, 1043-1055` — bookmarking a filename containing non-UTF-8 bytes passed through `to_string_lossy`, changing its URI; the bookmark reader then rejected the decoded bytes as invalid UTF-8. URI encoding/decoding now preserves Unix path bytes.

### Delivery

- Status: landed.
- Files changed:
  - `crates/flamewm-explorer/src/lib.rs` — correct metadata-sort invalidation, text-field bounds, and byte-preserving bookmark URIs.
  - `docs/fusion/v21-units/L223-hunt-explorer-lib.md` — evidence, findings, and deferred acceptance observations.
- Blockers: no source blocker; compilation and tests were forbidden by the brief.
- Next worst problems found: none confirmed during this scoped pass.
- Future acceptance observations (not tests): metadata fills under Name/Size/Modified/Type sort preserve ordering; valid and invalid text selections and extreme caret values remain bounded; bookmarks round-trip filenames with arbitrary non-NUL Unix bytes.
- Verification: source-only inspection; no formatter, compiler, test, or runtime command was run.
